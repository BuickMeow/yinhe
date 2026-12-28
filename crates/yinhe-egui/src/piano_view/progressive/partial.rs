//! 普通音符增量编辑与选区/配色样式变化的局部矩形重绘。
//!
//! 处理「仅普通音符变化且样式不变」或「仅选区/轨道配色变化且几何不变」且画面
//! 已完整为 Raw 的场景：按受影响 key 的 tick 范围映射到已绘制纹理（含横向循环
//! 画布）的物理矩形，清空并只重绘这些矩形内的原始音符与 ghost 层。样式变化以
//! key 整行作为脏范围（覆盖长音符跨选框边界），其它样式变化仍回退整帧调度。
//! 矩形完全落在已覆盖范围外时不需要 GPU 工作，只更新版本指纹即可。

use super::*;

impl ProgressiveState {
    /// 尝试用局部矩形重绘吸收本轮普通音符增量编辑或选区/配色样式变化；
    /// 返回 true 表示新内容已正确落在当前纹理上（含「变化完全在覆盖区外」的
    /// 无需提交情况），调用方不应再整帧失效。返回 false 时不做任何状态修改，
    /// 按原路径重建。
    pub(super) fn try_partial_note_refresh(
        &mut self,
        renderer: &mut yinhe_wgpu::InstanceRenderer,
        ctx: &FrameCtx,
        dirty: &[DirtyKeyRange],
    ) -> bool {
        #[cfg(feature = "tracy")]
        let _partial_span = tracy_client::span!("PR::PartialRefresh");
        if self.in_flight.is_some() || self.detail.is_some() || self.swap_pending.is_some() {
            self.perf_partial_refresh_skipped = self.perf_partial_refresh_skipped.saturating_add(1);
            return false;
        }
        let Some(front) = self.front else {
            self.perf_partial_refresh_skipped = self.perf_partial_refresh_skipped.saturating_add(1);
            return false;
        };
        let data_changed = front.data_sig != ctx.data_sig;
        let style_changed = front.style_sig != ctx.style_sig;
        if !data_changed && !style_changed {
            if front.content_sig == ctx.content_sig {
                return true;
            }
            self.perf_partial_refresh_skipped = self.perf_partial_refresh_skipped.saturating_add(1);
            return false;
        }
        // 同帧同时有几何与样式变化时局部矩形无法同时保证新旧样式/索引，
        // 回退整帧调度；普通编辑与样式变化分帧时均可局部处理。
        if data_changed && style_changed {
            self.perf_partial_refresh_skipped = self.perf_partial_refresh_skipped.saturating_add(1);
            return false;
        }
        // 数据编辑必须明确受影响范围；样式变化允许空范围（只推进版本指纹，
        // 例如选区变化不涉及任何可见/已上传 key 行）。
        if data_changed && dirty.is_empty() {
            self.perf_partial_refresh_skipped = self.perf_partial_refresh_skipped.saturating_add(1);
            return false;
        }
        if !matches!(front.quality, RenderedQuality::Raw)
            || front.uv_max.0 < 1.0 - 1e-4
            || front.uv_max.1 < 1.0 - 1e-4
        {
            self.perf_partial_refresh_skipped = self.perf_partial_refresh_skipped.saturating_add(1);
            return false;
        }

        let scene = SceneKey::new(&ctx.uniforms);
        let use_horizontal = if let Some(canvas) = &self.horizontal {
            let clean = !canvas.has_pending()
                && canvas.pan_compatible(&ctx.uniforms, ctx.actual)
                && !self.horizontal_pending(canvas, &ctx.uniforms, ctx.actual)
                && canvas.style_sig == front.style_sig
                && canvas.data_sig == front.data_sig
                && canvas.content_sig == front.content_sig;
            if !clean {
                self.perf_partial_refresh_skipped =
                    self.perf_partial_refresh_skipped.saturating_add(1);
                return false;
            }
            true
        } else {
            if !front.scene.eq_bits(&scene) {
                self.perf_partial_refresh_skipped =
                    self.perf_partial_refresh_skipped.saturating_add(1);
                return false;
            }
            false
        };

        let Some((batches, total_chunks)) =
            self.plan_partial_batches(renderer, ctx, dirty, use_horizontal)
        else {
            self.perf_partial_refresh_skipped = self.perf_partial_refresh_skipped.saturating_add(1);
            return false;
        };
        // 清空矩形本身很便宜；每个矩形至少按 1 个 chunk 计，避免预算为 1 时
        // 单音符局部刷新永远退化为整帧。
        let cost = total_chunks.max(batches.len() as u64);
        if cost > self.budget_chunks() {
            self.perf_partial_refresh_skipped = self.perf_partial_refresh_skipped.saturating_add(1);
            return false;
        }
        if !batches.is_empty() {
            let ok = renderer.render_progressive_rect_batches(
                &ctx.target,
                ctx.actual,
                &ctx.uniforms,
                &batches,
            );
            if !ok {
                self.perf_partial_refresh_skipped =
                    self.perf_partial_refresh_skipped.saturating_add(1);
                return false;
            }
            self.note_texture_update();
            self.front_changed_at = Some(Instant::now());
            let gpu_timed = renderer.last_submit_gpu_timed();
            self.watch_submit(ctx, total_chunks, false, gpu_timed, false);
            self.perf_partial_refreshes = self.perf_partial_refreshes.saturating_add(1);
            self.perf_partial_refresh_rects = self
                .perf_partial_refresh_rects
                .saturating_add(batches.len() as u64);
            self.perf_partial_refresh_chunks = self
                .perf_partial_refresh_chunks
                .saturating_add(total_chunks);
            #[cfg(feature = "tracy")]
            {
                tracy_client::plot!("PR partial rects", batches.len() as f64);
                tracy_client::plot!("PR partial chunks", total_chunks as f64);
            }
        } else {
            // 变化完全在当前纹理覆盖范围之外：旧像素仍然有效，只更新版本。
            self.perf_partial_refreshes = self.perf_partial_refreshes.saturating_add(1);
        }

        if let Some(front) = self.front.as_mut() {
            front.content_sig = ctx.content_sig;
            front.data_sig = ctx.data_sig;
            front.style_sig = ctx.style_sig;
            front.scene = scene;
            front.uv_max = (1.0, 1.0);
        }
        if use_horizontal {
            if let Some(canvas) = self.horizontal.as_mut() {
                canvas.update_signatures(ctx.content_sig, ctx.data_sig, ctx.style_sig);
            }
        } else {
            self.seed_horizontal(
                &ctx.uniforms,
                ctx.actual,
                ctx.requested_physical,
                ctx.uv_max,
                ctx.content_sig,
                ctx.data_sig,
                ctx.style_sig,
                RenderedQuality::Raw,
            );
        }
        true
    }

