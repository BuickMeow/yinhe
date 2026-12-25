//! 渐进任务生命周期：整帧/摘要概览/原始层/摘要分批的启动与推进。

use super::*;

impl ProgressiveState {
    pub(super) fn draw_full_to_front(
        &mut self,
        req: FrameRequest<'_>,
        scene: SceneKey,
        uv_max: (f32, f32),
        force_summary: bool,
        level: usize,
    ) -> FrameOutput {
        let (width, height) = req.render_ctx.actual_size();
        let target = req.render_ctx.preview_view().clone();
        let ok = if force_summary {
            req.renderer
                .draw_summary_forced(&target, width, height, level)
        } else {
            let mut enc =
                req.render_ctx
                    .device()
                    .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                        label: Some("progressive_full_frame"),
                    });
            req.renderer.draw(&mut enc, &target, width, height);
            true
        };
        if !ok {
            self.front = None;
            self.detail = None;
            return FrameOutput {
                paint: PaintPlan::LegacyDraw,
                repaint: false,
            };
        }
        self.diag_full_redraws = self.diag_full_redraws.saturating_add(1);
        self.note_texture_update();
        let quality = if force_summary {
            RenderedQuality::Summary(level)
        } else {
            match req.renderer.lod_block() {
                Some(block) => match SUMMARY_BLOCK_TICKS.iter().position(|&b| b == block) {
                    Some(i) => RenderedQuality::Summary(i),
                    None => RenderedQuality::Raw,
                },
                None => RenderedQuality::Raw,
            }
        };
        self.front = Some(FrontInfo {
            content_sig: req.content_sig,
            data_sig: req.data_sig,
            scene,
            quality,
            uv_max,
            uniforms: *req.uniforms,
            in_ring: false,
        });
        self.detail = None;
        self.ring.reset();
        self.ring_pending = None;
        let chunks = req
            .renderer
            .progressive_visible_work(
                match quality {
                    RenderedQuality::Raw | RenderedQuality::Partial => {
                        yinhe_wgpu::ProgressiveLayer::Raw
                    }
                    RenderedQuality::Summary(i) => yinhe_wgpu::ProgressiveLayer::Summary(i),
                },
                req.uniforms,
            )
            .total_chunks;
        let gpu_timed = req.renderer.last_submit_gpu_timed();
        self.watch_submit(req.render_ctx, chunks, chunks > 0, gpu_timed);
        let paint = self.plan_for_front(req.data_sig, &req);
        self.output(paint, false)
    }

    pub(super) fn start_overview_and_detail(
        &mut self,
        req: FrameRequest<'_>,
        scene: SceneKey,
        uv_max: (f32, f32),
        level: usize,
        raw_work: yinhe_wgpu::ProgressiveWork,
    ) -> FrameOutput {
        let (width, height) = req.render_ctx.actual_size();
        let back_view = req.render_ctx.ensure_back_view();
        if !req
            .renderer
            .draw_summary_forced(&back_view, width, height, level)
        {
            return self.draw_full_to_front(req, scene, uv_max, false, 0);
        }
        self.diag_full_redraws = self.diag_full_redraws.saturating_add(1);
        self.note_texture_update();
        req.render_ctx.swap_front_back();
        self.front = Some(FrontInfo {
            content_sig: req.content_sig,
            data_sig: req.data_sig,
            scene,
            quality: RenderedQuality::Summary(level),
            uv_max,
            uniforms: *req.uniforms,
            in_ring: false,
        });
        self.detail = None;
        self.ring.reset();
        self.ring_pending = None;

        // 把刚换到后缓冲的旧前缓冲清空并画静态层，作为原始层渐进补全目标。
        // 无论视口是否仍在移动都立即启动任务，由后续帧持续推进，避免饥饿。
        let back_view = req.render_ctx.ensure_back_view();
        req.renderer
            .clear_progressive_target(&back_view, width, height);
        let selected_phase =
            req.selected_has_notes && req.renderer.progressive_has_selected_tracks();
        let phase = if selected_phase {
            yinhe_wgpu::ProgressivePhase::UnselectedOnly
        } else {
            yinhe_wgpu::ProgressivePhase::Both
        };
        self.detail = Some(DetailFill {
            content_sig: req.content_sig,
            data_sig: req.data_sig,
            scene,
            uniforms: *req.uniforms,
            uv_max,
            layer: yinhe_wgpu::ProgressiveLayer::Raw,
            work: raw_work,
            cursor: yinhe_wgpu::ProgressiveCursor::default(),
            visible: false,
            selected_phase,
            phase,
        });
        // 概览 + 清屏提交都很轻，但同样登记完成回调，与后续批次共用在途闸门。
        let overview_chunks = req
            .renderer
            .progressive_visible_work(yinhe_wgpu::ProgressiveLayer::Summary(level), req.uniforms)
            .total_chunks;
        let gpu_timed = req.renderer.last_submit_gpu_timed();
        self.watch_submit(
            req.render_ctx,
            overview_chunks,
            overview_chunks > 0,
            gpu_timed,
        );
        let paint = self.plan_for_front(req.data_sig, &req);
        self.output(paint, true)
    }

    /// 摘要概览本身超出帧预算时也拆批：有可复用旧画面时在后缓冲补全，
    /// 否则直接分帧填到前缓冲，避免一次提交超大摘要整帧。
    #[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
    pub(super) fn start_summary_detail(
        &mut self,
        req: FrameRequest<'_>,
        scene: SceneKey,
        uv_max: (f32, f32),
        level: usize,
        overview_work: yinhe_wgpu::ProgressiveWork,
        on_plane: PaintPlan,
    ) -> FrameOutput {
        let (width, height) = req.render_ctx.actual_size();
        let keep_preview = matches!(
            on_plane,
            PaintPlan::Preview(_) | PaintPlan::Ring(_) | PaintPlan::RingPlaced(_)
        ) && self
            .front
            .as_ref()
            .is_some_and(|f| f.data_sig == req.data_sig);
        let visible = !keep_preview;
        if visible {
            let front_view = req.render_ctx.preview_view().clone();
            req.renderer
                .clear_progressive_target(&front_view, width, height);
            self.front = Some(FrontInfo {
                content_sig: req.content_sig,
                data_sig: req.data_sig,
                scene,
                quality: RenderedQuality::Partial,
                uv_max,
                uniforms: *req.uniforms,
                in_ring: false,
            });
            self.ring.reset();
            self.ring_pending = None;
        } else {
            let back_view = req.render_ctx.ensure_back_view();
            req.renderer
                .clear_progressive_target(&back_view, width, height);
        }
        let selected_phase =
            req.selected_has_notes && req.renderer.progressive_has_selected_tracks();
        let phase = if selected_phase {
            yinhe_wgpu::ProgressivePhase::UnselectedOnly
        } else {
            yinhe_wgpu::ProgressivePhase::Both
        };
        self.detail = Some(DetailFill {
            content_sig: req.content_sig,
            data_sig: req.data_sig,
            scene,
            uniforms: *req.uniforms,
            uv_max,
            layer: yinhe_wgpu::ProgressiveLayer::Summary(level),
            work: overview_work,
            cursor: yinhe_wgpu::ProgressiveCursor::default(),
            visible,
            selected_phase,
            phase,
        });
        let paint = self.plan_for_front(req.data_sig, &req);
        self.output(paint, true)
    }

    /// 开始原始层渐进补全：有可复用的当前画面时在隐藏后缓冲构建，绝不
    /// 清空前缓冲；只有完全没有可用画面时才直接填到可见前缓冲。
    pub(super) fn start_raw_detail(
        &mut self,
        req: FrameRequest<'_>,
        scene: SceneKey,
        uv_max: (f32, f32),
        raw_work: yinhe_wgpu::ProgressiveWork,
        on_plane: PaintPlan,
    ) -> FrameOutput {
        let (width, height) = req.render_ctx.actual_size();
        let keep_preview = matches!(
            on_plane,
            PaintPlan::Preview(_) | PaintPlan::Ring(_) | PaintPlan::RingPlaced(_)
        ) && self
            .front
            .as_ref()
            .is_some_and(|f| f.data_sig == req.data_sig);
        let visible = !keep_preview;
        if visible {
            let front_view = req.render_ctx.preview_view().clone();
            req.renderer
                .clear_progressive_target(&front_view, width, height);
            self.front = Some(FrontInfo {
                content_sig: req.content_sig,
                data_sig: req.data_sig,
                scene,
                quality: RenderedQuality::Partial,
                uv_max,
                uniforms: *req.uniforms,
                in_ring: false,
            });
            self.ring.reset();
            self.ring_pending = None;
        } else {
            let back_view = req.render_ctx.ensure_back_view();
            req.renderer
                .clear_progressive_target(&back_view, width, height);
        }
        let selected_phase =
            req.selected_has_notes && req.renderer.progressive_has_selected_tracks();
        let phase = if selected_phase {
            yinhe_wgpu::ProgressivePhase::UnselectedOnly
        } else {
            yinhe_wgpu::ProgressivePhase::Both
        };
        self.detail = Some(DetailFill {
            content_sig: req.content_sig,
            data_sig: req.data_sig,
            scene,
            uniforms: *req.uniforms,
            uv_max,
            layer: yinhe_wgpu::ProgressiveLayer::Raw,
            work: raw_work,
            cursor: yinhe_wgpu::ProgressiveCursor::default(),
            visible,
            selected_phase,
            phase,
        });
        let paint = self.plan_for_front(req.data_sig, &req);
        self.output(paint, true)
    }

    pub(super) fn advance_detail(&mut self, req: FrameRequest<'_>) -> FrameOutput {
        let (width, height) = req.render_ctx.actual_size();
        let budget = self.budget_chunks();
        let Some(detail) = self.detail.as_mut() else {
            return self.output(PaintPlan::Blank, true);
        };
        let selected_phase = detail.selected_phase;
        let visible = detail.visible;
        let layer = detail.layer;
        let phase = detail.phase;
        let anchor_scene = detail.scene;
        let anchor_uv_max = detail.uv_max;
        let anchor_uniforms = detail.uniforms;
        let segments = detail.work.next_batch(&mut detail.cursor, budget);
        let cursor_done = detail.cursor.is_finished(&detail.work);
        let switch_to_selected =
            cursor_done && selected_phase && phase == yinhe_wgpu::ProgressivePhase::UnselectedOnly;
        let finish = cursor_done && !switch_to_selected;
        let uniforms = detail.uniforms;
        let content_sig = detail.content_sig;
        let data_sig = detail.data_sig;
        let chunks: u64 = segments.iter().map(|s| u64::from(s.chunks)).sum();

        let target_view = if visible {
            req.render_ctx.preview_view().clone()
        } else {
            req.render_ctx.ensure_back_view()
        };
        let ok = req.renderer.render_progressive_batch_phase(
            &target_view,
            width,
            height,
            &uniforms,
            layer,
            &segments,
            phase,
            finish,
        );
        if !ok {
            self.detail = None;
            return FrameOutput {
                paint: PaintPlan::LegacyDraw,
                repaint: false,
            };
        }
        if !segments.is_empty() {
            self.note_texture_update();
        }
        if finish {
            if !visible {
                req.render_ctx.swap_front_back();
            }
            let quality = match layer {
                yinhe_wgpu::ProgressiveLayer::Raw => RenderedQuality::Raw,
                yinhe_wgpu::ProgressiveLayer::Summary(level) => RenderedQuality::Summary(level),
            };
            self.front = Some(FrontInfo {
                content_sig,
                data_sig,
                scene: anchor_scene,
                quality,
                uv_max: anchor_uv_max,
                uniforms: anchor_uniforms,
                in_ring: false,
            });
            self.detail = None;
            self.ring.reset();
            self.ring_pending = None;
            let gpu_timed = req.renderer.last_submit_gpu_timed();
            self.watch_submit(req.render_ctx, chunks, chunks > 0, gpu_timed);
            let current_scene = SceneKey::new(req.uniforms);
            let paint = self.paint_for_current(data_sig, &current_scene, &req);
            let scene_moved = !anchor_scene.eq_bits(&current_scene);
            let repaint = matches!(layer, yinhe_wgpu::ProgressiveLayer::Summary(_)) || scene_moved;
            return self.output(paint, repaint);
        }
        if switch_to_selected && let Some(detail) = self.detail.as_mut() {
            detail.phase = yinhe_wgpu::ProgressivePhase::SelectedOnly;
            detail.cursor = yinhe_wgpu::ProgressiveCursor::default();
        }
        let gpu_timed = req.renderer.last_submit_gpu_timed();
        self.watch_submit(req.render_ctx, chunks, chunks > 0, gpu_timed);
        let current_scene = SceneKey::new(req.uniforms);
        let on_plane = self.paint_for_current(data_sig, &current_scene, &req);
        self.output(on_plane, true)
    }
}
