//! PR 环形增量条带调度：把平移拆成“复用旧像素 + 只补新增条带”。
//!
//! 仅当画面内容/样式指纹、显示层档位一致且布局/缩放不变（纯平移）时启用；
//! 缩放、数据编辑、DPR/视口尺寸变化仍回退既有渐进/概述路径，避免把环纹理
//! 误当普通前缓冲。

use yinhe_wgpu::{ProgressiveCursor, ProgressiveLayer};

use crate::ring_canvas;
use crate::ring_canvas::{RingPanPlan, RingState};

use super::*;

struct GroupRenderData {
    dispatch_uniforms: Uniforms,
    segments: Vec<yinhe_wgpu::KeyChunkRange>,
}

fn build_group_data(
    plan: &RingPanPlan,
    renderer: &yinhe_wgpu::InstanceRenderer,
    layer: ProgressiveLayer,
) -> (Vec<GroupRenderData>, u64) {
    let mut out = Vec::with_capacity(plan.groups.len());
    let mut total = 0u64;
    for group in &plan.groups {
        let work = renderer.progressive_visible_work_for(layer, &group.dispatch_uniforms);
        total = total.saturating_add(work.total_chunks);
        let mut cursor = ProgressiveCursor::default();
        let segments = work.next_batch(&mut cursor, u64::MAX);
        out.push(GroupRenderData {
            dispatch_uniforms: group.dispatch_uniforms,
            segments,
        });
    }
    (out, total)
}

impl ProgressiveState {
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
            if !ring_canvas::can_ring_pan(&front.uniforms, req.uniforms) {
                return None;
            }
            let size = if req.render_ctx.ring_size() == Some(ring_dims) {
                ring_dims
            } else {
                req.render_ctx.ensure_ring_target(ring_dims.0, ring_dims.1)
            };
            if size != ring_dims {
                return None;
            }
            if !req.render_ctx.copy_front_to_ring() {
                return None;
            }
            let mut fresh = RingState::default();
            if !fresh.seed(&front.uniforms, viewport, size) {
                return None;
            }
            self.ring = fresh;
            self.diag_ring_seeds = self.diag_ring_seeds.saturating_add(1);
        }

        let ring_size = req.render_ctx.ring_size()?;
        if ring_size != ring_dims {
            self.ring.reset();
            return None;
        }

        let uv_max = (
            (req.requested_physical.0 as f32 / viewport.0 as f32).min(1.0),
            (req.requested_physical.1 as f32 / viewport.1 as f32).min(1.0),
        );

        // 交互停止后的精确收敛：增量复用画面在视口不再变化时，后台整帧重绘
        // 一次确认与当前视口完整渲染一致，然后才允许静止复用不再刷新。
        if self.ring.same_view(req.uniforms) && !self.ring.is_exact() {
            if self.in_flight.is_some() {
                let display = self.ring.display(req.uniforms, viewport, ring_size)?;
                return Some(self.output(PaintPlan::Ring(display), true));
            }
            if !req.renderer.cull_ready() {
                return None;
            }
            let target = req.render_ctx.ring_view()?.clone();
            let mut encoder =
                req.render_ctx
                    .device()
                    .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                        label: Some("pr_ring_exact"),
                    });
            req.renderer
                .draw(&mut encoder, &target, viewport.0, viewport.1);
            if !self.ring.seed(req.uniforms, viewport, ring_size) {
                self.ring.reset();
                return None;
            }
            self.diag_ring_seeds = self.diag_ring_seeds.saturating_add(1);
            let front = self.front.as_mut()?;
            front.in_ring = true;
            front.uniforms = *req.uniforms;
            front.scene = SceneKey::new(req.uniforms);
            front.content_sig = req.content_sig;
            front.data_sig = req.data_sig;
            front.quality = desired;
            front.uv_max = uv_max;
            let display = self.ring.display(req.uniforms, viewport, ring_size)?;
            return Some(self.output(PaintPlan::Ring(display), false));
        }

        let base_plan = self.ring.pan_plan(req.uniforms, viewport, 0)?;
        let base_plan_scene = SceneKey::new(req.uniforms);

        // 在途提交未完成时只读复用（零新增条带）可直接提交状态；需要写条带
        // 则等下一帧，避免把 GPU 队列继续堆满。
        if self.in_flight.is_some() && !base_plan.is_empty() {
            return None;
        }
        if base_plan.groups.len() > 2 {
            // 斜向大跨度平移最多会拆出 4 个方向条带；超过两个 dispatch 组时
            // 回退常规路径，避免占满局部工作区槽位阻塞主线程。
            return None;
        }

        let (base_data, base_chunks) = build_group_data(&base_plan, req.renderer, layer);
        let budget = self.budget_chunks();
        if base_chunks > budget && base_chunks > 0 {
            return None;
        }
        let mut chosen_plan = base_plan;
        let mut chosen_data = base_data;
        let mut chosen_chunks = base_chunks;

        // 运动方向预取：沿上一帧时间轴方向多补同样宽度的前进条带（受环余量
        // 与整帧共享预算余量约束），连续播放时下一帧几乎只需复用已预取内容。
        let exposed = chosen_plan.exposed_time_px;
        if exposed > 0 && req.paint_budget.has_headroom() {
            let max_pf = self.ring.max_prefetch_px(req.uniforms, viewport);
            let want = exposed.min(max_pf);
            if want > 0
                && let Some(pf_plan) = self.ring.pan_plan(req.uniforms, viewport, want)
                && pf_plan.groups.len() <= 2
            {
                let (pf_data, pf_chunks) = build_group_data(&pf_plan, req.renderer, layer);
                if pf_chunks <= budget {
                    chosen_plan = pf_plan;
                    chosen_data = pf_data;
                    chosen_chunks = pf_chunks;
                }
            }
        }

        // 提交条带绘制（若无需绘制则零 GPU 提交）。
        let submitted = !chosen_plan.groups.is_empty();
        if submitted {
            let target = req.render_ctx.ring_view()?.clone();
            for (group, data) in chosen_plan.groups.iter().zip(chosen_data.iter()) {
                let pieces: Vec<yinhe_wgpu::StripPiece> = group
                    .pieces
                    .iter()
                    .map(|p| (p.physical, p.virtual_uniforms))
                    .collect();
                let ok = req.renderer.render_progressive_strip_group(
                    &target,
                    ring_size,
                    layer,
                    &data.dispatch_uniforms,
                    req.uniforms,
                    &data.segments,
                    &pieces,
                    yinhe_wgpu::ProgressivePhase::Both,
                );
                if !ok {
                    self.ring.reset();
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
        self.diag_ring_groups = chosen_data.len();
        self.diag_ring_chunks = chosen_chunks;
        self.diag_ring_frames = self.diag_ring_frames.saturating_add(1);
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
