//! 渐进调度主流程：UI 帧内同步推进一次 + 后台推进器续批，共用同一套状态机。
//!
//! 关键规则：
//! - 单在途提交；GPU 忙时只展示已有画面（重投影/拉伸/Clamp）。
//! - 低负载（总工作量在本帧预算内）直接整帧绘制，不进入增量模式。
//! - 平移只补新增列；缩放只做整帧原子重绘，绝不清空未完成区域。
//! - `pump_worker` 在 GPU 完成后利用下一 UI 帧前的剩余时间片继续推进。

use super::*;

use std::time::Instant;

impl ProgressiveState {
    pub(crate) fn reset(&mut self) {
        let start = self.last_frame_start;
        *self = Self::default();
        self.last_frame_start = start;
    }

    /// 纹理被其它渲染路径（CPU/render_thread）改写后调用，丢弃旧快照。
    pub(crate) fn invalidate_texture(&mut self) {
        self.front = None;
        self.detail = None;
        self.horizontal = None;
        self.preview_horizontal = None;
        self.swap_pending = None;
        self.in_flight = None;
        self.pending_timing.clear();
        self.ctx = None;
        self.prev_scene = None;
        self.front_changed_at = None;
        self.last_frame_had_pending = false;
    }

    /// UI 帧入口：更新最新请求参数，GPU 空闲时同步推进一批，返回本帧显示计划。
    pub(crate) fn frame(&mut self, req: FrameRequest<'_>) -> FrameOutput {
        #[cfg(feature = "tracy")]
        let _pr_frame_span = tracy_client::span!("PR::Frame");
        let now = Instant::now();
        let frame_gap = self
            .last_frame_start
            .map(|last| now.saturating_duration_since(last));
        self.last_frame_start = Some(now);
        self.last_frame_at = Some(now);
        if let Some(gap) = frame_gap {
            self.diag_last_gap_ms = gap.as_secs_f64() * 1000.0;
        }
        self.frame_full_draw = false;
        self.legacy_fallback = false;

        {
            #[cfg(feature = "tracy")]
            let _poll_span = tracy_client::span!("PR::DevicePoll");
            let _ = req.render_ctx.device().poll(wgpu::PollType::Poll);
        }
        self.poll_gpu_feedback(req.renderer);
        self.finish_in_flight(frame_gap);
        if self.last_frame_had_pending && self.in_flight.is_none() {
            let gap_ms = frame_gap.map(|g| g.as_secs_f64() * 1000.0).unwrap_or(0.0);
            self.perf_idle_with_pending_ms += gap_ms;
            self.diag_idle_with_pending_ms += gap_ms;
        }

        if !req.renderer.supports_progressive_batches() {
            req.render_ctx.release_back();
            self.invalidate_texture();
            return FrameOutput {
                paint: PaintPlan::LegacyDraw,
                repaint: false,
            };
        }
        // 隐藏渐进的最后一批完成后再校验并交换；绝不在 GPU 未完成时切换
        // front，也不让数据/布局/缩放已变化的过时结果覆盖当前画面。
        if self.in_flight.is_none() {
            self.try_finish_pending_swap(
                req.render_ctx,
                req.uniforms,
                req.content_sig,
                req.data_sig,
                req.style_sig,
            );
        }
        let ctx = FrameCtx::from_request(&req);
        if ctx.actual.0 == 0 || ctx.actual.1 == 0 {
            return FrameOutput {
                paint: PaintPlan::Blank,
                repaint: false,
            };
        }

        // 普通音符增量编辑：若当前只有音符几何变化且新旧范围在已绘制纹理内，
        // 直接清空并重绘受影响的小矩形，避免整帧失效与重渲染。
        if let Some(dirty) = req.dirty_note_edits
            && self.try_partial_note_refresh(&mut *req.renderer, &ctx, dirty)
        {
            self.ctx = Some(ctx.clone());
            self.last_content_sig = ctx.content_sig;
            let scene = SceneKey::new(&ctx.uniforms);
            self.prev_scene = Some(scene);
            self.projection_changed = false;
            self.prepare(&ctx);
            return self.compose_output(&mut *req.renderer, &ctx);
        }

        self.ctx = Some(ctx.clone());
        self.last_content_sig = ctx.content_sig;
        let scene = SceneKey::new(&ctx.uniforms);
        let prev_scene = self.prev_scene;
        self.projection_changed = prev_scene.is_some_and(|prev| {
            !prev.view.transform_compatible(&scene.view)
                || !prev.view.same_projection_scale(&scene.view)
        });
        self.prev_scene = Some(scene);
        self.prepare(&ctx);

        let renderer = req.renderer;
        self.pump_step(renderer, &ctx, None, Some(req.render_ctx));
        #[cfg(feature = "tracy")]
        {
            tracy_client::plot!("PR Budget Chunks", self.budget_chunks() as f64);
            tracy_client::plot!("PR gpu_ms_per_chunk", self.gpu_ms_per_chunk);
            tracy_client::plot!("PR InFlight", f64::from(self.in_flight.is_some()));
        }
        self.compose_output(renderer, &ctx)
    }

