//! PR 环形增量条带调度：把平移拆成“复用旧像素 + 只补新增条带”。
//!
//! 仅当画面内容/样式指纹、显示层档位一致且布局/缩放不变（纯平移）时启用；
//! 缩放、数据编辑、DPR/视口尺寸变化仍回退既有渐进/概述路径，避免把环纹理
//! 误当普通前缓冲。
//!
//! 新增条带超过本帧共享预算时，沿较长轴继续拆分条带并跨帧补完，绝不因
//! 小条带超预算退回整视口渐进任务。

use std::collections::VecDeque;

use yinhe_wgpu::{ProgressiveCursor, ProgressiveLayer};

use crate::ring_canvas;
use crate::ring_canvas::{RingGroup, RingPanPlan, RingState};

use super::*;

/// 超预算条带拆分后的跨帧补完计划；全部子块画完后才 commit 覆盖与前景状态。
pub(super) struct RingPending {
    plan: RingPanPlan,
    groups: Vec<RingGroup>,
    target_uniforms: Uniforms,
    scene: SceneKey,
    content_sig: u64,
    data_sig: u64,
    quality: RenderedQuality,
    uv_max: (f32, f32),
}

fn plan_chunks(
    plan: &RingPanPlan,
    renderer: &yinhe_wgpu::InstanceRenderer,
    layer: ProgressiveLayer,
) -> u64 {
    plan.groups.iter().fold(0u64, |total, group| {
        total.saturating_add(
            renderer
                .progressive_visible_work_for(layer, &group.dispatch_uniforms)
                .total_chunks,
        )
    })
}

fn render_one_group(
    renderer: &mut yinhe_wgpu::InstanceRenderer,
    target: &wgpu::TextureView,
    ring_size: (u32, u32),
    layer: ProgressiveLayer,
    restore_uniforms: &Uniforms,
    group: &RingGroup,
) -> Result<u64, ()> {
    let work = renderer.progressive_visible_work_for(layer, &group.dispatch_uniforms);
    let chunks = work.total_chunks;
    let mut cursor = ProgressiveCursor::default();
    let segments = work.next_batch(&mut cursor, u64::MAX);
    let pieces: Vec<yinhe_wgpu::StripPiece> = group
        .pieces
        .iter()
        .map(|p| (p.physical, p.virtual_uniforms))
        .collect();
    let ok = renderer.render_progressive_strip_group(
        target,
        ring_size,
        layer,
        &group.dispatch_uniforms,
        restore_uniforms,
        &segments,
        &pieces,
        yinhe_wgpu::ProgressivePhase::Both,
    );
    if ok { Ok(chunks) } else { Err(()) }
}

