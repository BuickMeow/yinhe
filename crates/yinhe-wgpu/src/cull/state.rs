//! GPU compute cull 状态机：per-key 音符 buffer + 间接 dispatch。
//! 拆分自原 cull.rs：本文件为 CullState 实现，tick 桶索引见 `bucket.rs`。

use wgpu::*;

use yinhe_types::{KEY_COUNT, MAX_KEY};

use crate::resource::{GpuBudgetError, TrackedBuffer};

pub(crate) mod edit;
use crate::vertex::{NoteInstance, Uniforms};
pub use edit::{GpuEditStats, IncrementalKeyEdit};

use super::raw::RawLayer;
use super::shared::SharedGpu;
use super::summary::SummaryLevel;
use super::workspace::WorkspacePool;

pub(crate) fn culling_relevant_eq(a: &Uniforms, b: &Uniforms) -> bool {
    a.width == b.width
        && a.height == b.height
        && a.scroll_x == b.scroll_x
        && a.keyboard_width == b.keyboard_width
        && a.pixels_per_tick == b.pixels_per_tick
        && a.key_height == b.key_height
        && a.scroll_y == b.scroll_y
        && a.mode == b.mode
        && a.lane_height == b.lane_height
        && a.orientation == b.orientation
        && a.key_count == b.key_count
        && a.key_offset == b.key_offset
        && a.row_count == b.row_count
        && a.layout_hash == b.layout_hash
}
/// Viewport tick range the cull shader may consider visible, computed with
/// the same f32 math as `cull.wgsl` plus a margin of one pixel + 2 ticks, so
/// f32 rounding near the viewport edges never drops a bucket that the exact
/// shader test could still pass.
///
/// 横向（默认）：左边界 = keyboard_width 像素（cull.wgsl 的
/// `pixel_right >= keyboard_width`），即键盘列/轨道面板列之下的音符不参与
/// 渲染，chunk 调度范围随之左移。
/// 纵向：时间轴沿 Y，可见 tick 范围由 scroll_y / height 决定。
pub(crate) fn visible_tick_range(uniforms: &Uniforms) -> (u32, u32) {
    let ppu = uniforms.pixels_per_tick;
    let pad = (1.0 / ppu).ceil() as i64 + 2;
    if uniforms.orientation == 1 {
        let ts = (((uniforms.scroll_y) / ppu).floor() as i64 - pad)
            .max(0)
            .min(u32::MAX as i64);
        let te = (((uniforms.scroll_y + uniforms.height) / ppu).ceil() as i64 + pad)
            .max(0)
            .min(u32::MAX as i64);
        return (ts as u32, te as u32);
    }
    let x_offset = uniforms.keyboard_width - uniforms.scroll_x;
    let ts = (((uniforms.keyboard_width - x_offset) / ppu).floor() as i64 - pad)
        .max(0)
        .min(u32::MAX as i64);
    let te = (((uniforms.width - x_offset) / ppu).ceil() as i64 + pad)
        .max(0)
        .min(u32::MAX as i64);
    (ts as u32, te as u32)
}

pub(crate) struct CullState {
    /// 共享布局/掩码/dispatch args/显存预算/uniform 与运行模式。
    shared: SharedGpu,
    pipeline: Option<ComputePipeline>,
    prepass_pipeline: Option<ComputePipeline>,
    compact_pipeline: Option<ComputePipeline>,
    /// 原始层每键 GPU 资源与上传/编辑替换。
    raw: RawLayer,
    /// 跨帧 partial 版本：每次原始层上传/编辑成功更新。
    uploaded_key_revisions: [u64; KEY_COUNT],
    /// 局部候选可见索引/args 工作区（D 架构）。
    workspace: WorkspacePool,
    /// 实验开关：在显隐/优先级判定后于 GPU 跳过完全同几何重音；
    /// 默认随 D 工作区开启（按帧重新计算，不删工程/全曲候选）。
    compact_duplicates: bool,
    /// 当前配置的摘要档位块宽（从粗到细）。
    pub(crate) summary_blocks: Vec<u32>,
    /// LOD 摘要档位（与 `summary_blocks` 对齐）。
    summary_levels: Vec<SummaryLevel>,
    /// Uniforms snapshot from the last cull dispatch. When the culling-relevant
    /// fields match and `notes_dirty` is false, the previous frame's
    /// `visible_notes` + `indirect_args` are still valid and the dispatch can
    /// be skipped entirely.
    last_cull_uniforms: Option<Uniforms>,
    /// 上一次 dispatch 用的是哪一层：`None` = 原始音符层，
    /// `Some(i)` = 摘要档位 i。切层必须重新 dispatch（输出 buffer 不同）。
    last_cull_level: Option<usize>,
    /// 基准/诊断：最近一次实际 dispatch 的候选 chunk 数。
    last_dispatched_chunks: u32,
    /// True when note data has been uploaded (full or incremental) since the
    /// last cull dispatch.
    notes_dirty: bool,
}