    /// 校验并应用隐藏渐进完成的后缓冲；过时结果绝不覆盖前缓冲。
    fn try_finish_pending_swap(
        &mut self,
        render_ctx: &mut RenderContext,
        uniforms: &Uniforms,
        content_sig: u64,
        data_sig: u64,
        style_sig: u64,
    ) {
        let Some(pending) = self.swap_pending.take() else {
            return;
        };
        let current_view = ViewParams::from_uniforms(uniforms);
        let generation_ok = pending.target_generation == render_ctx.target_generation();
        let content_ok = pending.content_sig == content_sig
            && pending.data_sig == data_sig
            && pending.style_sig == style_sig;
        let transform_ok = pending.scene.view.transform_compatible(&current_view);
        let scale_ok = pending.scene.view.same_projection_scale(&current_view);
        let tick_ok = tick_spans_overlap(&pending.uniforms, uniforms);
        if std::env::var_os("YIN_VC_DEBUG").is_some() {
            eprintln!(
                "[swap] gen={generation_ok} content={content_ok} transform={transform_ok} scale={scale_ok} tick={tick_ok} back={} pending_ppu={} cur_ppu={}",
                render_ctx.back_buffer_stats_dbg(),
                pending.scene.view.pixels_per_tick,
                current_view.pixels_per_tick
            );
        }
        if generation_ok && content_ok && transform_ok && scale_ok && tick_ok {
            if render_ctx.swap_and_release_back() {
                if std::env::var_os("YIN_VC_DEBUG").is_some() {
                    eprintln!("[swap] SWAPPED");
                }
                let quality = match pending.layer {
                    yinhe_wgpu::ProgressiveLayer::Raw => RenderedQuality::Raw,
                    yinhe_wgpu::ProgressiveLayer::Summary(level) => RenderedQuality::Summary(level),
                };
                self.front = Some(FrontInfo {
                    content_sig: pending.content_sig,
                    data_sig: pending.data_sig,
                    style_sig: pending.style_sig,
                    scene: pending.scene,
                    quality,
                    uv_max: pending.uv_max,
                });
                self.front_changed_at = Some(Instant::now());
                self.horizontal = None;
                self.preview_horizontal = None;
                self.seed_horizontal(
                    &pending.uniforms,
                    render_ctx.actual_size(),
                    pending.requested,
                    pending.uv_max,
                    pending.content_sig,
                    pending.data_sig,
                    pending.style_sig,
                    quality,
                );
                if !pending.scene.eq_bits(&SceneKey::new(uniforms)) {
                    self.placed_after_detail = true;
                }
            }
            return;
        }
        if generation_ok && content_ok && transform_ok && (!scale_ok || !tick_ok) {
            // 视图又缩放/移出旧任务范围：结果已过时，保留 back 给最新任务
            // 复用，避免连续缩放时反复申请释放纹理；旧前缓冲预览继续显示。
            return;
        }
        // 数据/样式/布局或目标代次已失效：丢弃过时后缓冲，绝不交换。
        render_ctx.release_back();
        self.preview_horizontal = None;
    }

