//! 裁剪派发与 Adreno args 读回：只按就绪资源编码 compute/拷贝命令并更新本帧状态。

use wgpu::*;
use yinhe_types::{KEY_COUNT, MAX_KEY};

use crate::resource::TrackedBuffer;
use crate::vertex::Uniforms;

use super::{CullState, culling_relevant_eq, visible_tick_range};

impl CullState {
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
                    let Some(all_buf) = summary.buffer(key) else {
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
                let Some(bg) = summary.cull_bind_group(key) else {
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
}