impl CullState {
    /// 默认按「支持间接绘制」创建（测试与桌面路径用）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn new(device: &Device) -> Self {
        Self::new_with_caps(device, crate::GpuCaps::default())
    }

    pub(crate) fn new_with_caps(device: &Device, caps: crate::GpuCaps) -> Self {
        Self::new_with_caps_and_summary_blocks(device, caps, &crate::pianoroll::SUMMARY_BLOCK_TICKS)
    }

    pub(crate) fn new_with_caps_and_summary_blocks(
        device: &Device,
        caps: crate::GpuCaps,
        summary_blocks: &[u32],
    ) -> Self {
        Self::new_with_caps_summary_blocks_workspace(device, caps, summary_blocks, false)
    }

    pub(crate) fn new_with_caps_summary_blocks_workspace(
        device: &Device,
        caps: crate::GpuCaps,
        summary_blocks: &[u32],
        local_workspace: bool,
    ) -> Self {
        let shared = SharedGpu::new(device, caps, local_workspace);
        let use_indirect = shared.use_indirect();
        let summary_blocks: Vec<u32> = summary_blocks.to_vec();
        let summary_levels = summary_blocks
            .iter()
            .map(|&block| SummaryLevel::new_with_block(block))
            .collect();
        Self {
            shared,
            pipeline: None,
            prepass_pipeline: None,
            compact_pipeline: None,
            raw: RawLayer::new(),
            uploaded_key_revisions: [0; KEY_COUNT],
            workspace: WorkspacePool::new(device, use_indirect),
            compact_duplicates: local_workspace,
            summary_blocks,
            summary_levels,
            last_cull_uniforms: None,
            last_cull_level: None,
            last_dispatched_chunks: 0,
            notes_dirty: false,
        }
    }

    /// Update the per-track visibility bitmask. Called whenever track_visible
    /// changes (before/while the background full rebuild runs), so the cull
    /// shader immediately stops emitting hidden tracks' notes from the current
    /// (possibly stale) buffers.
    ///
    /// Marks `notes_dirty` so the next `dispatch_cull` re-runs even when the
    /// culling-relevant uniforms are unchanged (mask change must invalidate
    /// the skip optimization).
    pub(crate) fn upload_track_mask(&mut self, queue: &Queue, track_visible: &[bool]) {
        self.shared.upload_track_mask(queue, track_visible);
        self.notes_dirty = true;
    }

    /// Update the per-track selection bitmask (selected tracks drawn on top).
    /// Cheap no-op when the selection set is unchanged.
    pub(crate) fn upload_track_selected(
        &mut self,
        queue: &Queue,
        track_selected: &std::collections::HashSet<u16>,
    ) -> bool {
        let changed = self.shared.upload_track_selected(queue, track_selected);
        if changed {
            self.notes_dirty = true;
        }
        changed
    }

    /// 惰性创建 cull 计算管线（首次上传时调用）。
    ///
    /// 推迟创建的原因：部分环境（Android 模拟器的 MoltenVK）编译使用
    /// workgroup 共享内存的 compute shader 会失败并导致 device lost；
    /// CPU 渲染路径从不使用 cull，推迟创建后这些环境可以正常渲染。
    fn ensure_pipeline(&mut self, device: &Device) {
        if self.pipeline.is_some() {
            return;
        }
        let shader = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("cull_shader"),
            source: ShaderSource::Wgsl(include_str!("../cull.wgsl").into()),
        });
        let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("cull_pipeline_layout"),
            bind_group_layouts: &[Some(self.shared.cull_layout())],
            immediate_size: 0,
        });
        let make_pipeline = |entry: &str, label: &str| {
            device.create_compute_pipeline(&ComputePipelineDescriptor {
                label: Some(label),
                layout: Some(&layout),
                module: &shader,
                entry_point: Some(entry),
                compilation_options: PipelineCompilationOptions::default(),
                cache: None,
            })
        };
        let compact = self.compact_active();
        self.pipeline = Some(make_pipeline("main", "cull_pipeline"));
        if compact {
            self.prepass_pipeline = Some(make_pipeline("prepass", "cull_prepass_pipeline"));
            self.compact_pipeline = Some(make_pipeline("main_compact", "cull_compact_pipeline"));
        }
        tracing::info!("GPU cull 计算管线已创建（首次全量上传，惰性）");
    }

    /// Upload notes for all KEY_COUNT keys. `notes` is a flat buffer; `per_key_offsets`
    /// slices it into per-key segments. Each key gets its own storage buffer
    /// (grown on demand) and bind group, keeping every binding under the
    /// `max_storage_buffer_binding_size` limit regardless of total note count.
    pub(crate) fn upload_all_notes(
        &mut self,
        device: &Device,
        queue: &Queue,
        uniform_buffer: &Buffer,
        notes: &[NoteInstance],
        per_key_offsets: &[u32; KEY_COUNT + 1],
        key_revisions: &[u64; KEY_COUNT],
    ) -> Result<(), GpuBudgetError> {
        self.ensure_pipeline(device);
        for key in 0u8..=MAX_KEY {
            let start = per_key_offsets[key as usize] as usize;
            let end = per_key_offsets[key as usize + 1] as usize;
            let key_notes = &notes[start..end];
            self.upload_one_key(device, queue, uniform_buffer, key, key_notes)?;
            self.uploaded_key_revisions[key as usize] = key_revisions[key as usize];
        }
        self.notes_dirty = true;
        Ok(())
    }

    /// 上传单 key 原始层：资源增长与 bind group 由 RawLayer 独占。
    pub(crate) fn upload_one_key(
        &mut self,
        device: &Device,
        queue: &Queue,
        uniform_buffer: &Buffer,
        key: u8,
        notes: &[NoteInstance],
    ) -> Result<(), GpuBudgetError> {
        self.ensure_pipeline(device);
        {
            let shared = self.shared.bindings(uniform_buffer);
            self.raw.upload_key(device, queue, &shared, key, notes)?;
        }
        self.notes_dirty = true;
        Ok(())
    }

    pub(crate) fn use_indirect(&self) -> bool {
        self.shared.use_indirect()
    }

    #[cfg(test)]
    pub(crate) fn raw(&self) -> &RawLayer {
        &self.raw
    }

    #[cfg(test)]
    pub(crate) fn shared(&self) -> &SharedGpu {
        &self.shared
    }

    pub(crate) fn all_bind_group_layout(&self) -> &BindGroupLayout {
        self.shared.all_layout()
    }

    pub(crate) fn uploaded_key_revisions(&self) -> &[u64; KEY_COUNT] {
        &self.uploaded_key_revisions
    }

    #[cfg(test)]
    pub(crate) fn uploaded_key_revision(&self, key: impl Into<usize>) -> u64 {
        self.uploaded_key_revisions[key.into()]
    }

    pub(crate) fn set_uploaded_key_revision(&mut self, key: u8, revision: u64) {
        self.uploaded_key_revisions[key as usize] = revision;
    }

    #[cfg(test)]
    pub(crate) fn summary_levels(&self) -> &[SummaryLevel] {
        &self.summary_levels
    }

    pub(crate) fn summary_blocks(&self) -> &[u32] {
        &self.summary_blocks
    }

    pub(crate) fn last_dispatched_chunks(&self) -> u32 {
        self.last_dispatched_chunks
    }

    pub(crate) fn is_ready(&self) -> bool {
        self.raw.is_ready()
    }

    /// Drop all per-key note buffers / bind groups and reset tracking state so
    /// the next upload is forced down the full-upload path (cull_ready → false).
    ///
    /// Called when the active document changes (close / switch / new) to avoid
    /// stale note data leaking from the previous document into the next render.
    /// The shared `dispatch_args_buffer` is reused (it'll be overwritten on the
    /// next `dispatch_cull`).
    pub(crate) fn clear_cull(&mut self) {
        self.raw.clear();
        self.uploaded_key_revisions.fill(0);
        for level in &mut self.summary_levels {
            level.clear();
        }
        self.last_cull_uniforms = None;
        self.last_cull_level = None;
        self.last_dispatched_chunks = 0;
        self.notes_dirty = false;
        self.workspace.clear();
    }

    /// 清空全部摘要档位，释放显存；原始层不动。
    pub(crate) fn clear_summaries(&mut self) {
        for level in &mut self.summary_levels {
            level.clear();
        }
    }

    pub(crate) fn set_uniform_buffer(&mut self, uniform_buffer: &Buffer) {
        self.shared.set_uniform_buffer(uniform_buffer);
    }

    pub(crate) fn compact_active(&self) -> bool {
        self.shared.local_workspace() && self.compact_duplicates
    }

    pub(crate) fn set_compact_duplicates(&mut self, enabled: bool) {
        self.compact_duplicates = enabled;
    }

    pub(crate) fn local_workspace_enabled(&self) -> bool {
        self.shared.local_workspace()
    }

    pub(crate) fn workspace(&self) -> &WorkspacePool {
        &self.workspace
    }

    /// 按本帧各 key 的候选 chunk 数确定局部工作区布局并占用槽位；
    /// 压紧策略（原始层同几何重音 → 60B/chunk，其他 40B/chunk）由原始层/
    /// 摘要层语义决定，工作区只接收 `(key, chunks, args_per_chunk)`。
    fn layout_workspace(
        &mut self,
        key_lo: u8,
        key_hi: u8,
        chunk_counts: &[u32; KEY_COUNT],
        summary_layer: bool,
    ) -> Result<usize, GpuBudgetError> {
        let mut entries = Vec::new();
        for key in key_lo..=key_hi {
            let chunks = chunk_counts[key as usize];
            if chunks == 0 {
                continue;
            }
            let compact_this = !summary_layer && self.compact_active() && self.raw.compact_key(key);
            let args_per_chunk = if compact_this { 60 } else { 40 };
            entries.push((key, chunks, args_per_chunk));
        }
        self.workspace.begin_frame(self.shared.budget(), &entries)
    }

    /// Dispatch the cull pass per key. Each key writes into its own visible
    /// buffer's fixed sparse slots + its per-key draw-args buffer.
    ///
    /// Only keys in `key_lo..=key_hi` are dispatched — off-screen keys would
    /// produce zero visible instances anyway, so skipping them saves both CPU
    /// dispatch overhead and GPU compute work.
    ///
    /// **Tick-bucket culling**: per key, the viewport tick range (with a
    /// conservative margin) is binary-searched against the key's bucket index
    /// to find the chunk range [c_lo, c_lo + chunk_count) that can possibly be
    /// visible. Only those chunks are dispatched; wg_x/wg_y/c_lo are written
    /// into the dispatch-args slot every frame (one blob for all KEY_COUNT
    /// keys). `count` stays cached on the CPU.
    ///
    /// **Skip optimization**: if no notes were re-uploaded (`!notes_dirty`) and
    /// the culling-relevant uniform fields match the last dispatch, the previous
    /// frame's `visible_notes` + per-key draw args are still valid and the
    /// entire dispatch is skipped. This makes idle frames (no scroll, no edit)
    /// cost zero GPU compute work.
    /// 是否跳过本帧 dispatch（uniform 与 notes 都没变，上帧输出仍有效）。
    pub(crate) fn dispatch_cull(
        &mut self,
        encoder: &mut CommandEncoder,
        queue: &Queue,
        key_lo: u8,
        key_hi: u8,
        uniforms: &Uniforms,
    ) -> bool {
        // Skip if nothing changed since last cull (and the last dispatch used
        // this same raw layer — a summary layer switch must re-dispatch).
        if !self.notes_dirty
            && self.last_cull_level.is_none()
            && self
                .last_cull_uniforms
                .as_ref()
                .is_some_and(|last| culling_relevant_eq(last, uniforms))
        {
            return false;
        }

        // Viewport tick range, computed with the same f32 math as the shader
        // plus a small margin so the bucket query stays conservative.
        let (tick_start, tick_end) = visible_tick_range(uniforms);

        // 每 key dispatch info 由原始层按桶索引与计数写入共享 args buffer，并记录本帧 chunk 数。
        let chunk_counts = self.raw.write_dispatch_info(
            queue,
            self.shared.dispatch_args(),
            tick_start,
            tick_end,
            uniforms,
        );
        let dispatch_dims = |chunks: u32| (chunks.min(65535), chunks.div_ceil(65535), 1);
        let local_workspace = self.shared.local_workspace();
        let use_indirect = self.shared.use_indirect();
        let mut dispatched_keys = 0u32;
        let mut total_chunks = 0u32;
        for key in key_lo..=key_hi {
            let chunks = chunk_counts[key as usize];
            if chunks > 0 && !uniforms.pr_key_hidden(key) {
                dispatched_keys += 1;
                total_chunks += chunks;
            }
        }
        self.last_dispatched_chunks = total_chunks;
        tracing::debug!(
            "[cull-dispatch] scroll_x={} ts={} te={} dispatched_keys={dispatched_keys} total_chunks={total_chunks}",
            uniforms.scroll_x,
            tick_start,
            tick_end,
        );
        if self.pipeline.is_none() {
            return false;
        }
        if local_workspace {
            if total_chunks == 0 {
                // 零候选：不分配/不触碰工作区；本帧无任何绘制项。
                self.workspace.clear_frame();
                self.last_cull_uniforms = Some(*uniforms);
                self.last_cull_level = None;
                self.notes_dirty = false;
                return true;
            }
            match self.layout_workspace(key_lo, key_hi, &chunk_counts, false) {
                Ok(_) => {}
                Err(e) => {
                    tracing::error!("[cull] 局部工作区分配失败：{e}");
                    return false;
                }
            }
        }

        if local_workspace {
            let Some(uniform_buffer) = self.shared.uniform_buffer().cloned() else {
                tracing::error!("[cull] 局部工作区缺少 uniform buffer");
                return false;
            };
            let mut bgs: Vec<(u8, BindGroup, bool)> = Vec::new();
            for key in key_lo..=key_hi {
                if uniforms.pr_key_hidden(key) || chunk_counts[key as usize] == 0 {
                    continue;
                }
                let Some(layout) = self.workspace.frame_layout(key) else {
                    continue;
                };
                let Some(all_buf) = self.raw.buffer(key) else {
                    continue;
                };
                let compact = layout.args_per_chunk == 60;
                let bindings = self.shared.bindings(&uniform_buffer);
                bgs.push((
                    key,
                    bindings.create_workspace_bind_group(key, all_buf, &self.workspace, layout),
                    compact,
                ));
            }
            if bgs.iter().any(|b| b.2) {
                let Some(prepass) = self.prepass_pipeline.as_ref() else {
                    tracing::error!("[cull] 缺少 prepass pipeline");
                    return false;
                };
                let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
                    label: Some("note_cull_prepass"),
                    timestamp_writes: None,
                });
                pass.set_pipeline(prepass);
                for (key, bg, compact) in &bgs {
                    if !*compact {
                        continue;
                    }
                    pass.set_bind_group(0, bg, &[]);
                    if use_indirect {
                        pass.dispatch_workgroups_indirect(
                            self.shared.dispatch_args(),
                            u64::from(*key) * 256,
                        );
                    } else {
                        let (x, y, z) = dispatch_dims(chunk_counts[*key as usize]);
                        pass.dispatch_workgroups(x, y, z);
                    }
                }
                drop(pass);
            }
            let Some(base_pipeline) = self.pipeline.as_ref() else {
                tracing::error!("[cull] 缺少 cull pipeline");
                return false;
            };
            let compact_pipeline = self.compact_pipeline.as_ref();
            let mut cull_pass = encoder.begin_compute_pass(&ComputePassDescriptor {
                label: Some("note_cull"),
                timestamp_writes: None,
            });
            for (key, bg, compact) in &bgs {
                let pipeline = if *compact {
                    let Some(p) = compact_pipeline else {
                        tracing::error!("[cull] 缺少 compact pipeline");
                        return false;
                    };
                    p
                } else {
                    base_pipeline
                };
                cull_pass.set_pipeline(pipeline);
                cull_pass.set_bind_group(0, bg, &[]);
                if use_indirect {
                    cull_pass.dispatch_workgroups_indirect(
                        self.shared.dispatch_args(),
                        u64::from(*key) * 256,
                    );
                } else {
                    let (x, y, z) = dispatch_dims(chunk_counts[*key as usize]);
                    cull_pass.dispatch_workgroups(x, y, z);
                }
            }
            drop(cull_pass);
        } else {
            let mut cull_pass = encoder.begin_compute_pass(&ComputePassDescriptor {
                label: Some("note_cull"),
                timestamp_writes: None,
            });
            let Some(pipeline) = &self.pipeline else {
                return false;
            };
            cull_pass.set_pipeline(pipeline);
            for key in key_lo..=key_hi {
                if uniforms.pr_key_hidden(key) {
                    continue;
                }
                let chunks = chunk_counts[key as usize];
                if chunks == 0 {
                    continue;
                }
                let Some(bg) = self.raw.cull_bind_group(key) else {
                    continue;
                };
                cull_pass.set_bind_group(0, bg, &[]);
                if use_indirect {
                    cull_pass.dispatch_workgroups_indirect(
                        self.shared.dispatch_args(),
                        key as u64 * 256,
                    );
                } else {
                    let (x, y, z) = dispatch_dims(chunks);
                    cull_pass.dispatch_workgroups(x, y, z);
                }
            }
            drop(cull_pass);
        }

        self.last_cull_uniforms = Some(*uniforms);
        self.last_cull_level = None;
        self.notes_dirty = false;
        true
    }

    /// 把本帧 GPU cull 写出的 args 同步读回 CPU 缓存（`per_key_draw_args_cpu`），
    /// 供 `draw_visible_notes` 直接 draw 用。
    ///
    /// **为什么读回而不是 indirect draw？** Adreno 730 驱动的
    /// `draw_indexed_indirect` 整体失效（真机实测：CPU 手写
    /// args [6,1,0,0,0]、纯 INDIRECT usage 依然 0 像素），而直接 `draw_indexed`
    /// 完全正常。跨 submit 读回则一直稳定（STORAGE→COPY_SRC barrier 正常）。
    ///
    /// 每帧派发的 chunk args 总量很小（可见 chunk × 20B，通常 < 2KB），
    /// 同步读回开销可忽略；skip 帧不调用（args 未变，缓存仍有效）。
    pub(crate) fn readback_args_to_cpu(&mut self, device: &Device, queue: &Queue) {
        let local_workspace = self.shared.local_workspace();
        // 每 key 一个 readback buffer + 一个 copy 命令，合并为一次提交。
        let mut readbacks: Vec<Option<TrackedBuffer>> = Vec::with_capacity(KEY_COUNT);
        let mut enc = device.create_command_encoder(&CommandEncoderDescriptor::default());
        for key in 0u8..=MAX_KEY {
            let source = if local_workspace {
                let Some(layout) = self.workspace.frame_layout(key) else {
                    self.raw.clear_draw_args_cpu(key);
                    readbacks.push(None);
                    continue;
                };
                let Some((src, args_offset)) = self.workspace.args_source(layout) else {
                    self.raw.clear_draw_args_cpu(key);
                    readbacks.push(None);
                    continue;
                };
                Some((src, args_offset, layout.chunks as usize))
            } else {
                let chunk_count = self.raw.frame_chunks(key) as usize;
                match self.raw.draw_args_buffer(key) {
                    Some(src) if chunk_count > 0 => Some((src.inner().clone(), 0u64, chunk_count)),
                    _ => None,
                }
            };
            let Some((src, src_offset, chunk_count)) = source else {
                // 本帧不可见的 key：清空 CPU 缓存，防止 draw 画旧 args。
                self.raw.clear_draw_args_cpu(key);
                readbacks.push(None);
                continue;
            };
            let bytes = 20 * chunk_count as u64;
            // 读回两段紧邻 args：[0..C) 未选中、[C..2C) 选中，
            // 拼成 [A.., B..]，draw 时按此顺序画（选中置顶）。
            let readback = TrackedBuffer::new(
                device,
                &BufferDescriptor {
                    label: Some("args_sync_readback"),
                    size: bytes * 2,
                    usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
                    mapped_at_creation: false,
                },
            );
            enc.copy_buffer_to_buffer(&src, src_offset, &readback, 0, bytes);
            enc.copy_buffer_to_buffer(&src, src_offset + bytes, &readback, bytes, bytes);
            readbacks.push(Some(readback));
        }
        if readbacks.is_empty() || readbacks.iter().all(Option::is_none) {
            return;
        }
        queue.submit([enc.finish()]);

        // 先全部 map_async，再 poll 一次等全部完成：逐个 poll 会让每个 key
        // 都等一次 GPU 全队列，真机上每帧几十次同步等待 → 帧率骤降。
        let mut pending: Vec<(u8, std::sync::Arc<std::sync::atomic::AtomicBool>)> = Vec::new();
        for key in 0u8..=MAX_KEY {
            let Some(readback) = &readbacks[key as usize] else {
                continue;
            };
            let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let done2 = done.clone();
            readback.slice(..).map_async(wgpu::MapMode::Read, move |_| {
                done2.store(true, std::sync::atomic::Ordering::SeqCst);
            });
            pending.push((key, done));
        }
        // 等待全部回读完成。device lost 时这里会返回错误：仅告警并继续，
        // 未完成的回读在下方按 done=false 跳过（不阻塞主线程）。
        if let Err(e) = device.poll(wgpu::PollType::wait_indefinitely()) {
            tracing::warn!("[cull] instance readback poll failed: {e}");
        }

        for (key, done) in pending {
            if !done.load(std::sync::atomic::Ordering::SeqCst) {
                continue;
            }
            let Some(readback) = &readbacks[key as usize] else {
                continue;
            };
            let Ok(view) = readback.slice(..).get_mapped_range() else {
                continue;
            };
            // 每 chunk 20B：(index_count=6, instance_count, first_index=0,
            // base_vertex=0, first_instance) → 只留 draw 需要的两个字段。
            let args: Vec<(u32, u32)> = view
                .as_chunks::<20>()
                .0
                .iter()
                .map(|c| {
                    (
                        u32::from_le_bytes([c[4], c[5], c[6], c[7]]),
                        u32::from_le_bytes([c[16], c[17], c[18], c[19]]),
                    )
                })
                .collect();
            drop(view);
            readback.unmap();
            self.raw.set_draw_args_cpu(key, args);
        }
    }

    /// Draw the culled notes：循环 CPU 缓存的 chunk args 直接 `draw_indexed`。
    /// chunks 按输入（=tick）顺序写入，draw 顺序相同，z-order 帧间确定。
    ///
    /// Per-key bind group (@group(1)) is set before each key's draw so the
    /// vertex shader can indirect-read that key's `all_instances` from the
    /// 4-byte visible index. 4 顶点 + 共享 index buffer（顶点 -33%）。
    #[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
    pub(crate) fn draw_visible_notes(
        &self,
        pass: &mut RenderPass<'_>,
        note_pipeline: &RenderPipeline,
        bind_group: &BindGroup,
        index_buffer: &Buffer,
        key_lo: u8,
        key_hi: u8,
        uniforms: &Uniforms,
    ) -> (u32, u32) {
        let local_workspace = self.shared.local_workspace();
        let mut commands = 0u32;
        let mut entries = 0u32;
        pass.set_pipeline(note_pipeline);
        pass.set_bind_group(0, bind_group, &[]);
        pass.set_index_buffer(index_buffer.slice(..), IndexFormat::Uint32);
        for key in key_lo..=key_hi {
            if uniforms.pr_key_hidden(key) {
                continue;
            }
            let chunks = self.raw.draw_args_cpu(key);
            if chunks.is_empty() {
                continue;
            }
            let Some(bg) = self.raw.all_bind_group(key) else {
                continue;
            };
            if local_workspace {
                let Some(layout) = self.workspace.frame_layout(key) else {
                    continue;
                };
                let Some((vis_buf, vis_offset, vis_size)) = self.workspace.visible_binding(layout)
                else {
                    continue;
                };
                pass.set_bind_group(1, bg, &[]);
                pass.set_vertex_buffer(0, vis_buf.slice(vis_offset..vis_offset + vis_size));
            } else {
                let Some(vis_buf) = self.raw.visible_buffer(key) else {
                    continue;
                };
                pass.set_bind_group(1, bg, &[]);
                pass.set_vertex_buffer(0, vis_buf.slice(..));
            }
            // Adreno 驱动的 draw_indexed_indirect 整体失效（真机实测），
            // 用 CPU 读回的 args 直接 draw。instances range 的 start 即
            // first_instance（顶点流索引 = start + instance_index），与
            // indirect args 的语义一致，且属 wgpu 核心行为，无需任何 feature。
            for &(instance_count, first_instance) in chunks {
                if instance_count > 0 {
                    pass.draw_indexed(0..6, 0, first_instance..first_instance + instance_count);
                    commands += 1;
                    entries += 1;
                }
            }
        }
        (commands, entries)
    }

    /// 桌面间接绘制：零回读，每个 key 一次 `multi_draw_indexed_indirect`。
    ///
    /// cull shader 每帧从 args[0] 开始按 chunk 顺序写入本帧 dispatch 的
    /// chunk args（相对 workgroup id），因此 `[0, frame_chunk_counts[key])`
    /// 是连续的、可直接一次提交。逐 chunk 的 `draw_indexed_indirect` 循环在
    /// 全曲视图下会产生约 39 万次命令录制（实测 50ms/帧），multi_draw
    /// 按 key 合并为 128 次（实测 0.02ms），GPU 执行时间不变。
    ///
    /// 安全性：`multi_draw_indexed_indirect` 要求 `INDIRECT_EXECUTION`
    /// downlevel flag；而本路径的 cull dispatch（`dispatch_workgroups_indirect`）
    /// 本身已要求该 flag，故不需要额外能力探测。
    #[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
    pub(crate) fn draw_visible_notes_indirect(
        &self,
        pass: &mut RenderPass<'_>,
        note_pipeline: &RenderPipeline,
        bind_group: &BindGroup,
        index_buffer: &Buffer,
        key_lo: u8,
        key_hi: u8,
        uniforms: &Uniforms,
    ) -> (u32, u32) {
        let local_workspace = self.shared.local_workspace();
        let selected_nonempty = !self.shared.selected_tracks().is_empty();
        let mut commands = 0u32;
        let mut entries = 0u32;
        pass.set_pipeline(note_pipeline);
        pass.set_bind_group(0, bind_group, &[]);
        pass.set_index_buffer(index_buffer.slice(..), IndexFormat::Uint32);
        for key in key_lo..=key_hi {
            if uniforms.pr_key_hidden(key) {
                continue;
            }
            let chunk_count = self.raw.frame_chunks(key);
            if chunk_count == 0 {
                continue;
            }
            let Some(bg) = self.raw.all_bind_group(key) else {
                continue;
            };
            if local_workspace {
                let Some(layout) = self.workspace.frame_layout(key) else {
                    continue;
                };
                let Some((vis_buf, vis_offset, vis_size)) = self.workspace.visible_binding(layout)
                else {
                    continue;
                };
                let Some((args_buf, args_offset, _)) = self.workspace.args_binding(layout) else {
                    continue;
                };
                pass.set_bind_group(1, bg, &[]);
                pass.set_vertex_buffer(0, vis_buf.slice(vis_offset..vis_offset + vis_size));
                pass.multi_draw_indexed_indirect(args_buf, args_offset, chunk_count);
                commands += 1;
                entries += chunk_count;
                if selected_nonempty {
                    pass.multi_draw_indexed_indirect(
                        args_buf,
                        args_offset + u64::from(chunk_count) * 20,
                        chunk_count,
                    );
                    commands += 1;
                    entries += chunk_count;
                }
            } else {
                let Some(vis_buf) = self.raw.visible_buffer(key) else {
                    continue;
                };
                let Some(args_buf) = self.raw.draw_args_buffer(key) else {
                    continue;
                };
                pass.set_bind_group(1, bg, &[]);
                pass.set_vertex_buffer(0, vis_buf.slice(..));
                pass.multi_draw_indexed_indirect(args_buf, 0, chunk_count);
                commands += 1;
                entries += chunk_count;
                if selected_nonempty {
                    pass.multi_draw_indexed_indirect(
                        args_buf,
                        u64::from(chunk_count) * 20,
                        chunk_count,
                    );
                    commands += 1;
                    entries += chunk_count;
                }
            }
        }
        (commands, entries)
    }

    // ── LOD 摘要层 ────────────────────────────────────────────────────────
    // 摘要层与原始层共享 cull pipeline / layout / track mask / dispatch args，
    // 各自持有 per-key 数据 buffer、visible 索引、draw args 与 bind group。
    // 数据量小（全曲视图约几十万段），无 tick 桶索引：dispatch 全量 chunk。

    /// 是否至少有一个摘要档位已上传（renderer 选择摘要路径的前提）。
    pub(crate) fn summary_ready(&self) -> bool {
        self.summary_levels.iter().any(|level| level.is_ready())
    }

    /// 指定摘要档位是否已上传（选择档位时逐档回退用）。
    pub(crate) fn summary_level_ready(&self, level: usize) -> bool {
        self.summary_levels.get(level).is_some_and(|l| l.is_ready())
    }

    /// 全量上传所有摘要档位。`summaries[i]` 对应 `SUMMARY_BLOCK_TICKS[i]`。
    pub(crate) fn upload_summary_all(
        &mut self,
        device: &Device,
        queue: &Queue,
        uniform_buffer: &Buffer,
        summaries: &[(Vec<NoteInstance>, [u32; KEY_COUNT + 1])],
    ) -> Result<(), GpuBudgetError> {
        self.ensure_pipeline(device);
        let shared = self.shared.bindings(uniform_buffer);
        for (level_idx, (notes, offsets)) in summaries.iter().enumerate() {
            let Some(level) = self.summary_levels.get_mut(level_idx) else {
                break;
            };
            for key in 0u8..=MAX_KEY {
                let start = offsets[key as usize] as usize;
                let end = offsets[key as usize + 1] as usize;
                if let Err(e) = level.upload_key(device, queue, &shared, key, &notes[start..end]) {
                    // 部分上传失败：清空该档，避免新旧数据混用（选择时回退）。
                    level.clear();
                    return Err(e);
                }
            }
        }
        self.notes_dirty = true;
        Ok(())
    }

    /// 增量上传单 key 单档摘要（编辑后重建）。返回 false 表示该档未上传过
    /// （调用方应回退全量摘要上传）。
    pub(crate) fn upload_summary_key(
        &mut self,
        device: &Device,
        queue: &Queue,
        uniform_buffer: &Buffer,
        level: usize,
        key: u8,
        notes: &[NoteInstance],
    ) -> bool {
        self.upload_summary_key_impl(device, queue, uniform_buffer, level, key, notes, true)
    }

    /// 流式首传单 key 单档摘要：不要求该档已有其他 key（首 key 也能建立资源）。
    pub(crate) fn upload_summary_key_initial(
        &mut self,
        device: &Device,
        queue: &Queue,
        uniform_buffer: &Buffer,
        level: usize,
        key: u8,
        notes: &[NoteInstance],
    ) -> bool {
        self.upload_summary_key_impl(device, queue, uniform_buffer, level, key, notes, false)
    }

    #[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
    fn upload_summary_key_impl(
        &mut self,
        device: &Device,
        queue: &Queue,
        uniform_buffer: &Buffer,
        level: usize,
        key: u8,
        notes: &[NoteInstance],
        require_ready: bool,
    ) -> bool {
        self.ensure_pipeline(device);
        let shared = self.shared.bindings(uniform_buffer);
        let Some(level_ref) = self.summary_levels.get_mut(level) else {
            return false;
        };
        if require_ready && !level_ref.is_ready() {
            // 该档未启用（全量构建时超段数上限被跳过）：无操作视为成功，
            // 渲染会回退到更细档或原始层。
            return true;
        }
        match level_ref.upload_key(device, queue, &shared, key, notes) {
            Ok(()) => {
                self.notes_dirty = true;
                true
            }
            Err(e) => {
                tracing::error!("[cull] 摘要 key {key} 上传失败：{e}");
                false
            }
        }
    }

    /// Dispatch 摘要层 cull（全量 chunk，无桶索引）。skip 逻辑与原始层一致，
    /// 但切层（`last_cull_level` 不同）时必须重跑。
    pub(crate) fn dispatch_summary(
        &mut self,
        encoder: &mut CommandEncoder,
        queue: &Queue,
        key_lo: u8,
        key_hi: u8,
        level: usize,
        uniforms: &Uniforms,
    ) -> bool {
        if !self.notes_dirty
            && self.last_cull_level == Some(level)
            && self
                .last_cull_uniforms
                .as_ref()
                .is_some_and(|last| culling_relevant_eq(last, uniforms))
        {
            return false;
        }
        if !self.summary_levels.get(level).is_some_and(|l| l.is_ready()) {
            return false;
        }
        let local_workspace = self.shared.local_workspace();
        let use_indirect = self.shared.use_indirect();
        let (tick_start, tick_end) = visible_tick_range(uniforms);
        let chunk_counts = {
            let dispatch_args = self.shared.dispatch_args();
            let summary = self
                .summary_levels
                .get_mut(level)
                .expect("summary level checked above");
            summary
                .write_dispatch_info(queue, dispatch_args, tick_start, tick_end, uniforms)
                .2
        };
        let active_chunks: u32 = (key_lo..=key_hi)
            .filter(|&key| !uniforms.pr_key_hidden(key))
            .map(|key| chunk_counts[key as usize])
            .sum();
        self.last_dispatched_chunks = active_chunks;

        if self.pipeline.is_none() {
            return false;
        }
        if local_workspace {
            if active_chunks == 0 {
                self.workspace.clear_frame();
                self.last_cull_uniforms = Some(*uniforms);
                self.last_cull_level = Some(level);
                self.notes_dirty = false;
                return true;
            }
            match self.layout_workspace(key_lo, key_hi, &chunk_counts, true) {
                Ok(_) => {}
                Err(e) => {
                    tracing::error!("[cull] 摘要局部工作区分配失败：{e}");
                    return false;
                }
            }
        }

        if local_workspace {
            let Some(uniform_buffer) = self.shared.uniform_buffer().cloned() else {
                tracing::error!("[cull] 摘要局部工作区缺少 uniform buffer");
                return false;
            };
            let mut bgs: Vec<(u8, BindGroup)> = Vec::new();
            {
                let summary = &self.summary_levels[level];
                for key in key_lo..=key_hi {
                    if uniforms.pr_key_hidden(key) || chunk_counts[key as usize] == 0 {
                        continue;
                    }
                    let Some(layout) = self.workspace.frame_layout(key) else {
                        continue;
                    };
                    let Some(all_buf) = summary.per_key_buffers[key as usize].as_ref() else {
                        continue;
                    };
                    let bindings = self.shared.bindings(&uniform_buffer);
                    bgs.push((
                        key,
                        bindings.create_workspace_bind_group(key, all_buf, &self.workspace, layout),
                    ));
                }
            }
            // 摘要段起始 tick 随块严格递增，不可能存在同几何重音；恒定走标准
            // 管线，避免无意义的 prepass/压紧扫描。args 布局按 40B/chunk 分配。
            let Some(main_pipeline) = self.pipeline.as_ref() else {
                return false;
            };
            let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
                label: Some("summary_cull"),
                timestamp_writes: None,
            });
            pass.set_pipeline(main_pipeline);
            for (key, bg) in &bgs {
                pass.set_bind_group(0, bg, &[]);
                let chunks = chunk_counts[*key as usize];
                if use_indirect {
                    pass.dispatch_workgroups_indirect(
                        self.shared.dispatch_args(),
                        u64::from(*key) * 256,
                    );
                } else {
                    pass.dispatch_workgroups(chunks.min(65535), chunks.div_ceil(65535), 1);
                }
            }
            drop(pass);
        } else {
            let mut cull_pass = encoder.begin_compute_pass(&ComputePassDescriptor {
                label: Some("summary_cull"),
                timestamp_writes: None,
            });
            let Some(pipeline) = &self.pipeline else {
                return false;
            };
            cull_pass.set_pipeline(pipeline);
            let summary = &self.summary_levels[level];
            for key in key_lo..=key_hi {
                if uniforms.pr_key_hidden(key) {
                    continue;
                }
                let chunks = chunk_counts[key as usize];
                if chunks == 0 {
                    continue;
                }
                let Some(bg) = summary.per_key_bind_groups[key as usize].as_ref() else {
                    continue;
                };
                cull_pass.set_bind_group(0, bg, &[]);
                if use_indirect {
                    cull_pass.dispatch_workgroups_indirect(
                        self.shared.dispatch_args(),
                        key as u64 * 256,
                    );
                } else {
                    cull_pass.dispatch_workgroups(chunks.min(65535), chunks.div_ceil(65535), 1);
                }
            }
            drop(cull_pass);
        }

        self.last_cull_uniforms = Some(*uniforms);
        self.last_cull_level = Some(level);
        self.notes_dirty = false;
        true
    }

    /// 绘制摘要层：per-key 一次 multi_draw（与原始层 indirect 路径相同）。
    #[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
    pub(crate) fn draw_summary_indirect(
        &self,
        pass: &mut RenderPass<'_>,
        note_pipeline: &RenderPipeline,
        bind_group: &BindGroup,
        index_buffer: &Buffer,
        key_lo: u8,
        key_hi: u8,
        level: usize,
        uniforms: &Uniforms,
    ) -> (u32, u32) {
        let Some(summary) = self.summary_levels.get(level) else {
            return (0, 0);
        };
        let local_workspace = self.shared.local_workspace();
        let selected_nonempty = !self.shared.selected_tracks().is_empty();
        let mut commands = 0u32;
        let mut entries = 0u32;
        pass.set_pipeline(note_pipeline);
        pass.set_bind_group(0, bind_group, &[]);
        pass.set_index_buffer(index_buffer.slice(..), IndexFormat::Uint32);
        for key in key_lo..=key_hi {
            if uniforms.pr_key_hidden(key) {
                continue;
            }
            let chunk_count = summary.frame_chunks[key as usize];
            if chunk_count == 0 {
                continue;
            }
            let Some(bg) = &summary.per_key_all_bind_groups[key as usize] else {
                continue;
            };
            pass.set_bind_group(1, bg, &[]);
            if local_workspace {
                let Some(layout) = self.workspace.frame_layout(key) else {
                    continue;
                };
                let Some((vis_buf, vis_offset, vis_size)) = self.workspace.visible_binding(layout)
                else {
                    continue;
                };
                let Some((args_buf, args_offset, _)) = self.workspace.args_binding(layout) else {
                    continue;
                };
                pass.set_vertex_buffer(0, vis_buf.slice(vis_offset..vis_offset + vis_size));
                pass.multi_draw_indexed_indirect(args_buf, args_offset, chunk_count);
                commands += 1;
                entries += chunk_count;
                if selected_nonempty {
                    pass.multi_draw_indexed_indirect(
                        args_buf,
                        args_offset + u64::from(chunk_count) * 20,
                        chunk_count,
                    );
                    commands += 1;
                    entries += chunk_count;
                }
            } else {
                let Some(vis_buf) = &summary.per_key_visible_buffers[key as usize] else {
                    continue;
                };
                let Some(args_buf) = &summary.per_key_draw_args_buffers[key as usize] else {
                    continue;
                };
                pass.set_vertex_buffer(0, vis_buf.slice(..));
                pass.multi_draw_indexed_indirect(args_buf, 0, chunk_count);
                commands += 1;
                entries += chunk_count;
                if selected_nonempty {
                    pass.multi_draw_indexed_indirect(
                        args_buf,
                        u64::from(chunk_count) * 20,
                        chunk_count,
                    );
                    commands += 1;
                    entries += chunk_count;
                }
            }
        }
        (commands, entries)
    }
}