/// 在预算内渲染 pending 子块；超预算子块递归拆分，画完预算即停。
/// 返回本帧实际提交的 (chunks, groups)，余下子块留在 `groups`。
#[allow(clippy::too_many_arguments)]
fn render_pending_budget(
    renderer: &mut yinhe_wgpu::InstanceRenderer,
    ring_state: &RingState,
    plan: &RingPanPlan,
    groups: &mut Vec<RingGroup>,
    target: &wgpu::TextureView,
    ring_size: (u32, u32),
    layer: ProgressiveLayer,
    restore_uniforms: &Uniforms,
    viewport: (u32, u32),
    budget: u64,
) -> Result<(u64, usize), ()> {
    let mut queue: VecDeque<RingGroup> = std::mem::take(groups).into();
    let mut remaining_budget = budget.max(1);
    let mut rendered_chunks = 0u64;
    let mut rendered_groups = 0usize;
    while let Some(group) = queue.pop_front() {
        let chunks = renderer
            .progressive_visible_work_for(layer, &group.dispatch_uniforms)
            .total_chunks;
        if chunks <= remaining_budget {
            let drawn =
                render_one_group(renderer, target, ring_size, layer, restore_uniforms, &group)?;
            rendered_chunks = rendered_chunks.saturating_add(drawn);
            rendered_groups += 1;
            remaining_budget = remaining_budget.saturating_sub(chunks);
            if remaining_budget == 0 {
                break;
            }
            continue;
        }
        let preferred_x = {
            let (w, h) = (group.canonical.width(), group.canonical.height());
            if w > h { w > 1 } else { h <= 1 }
        };
        let mut split = None;
        for split_x in [preferred_x, !preferred_x] {
            if let Some((a, b)) =
                ring_state.split_group_for_budget_axis(plan, &group, viewport, split_x)
            {
                let ca = renderer
                    .progressive_visible_work_for(layer, &a.dispatch_uniforms)
                    .total_chunks;
                let cb = renderer
                    .progressive_visible_work_for(layer, &b.dispatch_uniforms)
                    .total_chunks;
                // 只有两个子块都确实低于父块候选量才继续拆；切到 key 行/像素级后
                // 双方仍覆盖同一批 chunk 时继续拆只会复制工作。
                if ca < chunks && cb < chunks {
                    split = Some((a, b));
                    break;
                }
            }
        }
        if let Some((a, b)) = split {
            queue.push_back(b);
            queue.push_front(a);
            continue;
        }
        // 不可再拆（1×1 规范像素）：至少完成一次原子绘制，避免预算过小时饿死；
        // 其余工作留给下一帧。
        if rendered_groups == 0 {
            let drawn =
                render_one_group(renderer, target, ring_size, layer, restore_uniforms, &group)?;
            rendered_chunks = rendered_chunks.saturating_add(drawn);
            rendered_groups += 1;
        } else {
            queue.push_front(group);
        }
        break;
    }
    *groups = queue.into_iter().collect();
    Ok((rendered_chunks, rendered_groups))
}

impl ProgressiveState {
    fn continue_ring_pending(
        &mut self,
        req: &mut FrameRequest<'_>,
        desired: RenderedQuality,
        layer: ProgressiveLayer,
        viewport: (u32, u32),
        ring_size: (u32, u32),
        mut pending: RingPending,
    ) -> Option<FrameOutput> {
        let budget = self.budget_chunks().max(1);
        let target = req.render_ctx.ring_view()?.clone();
        let rendered = render_pending_budget(
            req.renderer,
            &self.ring,
            &pending.plan,
            &mut pending.groups,
            &target,
            ring_size,
            layer,
            req.uniforms,
            viewport,
            budget,
        );
        let (chunks, groups) = match rendered {
            Ok(v) => v,
            Err(()) => {
                self.diag_ring_miss_fail = self.diag_ring_miss_fail.saturating_add(1);
                self.ring.reset();
                self.ring_pending = None;
                if self.front.as_ref().is_some_and(|f| f.in_ring) {
                    self.front = None;
                }
                return None;
            }
        };
        if groups > 0 {
            let gpu_timed = req.renderer.last_submit_gpu_timed();
            self.watch_submit(req.render_ctx, chunks, chunks > 0, gpu_timed);
            self.diag_ring_groups = self.diag_ring_groups.saturating_add(groups);
            self.diag_ring_chunks = self.diag_ring_chunks.saturating_add(chunks);
            self.note_texture_update();
        }
        if !pending.groups.is_empty() {
            self.ring_pending = Some(pending);
            self.diag_ring_frames = self.diag_ring_frames.saturating_add(1);
            self.diag_ring_hits = self.diag_ring_hits.saturating_add(1);
            let display = self
                .ring
                .preview_display(req.uniforms, viewport, ring_size)?;
            return Some(self.output(PaintPlan::Ring(display), true));
        }
        let plan = pending.plan;
        self.ring.commit_pan(plan);
        self.diag_ring_frames = self.diag_ring_frames.saturating_add(1);
        self.diag_ring_hits = self.diag_ring_hits.saturating_add(1);
        let front = self.front.as_mut()?;
        front.in_ring = true;
        front.uniforms = *req.uniforms;
        front.scene = pending.scene;
        front.content_sig = pending.content_sig;
        front.data_sig = pending.data_sig;
        front.quality = desired;
        front.uv_max = pending.uv_max;
        let display = self.ring.display(req.uniforms, viewport, ring_size)?;
        Some(self.output(PaintPlan::Ring(display), !self.ring.is_exact()))
    }