    /// 校验/失效旧任务（只在 UI 帧参数变化或后台推进前调用）。
    fn prepare(&mut self, ctx: &FrameCtx) {
        if self.target_generation != ctx.generation {
            self.target_generation = ctx.generation;
            self.front = None;
            self.detail = None;
            self.horizontal = None;
            self.preview_horizontal = None;
            self.swap_pending = None;
            self.prev_scene = None;
            self.front_changed_at = None;
        }
        // 数据层变化：旧音符几何立即失效。
        if self
            .front
            .as_ref()
            .is_some_and(|f| f.data_sig != ctx.data_sig)
        {
            self.front = None;
        }
        if self
            .detail
            .as_ref()
            .is_some_and(|d| d.content_sig != ctx.content_sig || d.data_sig != ctx.data_sig)
        {
            self.detail = None;
        }
        let current_view = ViewParams::from_uniforms(&ctx.uniforms);
        if let Some(d) = &self.detail
            && (!d.scene.view.transform_compatible(&current_view)
                || !d.scene.view.same_projection_scale(&current_view)
                || !tick_spans_overlap(&d.uniforms, &ctx.uniforms))
        {
            // Latest Request Wins：缩放/布局变化后旧锚定任务不可能再产出当前
            // 视口的精确像素，立即丢弃未提交的旧工作；已提交的一批仍由
            // in_flight 正常完成，不再排队等待旧全曲扫描。
            self.detail = None;
        }
        if self.horizontal.as_ref().is_some_and(|c| {
            c.data_sig != ctx.data_sig
                || c.content_sig != ctx.content_sig
                || !c.layout_compatible(&ctx.uniforms, ctx.actual)
        }) {
            self.horizontal = None;
        }
        if self.preview_horizontal.as_ref().is_some_and(|c| {
            c.data_sig != ctx.data_sig
                || c.content_sig != ctx.content_sig
                || !c.layout_compatible(&ctx.uniforms, ctx.actual)
        }) {
            self.preview_horizontal = None;
        }
    }

    /// 单步推进：UI 帧内使用完整本帧预算；后台推进器传入剩余时间片上限。
    pub(super) fn pump_step(
        &mut self,
        renderer: &mut yinhe_wgpu::InstanceRenderer,
        ctx: &FrameCtx,
        cap: Option<u64>,
        mut render_ctx: Option<&mut RenderContext>,
    ) -> bool {
        if self.in_flight.is_some() {
            return false;
        }
        let budget = self.budget_chunks_capped(cap);
        if self.detail.is_some() {
            return self.pump_detail(renderer, ctx, budget);
        }
        if self.horizontal.is_some()
            && let Some(progressed) = self.pump_horizontal(
                renderer,
                ctx,
                budget,
                cap.is_some(),
                render_ctx.as_deref_mut(),
            )
        {
            return progressed;
        }
        // 后台推进器只继续已经展开的局部/分带任务，不自行启动新整帧任务。
        if cap.is_some() {
            return false;
        }
        self.pump_general(renderer, ctx, budget, render_ctx)
    }

