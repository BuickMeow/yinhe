//! 渐进分批 cull：按 key/chunk 段派发到局部工作区，并按批间接绘制。
//!
//! 每批只占用 WorkspacePool 的一个槽位，工作区布局由本批 segments 决定；
//! 上层按帧预算调用 `visible_work`/`next_batch` 产生段并逐批叠加到保留目标。
//! 渐进派发不写 `last_cull_uniforms`/`last_cull_level`（清空缓存），保证之后
//! 普通 `dispatch_cull`/`dispatch_summary` 不会误跳过。

use wgpu::*;
use yinhe_types::KEY_COUNT;

use crate::vertex::Uniforms;

use super::super::progressive::{
    KeyChunkRange, ProgressiveLayer, ProgressivePhase, ProgressiveWork,
};
use super::{CullState, visible_tick_range};

impl CullState {
    /// 某层在 `[key_lo, key_hi]` 内的可见工作：每个可见 key 输出一个连续
    /// chunk range，按 key 升序，过滤空 range 与隐藏 key。
    pub(crate) fn visible_work(
        &self,
        layer: ProgressiveLayer,
        key_lo: u8,
        key_hi: u8,
        uniforms: &Uniforms,
    ) -> ProgressiveWork {
        let mut work = ProgressiveWork::default();
        if key_lo > key_hi {
            return work;
        }
        let (tick_start, tick_end) = visible_tick_range(uniforms);
        for key in key_lo..=key_hi {
            if uniforms.pr_key_hidden(key) {
                continue;
            }
            let range = match layer {
                ProgressiveLayer::Raw => self.raw.visible_chunk_range(key, tick_start, tick_end),
                ProgressiveLayer::Summary(level) => self
                    .summary_levels
                    .get(level)
                    .and_then(|l| l.visible_chunk_range(key, tick_start, tick_end)),
            };
            let Some((c_lo, c_hi)) = range else {
                continue;
            };
            let chunks = c_hi.saturating_sub(c_lo);
            if chunks == 0 {
                continue;
            }
            work.ranges.push(KeyChunkRange { key, c_lo, chunks });
            work.total_chunks += u64::from(chunks);
        }
        work
    }

    /// 派发一批渐进 cull：写本批 dispatch info、布局局部工作区并执行
    /// compute。只支持 indirect 路径；失败返回 false（调用方回退），不留下
    /// 已提交半成品。成功时清空普通 dispatch 的 skip 缓存并保留本批
    /// workspace 布局供 `draw_progressive_batch_indirect` 使用。
    pub(crate) fn dispatch_progressive_batch(
        &mut self,
        encoder: &mut CommandEncoder,
        queue: &Queue,
        layer: ProgressiveLayer,
        segments: &[KeyChunkRange],
        uniforms: &Uniforms,
        timestamps: Option<&QuerySet>,
    ) -> bool {
        self.dispatch_progressive_batch_inner(
            encoder, queue, layer, segments, uniforms, timestamps, None,
        )
    }

