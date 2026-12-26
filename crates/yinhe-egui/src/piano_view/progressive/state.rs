//! 渐进调度主流程与小工具：帧入口、单纹理合成计划、预算查询。

use super::*;

impl ProgressiveState {
    pub(crate) fn reset(&mut self) {
        let start = self.last_frame_start;
        *self = Self::default();
        self.last_frame_start = start;
    }

    /// 纹理被其它渲染路径（CPU/render_thread）改写后调用，丢弃旧快照。
    /// 保留预算估计，避免切换路径时重新学一遍。
    pub(crate) fn invalidate_texture(&mut self) {
        self.front = None;
        self.detail = None;
        self.horizontal = None;
        self.horizontal_zoom = None;
        self.in_flight = None;
        self.prev_scene = None;
        self.front_changed_at = None;
        self.horizontal_zoom = None;
        self.last_frame_had_pending = false;
    }

    /// 完整一帧：传入当前视图/内容，完成必要的渐进提交，返回覆盖层绘制计划。
    pub(crate) fn frame(&mut self, mut req: FrameRequest<'_>) -> FrameOutput {
        // 先轮询设备，让完成回调推进；只在 GPU Cull 间接绘制路径启用。
        self.gpu_timing_supported = req.renderer.supports_gpu_timestamps();
        let now = Instant::now();
        let frame_gap = self
            .last_frame_start
            .map(|last| now.saturating_duration_since(last));
        self.last_frame_start = Some(now);
        if let Some(gap) = frame_gap {
            self.diag_last_gap_ms = gap.as_secs_f64() * 1000.0;
        }
        let _ = req.render_ctx.device().poll(wgpu::PollType::Poll);
        self.poll_gpu_feedback(req.renderer, req.paint_budget);
        self.shared_chunk_cap = req.paint_budget.cap_chunks(
            crate::paint_budget::CanvasKind::Pr,
            self.budget.budget_chunks(),
            self.gpu_ms_per_chunk,
        );
        self.finish_in_flight(frame_gap);
        if self.last_frame_had_pending && self.in_flight.is_none() {
            let gap_ms = frame_gap.map(|g| g.as_secs_f64() * 1000.0).unwrap_or(0.0);
            self.perf_idle_with_pending_ms += gap_ms;
            self.diag_idle_with_pending_ms += gap_ms;
        }

        if !req.renderer.supports_progressive_batches() {
            self.invalidate_texture();
            return FrameOutput {
                paint: PaintPlan::LegacyDraw,
                repaint: false,
            };
        }

        let target_generation = req.render_ctx.target_generation();
        if self.target_generation != target_generation {
            self.target_generation = target_generation;
            self.front = None;
            self.detail = None;
            self.horizontal = None;
            self.horizontal_zoom = None;
            self.prev_scene = None;
            self.front_changed_at = None;
        }

        let (actual_w, actual_h) = req.render_ctx.actual_size();
        if actual_w == 0 || actual_h == 0 {
            return FrameOutput {
                paint: PaintPlan::Blank,
                repaint: false,
            };
        }
        let uv_max = (
            (req.requested_physical.0 as f32 / actual_w as f32).min(1.0),
            (req.requested_physical.1 as f32 / actual_h as f32).min(1.0),
        );

        let scene = SceneKey::new(req.uniforms);
        self.last_content_sig = req.content_sig;
        self.prev_scene = Some(scene);

        // 横向纯平移/缩放：低负载一次局部更新或整帧完成，超预算才跨帧增量。
        if let Some(out) = self.try_horizontal_frame(&mut req, (actual_w, actual_h), uv_max) {
            return out;
        }

        // 数据变化（编辑/显隐/切文档/LOD 开关）后旧音符几何立即失效，绝不允许
        // 把旧内容贴到新视口上；只有幽灵/选区等样式变化时保留旧画面作忙时兜底。
        if self
            .front
            .as_ref()
            .is_some_and(|f| f.content_sig != req.content_sig && f.data_sig != req.data_sig)
        {
            self.front = None;
        }
        // 数据/样式变化后旧进度失效；**视口移动不清空 detail**：任务绑定开始时的
        // 锚定视口继续推进，避免持续移动时进度永远归零。
        if self
            .detail
            .as_ref()
            .is_some_and(|d| d.content_sig != req.content_sig || d.data_sig != req.data_sig)
        {
            self.detail = None;
        }
        // 视口移动不清空进行中的任务；但若布局/方向已不兼容，或旧视口与
        // 当前可见 tick 窗口完全无交集（已经离开屏幕），取消尚未提交的部分。
        let current_view = ViewParams::from_uniforms(req.uniforms);
        if self.detail.as_ref().is_some_and(|d| {
            !d.scene.view.transform_compatible(&current_view)
                || !tick_spans_overlap(&d.uniforms, req.uniforms)
        }) {
            self.detail = None;
        }

        let busy = self.in_flight.is_some();
        let natural_summary = natural_summary_level(req.renderer, req.uniforms, req.lod_enabled);
        let front_exact = self
            .front
            .as_ref()
            .is_some_and(|f| f.content_sig == req.content_sig && f.scene.eq_bits(&scene));
        let on_plane = self.paint_for_current(req.data_sig, &scene, &req);

        // 进行中的分批任务即使视口仍在移动也必须持续推进，避免任务饥饿。
        if self.detail.is_some() {
            if busy {
                return self.output(on_plane, true);
            }
            return self.advance_detail(req);
        }

        // 自然选择是摘要档：按摘要层自身工作量决定整帧或分批。
        if let Some(level) = natural_summary {
            if front_exact
                && self
                    .front
                    .as_ref()
                    .is_some_and(|f| f.quality == RenderedQuality::Summary(level))
            {
                return self.output(self.plan_for_front(req.data_sig, &req), false);
            }
            let summary_work = req.renderer.progressive_visible_work(
                yinhe_wgpu::ProgressiveLayer::Summary(level),
                req.uniforms,
            );
            self.record_estimated_work(summary_work.total_chunks);
            let fits = self.full_render_fits(summary_work.total_chunks, req.paint_budget);
            if busy {
                return self.output(on_plane, true);
            }
            if fits {
                return self.draw_full_to_front(req, scene, uv_max, true, level);
            }
            return self.start_summary_detail(req, scene, uv_max, level, summary_work);
        }

        // 自然选择是原始层。
        if front_exact
            && self
                .front
                .as_ref()
                .is_some_and(|f| f.quality == RenderedQuality::Raw)
        {
            return self.output(self.plan_for_front(req.data_sig, &req), false);
        }

        let raw_work = req
            .renderer
            .progressive_visible_work(yinhe_wgpu::ProgressiveLayer::Raw, req.uniforms);
        self.record_estimated_work(raw_work.total_chunks);
        let raw_fits = self.full_render_fits(raw_work.total_chunks, req.paint_budget);

        if raw_fits {
            if busy {
                return self.output(on_plane, true);
            }
            // 原始层本身在预算内：直接整帧绘制。
            return self.draw_full_to_front(req, scene, uv_max, false, 0);
        }
        if busy {
            return self.output(on_plane, true);
        }

        // 样式变化（幽灵/选区）沿用整帧更新，避免每帧清空重画原始层。
        let style_only = self
            .front
            .as_ref()
            .is_some_and(|f| f.data_sig == req.data_sig && f.content_sig != req.content_sig);
        if style_only {
            return self.draw_full_to_front(req, scene, uv_max, false, 0);
        }
        // 单纹理原地渐进：清空当前画面后按帧预算分批补全可见原始层。
        self.start_raw_detail(req, scene, uv_max, raw_work)
    }

