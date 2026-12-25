//! 渐进调度主流程与小工具：帧入口、前缓冲合成计划、预算查询。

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
        self.in_flight = None;
        self.prev_scene = None;
        self.ring.reset();
        self.ring_pending = None;
    }

    /// 完整一帧：传入当前视图/内容，完成必要的渐进提交，返回覆盖层绘制计划。
    pub(crate) fn frame(&mut self, mut req: FrameRequest<'_>) -> FrameOutput {
        // 先轮询设备，让完成回调推进；只在 GPU Cull 间接绘制路径启用。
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
            self.prev_scene = None;
            self.ring.reset();
            self.ring_pending = None;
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
        self.prev_scene = Some(scene);

        // 数据变化（编辑/显隐/切文档/LOD 开关）后旧音符几何立即失效，绝不允许
        // 把旧内容贴到新视口上；只有幽灵/选区等样式变化时保留旧画面作忙时兜底。
        if self
            .front
            .as_ref()
            .is_some_and(|f| f.content_sig != req.content_sig && f.data_sig != req.data_sig)
        {
            self.front = None;
            self.ring.reset();
            self.ring_pending = None;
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
        let desired_quality = match natural_summary {
            Some(level) => RenderedQuality::Summary(level),
            None => RenderedQuality::Raw,
        };
        // 环形增量：内容/布局兼容的平移只补新增条带；同一视口重复帧零 GPU 工作。
        if self.detail.is_none()
            && let Some(out) = self.try_incremental_pan(&mut req, desired_quality)
        {
            return out;
        }
        // 环形前缓冲遇到缩放时保留旧环画面作重投影预览，由常规渐进路径在
        // 后缓冲补全精确画面后替换；仅布局/内容不兼容且无法重投影时丢弃。
        if self.detail.is_none() && self.front.as_ref().is_some_and(|f| f.in_ring) {
            let current = ViewParams::from_uniforms(req.uniforms);
            let front = *self.front.as_ref().expect("checked above");
            let can_preview =
                front.scene.eq_bits(&scene) || front.scene.view.transform_compatible(&current);
            if !can_preview
                || front.data_sig != req.data_sig
                || front.content_sig != req.content_sig
            {
                if busy {
                    let on_plane = self.paint_for_current(req.data_sig, &scene, &req);
                    return self.output(on_plane, true);
                }
                self.ring.reset();
                self.ring_pending = None;
                self.front = None;
            }
        }
        let ring_needs_exact = self.front.as_ref().is_some_and(|f| f.in_ring)
            && self.ring.needs_exact_correction(req.uniforms);
        let front_exact = !ring_needs_exact
            && self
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
            let fits = summary_work.total_chunks == 0
                || (summary_work.total_chunks as f64) <= self.budget_chunks() as f64;
            if busy {
                return self.output(on_plane, true);
            }
            if fits {
                return self.draw_full_to_front(req, scene, uv_max, true, level);
            }
            return self.start_summary_detail(req, scene, uv_max, level, summary_work, on_plane);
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

        // 没有任何可用的当前画面：判断原始层工作量，决定直接画还是概览/可见分批。
        let raw_work = req
            .renderer
            .progressive_visible_work(yinhe_wgpu::ProgressiveLayer::Raw, req.uniforms);
        let raw_fits = raw_work.total_chunks == 0
            || (raw_work.total_chunks as f64) <= self.budget_chunks() as f64;

        if raw_fits {
            if busy {
                return self.output(on_plane, true);
            }
            // 原始层本身在预算内：沿用整帧绘制。
            return self.draw_full_to_front(req, scene, uv_max, false, 0);
        }
        if busy {
            return self.output(on_plane, true);
        }

        // 只有 LOD 开启且存在已就绪摘要时，才把摘要当作过渡概览；关闭 LOD
        // 不阻止原始层分批补全（两者语义解耦）。
        let overview_level = if req.lod_enabled {
            req.renderer
                .pick_progressive_overview_level(req.uniforms, self.budget_chunks())
        } else {
            None
        };

        if let Some(level) = overview_level {
            // 当前前缓冲已经是本视图的完整摘要概览：直接开始补原始层。
            if front_exact
                && self
                    .front
                    .as_ref()
                    .is_some_and(|f| f.quality == RenderedQuality::Summary(level))
            {
                return self.start_raw_detail(req, scene, uv_max, raw_work, on_plane);
            }
            let overview_work = req.renderer.progressive_visible_work(
                yinhe_wgpu::ProgressiveLayer::Summary(level),
                req.uniforms,
            );
            let overview_fits = overview_work.total_chunks == 0
                || (overview_work.total_chunks as f64) <= self.budget_chunks() as f64;
            if overview_fits {
                return self.start_overview_and_detail(req, scene, uv_max, level, raw_work);
            }
            return self.start_summary_detail(req, scene, uv_max, level, overview_work, on_plane);
        }

        // 无摘要可作概览（LOD 关闭或摘要未就绪）：原始层可见渐进补全。
        // 仅幽灵/选区样式变化时沿用整帧更新，避免样式变化每帧清空重画原始层。
        let style_only = self
            .front
            .as_ref()
            .is_some_and(|f| f.data_sig == req.data_sig && f.content_sig != req.content_sig);
        if style_only {
            if busy {
                return self.output(on_plane, true);
            }
            return self.draw_full_to_front(req, scene, uv_max, false, 0);
        }
        if busy {
            return self.output(on_plane, true);
        }
        self.start_raw_detail(req, scene, uv_max, raw_work, on_plane)
    }

    pub(super) fn output(&mut self, paint: PaintPlan, repaint: bool) -> FrameOutput {
        self.record_diag();
        FrameOutput { paint, repaint }
    }

    /// YIN_PERF=1 时每 60 个 UI 帧输出一行 PR 渐进调度诊断。
    pub(super) fn budget_chunks(&self) -> u64 {
        self.budget.budget_chunks().min(self.shared_chunk_cap)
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
        if front.in_ring {
            let Some(ring_size) = req.render_ctx.ring_size() else {
                return PaintPlan::Blank;
            };
            let viewport = req.render_ctx.actual_size();
            if front.scene.eq_bits(scene) {
                return self
                    .ring
                    .display(req.uniforms, viewport, ring_size)
                    .map(PaintPlan::Ring)
                    .unwrap_or(PaintPlan::Blank);
            }
            if let Some(display) = self.ring.preview_display(req.uniforms, viewport, ring_size) {
                return PaintPlan::Ring(display);
            }
            // 缩放/音高缩放：把旧环画面按线性贴合重投影作为过渡预览，常规渐进
            // 路径可在后缓冲分批补全精确画面再替换。
            let current = ViewParams::from_uniforms(req.uniforms);
            if let Some(placement) = texture_placement(&front.scene.view, &current, front.uv_max)
                && let Some(display) = self.ring.display(&front.uniforms, viewport, ring_size)
            {
                let placed = display.placed(
                    placement.min_x,
                    placement.min_y,
                    placement.size_x,
                    placement.size_y,
                    front.uniforms.width,
                    front.uniforms.height,
                    req.uniforms.width,
                    req.uniforms.height,
                    crate::ring_canvas::content_insets(req.uniforms),
                );
                return PaintPlan::RingPlaced(placed);
            }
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