    /// 普通整帧/超预算原地渐进决策（只在 GPU 空闲且无局部任务时调用）。
    fn pump_general(
        &mut self,
        renderer: &mut yinhe_wgpu::InstanceRenderer,
        ctx: &FrameCtx,
        budget: u64,
        mut render_ctx: Option<&mut RenderContext>,
    ) -> bool {
        let scene = SceneKey::new(&ctx.uniforms);
        let natural_summary = natural_summary_level(renderer, &ctx.uniforms, ctx.lod_enabled);
        let front_exact = self.front.as_ref().is_some_and(|f| {
            f.content_sig == ctx.content_sig
                && f.data_sig == ctx.data_sig
                && f.scene.eq_bits(&scene)
        });

        if let Some(level) = natural_summary {
            if front_exact
                && matches!(
                    self.front.as_ref().map(|f| f.quality),
                    Some(RenderedQuality::Summary(l)) if l == level
                )
            {
                return false;
            }
            let work = {
                #[cfg(feature = "tracy")]
                let _visible_work_span = tracy_client::span!("PR::VisibleWork");
                renderer.progressive_visible_work(
                    yinhe_wgpu::ProgressiveLayer::Summary(level),
                    &ctx.uniforms,
                )
            };
            if self.full_render_fits(work.total_chunks) {
                return self.draw_full_to_front(
                    renderer,
                    ctx,
                    true,
                    level,
                    render_ctx.as_deref_mut(),
                );
            }
            if self.projection_changed {
                return false;
            }
            return self.start_detail(
                renderer,
                ctx,
                yinhe_wgpu::ProgressiveLayer::Summary(level),
                work,
                budget,
                render_ctx.as_deref_mut(),
            );
        }

        if front_exact
            && matches!(
                self.front.as_ref().map(|f| f.quality),
                Some(RenderedQuality::Raw)
            )
        {
            return false;
        }
        let raw_work = {
            #[cfg(feature = "tracy")]
            let _visible_work_span = tracy_client::span!("PR::VisibleWork");
            renderer.progressive_visible_work(yinhe_wgpu::ProgressiveLayer::Raw, &ctx.uniforms)
        };
        #[cfg(feature = "tracy")]
        tracy_client::plot!("PR raw chunks", raw_work.total_chunks as f64);
        if self.full_render_fits(raw_work.total_chunks) {
            return self.draw_full_to_front(renderer, ctx, false, 0, render_ctx.as_deref_mut());
        }
        // 样式变化（选区/配色/幽灵等 content_sig 变化但 data_sig 不变）同样
        // 受统一帧预算约束：超出预算时进入隐藏渐进（旧画面保留为预览），
        // 不再绕过预算直接整帧阻塞提交。
        if self.projection_changed {
            // 投影比例/布局仍在变化且整帧超预算：保留旧纹理预览，停稳后
            // 再启动最新视口；纯平移/滚动不算投影变化，不会无限 Clamp。
            return false;
        }
        self.start_detail(
            renderer,
            ctx,
            yinhe_wgpu::ProgressiveLayer::Raw,
            raw_work,
            budget,
            render_ctx,
        )
    }

    /// 后台推进器：GPU 完成后，在不挤占下一 UI 帧呈现的剩余时间片内继续推进。
    pub(super) fn pump_worker(
        &mut self,
        renderer: &mut yinhe_wgpu::InstanceRenderer,
        now: Instant,
    ) -> bool {
        if !renderer.supports_progressive_batches() || !renderer.supports_gpu_timestamps() {
            return false;
        }
        let Some(ctx) = self.ctx.clone() else {
            return false;
        };
        self.poll_submission(renderer);
        if self.in_flight.is_some() {
            return false;
        }
        let Some(last) = self.last_frame_at else {
            return false;
        };
        let has_active = self.detail.is_some()
            || (self.swap_pending.is_none()
                && self
                    .horizontal
                    .as_ref()
                    .is_some_and(|c| self.horizontal_pending(c, &ctx.uniforms, ctx.actual)));
        if !has_active {
            return false;
        }
        let elapsed_ms = now.saturating_duration_since(last).as_secs_f64() * 1000.0;
        let remaining_ms = TARGET_BATCH_MS - elapsed_ms;
        if remaining_ms <= 0.25 {
            return false;
        }
        let Some(cap) = chunks_for_ms(self.gpu_ms_per_chunk, remaining_ms) else {
            return false;
        };
        let cap = cap.min(self.budget_chunks()).max(1);
        self.pump_step(renderer, &ctx, Some(cap), None)
    }

