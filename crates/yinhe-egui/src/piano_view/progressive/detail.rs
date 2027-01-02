//! 单纹理普通渐进任务生命周期：整帧原地绘制与按预算分批补全。
//!
//! 该路径用于整帧重绘（数据变化/布局切换/摘要层切换/缩放），
//! 首批与清屏同提交；平移走循环寻址只补新增列。

use super::*;

impl ProgressiveState {
    pub(super) fn draw_full_to_front(
        &mut self,
        renderer: &mut yinhe_wgpu::InstanceRenderer,
        ctx: &FrameCtx,
        summary_level: Option<usize>,
        mut render_ctx: Option<&mut RenderContext>,
    ) -> bool {
        #[cfg(feature = "tracy")]
        let _draw_full_span = tracy_client::span!("PR::DrawFull");
        let (width, height) = ctx.frame.actual;
        if let Some(rc) = render_ctx.as_deref()
            && !rc.can_write_current_target(ctx.frame.generation, ctx.doc_id)
        {
            return false;
        }
        let preview = self
            .front
            .as_ref()
            .map(|front| front.presented(ctx.frame.generation))
            .filter(|preview| !preview.current_target);
        self.clear_horizontal();
        self.task = None;
        if let Some(rc) = render_ctx.as_deref_mut() {
            rc.release_back();
        }
        let layer = if let Some(level) = summary_level {
            let Some(layer) = renderer.draw_summary_forced(&ctx.target, width, height, level)
            else {
                self.clear_frame();
                self.legacy_fallback = true;
                return false;
            };
            layer
        } else {
            renderer.upload_uniforms(ctx.uniforms);
            let mut enc = ctx
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("progressive_full_frame"),
                });
            // 间接路径在 draw 内部提交命令；legacy 路径把命令写入 enc，
            // 由这里真实提交后再按实际结果发布。
            match renderer.draw(&mut enc, &ctx.target, width, height) {
                Some(layer) => layer,
                None => {
                    ctx.queue.submit(std::iter::once(enc.finish()));
                    yinhe_wgpu::ProgressiveLayer::Raw
                }
            }
        };
        self.frame_full_draw = true;
        self.metrics.full_redraws = self.metrics.full_redraws.saturating_add(1);
        self.note_texture_update();
        let job = RenderJob::from_ctx(ctx, layer);
        let frame = job.into_frame();
        let candidate = frame.presented(ctx.frame.generation);
        self.front = Some(frame);
        self.front_changed_at = Some(Instant::now());
        self.task = None;
        let chunks = renderer
            .progressive_visible_work(layer, &ctx.uniforms)
            .total_chunks;
        let gpu_timed = renderer.last_submit_gpu_timed();
        // 整帧绘制常在极小可见块上执行，固定提交延迟会严重高估每 chunk 成本；
        // 预算只由占满预算的渐进批次校准。
        self.watch_submit(ctx, chunks, false, gpu_timed, true);
        self.seed_horizontal(&job.uniforms, ctx.frame.actual, job.requested, job.uv_max);
        if let Some(rc) = render_ctx {
            let requested_doc_id = rc.document_id().unwrap_or(ctx.doc_id);
            let decision = crate::gpu_view::decide_adoption(&crate::gpu_view::AdoptionFacts {
                requested_doc_id,
                current_scene: ViewParams::from_uniforms(&job.uniforms),
                candidate: Some(candidate),
                preview,
            });
            rc.apply_presentation(decision);
        }
        true
    }

    pub(super) fn start_detail(
        &mut self,
        renderer: &mut yinhe_wgpu::InstanceRenderer,
        ctx: &FrameCtx,
        layer: yinhe_wgpu::ProgressiveLayer,
        work: yinhe_wgpu::ProgressiveWork,
        budget: u64,
        mut render_ctx: Option<&mut RenderContext>,
    ) -> bool {
        let selected_phase = ctx.selected_has_notes && renderer.progressive_has_selected_tracks();
        let phase = if selected_phase {
            yinhe_wgpu::ProgressivePhase::UnselectedOnly
        } else {
            yinhe_wgpu::ProgressivePhase::Both
        };
        let job = RenderJob::from_ctx(ctx, layer);
        let (horizontal_preview_ok, has_preview_canvas) =
            self.front.as_ref().map_or((false, false), |front| {
                let preview_ok =
                    front.active_canvas().is_some() && front.horizontal_invalidation(ctx).is_none();
                (preview_ok, front.preview_canvas().is_some())
            });
        // 旧前缓冲即使数据已过期也可作为渐进重建期间的重投影预览；
        // 只有布局身份不兼容或完全没有前缓冲时才显示空白。
        let front_preview_ok = has_preview_canvas
            || horizontal_preview_ok
            || matches!(self.paint_for_current(ctx), PaintPlan::Preview(_));
        // 有可复用旧画面时把渐进绘制藏到按需后缓冲，旧前缓冲原样显示并
        // 跟随最新视口重投影；连续缩放取消旧任务时 ensure_back_view 直接
        // 复用已有 back，不反复申请释放。
        let back_view = render_ctx.as_deref_mut().and_then(|rc| {
            if front_preview_ok {
                rc.ensure_back_view()
            } else {
                rc.release_back();
                None
            }
        });
        if let Some(back_view) = back_view {
            let demote = self.front.as_ref().and_then(|front| {
                let slot = front.horizontal.as_ref()?;
                slot.active.then_some(horizontal_preview_ok)
            });
            if let Some(demote) = demote {
                if demote {
                    if let Some(front) = self.front.as_mut()
                        && let Some(slot) = front.horizontal.as_mut()
                    {
                        slot.active = false;
                    }
                } else {
                    self.discard_horizontal_keeping_frame_valid();
                }
            }
            self.task = Some(RenderTask::Detail(DetailFill {
                job,
                target: back_view,
                visible: false,
                work,
                cursor: yinhe_wgpu::ProgressiveCursor::default(),
                selected_phase,
                phase,
            }));
            self.note_progressive_start();
            return self.render_detail_batch(renderer, ctx, true, budget);
        }
        let Some(rc) = render_ctx else {
            return false;
        };
        if !rc.can_write_current_target(ctx.frame.generation, ctx.doc_id) {
            return false;
        }
        let preview = self
            .front
            .as_ref()
            .map(|front| front.presented(ctx.frame.generation))
            .filter(|preview| !preview.current_target);
        rc.release_back();
        self.clear_horizontal();
        let mut partial_front = job.into_frame();
        partial_front.quality = RenderedQuality::Partial;
        self.front = Some(partial_front);
        self.task = Some(RenderTask::Detail(DetailFill {
            job,
            target: ctx.target.clone(),
            visible: true,
            work,
            cursor: yinhe_wgpu::ProgressiveCursor::default(),
            selected_phase,
            phase,
        }));
        self.front_changed_at = Some(Instant::now());
        self.note_progressive_start();
        let rendered = self.render_detail_batch(renderer, ctx, true, budget);
        if rendered {
            let candidate = self
                .front
                .as_ref()
                .map(|front| front.presented(ctx.frame.generation));
            let requested_doc_id = rc.document_id().unwrap_or(ctx.doc_id);
            let decision = crate::gpu_view::decide_adoption(&crate::gpu_view::AdoptionFacts {
                requested_doc_id,
                current_scene: ViewParams::from_uniforms(&ctx.uniforms),
                candidate,
                preview,
            });
            rc.apply_presentation(decision);
        }
        rendered
    }

    pub(super) fn pump_detail(
        &mut self,
        renderer: &mut yinhe_wgpu::InstanceRenderer,
        ctx: &FrameCtx,
        budget: u64,
    ) -> bool {
        self.render_detail_batch(renderer, ctx, false, budget)
    }

    /// 推进一批原地渐进绘制；`clear_target` 为 true 时首屏由同一 RenderPass
    /// 的清空 + 静态层 + 首批完成，不再有单独的纯清空提交。
    fn render_detail_batch(
        &mut self,
        renderer: &mut yinhe_wgpu::InstanceRenderer,
        ctx: &FrameCtx,
        clear_target: bool,
        budget: u64,
    ) -> bool {
        #[cfg(feature = "tracy")]
        let _draw_detail_span = tracy_client::span!("PR::DrawDetail");
        let (width, height) = ctx.frame.actual;
        let mut detail = match self.task.take() {
            Some(RenderTask::Detail(detail)) => detail,
            other => {
                self.task = other;
                return false;
            }
        };
        let selected_phase = detail.selected_phase;
        let visible = detail.visible;
        let layer = detail.job.layer;
        let phase = detail.phase;
        let job = detail.job;
        let uniforms = job.uniforms;
        let segments = detail.work.next_batch(&mut detail.cursor, budget);
        let cursor_done = detail.cursor.is_finished(&detail.work);
        let switch_to_selected =
            cursor_done && selected_phase && phase == yinhe_wgpu::ProgressivePhase::UnselectedOnly;
        let finish = cursor_done && !switch_to_selected;
        let chunks: u64 = segments.iter().map(|s| u64::from(s.chunks)).sum();

        renderer.upload_uniforms(uniforms);
        let ok = if clear_target {
            renderer.render_progressive_first_batch_phase(
                &detail.target,
                width,
                height,
                &uniforms,
                layer,
                &segments,
                phase,
                finish,
            )
        } else {
            renderer.render_progressive_batch_phase(
                &detail.target,
                width,
                height,
                &uniforms,
                layer,
                &segments,
                phase,
                finish,
            )
        };
        if !ok {
            self.clear_frame();
            self.legacy_fallback = true;
            return false;
        }
        if !segments.is_empty() {
            self.note_texture_update();
        } else if clear_target {
            self.note_clear_only_frame();
        }
        let gpu_timed = renderer.last_submit_gpu_timed();
        // 只有真正用满当前预算的批次才用于校准；pump 的时间窗截断小批次
        // 不参与 EWMA，避免固定完成延迟把小批次算成高每 chunk 成本。
        // 支持时间戳的设备只接受带时间戳批次的纯 GPU 耗时；本批因时间戳
        // 查询正忙而未计时时跳过，绝不退回可能混入队列上传的完成延迟。
        let update_budget = !segments.is_empty()
            && chunks >= self.budget_chunks()
            && (gpu_timed || !renderer.supports_gpu_timestamps());
        if finish {
            if !visible {
                // 隐藏渐进完成：先等最后一批 GPU 完成，再由 UI 线程校验并
                // 交换 front/back；本帧继续显示旧前缓冲，不提前宣告完成。
                self.task = Some(RenderTask::WaitingSwap(SwapPending {
                    job,
                    target_generation: ctx.frame.generation,
                }));
                self.watch_submit(ctx, chunks, update_budget, gpu_timed, false);
                return true;
            }
            self.front = Some(job.into_frame());
            self.front_changed_at = Some(Instant::now());
            self.seed_horizontal(&uniforms, (width, height), job.requested, job.uv_max);
            self.watch_submit(ctx, chunks, update_budget, gpu_timed, false);
            if !job.scene.bits_eq(&ViewParams::from_uniforms(&ctx.uniforms)) {
                self.placed_after_detail = true;
            }
            return true;
        }
        if switch_to_selected {
            detail.phase = yinhe_wgpu::ProgressivePhase::SelectedOnly;
            detail.cursor = yinhe_wgpu::ProgressiveCursor::default();
        }
        self.task = Some(RenderTask::Detail(detail));
        self.watch_submit(ctx, chunks, update_budget, gpu_timed, false);
        true
    }
}
