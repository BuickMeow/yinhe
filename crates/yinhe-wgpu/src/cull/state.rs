//! GPU compute cull 状态机：per-key 音符 buffer + 间接 dispatch。
//! 拆分自原 cull.rs：本文件为 CullState 实现，tick 桶索引见 `bucket.rs`。

use wgpu::*;

use yinhe_types::{KEY_COUNT, MAX_KEY};

use crate::resource::GpuBudgetError;

mod dispatch;
mod draw;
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
}
