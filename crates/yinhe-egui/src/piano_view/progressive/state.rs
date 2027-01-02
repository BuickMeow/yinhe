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
        self.clear_frame();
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
            self.diag.last_gap_ms = gap.as_secs_f64() * 1000.0;
        }
        self.frame_full_draw = false;
        self.legacy_fallback = false;

        {
            #[cfg(feature = "tracy")]
            let _poll_span = tracy_client::span!("PR::DevicePoll");
            req.render_ctx.poll_device();
        }
        self.poll_gpu_feedback(req.renderer);
        self.finish_in_flight(frame_gap);
        if self.last_frame_had_pending && self.in_flight.is_none() {
            let gap_ms = frame_gap.map(|g| g.as_secs_f64() * 1000.0).unwrap_or(0.0);
            self.metrics.idle_with_pending_ms += gap_ms;
        }

        if !req.renderer.supports_progressive_batches() {
            req.render_ctx.release_back();
            req.render_ctx
                .apply_presentation(crate::gpu_view::decide_adoption(
                    &crate::gpu_view::AdoptionFacts {
                        requested_doc_id: req.doc_id,
                        current_scene: ViewParams::from_uniforms(req.uniforms),
                        candidate: None,
                        preview: None,
                    },
                ));
            self.invalidate_texture();
            return FrameOutput {
                paint: PaintPlan::LegacyDraw,
                repaint: false,
            };
        }
        // 隐藏渐进的最后一批完成后再校验并交换；绝不在 GPU 未完成时切换
        // front，也不让数据/布局/缩放已变化的过时结果覆盖当前画面。
        if self.in_flight.is_none() {
            self.try_finish_pending_swap(req.render_ctx, req.uniforms, req.version);
        }
        let ctx = FrameCtx::from_request(&req);
        req.renderer
            .set_target_capacity(ctx.frame.capacity.0, ctx.frame.capacity.1);
        if ctx.frame.actual.0 == 0 || ctx.frame.actual.1 == 0 {
            return FrameOutput {
                paint: PaintPlan::Blank,
                repaint: false,
            };
        }
        // 文档失效统一由 RenderContext::sync_document 决策（切文档立即 Cleared，
        // 交接预览也不能继续显示）；渐进状态只丢弃自己的旧文档帧/任务/后缓冲。
        let _ = req.render_ctx.sync_document(ctx.doc_id);
        if self.doc_id.is_some_and(|d| d != ctx.doc_id) {
            req.render_ctx.release_back();
            self.clear_frame();
        }
        self.doc_id = Some(ctx.doc_id);

        // 普通音符增量编辑或选区/配色样式变化：若影响范围已由脏 key 行/矩形
        // 给出且画面已完整为 Raw，直接局部重绘受影响区域，避免整帧失效重渲染。
        // 脏范围跨帧保留到前缓冲版本真正追上；局部刷新被在途提交/预算暂缓后
        // 仍能在下一帧补齐，不能用最后一笔编辑的范围覆盖更早的缺失。
        let dirty_ranges = req.dirty_ranges;
        let style_dirty_ranges = req.style_dirty_ranges;
        if self.try_pending_partial_note_refresh(
            &mut *req.renderer,
            &mut *req.render_ctx,
            &ctx,
            dirty_ranges,
            style_dirty_ranges,
        ) {
            self.ctx = Some(ctx.clone());
            let scene = ViewParams::from_uniforms(&ctx.uniforms);
            self.prev_scene = Some(scene);
            self.projection_changed = false;
            self.prepare(&ctx);
            return self.compose_output(&mut *req.renderer, &ctx);
        }

        self.ctx = Some(ctx.clone());
        let scene = ViewParams::from_uniforms(&ctx.uniforms);
        let prev_scene = self.prev_scene;
        self.projection_changed = prev_scene.is_some_and(|prev| {
            !prev.transform_compatible(&scene) || !prev.same_projection_scale(&scene)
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

    /// 跟踪上一帧请求的版本并尝试消费本帧可用的完整局部脏范围。
    ///
    /// 前缓冲尚未包含的每次数据/样式版本跃迁都必须有局部范围覆盖；任一
    /// 跃迁没有范围（例如回退整键重建）就标记为不完整，直到前缓冲通过整帧
    /// 或隐藏渐进真正追上该版本再恢复局部刷新。
    #[allow(clippy::too_many_arguments)]
    fn try_pending_partial_note_refresh(
        &mut self,
        renderer: &mut yinhe_wgpu::InstanceRenderer,
        render_ctx: &mut RenderContext,
        ctx: &FrameCtx,
        dirty_ranges: Option<&[DirtyKeyRange]>,
        style_dirty_ranges: Option<&[DirtyKeyRange]>,
    ) -> bool {
        let Some(front_version) = self.front.as_ref().map(|front| front.version) else {
            self.pending_dirty.reset_tracking();
            return false;
        };
        let data_current = front_version.data == ctx.version.data;
        let style_current = front_version.style == ctx.version.style;
        if data_current && style_current {
            self.pending_dirty.clear_ranges();
            self.pending_dirty.last_data = Some(ctx.version.data);
            self.pending_dirty.last_style = Some(ctx.version.style);
            return false;
        }
        let new_data = self.pending_dirty.last_data != Some(ctx.version.data);
        let new_style = self.pending_dirty.last_style != Some(ctx.version.style);
        if data_current {
            self.pending_dirty.data.clear();
            self.pending_dirty.data_known = true;
        } else if new_data {
            if let Some(ranges) = dirty_ranges {
                PendingPartialDirty::merge(&mut self.pending_dirty.data, ranges);
            } else {
                self.pending_dirty.data.clear();
                self.pending_dirty.data_known = false;
            }
        }
        if style_current {
            self.pending_dirty.style.clear();
            self.pending_dirty.style_known = true;
        } else if new_style {
            if let Some(ranges) = style_dirty_ranges {
                PendingPartialDirty::merge(&mut self.pending_dirty.style, ranges);
            } else {
                self.pending_dirty.style.clear();
                self.pending_dirty.style_known = false;
            }
        }
        self.pending_dirty.last_data = Some(ctx.version.data);
        self.pending_dirty.last_style = Some(ctx.version.style);

        // 数据与样式都落后时按并集重绘：局部矩形清空后用当前 GPU 数据与
        // 当前样式资源重绘，覆盖旧几何与旧选区的全部受影响区域。
        if !data_current && !self.pending_dirty.data_known {
            return false;
        }
        if !style_current && !self.pending_dirty.style_known {
            return false;
        }
        if !data_current && self.pending_dirty.data.is_empty() {
            return false;
        }
        let data_taken = if data_current {
            Vec::new()
        } else {
            std::mem::take(&mut self.pending_dirty.data)
        };
        let style_taken = if style_current {
            Vec::new()
        } else {
            std::mem::take(&mut self.pending_dirty.style)
        };
        let mut effective = data_taken.clone();
        PendingPartialDirty::merge(&mut effective, &style_taken);
        if effective.is_empty() && !data_current {
            self.pending_dirty.data = data_taken;
            self.pending_dirty.style = style_taken;
            return false;
        }
        if self.try_partial_note_refresh(renderer, render_ctx, ctx, &effective) {
            self.pending_dirty.clear_ranges();
            true
        } else {
            self.pending_dirty.data = data_taken;
            self.pending_dirty.style = style_taken;
            false
        }
    }

    /// 校验并应用隐藏渐进完成的后缓冲；过时结果绝不覆盖前缓冲。
    fn try_finish_pending_swap(
        &mut self,
        render_ctx: &mut RenderContext,
        uniforms: &Uniforms,
        version: ContentVersion,
    ) {
        let pending = match self.task.take() {
            Some(RenderTask::WaitingSwap(pending)) => pending,
            Some(other) => {
                self.task = Some(other);
                return;
            }
            None => return,
        };
        let job = pending.job;
        let generation_ok = pending.target_generation == render_ctx.target_generation();
        let status = job.status(version, uniforms);
        if generation_ok && status.can_continue() {
            let current_scene = ViewParams::from_uniforms(uniforms);
            let requested_doc_id = render_ctx.document_id().unwrap_or(job.doc_id);
            let candidate_frame = job.into_frame();
            let candidate = candidate_frame.presented(render_ctx.target_generation());
            let preview = self
                .front
                .as_ref()
                .map(|front| front.presented(render_ctx.target_generation()))
                .filter(|preview| !preview.current_target);
            // 先按真实候选/预览判定接管资格，再交换发布；候选不合格时不
            // 交换，保持旧前缓冲并丢弃过时后缓冲。
            let decision = crate::gpu_view::decide_adoption(&crate::gpu_view::AdoptionFacts {
                requested_doc_id,
                current_scene,
                candidate: Some(candidate),
                preview,
            });
            if decision != crate::render_context::Presentation::Ready {
                render_ctx.release_back();
                self.discard_horizontal_keeping_frame_valid();
                return;
            }
            if render_ctx.swap_and_release_back() {
                render_ctx.apply_presentation(decision);
                self.front = Some(candidate_frame);
                self.front_changed_at = Some(Instant::now());
                self.seed_horizontal(
                    &job.uniforms,
                    render_ctx.actual_size(),
                    job.requested,
                    job.uv_max,
                );
                if !job.scene.bits_eq(&current_scene) {
                    self.placed_after_detail = true;
                }
            } else {
                // 交换未发生：保留必需任务等待下一帧重试，不中途消耗。
                self.task = Some(RenderTask::WaitingSwap(pending));
            }
            return;
        }
        if generation_ok && status.view_stale_only() {
            // 比例变化或旧任务时间窗已离开当前视口：结果已过时，保留 back 给
            // 最新任务复用，避免连续缩放时反复申请释放纹理；旧前缓冲预览继续显示。
            return;
        }
        // 数据/样式/布局或目标代次已失效：丢弃过时后缓冲，绝不交换。
        render_ctx.release_back();
        self.discard_horizontal_keeping_frame_valid();
    }

    /// 校验/失效旧任务（只在 UI 帧参数变化或后台推进前调用）。
    fn prepare(&mut self, ctx: &FrameCtx) {
        if self.target_generation != ctx.frame.generation {
            self.target_generation = ctx.frame.generation;
            // 尺寸切换：共享呈现层保留上一帧纹理作为过渡预览。保留 front
            // 元数据继续按旧场景重投影显示，只作废旧目标上的渐进任务。
            self.task = None;
        }
        // 数据层变化：旧音符几何不再精确，但保留前缓冲作为旧画面预览，
        // 由后续隐藏渐进在预算内重建并原子交换；不要清成空白或可见撕裂。
        // 文档切换已在 frame 入口显式清空，不会跨文档显示旧内容。
        if let Some(RenderTask::Detail(detail)) = &self.task
            && !detail.job.status(ctx.version, &ctx.uniforms).can_continue()
        {
            // Latest Request Wins：内容/布局/比例变化或可见时间轴不再相交时，
            // 旧锚定任务已无法服务当前视口，立即丢弃未提交的旧工作；已提交的
            // 一批仍由 in_flight 正常完成，不再排队等待旧全曲扫描。
            self.metrics.task_cancellations = self.metrics.task_cancellations.saturating_add(1);
            self.task = None;
        }
        let horizontal_invalidation = self.front.as_ref().and_then(|front| {
            let slot = front.horizontal.as_ref()?;
            if slot.active {
                front
                    .horizontal_invalidation(ctx)
                    .map(|reason| (true, reason))
            } else if !slot
                .canvas
                .layout_compatible(&front.scene, &ctx.uniforms, ctx.frame.actual)
            {
                Some((false, horizontal::InvalidateReason::Layout))
            } else {
                None
            }
        });
        if let Some((active, reason)) = horizontal_invalidation {
            if active {
                self.note_horizontal_invalidation(reason);
                if reason == horizontal::InvalidateReason::Layout {
                    self.discard_horizontal_keeping_frame_valid();
                } else if let Some(front) = self.front.as_mut()
                    && let Some(slot) = front.horizontal.as_mut()
                {
                    // 数据/样式过期但布局仍可映射：降为只读环预览，隐藏重建期间
                    // 继续按正确环坐标显示旧画面，避免把旋转纹理当固定纹理采样。
                    slot.active = false;
                }
            } else {
                self.discard_horizontal_keeping_frame_valid();
            }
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
        match &self.task {
            Some(RenderTask::Detail(_)) => return self.pump_detail(renderer, ctx, budget),
            Some(RenderTask::WaitingSwap(_)) => return false,
            None => {}
        }
        if self.horizontal().is_some()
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
        let scene = ViewParams::from_uniforms(&ctx.uniforms);
        let layer = desired_layer(renderer, &ctx.uniforms, ctx.lod_enabled);
        let summary_level = match layer {
            yinhe_wgpu::ProgressiveLayer::Summary(level) => Some(level),
            yinhe_wgpu::ProgressiveLayer::Raw => None,
        };
        let coverage = classify_coverage(&self.coverage_input(renderer, ctx, &scene));
        if !coverage.needs_work() {
            return false;
        }
        let work = {
            #[cfg(feature = "tracy")]
            let _visible_work_span = tracy_client::span!("PR::VisibleWork");
            renderer.progressive_visible_work(layer, &ctx.uniforms)
        };
        #[cfg(feature = "tracy")]
        tracy_client::plot!("PR raw chunks", work.total_chunks as f64);
        if self.full_render_fits(work.total_chunks) {
            return self.draw_full_to_front(
                renderer,
                ctx,
                summary_level,
                render_ctx.as_deref_mut(),
            );
        }
        // 样式变化与缩放同样受统一帧预算约束：超出预算时隐藏渐进并保留
        // 旧画面；投影变化中暂不启动锚定任务，停稳后再重建最新视口。
        if self.projection_changed {
            return false;
        }
        self.start_detail(renderer, ctx, layer, work, budget, render_ctx)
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
        let has_active = match &self.task {
            Some(RenderTask::Detail(_)) => true,
            Some(RenderTask::WaitingSwap(_)) => false,
            None => self.front.as_ref().is_some_and(|front| {
                front.active_horizontal_pending(&ctx.uniforms, ctx.frame.actual)
            }),
        };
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
        let scene = ViewParams::from_uniforms(&ctx.uniforms);
        let placed_after_detail = std::mem::take(&mut self.placed_after_detail);
        // 横向环画布在平移兼容时把当前内容版本/场景记到已绘制的覆盖区上；
        // 像素没有变化，只是当前视口已由环覆盖区承担，供共同覆盖判定读取。
        let pan_refresh = self.front.as_ref().is_some_and(|front| {
            !(placed_after_detail && front.can_sample_as_fixed())
                && front.active_canvas().is_some_and(|canvas| {
                    canvas.pan_compatible(&front.scene, &ctx.uniforms, ctx.frame.actual)
                })
        });
        if pan_refresh && let Some(front) = self.front.as_mut() {
            // 缩放期间横向画布只用于拉伸旧画面预览：纹理内容仍是旧锚定比例，
            // 不能把 front.scene 记成当前视口，否则停稳后整帧重绘会误判已最新。
            let pan_compatible = front.active_canvas().is_some_and(|canvas| {
                canvas.pan_compatible(&front.scene, &ctx.uniforms, ctx.frame.actual)
            });
            if pan_compatible {
                front.version = ctx.version;
                front.scene = scene;
                front.uv_max = (1.0, 1.0);
            }
        }
        let coverage = classify_coverage(&self.coverage_input(renderer, ctx, &scene));
        let paint = self.plan_paint(ctx, &scene, coverage, placed_after_detail);
        let repaint = coverage.needs_work() || self.task.is_some();
        self.output(paint, repaint)
    }

    /// 由共同覆盖结论 + 真实纹理/环形映射决定本帧呈现计划；不满足合法放置
    ///（投影不兼容/无图/失效）时返回 Blank，交互叠加层仍由调用方独立处理。
    fn plan_paint(
        &self,
        ctx: &FrameCtx,
        scene: &ViewParams,
        coverage: CoverageState,
        placed_after_detail: bool,
    ) -> PaintPlan {
        if !coverage.displayable() {
            return PaintPlan::Blank;
        }
        let Some(front) = self.front.as_ref() else {
            return PaintPlan::Blank;
        };
        let presented = front.presented(self.target_generation);
        let fixed = front
            .can_sample_as_fixed()
            .then(|| fixed_placement(&presented, scene))
            .flatten();
        let prefer_fixed = (self.frame_full_draw
            && front
                .quality
                .layer()
                .is_some_and(|layer| front.is_current(ctx.version, scene, layer)))
            || (placed_after_detail && fixed.is_some());
        if prefer_fixed {
            return fixed.map(PaintPlan::Preview).unwrap_or(PaintPlan::Blank);
        }
        if let Some(canvas) = front.active_canvas() {
            if let Some(display) = canvas.display(&front.scene, &ctx.uniforms, ctx.frame.actual) {
                return PaintPlan::Horizontal(display);
            }
            return fixed.map(PaintPlan::Preview).unwrap_or(PaintPlan::Blank);
        }
        if let Some(canvas) = front.preview_canvas() {
            if let Some(display) = canvas.display(&front.scene, &ctx.uniforms, ctx.frame.actual) {
                return PaintPlan::Horizontal(display);
            }
            return if front.can_sample_as_fixed() {
                fixed.map(PaintPlan::Preview).unwrap_or(PaintPlan::Blank)
            } else {
                PaintPlan::Blank
            };
        }
        fixed.map(PaintPlan::Preview).unwrap_or(PaintPlan::Blank)
    }

    /// 仅按固定纹理当前场景判断旧前缓冲是否可作为重投影预览（渐进启动前的
    /// 可复用性检查；最终呈现仍走共同覆盖结论）。
    pub(super) fn paint_for_current(&self, ctx: &FrameCtx) -> PaintPlan {
        let Some(front) = self.front.as_ref() else {
            return PaintPlan::Blank;
        };
        if !front.can_sample_as_fixed() {
            return PaintPlan::Blank;
        }
        let current = ViewParams::from_uniforms(&ctx.uniforms);
        let presented = front.presented(self.target_generation);
        fixed_placement(&presented, &current)
            .map(PaintPlan::Preview)
            .unwrap_or(PaintPlan::Blank)
    }

    fn coverage_input(
        &self,
        renderer: &yinhe_wgpu::InstanceRenderer,
        ctx: &FrameCtx,
        scene: &ViewParams,
    ) -> CoverageInput {
        let Some(front) = self.front.as_ref() else {
            return CoverageInput {
                has_frame: false,
                complete: false,
                doc_matches: false,
                target_matches: false,
                data_matches: false,
                style_matches: false,
                hidden_matches: false,
                layer_matches: false,
                scene_matches: false,
                valid_overlap: false,
                fully_covered: false,
            };
        };
        let layer = desired_layer(renderer, &ctx.uniforms, ctx.lod_enabled);
        let displayed = front.presented(self.target_generation);
        let doc_matches = displayed.content.doc_id == ctx.doc_id;
        let data_matches = displayed.content.data == ctx.version.data;
        let style_matches = displayed.content.style == ctx.version.style;
        let hidden_matches = displayed.content.hidden_hash == ctx.version.hidden_hash
            && displayed.content.hidden_empty == ctx.version.hidden_empty;
        let target_matches = displayed.current_target;
        let scene_matches = front.scene.bits_eq(scene);
        let layer_matches = front.matches_quality(layer);
        let has_horizontal = front.horizontal.is_some();
        let (valid_overlap, fully_covered) = if has_horizontal {
            let display_exists = front
                .active_canvas()
                .and_then(|canvas| canvas.display(&front.scene, &ctx.uniforms, ctx.frame.actual))
                .is_some()
                || front
                    .preview_canvas()
                    .and_then(|canvas| {
                        canvas.display(&front.scene, &ctx.uniforms, ctx.frame.actual)
                    })
                    .is_some();
            let covered = front.active_canvas().is_some_and(|canvas| {
                display_exists
                    && !canvas.has_pending()
                    && !canvas.pending_for(&front.scene, &ctx.uniforms, ctx.frame.actual)
            });
            (display_exists, covered)
        } else {
            match fixed_placement(&displayed, scene) {
                Some(placement) => (placement.has_valid_overlap(), placement.covers_valid_area()),
                None => (false, false),
            }
        };
        CoverageInput {
            has_frame: true,
            complete: displayed.content.complete,
            doc_matches,
            target_matches,
            data_matches,
            style_matches,
            hidden_matches,
            layer_matches,
            scene_matches,
            valid_overlap,
            fully_covered,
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

    pub(super) fn output(&mut self, paint: PaintPlan, repaint: bool) -> FrameOutput {
        let is_horizontal = matches!(paint, PaintPlan::Horizontal(_));
        if let PaintPlan::Horizontal(display) = &paint {
            let (left, right, ratio) = display.clamp_metrics();
            self.metrics.record_clamp_metrics(left, right, ratio);
            self.diag.clamp_left_px = self.diag.clamp_left_px.max(left);
            self.diag.clamp_right_px = self.diag.clamp_right_px.max(right);
            self.diag.clamp_ratio = self.diag.clamp_ratio.max(ratio);
        }
        let has_front = self.front.is_some();
        let has_detail = matches!(self.task, Some(RenderTask::Detail(_)));
        let has_swap = matches!(self.task, Some(RenderTask::WaitingSwap(_)));
        let has_horizontal = self.horizontal().is_some();
        let mut mask = 0u32;
        if has_front {
            mask |= 1;
        }
        if has_detail {
            mask |= 2;
        }
        if has_horizontal {
            mask |= 4;
        }
        if has_swap {
            mask |= 8;
        }
        if self.in_flight.is_some() {
            mask |= 16;
        }
        self.metrics.active_canvas_mask = mask;
        if let Some(at) = self.front_changed_at {
            let age = Instant::now().saturating_duration_since(at).as_secs_f64() * 1000.0;
            let age = if age.is_finite() { age as f32 } else { 0.0 };
            self.metrics.record_content_age(age);
        }
        let horizontal_pending_canvas = self
            .front
            .as_ref()
            .and_then(|front| front.active_canvas())
            .is_some_and(|canvas| canvas.has_pending());
        self.last_frame_had_pending = has_detail || has_swap || horizontal_pending_canvas;
        if matches!(paint, PaintPlan::Preview(_) | PaintPlan::Horizontal(_)) {
            let partial_info = self.front.as_ref().map(|front| {
                (
                    front.scene,
                    front.version,
                    front.quality,
                    front.active_canvas().is_some_and(|c| c.has_pending()),
                )
            });
            if let Some((front_scene, front_version, front_quality, active_pending)) = partial_info
            {
                let scene_exact = self
                    .prev_scene
                    .is_some_and(|scene| front_scene.bits_eq(&scene));
                let content_exact = self
                    .ctx
                    .as_ref()
                    .is_some_and(|ctx| front_version == ctx.version);
                let horizontal_partial = is_horizontal && active_pending;
                let partial = has_detail
                    || has_swap
                    || horizontal_partial
                    || front_quality == RenderedQuality::Partial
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
        }
        self.record_diag();
        FrameOutput { paint, repaint }
    }
}
