//! 裁剪派发与 Adreno args 读回：只按就绪资源编码 compute/拷贝命令并更新本帧状态。

use wgpu::*;
use yinhe_types::{KEY_COUNT, MAX_KEY};

use crate::resource::TrackedBuffer;
use crate::vertex::Uniforms;

use super::{CullState, culling_relevant_eq, visible_tick_range};

impl CullState {
    /// Dispatch 原始层 cull：仅派发与视口 tick 范围相交的候选 chunk。
    ///
    /// 每 key 的可见索引与 draw args 写入局部候选工作区；工作区在途槽位
    /// 由 WorkspacePool 管理。uniform 与数据均未变化时跳过整轮 dispatch。
    #[cfg(test)]
    pub(crate) fn dispatch_cull(
        &mut self,
        encoder: &mut CommandEncoder,
        queue: &Queue,
        key_lo: u8,
        key_hi: u8,
        uniforms: &Uniforms,
    ) -> bool {
        self.dispatch_cull_timed(encoder, queue, key_lo, key_hi, uniforms, None)
    }

    /// 派发原始层 cull，可选在 compute pass 写入时间戳。
    pub(crate) fn dispatch_cull_timed(
        &mut self,
        encoder: &mut CommandEncoder,
        queue: &Queue,
        key_lo: u8,
        key_hi: u8,
        uniforms: &Uniforms,
        timestamps: Option<&QuerySet>,
    ) -> bool {
        if !self.notes_dirty
            && self.last_cull_level.is_none()
            && self
                .last_cull_uniforms
                .as_ref()
                .is_some_and(|last| culling_relevant_eq(last, uniforms))
        {
            return false;
        }

        let (tick_start, tick_end) = visible_tick_range(uniforms);
        let chunk_counts = self.raw.write_dispatch_info(
            queue,
            self.shared.dispatch_args(),
            tick_start,
            tick_end,
            uniforms,
        );
        let dispatch_dims = |chunks: u32| (chunks.min(65535), chunks.div_ceil(65535), 1);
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
        if total_chunks == 0 {
            self.workspace.clear_frame();
            self.last_cull_uniforms = Some(*uniforms);
            self.last_cull_level = None;
            self.notes_dirty = false;
            return true;
        }
        if let Err(e) = self.layout_workspace(key_lo, key_hi, &chunk_counts, false) {
            tracing::error!("[cull] 局部工作区分配失败：{e}");
            return false;
        }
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
                timestamp_writes: timestamps.map(|qs| ComputePassTimestampWrites {
                    query_set: qs,
                    beginning_of_pass_write_index: Some(crate::gpu_timer::TS_COMPUTE_BEGIN),
                    end_of_pass_write_index: None,
                }),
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
        let has_prepass = bgs.iter().any(|b| b.2);
        let mut cull_pass = encoder.begin_compute_pass(&ComputePassDescriptor {
            label: Some("note_cull"),
            timestamp_writes: timestamps.map(|qs| ComputePassTimestampWrites {
                query_set: qs,
                beginning_of_pass_write_index: if has_prepass {
                    None
                } else {
                    Some(crate::gpu_timer::TS_COMPUTE_BEGIN)
                },
                end_of_pass_write_index: Some(crate::gpu_timer::TS_COMPUTE_END),
            }),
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
        self.last_cull_uniforms = Some(*uniforms);
        self.last_cull_level = None;
        self.notes_dirty = false;
        true
    }

    /// 把本帧局部工作区写出的 args 同步读回 CPU（Adreno 间接绘制失效分支）。
    pub(crate) fn readback_args_to_cpu(&mut self, device: &Device, queue: &Queue) {
        let mut readbacks: Vec<Option<TrackedBuffer>> = Vec::with_capacity(KEY_COUNT);
        let mut enc = device.create_command_encoder(&CommandEncoderDescriptor::default());
        for key in 0u8..=MAX_KEY {
            let layout = self.workspace.frame_layout(key);
            let source = layout.and_then(|layout| {
                self.workspace
                    .args_source(layout)
                    .map(|(src, offset)| (src, offset, layout.chunks as usize))
            });
            let Some((src, src_offset, chunk_count)) = source else {
                self.raw.clear_draw_args_cpu(key);
                readbacks.push(None);
                continue;
            };
            let bytes = 20 * chunk_count as u64;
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

    /// Dispatch 摘要层 cull：同样使用局部工作区，按 summary 自己的桶索引裁剪。
    /// 派发摘要层 cull，可选在 compute pass 写入时间戳。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn dispatch_summary_timed(
        &mut self,
        encoder: &mut CommandEncoder,
        queue: &Queue,
        key_lo: u8,
        key_hi: u8,
        level: usize,
        uniforms: &Uniforms,
        timestamps: Option<&QuerySet>,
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
        if active_chunks == 0 {
            self.workspace.clear_frame();
            self.last_cull_uniforms = Some(*uniforms);
            self.last_cull_level = Some(level);
            self.notes_dirty = false;
            return true;
        }
        if let Err(e) = self.layout_workspace(key_lo, key_hi, &chunk_counts, true) {
            tracing::error!("[cull] 摘要局部工作区分配失败：{e}");
            return false;
        }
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
        // 摘要段起始 tick 随块严格递增，不可能存在同几何重音：恒定走标准管线。
        let Some(main_pipeline) = self.pipeline.as_ref() else {
            return false;
        };
        let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
            label: Some("summary_cull"),
            timestamp_writes: timestamps.map(|qs| ComputePassTimestampWrites {
                query_set: qs,
                beginning_of_pass_write_index: Some(crate::gpu_timer::TS_COMPUTE_BEGIN),
                end_of_pass_write_index: Some(crate::gpu_timer::TS_COMPUTE_END),
            }),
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
        self.last_cull_uniforms = Some(*uniforms);
        self.last_cull_level = Some(level);
        self.notes_dirty = false;
        true
    }
}
