//! 单纹理渐进任务生命周期：整帧原地绘制与按帧预算分批补全。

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
        self.horizontal = None;
        self.horizontal_zoom = None;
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
        });
        self.front_changed_at = Some(Instant::now());
        self.detail = None;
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
        self.watch_submit(req.render_ctx, chunks, chunks > 0, gpu_timed, true);
        self.seed_horizontal(
            req.uniforms,
            (width, height),
            req.requested_physical,
            uv_max,
            req.content_sig,
            req.data_sig,
            quality,
        );
        let paint = self.plan_for_front(req.data_sig, &req);
        self.output(paint, false)
    }

    /// 清空当前单纹理并在同一提交中绘制静态层与首批音符，启动原地渐进补全。
    fn start_detail(
        &mut self,
        req: FrameRequest<'_>,
        scene: SceneKey,
        uv_max: (f32, f32),
        layer: yinhe_wgpu::ProgressiveLayer,
        work: yinhe_wgpu::ProgressiveWork,
    ) -> FrameOutput {
        let selected_phase =
            req.selected_has_notes && req.renderer.progressive_has_selected_tracks();
        let phase = if selected_phase {
            yinhe_wgpu::ProgressivePhase::UnselectedOnly
        } else {
            yinhe_wgpu::ProgressivePhase::Both
        };
        self.front = Some(FrontInfo {
            content_sig: req.content_sig,
            data_sig: req.data_sig,
            scene,
            quality: RenderedQuality::Partial,
            uv_max,
        });
        self.horizontal = None;
        self.horizontal_zoom = None;
        self.detail = Some(DetailFill {
            content_sig: req.content_sig,
            data_sig: req.data_sig,
            scene,
            uniforms: *req.uniforms,
            uv_max,
            requested: req.requested_physical,
            layer,
            work,
            cursor: yinhe_wgpu::ProgressiveCursor::default(),
            selected_phase,
            phase,
        });
        self.front_changed_at = Some(Instant::now());
        self.note_progressive_start();
        self.render_detail_batch(req, true)
    }

    pub(super) fn start_summary_detail(
        &mut self,
        req: FrameRequest<'_>,
        scene: SceneKey,
        uv_max: (f32, f32),
        level: usize,
        overview_work: yinhe_wgpu::ProgressiveWork,
    ) -> FrameOutput {
        self.start_detail(
            req,
            scene,
            uv_max,
            yinhe_wgpu::ProgressiveLayer::Summary(level),
            overview_work,
        )
    }

    pub(super) fn start_raw_detail(
        &mut self,
        req: FrameRequest<'_>,
        scene: SceneKey,
        uv_max: (f32, f32),
        raw_work: yinhe_wgpu::ProgressiveWork,
    ) -> FrameOutput {
        self.start_detail(
            req,
            scene,
            uv_max,
            yinhe_wgpu::ProgressiveLayer::Raw,
            raw_work,
        )
    }

    pub(super) fn advance_detail(&mut self, req: FrameRequest<'_>) -> FrameOutput {
        self.render_detail_batch(req, false)
    }

    /// 推进一批原地渐进绘制；`clear_target` 为 true 时首屏由同一 RenderPass
    /// 的清空 + 静态层 + 首批完成，不再有单独的纯清空提交。
    fn render_detail_batch(&mut self, req: FrameRequest<'_>, clear_target: bool) -> FrameOutput {
        let (width, height) = req.render_ctx.actual_size();
        let budget = self.budget_chunks();
        let Some(mut detail) = self.detail.take() else {
            return self.output(PaintPlan::Blank, true);
        };
        let selected_phase = detail.selected_phase;
        let layer = detail.layer;
        let phase = detail.phase;
        let anchor_scene = detail.scene;
        let anchor_uv_max = detail.uv_max;
        let segments = detail.work.next_batch(&mut detail.cursor, budget);
        let cursor_done = detail.cursor.is_finished(&detail.work);
        let switch_to_selected =
            cursor_done && selected_phase && phase == yinhe_wgpu::ProgressivePhase::UnselectedOnly;
        let finish = cursor_done && !switch_to_selected;
        let uniforms = detail.uniforms;
        let requested = detail.requested;
        let content_sig = detail.content_sig;
        let data_sig = detail.data_sig;
        let chunks: u64 = segments.iter().map(|s| u64::from(s.chunks)).sum();

        // 批次必须始终按锚定视口绘制：调用方每帧已上传当前视口 uniforms，
        // 单纹理原地补全期间若直接沿用会把锚定批次画成当前视口，重投影后错位。
        req.renderer.upload_uniforms(uniforms);
        let target_view = req.render_ctx.preview_view().clone();
        let ok = if clear_target {
            req.renderer.render_progressive_first_batch_phase(
                &target_view,
                width,
                height,
                &uniforms,
                layer,
                &segments,
                phase,
                finish,
            )
        } else {
            req.renderer.render_progressive_batch_phase(
                &target_view,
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
            return FrameOutput {
                paint: PaintPlan::LegacyDraw,
                repaint: false,
            };
        }
        if !segments.is_empty() {
            self.note_texture_update();
        } else if clear_target {
            self.note_clear_only_frame();
        }
        if finish {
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
            });
            self.detail = None;
            self.front_changed_at = Some(Instant::now());
            self.seed_horizontal(
                &uniforms,
                (width, height),
                requested,
                anchor_uv_max,
                content_sig,
                data_sig,
                quality,
            );
            let gpu_timed = req.renderer.last_submit_gpu_timed();
            self.watch_submit(req.render_ctx, chunks, chunks > 0, gpu_timed, false);
            let current_scene = SceneKey::new(req.uniforms);
            let paint = self.paint_for_current(data_sig, &current_scene, &req);
            let scene_moved = !anchor_scene.eq_bits(&current_scene);
            let repaint = matches!(layer, yinhe_wgpu::ProgressiveLayer::Summary(_)) || scene_moved;
            return self.output(paint, repaint);
        }
        if switch_to_selected {
            detail.phase = yinhe_wgpu::ProgressivePhase::SelectedOnly;
            detail.cursor = yinhe_wgpu::ProgressiveCursor::default();
        }
        self.detail = Some(detail);
        let gpu_timed = req.renderer.last_submit_gpu_timed();
        self.watch_submit(req.render_ctx, chunks, chunks > 0, gpu_timed, false);
        let current_scene = SceneKey::new(req.uniforms);
        let on_plane = self.paint_for_current(data_sig, &current_scene, &req);
        self.output(on_plane, true)
    }
}
