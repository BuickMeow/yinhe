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
        force_summary: bool,
        level: usize,
        render_ctx: Option<&mut RenderContext>,
    ) -> bool {
        #[cfg(feature = "tracy")]
        let _draw_full_span = tracy_client::span!("PR::DrawFull");
        let (width, height) = ctx.actual;
        self.horizontal = None;
        self.preview_horizontal = None;
        self.swap_pending = None;
        if let Some(rc) = render_ctx {
            rc.release_back();
        }
        let ok = if force_summary {
            renderer.draw_summary_forced(&ctx.target, width, height, level)
        } else {
            renderer.upload_uniforms(ctx.uniforms);
            let mut enc = ctx
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("progressive_full_frame"),
                });
            // 间接路径在 draw 内部提交命令；legacy 路径把命令写入 enc。
            renderer.draw(&mut enc, &ctx.target, width, height);
            true
        };
        if !ok {
            self.front = None;
            self.detail = None;
            self.preview_horizontal = None;
            self.legacy_fallback = true;
            return false;
        }
        self.frame_full_draw = true;
        self.diag_full_redraws = self.diag_full_redraws.saturating_add(1);
        self.note_texture_update();
        let quality = if force_summary {
            RenderedQuality::Summary(level)
        } else {
            match renderer.lod_block() {
                Some(block) => match SUMMARY_BLOCK_TICKS.iter().position(|&b| b == block) {
                    Some(i) => RenderedQuality::Summary(i),
                    None => RenderedQuality::Raw,
                },
                None => RenderedQuality::Raw,
            }
        };
        let scene = SceneKey::new(&ctx.uniforms);
        self.front = Some(FrontInfo {
            content_sig: ctx.content_sig,
            data_sig: ctx.data_sig,
            style_sig: ctx.style_sig,
            scene,
            quality,
            uv_max: ctx.uv_max,
        });
        self.front_changed_at = Some(Instant::now());
        self.detail = None;
        let layer = match quality {
            RenderedQuality::Raw | RenderedQuality::Partial => yinhe_wgpu::ProgressiveLayer::Raw,
            RenderedQuality::Summary(i) => yinhe_wgpu::ProgressiveLayer::Summary(i),
        };
        let chunks = renderer
            .progressive_visible_work(layer, &ctx.uniforms)
            .total_chunks;
        let gpu_timed = renderer.last_submit_gpu_timed();
        // 整帧绘制常在极小可见块上执行，固定提交延迟会严重高估每 chunk 成本；
        // 预算只由占满预算的渐进批次校准。
        self.watch_submit(ctx, chunks, false, gpu_timed, true);
        self.seed_horizontal(
            &ctx.uniforms,
            ctx.actual,
            ctx.requested_physical,
            ctx.uv_max,
            ctx.content_sig,
            ctx.data_sig,
            ctx.style_sig,
            quality,
        );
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
        let scene = SceneKey::new(&ctx.uniforms);
        let horizontal_preview_ok = self.horizontal.as_ref().is_some_and(|c| {
            c.data_sig == ctx.data_sig
                && c.content_sig == ctx.content_sig
                && c.layout_compatible(&ctx.uniforms, ctx.actual)
        });
        let front_preview_ok = self
            .front
            .as_ref()
            .is_some_and(|f| f.data_sig == ctx.data_sig)
            && (self.preview_horizontal.is_some()
                || horizontal_preview_ok
                || matches!(
                    self.paint_for_current(ctx.data_sig, &scene, ctx),
                    PaintPlan::Preview(_)
                ));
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
            if self.preview_horizontal.is_none() && horizontal_preview_ok {
                self.preview_horizontal = self.horizontal.take();
            }
            self.horizontal = None;
            self.detail = Some(DetailFill {
                content_sig: ctx.content_sig,
                data_sig: ctx.data_sig,
                style_sig: ctx.style_sig,
                scene,
                uniforms: ctx.uniforms,
                uv_max: ctx.uv_max,
                requested: ctx.requested_physical,
                target: back_view,
                visible: false,
                layer,
                work,
                cursor: yinhe_wgpu::ProgressiveCursor::default(),
                selected_phase,
                phase,
            });
            self.note_progressive_start();
            return self.render_detail_batch(renderer, ctx, true, budget);
        }
        if let Some(rc) = render_ctx {
            rc.release_back();
        }
        self.preview_horizontal = None;
        self.front = Some(FrontInfo {
            content_sig: ctx.content_sig,
            data_sig: ctx.data_sig,
            style_sig: ctx.style_sig,
            scene,
            quality: RenderedQuality::Partial,
            uv_max: ctx.uv_max,
        });
        self.horizontal = None;
        self.detail = Some(DetailFill {
            content_sig: ctx.content_sig,
            data_sig: ctx.data_sig,
            style_sig: ctx.style_sig,
            scene,
            uniforms: ctx.uniforms,
            uv_max: ctx.uv_max,
            requested: ctx.requested_physical,
            target: ctx.target.clone(),
            visible: true,
            layer,
            work,
            cursor: yinhe_wgpu::ProgressiveCursor::default(),
            selected_phase,
            phase,
        });
        self.front_changed_at = Some(Instant::now());
        self.note_progressive_start();
        self.render_detail_batch(renderer, ctx, true, budget)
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
        let (width, height) = ctx.actual;
        let Some(mut detail) = self.detail.take() else {
            return false;
        };
        let selected_phase = detail.selected_phase;
        let visible = detail.visible;
        let layer = detail.layer;
        let phase = detail.phase;
        let anchor_scene = detail.scene;
        let anchor_uv_max = detail.uv_max;
        let uniforms = detail.uniforms;
        let requested = detail.requested;
        let content_sig = detail.content_sig;
        let data_sig = detail.data_sig;
        let style_sig = detail.style_sig;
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
            self.detail = None;
            self.front = None;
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
        let update_budget = !segments.is_empty() && chunks >= self.budget_chunks();
        if finish {
            let quality = match layer {
                yinhe_wgpu::ProgressiveLayer::Raw => RenderedQuality::Raw,
                yinhe_wgpu::ProgressiveLayer::Summary(level) => RenderedQuality::Summary(level),
            };
            self.detail = None;
            if !visible {
                // 隐藏渐进完成：先等最后一批 GPU 完成，再由 UI 线程校验并
                // 交换 front/back；本帧继续显示旧前缓冲，不提前宣告完成。
                self.swap_pending = Some(SwapPending {
                    content_sig,
                    data_sig,
                    style_sig,
                    scene: anchor_scene,
                    uniforms,
                    uv_max: anchor_uv_max,
                    requested,
                    layer,
                    target_generation: ctx.generation,
                });
                self.watch_submit(ctx, chunks, update_budget, gpu_timed, false);
                return true;
            }
            self.front = Some(FrontInfo {
                content_sig,
                data_sig,
                style_sig,
                scene: anchor_scene,
                quality,
                uv_max: anchor_uv_max,
            });
            self.front_changed_at = Some(Instant::now());
            self.seed_horizontal(
                &uniforms,
                (width, height),
                requested,
                anchor_uv_max,
                content_sig,
                data_sig,
                style_sig,
                quality,
            );
            self.watch_submit(ctx, chunks, update_budget, gpu_timed, false);
            if !anchor_scene.eq_bits(&SceneKey::new(&ctx.uniforms)) {
                self.placed_after_detail = true;
            }
            return true;
        }
        if switch_to_selected {
            detail.phase = yinhe_wgpu::ProgressivePhase::SelectedOnly;
            detail.cursor = yinhe_wgpu::ProgressiveCursor::default();
        }
        self.detail = Some(detail);
        self.watch_submit(ctx, chunks, update_budget, gpu_timed, false);
        true
    }
}