    pub(super) fn output(&mut self, paint: PaintPlan, repaint: bool) -> FrameOutput {
        let is_horizontal = matches!(
            paint,
            PaintPlan::Horizontal(_) | PaintPlan::HorizontalPieces(_)
        );
        if let PaintPlan::Horizontal(display) = &paint {
            let (left, right, ratio) = display.clamp_metrics();
            self.perf_clamp_left_px = self.perf_clamp_left_px.max(left);
            self.perf_clamp_right_px = self.perf_clamp_right_px.max(right);
            self.perf_clamp_ratio = self.perf_clamp_ratio.max(ratio);
            self.diag_clamp_left_px = self.diag_clamp_left_px.max(left);
            self.diag_clamp_right_px = self.diag_clamp_right_px.max(right);
            self.diag_clamp_ratio = self.diag_clamp_ratio.max(ratio);
        }
        let mut mask = 0u32;
        if self.front.is_some() {
            mask |= 1;
        }
        if self.detail.is_some() {
            mask |= 2;
        }
        if self.horizontal.is_some() {
            mask |= 4;
        }
        if self.horizontal_zoom.is_some() {
            mask |= 8;
        }
        if self.in_flight.is_some() {
            mask |= 16;
        }
        self.perf_active_canvas_mask = mask;
        if let Some(at) = self.front_changed_at {
            let age = Instant::now().saturating_duration_since(at).as_secs_f64() * 1000.0;
            let age = if age.is_finite() { age as f32 } else { 0.0 };
            self.perf_content_age_ms = age;
            self.perf_content_age_ms_max = self.perf_content_age_ms_max.max(age);
            self.diag_content_age_ms_max = self.diag_content_age_ms_max.max(age);
        }
        self.last_frame_had_pending = self.detail.is_some()
            || self.horizontal.as_ref().is_some_and(|c| c.has_pending())
            || self.horizontal_zoom.is_some();
        if let PaintPlan::Preview(_) | PaintPlan::Horizontal(_) | PaintPlan::HorizontalPieces(_) =
            paint
            && let Some(front) = self.front
        {
            let scene_exact = self
                .prev_scene
                .is_some_and(|scene| front.scene.eq_bits(&scene));
            let content_exact = front.content_sig == self.last_content_sig;
            let horizontal_partial = is_horizontal
                && (self.horizontal_zoom.is_some()
                    || self.horizontal.as_ref().is_some_and(|c| c.has_pending()));
            let partial = self.detail.is_some()
                || horizontal_partial
                || front.quality == RenderedQuality::Partial
                || (!is_horizontal && (!scene_exact || !content_exact));
            if partial {
                self.note_partial_frame();
                if let Some(at) = self.front_changed_at {
                    let age_ms =
                        Instant::now().saturating_duration_since(at).as_secs_f64() * 1000.0;
                    self.note_preview_age(age_ms);
                }
            }
        }
        self.record_diag();
        FrameOutput { paint, repaint }
    }