    /// 规划局部重绘批次；返回 None 表示无法安全局部处理（需回退整帧路径）。
    fn plan_partial_batches(
        &self,
        renderer: &yinhe_wgpu::InstanceRenderer,
        ctx: &FrameCtx,
        dirty: &[DirtyKeyRange],
        use_horizontal: bool,
    ) -> Option<(Vec<yinhe_wgpu::ProgressiveRectBatch>, u64)> {
        let u = &ctx.uniforms;
        let actual = ctx.actual;
        if actual.0 == 0 || actual.1 == 0 || u.width <= 0.0 || u.height <= 0.0 {
            return None;
        }
        let sx = f64::from(actual.0) / f64::from(u.width);
        let sy = f64::from(actual.1) / f64::from(u.height);
        let ppu = f64::from(u.pixels_per_tick);
        if !sx.is_finite() || sx <= 0.0 || !sy.is_finite() || sy <= 0.0 || ppu <= 0.0 {
            return None;
        }
        // 纵向瀑布流暂不走局部矩形路径，保持原有整帧调度。
        if u.orientation != 0 {
            return None;
        }
        let mut batches: Vec<yinhe_wgpu::ProgressiveRectBatch> = Vec::new();
        let mut total_chunks = 0u64;
        for range in dirty {
            if u.pr_key_hidden(range.key) {
                continue;
            }
            let Some((y0, y1)) = key_row_physical_span(u, range.key, sy, actual.1) else {
                continue;
            };
            if y1 <= y0 {
                continue;
            }
            let tick_lo = range.tick_lo;
            let tick_hi = range.tick_hi.max(tick_lo.saturating_add(1));
            if use_horizontal {
                let canvas = self.horizontal.as_ref()?;
                let rate = f64::from(canvas.anchor_ppu) * canvas.anchor_sx;
                if !rate.is_finite() || rate <= 0.0 {
                    return None;
                }
                let c0f = f64::from(tick_lo) * rate - canvas.anchor_o - 2.0;
                let c1f = f64::from(tick_hi) * rate - canvas.anchor_o + 2.0;
                if !c0f.is_finite() || !c1f.is_finite() {
                    return None;
                }
                let covered_lo = canvas.covered_floor;
                let covered_hi = covered_lo + canvas.m_px;
                let a = (c0f.floor() as i64).max(covered_lo);
                let b = (c1f.ceil() as i64).min(covered_hi);
                if a >= b {
                    continue;
                }
                let len = b - a;
                let x_start = (a + canvas.kb_phys).rem_euclid(canvas.p_px);
                let first_len = len.min(canvas.p_px - x_start);
                let mut segments_c = vec![(a, first_len, x_start)];
                if first_len < len {
                    segments_c.push((a + first_len, len - first_len, 0));
                }
                for (u0, width, physical_x) in segments_c {
                    if width <= 0 {
                        continue;
                    }
                    let width_u32 = u32::try_from(width).ok()?;
                    let work_u = canvas.slice_work_uniforms(u, u0, width_u32)?;
                    let work = renderer.progressive_visible_work_in_keys(
                        yinhe_wgpu::ProgressiveLayer::Raw,
                        &work_u,
                        range.key,
                        range.key,
                    );
                    let mut render_u = canvas.slice_render_uniforms(u, u0, physical_x)?;
                    let inv_sx = 1.0 / canvas.anchor_sx;
                    render_u.cull_clip_min_x = (physical_x as f64 * inv_sx) as f32;
                    render_u.cull_clip_max_x = ((physical_x as f64 + width as f64) * inv_sx) as f32;
                    total_chunks = total_chunks.saturating_add(work.total_chunks);
                    batches.push(yinhe_wgpu::ProgressiveRectBatch {
                        rect: (physical_x as u32, y0, width_u32, y1.saturating_sub(y0)),
                        clear_rect: true,
                        uniforms: render_u,
                        layer: yinhe_wgpu::ProgressiveLayer::Raw,
                        segments: work.ranges,
                        phase: yinhe_wgpu::ProgressivePhase::Both,
                        finish: true,
                    });
                }
            } else {
                // 固定画面只缓存当前可见视口：把脏 tick 夹到可见时间范围，
                // 避免整行样式脏范围（0..u32::MAX）让单 key 工作窗口扩成全曲。
                let (vis_lo_f, vis_hi_f) = visible_tick_span(u)?;
                let clamp_tick = |v: f64| -> u32 {
                    if !v.is_finite() || v <= 0.0 {
                        0
                    } else if v >= f64::from(u32::MAX) {
                        u32::MAX
                    } else {
                        v as u32
                    }
                };
                let vis_lo = clamp_tick(vis_lo_f.floor());
                let vis_hi = clamp_tick(vis_hi_f.ceil()).max(vis_lo.saturating_add(1));
                let tick_lo = tick_lo.max(vis_lo);
                let tick_hi = tick_hi.min(vis_hi);
                if tick_hi <= tick_lo {
                    continue;
                }
                let rate = ppu * sx;
                let kb_phys = f64::from(u.keyboard_width) * sx;
                let anchor_o = sx * (f64::from(u.tick_origin) * ppu + f64::from(u.scroll_x));
                let x0f = kb_phys + f64::from(tick_lo) * rate - anchor_o - 2.0;
                let x1f = kb_phys + f64::from(tick_hi) * rate - anchor_o + 2.0;
                if !x0f.is_finite() || !x1f.is_finite() {
                    return None;
                }
                let content_x0 = kb_phys.ceil().max(0.0);
                let x0 = x0f.floor().max(content_x0).clamp(0.0, f64::from(actual.0));
                let x1 = x1f.ceil().min(f64::from(actual.0));
                if x1 <= x0 {
                    continue;
                }
                let pad_ticks = (3.0 / rate).ceil() as u32 + 2;
                let tl = tick_lo.saturating_sub(pad_ticks);
                let th = tick_hi.saturating_add(pad_ticks).max(tl.saturating_add(1));
                let mut work_u = *u;
                work_u.keyboard_width = 0.0;
                work_u.scroll_x = 0.0;
                work_u.tick_origin = tl;
                work_u.width = (f64::from(th - tl) * ppu).max(1.0) as f32;
                let work = renderer.progressive_visible_work_in_keys(
                    yinhe_wgpu::ProgressiveLayer::Raw,
                    &work_u,
                    range.key,
                    range.key,
                );
                let mut render_u = *u;
                let x_offset = f64::from(u.keyboard_width) - f64::from(u.scroll_x);
                let origin = i64::from(u.tick_origin);
                let clip_min = x_offset + (i64::from(tl) - origin) as f64 * ppu;
                let clip_max = x_offset + (i64::from(th) - origin) as f64 * ppu;
                if !clip_min.is_finite() || !clip_max.is_finite() || clip_max <= clip_min {
                    return None;
                }
                render_u.cull_clip_min_x = clip_min as f32;
                render_u.cull_clip_max_x = clip_max as f32;
                total_chunks = total_chunks.saturating_add(work.total_chunks);
                batches.push(yinhe_wgpu::ProgressiveRectBatch {
                    rect: (
                        x0 as u32,
                        y0,
                        (x1 - x0).ceil() as u32,
                        y1.saturating_sub(y0),
                    ),
                    clear_rect: true,
                    uniforms: render_u,
                    layer: yinhe_wgpu::ProgressiveLayer::Raw,
                    segments: work.ranges,
                    phase: yinhe_wgpu::ProgressivePhase::Both,
                    finish: true,
                });
            }
        }
        Some((batches, total_chunks))
    }
}

/// 某个 key 在当前横向 PR 视口中的物理像素行范围（含 1px 安全余量）。
fn key_row_physical_span(u: &Uniforms, key: u8, sy: f64, actual_h: u32) -> Option<(u32, u32)> {
    if u.row_count == 0 || !u.key_height.is_finite() || u.key_height <= 0.0 {
        return None;
    }
    let row = u.key_row(key);
    if row == u32::MAX {
        return None;
    }
    let kh = f64::from(u.key_height);
    let total = f64::from(u.row_count) * kh;
    let top_logical = total - f64::from(u.scroll_y) - (f64::from(row) + 1.0) * kh;
    let bottom_logical = top_logical + kh;
    let y0 = (top_logical * sy).floor() - 1.0;
    let y1 = (bottom_logical * sy).ceil() + 1.0;
    let y0 = y0.clamp(0.0, f64::from(actual_h)) as u32;
    let y1 = y1.clamp(0.0, f64::from(actual_h)) as u32;
    (y1 > y0).then_some((y0, y1))
}