    /// 同 `dispatch_progressive_batch`，但把本批 dispatch args 写入共享 staging
    /// 缓冲的指定槽位，并在命令编码器内拷贝到 cull 的 dispatch args 缓冲。
    /// 用于同一提交内连续编码多个不同 uniforms 的局部批次：queue.write_buffer
    /// 的 host 写入会在 submit 前全部生效，不能直接覆盖共享参数缓冲。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn dispatch_progressive_batch_staged(
        &mut self,
        encoder: &mut CommandEncoder,
        queue: &Queue,
        layer: ProgressiveLayer,
        segments: &[KeyChunkRange],
        uniforms: &Uniforms,
        timestamps: Option<&QuerySet>,
        staging: &Buffer,
        staging_offset: u64,
    ) -> bool {
        self.dispatch_progressive_batch_inner(
            encoder,
            queue,
            layer,
            segments,
            uniforms,
            timestamps,
            Some((staging, staging_offset)),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn dispatch_progressive_batch_inner(
        &mut self,
        encoder: &mut CommandEncoder,
        queue: &Queue,
        layer: ProgressiveLayer,
        segments: &[KeyChunkRange],
        uniforms: &Uniforms,
        timestamps: Option<&QuerySet>,
        args_staging: Option<(&Buffer, u64)>,
    ) -> bool {
        if !self.shared.use_indirect() {
            return false;
        }
        if self.pipeline.is_none() {
            return false;
        }
        let summary_level = match layer {
            ProgressiveLayer::Raw => None,
            ProgressiveLayer::Summary(level) => {
                if !self.summary_levels.get(level).is_some_and(|l| l.is_ready()) {
                    return false;
                }
                Some(level)
            }
        };
        let Some(uniform_buffer) = self.shared.uniform_buffer().cloned() else {
            return false;
        };

        let mut seen = [false; KEY_COUNT];
        let mut total_chunks = 0u64;
        let mut active_segments = 0usize;
        for seg in segments {
            if seg.chunks == 0 {
                continue;
            }
            let Some(slot) = seen.get_mut(usize::from(seg.key)) else {
                return false;
            };
            if *slot {
                debug_assert!(false, "同一批 segments 中 key 必须唯一");
                return false;
            }
            *slot = true;
            total_chunks += u64::from(seg.chunks);
            active_segments += 1;
        }
        if active_segments == 0 {
            self.workspace.clear_frame();
            self.last_dispatched_chunks = 0;
            self.last_cull_uniforms = None;
            self.last_cull_level = None;
            return true;
        }
        tracing::debug!(
            "[cull-progressive] layer={layer:?} segments={active_segments} chunks={total_chunks} scroll_x={}",
            uniforms.scroll_x,
        );

        let mut entries: Vec<(u8, u32, u64)> = Vec::with_capacity(active_segments);
        let mut has_compact = false;
        for seg in segments {
            if seg.chunks == 0 {
                continue;
            }
            let compact =
                summary_level.is_none() && self.compact_active() && self.raw.compact_key(seg.key);
            let args_per_chunk = if compact { 60 } else { 40 };
            has_compact |= compact;
            entries.push((seg.key, seg.chunks, args_per_chunk));
        }
        if has_compact && (self.prepass_pipeline.is_none() || self.compact_pipeline.is_none()) {
            return false;
        }
        for seg in segments {
            if seg.chunks == 0 {
                continue;
            }
            let has_buffer = match summary_level {
                None => self.raw.buffer(seg.key).is_some(),
                Some(level) => self
                    .summary_levels
                    .get(level)
                    .is_some_and(|l| l.buffer(seg.key).is_some()),
            };
            if !has_buffer {
                return false;
            }
        }
        if let Err(e) = self.workspace.begin_frame(self.shared.budget(), &entries) {
            tracing::error!("[cull] 渐进局部工作区分配失败：{e}");
            return false;
        }
        // 本批布局只覆盖 segments 中的 key，且不更新 skipped-uniform 缓存：
        // 清空后任何普通 dispatch 都会重新执行并重建自己的布局。
        self.last_cull_uniforms = None;
        self.last_cull_level = None;
        self.last_dispatched_chunks = total_chunks.min(u64::from(u32::MAX)) as u32;

        let mut info = vec![0u32; KEY_COUNT * 64];
        for seg in segments {
            if seg.chunks == 0 {
                continue;
            }
            let count = match summary_level {
                None => self.raw.count(seg.key),
                Some(level) => self
                    .summary_levels
                    .get(level)
                    .map(|l| l.count(seg.key))
                    .unwrap_or(0),
            };
            let slot = usize::from(seg.key) * 64;
            info[slot] = seg.chunks.min(65535);
            info[slot + 1] = seg.chunks.div_ceil(65535);
            info[slot + 2] = 1;
            info[slot + 3] = count;
            info[slot + 4] = seg.c_lo;
            info[slot + 5] = seg.chunks;
        }
        let info_bytes = bytemuck::cast_slice(&info);
        if let Some((staging, staging_offset)) = args_staging {
            queue.write_buffer(staging, staging_offset, info_bytes);
            encoder.copy_buffer_to_buffer(
                staging,
                staging_offset,
                self.shared.dispatch_args(),
                0,
                info_bytes.len() as u64,
            );
        } else {
            queue.write_buffer(self.shared.dispatch_args(), 0, info_bytes);
        }

        let bindings = self.shared.bindings(&uniform_buffer);
        let mut bgs: Vec<(u8, BindGroup, bool)> = Vec::with_capacity(active_segments);
        for seg in segments {
            if seg.chunks == 0 {
                continue;
            }
            let Some(layout) = self.workspace.frame_layout(seg.key) else {
                return false;
            };
            let all_buf = match summary_level {
                None => self.raw.buffer(seg.key),
                Some(level) => self
                    .summary_levels
                    .get(level)
                    .and_then(|l| l.buffer(seg.key)),
            };
            let Some(all_buf) = all_buf else {
                return false;
            };
            let bg =
                bindings.create_workspace_bind_group(seg.key, all_buf, &self.workspace, layout);
            bgs.push((seg.key, bg, layout.args_per_chunk == 60));
        }

        let dispatch_args = self.shared.dispatch_args();
        let has_prepass = bgs.iter().any(|(_, _, compact)| *compact);
        if has_prepass {
            let Some(prepass) = self.prepass_pipeline.as_ref() else {
                return false;
            };
            let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
                label: Some("progressive_cull_prepass"),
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
                pass.dispatch_workgroups_indirect(dispatch_args, u64::from(*key) * 256);
            }
        }
        let Some(base_pipeline) = self.pipeline.as_ref() else {
            return false;
        };
        let compact_pipeline = self.compact_pipeline.as_ref();
        let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
            label: Some("progressive_cull"),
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
                let Some(pipeline) = compact_pipeline else {
                    return false;
                };
                pipeline
            } else {
                base_pipeline
            };
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, bg, &[]);
            pass.dispatch_workgroups_indirect(dispatch_args, u64::from(*key) * 256);
        }
        drop(pass);
        true
    }

    /// 用本批工作区 indirect 绘制 segments 中的音符；返回 (commands, entries)。
    #[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
    pub(crate) fn draw_progressive_batch_indirect(
        &self,
        pass: &mut RenderPass<'_>,
        note_pipeline: &RenderPipeline,
        bind_group: &BindGroup,
        index_buffer: &Buffer,
        layer: ProgressiveLayer,
        segments: &[KeyChunkRange],
        phase: ProgressivePhase,
    ) -> (u32, u32) {
        let selected_nonempty = !self.shared.selected_tracks().is_empty();
        let draw_unselected = matches!(
            phase,
            ProgressivePhase::Both | ProgressivePhase::UnselectedOnly
        );
        let draw_selected = selected_nonempty
            && matches!(
                phase,
                ProgressivePhase::Both | ProgressivePhase::SelectedOnly
            );
        let mut commands = 0u32;
        let mut entries = 0u32;
        pass.set_pipeline(note_pipeline);
        pass.set_bind_group(0, bind_group, &[]);
        pass.set_index_buffer(index_buffer.slice(..), IndexFormat::Uint32);
        for seg in segments {
            let chunks = seg.chunks;
            if chunks == 0 {
                continue;
            }
            let Some(layout) = self.workspace.frame_layout(seg.key) else {
                continue;
            };
            let all_bg = match layer {
                ProgressiveLayer::Raw => self.raw.all_bind_group(seg.key),
                ProgressiveLayer::Summary(level) => self
                    .summary_levels
                    .get(level)
                    .and_then(|l| l.all_bind_group(seg.key)),
            };
            let Some(all_bg) = all_bg else {
                continue;
            };
            let Some((vis_buf, vis_offset, vis_size)) = self.workspace.visible_binding(layout)
            else {
                continue;
            };
            let Some((args_buf, args_offset, _)) = self.workspace.args_binding(layout) else {
                continue;
            };
            pass.set_bind_group(1, all_bg, &[]);
            pass.set_vertex_buffer(0, vis_buf.slice(vis_offset..vis_offset + vis_size));
            if draw_unselected {
                pass.multi_draw_indexed_indirect(args_buf, args_offset, chunks);
                commands += 1;
                entries += chunks;
            }
            if draw_selected {
                pass.multi_draw_indexed_indirect(
                    args_buf,
                    args_offset + u64::from(chunks) * 20,
                    chunks,
                );
                commands += 1;
                entries += chunks;
            }
        }
        (commands, entries)
    }

    /// 当前是否存在需要置顶的选中轨道（决定渐进补全是否需要两阶段）。
    pub(crate) fn has_selected_tracks(&self) -> bool {
        !self.shared.selected_tracks().is_empty()
    }

    /// 清掉 dispatch skip 缓存，强制下一次 dispatch 真正执行。
    pub(crate) fn invalidate_dispatch_cache(&mut self) {
        self.last_cull_uniforms = None;
        self.last_cull_level = None;
    }
}