    pub(super) fn budget_chunks(&self) -> u64 {
        let adaptive = self.budget.budget_chunks().min(self.shared_chunk_cap);
        match self.forced_budget_chunks {
            Some(forced) => forced.max(1),
            None => adaptive,
        }
    }

    /// 基准/回归测试可显式锁定每帧 chunk 预算并迫使有前缓冲后走分批，
    /// 避免自适应增长和整帧快速路径掩盖分批行为。
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn force_chunk_budget(&mut self, chunks: u64) {
        self.forced_budget_chunks = Some(chunks.max(1));
        self.gpu_ms_per_chunk = 0.0;
    }

    /// 整帧绘制是否适合本帧时间片：有实测每 chunk 耗时后直接预测整帧 GPU
    /// 耗时，与共享预算余量比较；无 GPU 样本时回退到 chunk 预算。
    pub(super) fn full_render_fits(
        &self,
        chunks: u64,
        paint_budget: &crate::paint_budget::SharedFrameBudget,
    ) -> bool {
        if chunks == 0 {
            return true;
        }
        // 强迫分批模式（基准/超预算回归）禁止整帧快速路径绕过渐进状态机；
        // 尚无可见前缓冲时仍允许首帧整帧建立基线，与真实首帧一致。
        if self.forced_budget_chunks.is_some() && self.front.is_some() {
            return false;
        }
        if let Some(estimated_ms) = self.estimate_full_gpu_ms(chunks) {
            estimated_ms <= paint_budget.available_ms(crate::paint_budget::CanvasKind::Pr)
        } else if self.gpu_timing_supported {
            // 时间戳可用但尚无完整帧样本：先直画一帧学习真实完整耗时，
            // 避免被小批次含固定开销的估算长期误导为超预算。
            true
        } else {
            (chunks as f64) <= self.budget_chunks() as f64
        }
    }

    pub(super) fn paint_for_current(
        &self,
        data_sig: u64,
        scene: &SceneKey,
        req: &FrameRequest<'_>,
    ) -> PaintPlan {
        let Some(front) = self.front else {
            return PaintPlan::Blank;
        };
        // 数据层失效时绝不显示旧几何；只有样式指纹不同的旧画面可作为过渡。
        if front.data_sig != data_sig {
            return PaintPlan::Blank;
        }
        let current = ViewParams::from_uniforms(req.uniforms);
        if front.scene.eq_bits(scene) {
            return PaintPlan::Preview(TexturePlacement::identity(&current, front.uv_max));
        }
        match texture_placement(&front.scene.view, &current, front.uv_max) {
            Some(p) => PaintPlan::Preview(p),
            None => PaintPlan::Blank,
        }
    }

    /// 以当前视口计算前缓冲的合成计划（更新 front 快照后调用）。
    pub(super) fn plan_for_front(&self, data_sig: u64, req: &FrameRequest<'_>) -> PaintPlan {
        let current_scene = SceneKey::new(req.uniforms);
        self.paint_for_current(data_sig, &current_scene, req)
    }
}