    fn compose_output(
        &mut self,
        renderer: &mut yinhe_wgpu::InstanceRenderer,
        ctx: &FrameCtx,
    ) -> FrameOutput {
        if self.legacy_fallback {
            return self.output(PaintPlan::LegacyDraw, false);
        }
        let scene = SceneKey::new(&ctx.uniforms);
        let placed_after_detail = std::mem::take(&mut self.placed_after_detail);
        if placed_after_detail && self.horizontal.is_some() {
            let paint = self.paint_for_current(ctx.data_sig, &scene, ctx);
            return self.output(paint, true);
        }
        if self.detail.is_some() {
            let visible = self.detail.as_ref().is_some_and(|d| d.visible);
            let paint = if visible {
                self.paint_for_current(ctx.data_sig, &scene, ctx)
            } else {
                self.preview_paint(ctx, &scene)
            };
            return self.output(paint, true);
        }
        if self.swap_pending.is_some() {
            let paint = self.preview_paint(ctx, &scene);
            return self.output(paint, true);
        }
        if self.horizontal.is_some()
            && let Some(out) = self.compose_horizontal(renderer, ctx, &scene)
        {
            return out;
        }
        if let Some(front) = self.front {
            if front.data_sig != ctx.data_sig {
                return self.output(
                    PaintPlan::Blank,
                    self.more_work_pending(renderer, ctx, &scene),
                );
            }
            let scene_exact = front.scene.eq_bits(&scene);
            let content_ok = front.content_sig == ctx.content_sig;
            let desired = natural_summary_level(renderer, &ctx.uniforms, ctx.lod_enabled);
            let quality_ok = match desired {
                Some(level) => matches!(front.quality, RenderedQuality::Summary(q) if q == level),
                None => front.quality == RenderedQuality::Raw,
            };
            if scene_exact && content_ok && quality_ok {
                let placement = TexturePlacement::identity(
                    &ViewParams::from_uniforms(&ctx.uniforms),
                    front.uv_max,
                );
                return self.output(PaintPlan::Preview(placement), false);
            }
            let paint = self.paint_for_current(ctx.data_sig, &scene, ctx);
            let repaint = self.more_work_pending(renderer, ctx, &scene);
            return self.output(paint, repaint);
        }
        let repaint = self.more_work_pending(renderer, ctx, &scene);
        self.output(PaintPlan::Blank, repaint)
    }

    /// 隐藏渐进/等待交换期间显示的旧完整画面：旧横向环画布优先，
    /// 否则按旧前缓冲的 placement 重投影到最新视口。
    fn preview_paint(&self, ctx: &FrameCtx, scene: &SceneKey) -> PaintPlan {
        if let Some(canvas) = &self.preview_horizontal
            && let Some(display) = canvas.display(&ctx.uniforms, ctx.actual)
        {
            return PaintPlan::Horizontal(display);
        }
        self.paint_for_current(ctx.data_sig, scene, ctx)
    }

    fn compose_horizontal(
        &mut self,
        renderer: &mut yinhe_wgpu::InstanceRenderer,
        ctx: &FrameCtx,
        scene: &SceneKey,
    ) -> Option<FrameOutput> {
        let canvas = self.horizontal.as_ref()?.clone();
        if canvas.data_sig != ctx.data_sig
            || canvas.content_sig != ctx.content_sig
            || !canvas.layout_compatible(&ctx.uniforms, ctx.actual)
        {
            self.horizontal = None;
            return None;
        }
        let display = canvas.display(&ctx.uniforms, ctx.actual)?;
        if self.frame_full_draw
            && self.front.as_ref().is_some_and(|f| {
                f.content_sig == ctx.content_sig
                    && f.data_sig == ctx.data_sig
                    && f.scene.eq_bits(scene)
            })
        {
            let uv_max = self.front.map(|f| f.uv_max).unwrap_or(ctx.uv_max);
            let placement =
                TexturePlacement::identity(&ViewParams::from_uniforms(&ctx.uniforms), uv_max);
            return Some(self.output(PaintPlan::Preview(placement), false));
        }
        let more = self.horizontal_pending(&canvas, &ctx.uniforms, ctx.actual);
        let _ = renderer;
        Some(self.horizontal_output(ctx, display, more))
    }

    pub(super) fn horizontal_pending(
        &self,
        canvas: &horizontal::HorizontalCanvas,
        uniforms: &Uniforms,
        actual: (u32, u32),
    ) -> bool {
        if canvas.has_pending() {
            return true;
        }
        if !canvas.pan_compatible(uniforms, actual) {
            return true;
        }
        match canvas.shift(uniforms, actual) {
            Some(shift) => {
                let target = shift.floor() as i64;
                if target != canvas.covered_floor {
                    return true;
                }
                let covered_start = canvas.covered_floor as f64;
                let covered_end = covered_start + canvas.m_px as f64;
                !(shift < covered_end && shift + canvas.m_px as f64 > covered_start)
            }
            None => true,
        }
    }