    /// 尝试以环形增量路径完成本帧；返回 Some 时调用方必须直接输出该结果。
    pub(super) fn try_incremental_pan(
        &mut self,
        req: &mut FrameRequest<'_>,
        desired: RenderedQuality,
    ) -> Option<FrameOutput> {
        if !req.renderer.supports_progressive_batches() {
            return None;
        }
        let front = *self.front.as_ref()?;
        if front.data_sig != req.data_sig
            || front.content_sig != req.content_sig
            || front.quality != desired
        {
            self.diag_ring_miss_content = self.diag_ring_miss_content.saturating_add(1);
            self.ring_pending = None;
            return None;
        }
        let layer = match desired {
            RenderedQuality::Raw => ProgressiveLayer::Raw,
            RenderedQuality::Summary(level) => ProgressiveLayer::Summary(level),
            RenderedQuality::Partial => return None,
        };
        let viewport = req.render_ctx.actual_size();
        if viewport.0 == 0 || viewport.1 == 0 {
            return None;
        }
        let ring_dims = ring_canvas::ring_dimensions(req.uniforms, viewport)?;

        if !front.in_ring {
            self.ring_pending = None;
            if !ring_canvas::can_ring_pan(&front.uniforms, req.uniforms) {
                self.diag_ring_miss_layout = self.diag_ring_miss_layout.saturating_add(1);
                return None;
            }
            let size = if req.render_ctx.ring_size() == Some(ring_dims) {
                ring_dims
            } else {
                req.render_ctx.ensure_ring_target(ring_dims.0, ring_dims.1)
            };
            if size != ring_dims {
                self.diag_ring_miss_fail = self.diag_ring_miss_fail.saturating_add(1);
                return None;
            }
            if !req.render_ctx.copy_front_to_ring() {
                self.diag_ring_miss_fail = self.diag_ring_miss_fail.saturating_add(1);
                return None;
            }
            let mut fresh = RingState::default();
            if !fresh.seed(&front.uniforms, viewport, size) {
                self.diag_ring_miss_fail = self.diag_ring_miss_fail.saturating_add(1);
                return None;
            }
            self.ring = fresh;
            self.diag_ring_seeds = self.diag_ring_seeds.saturating_add(1);
        }

        let ring_size = req.render_ctx.ring_size()?;
        if ring_size != ring_dims {
            self.diag_ring_miss_layout = self.diag_ring_miss_layout.saturating_add(1);
            self.ring.reset();
            self.ring_pending = None;
            return None;
        }

        let uv_max = (
            (req.requested_physical.0 as f32 / viewport.0 as f32).min(1.0),
            (req.requested_physical.1 as f32 / viewport.1 as f32).min(1.0),
        );

        // 继续未完成的超预算条带计划；视口/内容/布局变化则丢弃重新规划。
        if let Some(pending) = self.ring_pending.take() {
            let valid = pending.quality == desired
                && pending.content_sig == req.content_sig
                && pending.data_sig == req.data_sig
                && ring_canvas::same_ring_view(&pending.target_uniforms, req.uniforms)
                && ring_canvas::ring_dimensions(&pending.target_uniforms, viewport)
                    == Some(ring_size);
            if valid {
                if self.in_flight.is_some() {
                    self.ring_pending = Some(pending);
                    self.diag_ring_hits = self.diag_ring_hits.saturating_add(1);
                    let display = self
                        .ring
                        .preview_display(req.uniforms, viewport, ring_size)?;
                    return Some(self.output(PaintPlan::Ring(display), true));
                }
                return self
                    .continue_ring_pending(req, desired, layer, viewport, ring_size, pending);
            }
        }

        // 亚像素停稳需要精确校正时交回常规渐进路径（预算/在途跟踪统一）；
        // 整数物理像素平移保持精确，不触发整帧重绘。
        if self.ring.needs_exact_correction(req.uniforms) {
            self.diag_ring_miss_correct = self.diag_ring_miss_correct.saturating_add(1);
            return None;
        }

        let Some(base_plan) = self.ring.pan_plan(req.uniforms, viewport, 0) else {
            self.diag_ring_miss_layout = self.diag_ring_miss_layout.saturating_add(1);
            return None;
        };
        let base_plan_scene = SceneKey::new(req.uniforms);

        // 在途条带未完成时只读复用；需要写条带则等下一帧。
        if self.in_flight.is_some() && !base_plan.is_empty() {
            self.diag_ring_miss_busy = self.diag_ring_miss_busy.saturating_add(1);
            return None;
        }

        let budget = self.budget_chunks().max(1);
        let base_chunks = plan_chunks(&base_plan, req.renderer, layer);
        if base_chunks > budget && !base_plan.is_empty() {
            let pending = RingPending {
                groups: base_plan.groups.clone(),
                target_uniforms: *req.uniforms,
                scene: base_plan_scene,
                content_sig: req.content_sig,
                data_sig: req.data_sig,
                quality: desired,
                uv_max,
                plan: base_plan,
            };
            return self.continue_ring_pending(req, desired, layer, viewport, ring_size, pending);
        }

        let mut chosen_plan = base_plan;
        let mut chosen_chunks = base_chunks;

        // 运动方向预取：只作为可选增益；超出本帧预算时放弃预取而非回退整帧。
        let exposed = chosen_plan.exposed_time_px;
        if exposed > 0 && req.paint_budget.has_headroom() {
            let max_pf = self.ring.max_prefetch_px(req.uniforms, viewport);
            let want = exposed.min(max_pf);
            if want > 0
                && let Some(pf_plan) = self.ring.pan_plan(req.uniforms, viewport, want)
            {
                let pf_chunks = plan_chunks(&pf_plan, req.renderer, layer);
                if pf_chunks <= budget {
                    chosen_plan = pf_plan;
                    chosen_chunks = pf_chunks;
                }
            }
        }

        // 提交条带绘制（若无需绘制则零 GPU 提交）。
        let submitted = !chosen_plan.groups.is_empty();
        let chosen_groups = chosen_plan.groups.len();
        if submitted {
            self.note_texture_update();
            let target = req.render_ctx.ring_view()?.clone();
            for group in &chosen_plan.groups {
                if render_one_group(req.renderer, &target, ring_size, layer, req.uniforms, group)
                    .is_err()
                {
                    self.diag_ring_miss_fail = self.diag_ring_miss_fail.saturating_add(1);
                    self.ring.reset();
                    self.ring_pending = None;
                    if front.in_ring {
                        self.front = None;
                    }
                    return None;
                }
            }
        }

        self.ring.commit_pan(chosen_plan);
        if submitted {
            // 与普通渐进批次走同一条在途/预算反馈：避免连续提交堆积，也让
            // 环形增量耗时进入单画布与全应用共享预算（单块计时，多块回退
            // 完成窗口反馈；同一提交只反馈一次）。
            let gpu_timed = req.renderer.last_submit_gpu_timed();
            self.watch_submit(req.render_ctx, chosen_chunks, chosen_chunks > 0, gpu_timed);
        }
        self.diag_ring_groups = chosen_groups;
        self.diag_ring_chunks = chosen_chunks;
        self.diag_ring_frames = self.diag_ring_frames.saturating_add(1);
        self.diag_ring_hits = self.diag_ring_hits.saturating_add(1);
        let front = self.front.as_mut()?;
        front.in_ring = true;
        front.uniforms = *req.uniforms;
        front.scene = base_plan_scene;
        front.content_sig = req.content_sig;
        front.data_sig = req.data_sig;
        front.quality = desired;
        front.uv_max = uv_max;
        let display = self.ring.display(req.uniforms, viewport, ring_size)?;
        Some(self.output(PaintPlan::Ring(display), !self.ring.is_exact()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use yinhe_wgpu::{InstanceRenderer, NoteInstance};

    #[test]
    fn budgeted_strip_splits_across_frames_instead_of_falling_back() {
        let instance = wgpu::Instance::default();
        let Ok(adapter) = pollster::block_on(instance.request_adapter(&Default::default())) else {
            return;
        };
        let desc = wgpu::DeviceDescriptor {
            required_features: adapter.features() & wgpu::Features::INDIRECT_FIRST_INSTANCE,
            ..Default::default()
        };
        let Some((device, queue)) = pollster::block_on(adapter.request_device(&desc)).ok() else {
            return;
        };
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let vp = (800u32, 600u32);
        let base = Uniforms {
            width: 400.0,
            height: 300.0,
            scroll_x: 50.0,
            scroll_y: 1140.0,
            pixels_per_tick: 1.0,
            key_height: 20.0,
            keyboard_width: 40.0,
            mode: 1,
            key_count: 128,
            key_offset: 0,
            row_count: 128,
            ..Default::default()
        };
        let mut renderer = InstanceRenderer::new(device.clone(), queue.clone(), format);
        renderer.begin_streaming_cull_upload();
        for (i, key) in [50u8, 52, 54, 56, 58, 60, 62, 64].into_iter().enumerate() {
            let notes: Vec<NoteInstance> = (0..600u32)
                .map(|n| NoteInstance {
                    start_tick: n,
                    end_tick: n + 1,
                    packed: NoteInstance::pack(key, (i % 2) as u16, 100),
                })
                .collect();
            assert!(renderer.stream_upload_key_raw(key, &notes, 0));
        }
        renderer.upload_track_colors(&[[0.8, 0.2, 0.2, 1.0]; 2]);
        renderer.upload_track_mask(&[true, true]);
        renderer.upload_track_selected(&std::collections::HashSet::new());

        let ring_size = ring_canvas::ring_dimensions(&base, vp).unwrap();
        let ring_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("pending_budget_ring"),
            size: wgpu::Extent3d {
                width: ring_size.0,
                height: ring_size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let target = ring_tex.create_view(&Default::default());
        let mut state = RingState::default();
        assert!(state.seed(&base, vp, ring_size));
        let mut moved = base;
        moved.scroll_x += 30.0;
        let plan = state.pan_plan(&moved, vp, 0).unwrap();
        assert!(!plan.groups.is_empty());
        let total_chunks = plan_chunks(&plan, &renderer, ProgressiveLayer::Raw);
        assert!(total_chunks > 1, "测试条带应超过预算 1: {total_chunks}");
        let mut groups = plan.groups.clone();
        let mut frames = 0;
        while !groups.is_empty() {
            let (chunks, rendered) = render_pending_budget(
                &mut renderer,
                &state,
                &plan,
                &mut groups,
                &target,
                ring_size,
                ProgressiveLayer::Raw,
                &moved,
                vp,
                1,
            )
            .expect("budgeted strip render");
            assert!(rendered > 0, "预算 >= 1 每帧至少完成一个可拆分/原子子块");
            assert!(chunks <= 1 || rendered == 1);
            frames += 1;
            assert!(frames < 10_000, "拆分子块应最终收敛");
        }
        assert!(frames > 1, "超预算条带必须拆成多帧，而不是回退整视口");
        state.commit_pan(plan);
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let _ = queue;
    }
}