    fn more_work_pending(
        &self,
        renderer: &yinhe_wgpu::InstanceRenderer,
        ctx: &FrameCtx,
        scene: &SceneKey,
    ) -> bool {
        if self.detail.is_some() || self.swap_pending.is_some() {
            return true;
        }
        if let Some(canvas) = &self.horizontal {
            return self.horizontal_pending(canvas, &ctx.uniforms, ctx.actual);
        }
        let desired = natural_summary_level(renderer, &ctx.uniforms, ctx.lod_enabled);
        let Some(front) = self.front else {
            return true;
        };
        if front.data_sig != ctx.data_sig
            || front.content_sig != ctx.content_sig
            || !front.scene.eq_bits(scene)
        {
            return true;
        }
        match desired {
            Some(level) => !matches!(front.quality, RenderedQuality::Summary(q) if q == level),
            None => front.quality != RenderedQuality::Raw,
        }
    }

    pub(super) fn budget_chunks(&self) -> u64 {
        match self.forced_budget_chunks {
            Some(forced) => forced.max(1),
            None => budget_chunks(self.gpu_ms_per_chunk),
        }
    }

    pub(super) fn budget_chunks_capped(&self, cap: Option<u64>) -> u64 {
        let budget = self.budget_chunks();
        match cap {
            Some(c) => budget.min(c.max(1)),
            None => budget,
        }
    }

    /// 基准/回归测试可显式锁定每帧 chunk 预算。
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn force_chunk_budget(&mut self, chunks: u64) {
        self.forced_budget_chunks = Some(chunks.max(1));
        self.gpu_ms_per_chunk = 0.0;
    }

    /// 整帧工作是否在本帧预算内（统一按 chunk 预算判断，不再有历史耗时自锁）。
    pub(super) fn full_render_fits(&self, chunks: u64) -> bool {
        chunks <= self.budget_chunks()
    }

    /// 缩放整帧是否在统一帧预算内（按实测每 chunk 耗时折算，不受测试强制
    /// 预算影响；用于决定连续缩放中是否每帧提交整帧重绘，避免极端可见规模
    /// 拖垮呈现节奏）。
    pub(super) fn zoom_full_render_fits(&self, chunks: u64) -> bool {
        chunks <= budget_chunks(self.gpu_ms_per_chunk)
    }

    pub(super) fn paint_for_current(
        &self,
        data_sig: u64,
        scene: &SceneKey,
        ctx: &FrameCtx,
    ) -> PaintPlan {
        let Some(front) = self.front else {
            return PaintPlan::Blank;
        };
        if front.data_sig != data_sig {
            return PaintPlan::Blank;
        }
        let current = ViewParams::from_uniforms(&ctx.uniforms);
        if front.scene.eq_bits(scene) {
            return PaintPlan::Preview(TexturePlacement::identity(&current, front.uv_max));
        }
        match texture_placement(&front.scene.view, &current, front.uv_max) {
            Some(p) => PaintPlan::Preview(p),
            None => PaintPlan::Blank,
        }
    }

    pub(super) fn output(&mut self, paint: PaintPlan, repaint: bool) -> FrameOutput {
        let is_horizontal = matches!(paint, PaintPlan::Horizontal(_));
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
        if self.swap_pending.is_some() {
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
            || self.swap_pending.is_some()
            || self.horizontal.as_ref().is_some_and(|c| c.has_pending());
        if let PaintPlan::Preview(_) | PaintPlan::Horizontal(_) = paint
            && let Some(front) = self.front
        {
            let scene_exact = self
                .prev_scene
                .is_some_and(|scene| front.scene.eq_bits(&scene));
            let content_exact = front.content_sig == self.last_content_sig;
            let horizontal_partial =
                is_horizontal && self.horizontal.as_ref().is_some_and(|c| c.has_pending());
            let partial = self.detail.is_some()
                || self.swap_pending.is_some()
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
}
