//! 横向/斜向环平移与局部区域的批次规划。

use super::*;

/// 一帧内按预算编排的横向平移任务集合（可跨多段新增切片）。
pub(super) struct HorizontalBatchPlan {
    pub(super) canvas: HorizontalCanvas,
    pub(super) tasks: Vec<yinhe_wgpu::ProgressiveRectBatch>,
    pub(super) total_chunks: u64,
    pub(super) any_segments: bool,
    pub(super) completed_slice: bool,
    pub(super) complete: bool,
}

/// 把规范一维区间 `[start, start+len)` 按环映射拆成物理连续段：
/// 返回 `(规范起点, 长度, 物理起点)`，物理坐标 `((c + offset) mod period)`。
fn wrap_segments(start: i64, len: i64, period: i64, offset: i64) -> Vec<(i64, i64, i64)> {
    let mut out = Vec::new();
    if period <= 0 || len <= 0 {
        return out;
    }
    let mut cur = start;
    let mut remaining = len;
    while remaining > 0 {
        let phys = (cur + offset).rem_euclid(period);
        let take = remaining.min(period - phys).max(1);
        out.push((cur, take, phys));
        cur += take;
        remaining -= take;
    }
    out
}

/// 在给定 2D 渲染 uniforms 的物理纵段 `[py0, py0+h)` 内可见的 key 范围。
fn visible_key_range_for_segment(u: &Uniforms, py0: i64, h: i64, sy: f64) -> Option<(u8, u8)> {
    if u.mode != 1 || u.key_height <= 0.0 || u.key_count == 0 {
        return Some((0, 127));
    }
    let first = (u.key_offset.min(255)) as u8;
    let last = ((u.key_offset.saturating_add(u.key_count.saturating_sub(1))).min(255)) as u8;
    if last < first {
        return None;
    }
    let rows = u.row_count.max(1) as f32;
    let kh = u.key_height;
    let y0 = py0 as f64;
    let y1 = (py0 + h) as f64;
    let mut lo: Option<u8> = None;
    let mut hi: Option<u8> = None;
    for key in first..=last {
        if u.pr_key_hidden(key) {
            continue;
        }
        let row = u.key_row(key) as f32;
        let top_logical = (rows - 1.0 - row) * kh - u.scroll_y;
        let top = f64::from(top_logical) * sy;
        let bot = top + f64::from(kh) * sy;
        if bot > y0 - 1e-6 && top < y1 + 1e-6 {
            lo = Some(lo.map_or(key, |v| v.min(key)));
            hi = Some(hi.map_or(key, |v| v.max(key)));
        }
    }
    lo.zip(hi)
}

impl HorizontalCanvas {
    /// 规划规范矩形 `[c0,c1) × [r0,r1)` 的局部批次（按物理环接缝拆分）。
    ///
    /// `clip_to_coverage` 为 true 时只保留当前画布覆盖区内部分（局部编辑/样式
    /// 刷新用，变化在覆盖区外则零矩形）；新暴露区域填充时不裁剪。
    /// 返回 `(tasks, total_chunks, cost, any_segments)`。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn plan_region_tasks(
        &self,
        renderer: &yinhe_wgpu::InstanceRenderer,
        base: &Uniforms,
        layer: yinhe_wgpu::ProgressiveLayer,
        c0: i64,
        c1: i64,
        r0: i64,
        r1: i64,
        selected_has_notes: bool,
        split_selected_phases: bool,
        clip_to_coverage: bool,
    ) -> Option<(Vec<yinhe_wgpu::ProgressiveRectBatch>, u64, u64, bool)> {
        let (mut c0, mut c1, mut r0, mut r1) = (c0, c1, r0, r1);
        if clip_to_coverage {
            let h = i64::from(self.actual.1);
            c0 = c0.max(self.covered_floor);
            c1 = c1.min(self.covered_floor.saturating_add(self.m_px));
            r0 = r0.max(self.covered_y_floor);
            r1 = r1.min(self.covered_y_floor.saturating_add(h));
        }
        let mut tasks: Vec<yinhe_wgpu::ProgressiveRectBatch> = Vec::new();
        let mut total_chunks = 0u64;
        let mut cost = 0u64;
        let mut any_segments = false;
        if c1 <= c0 || r1 <= r0 {
            return Some((tasks, total_chunks, cost, any_segments));
        }
        let h_tex = i64::from(self.actual.1);
        if h_tex <= 0 || self.p_px <= 0 || self.m_px <= 0 {
            return None;
        }
        let x_segs = wrap_segments(c0, c1 - c0, self.p_px, self.kb_phys);
        let y_segs = wrap_segments(r0, r1 - r0, h_tex, 0);
        for &(c_seg, w_seg, px0) in &x_segs {
            if w_seg <= 0 {
                continue;
            }
            let w_u32 = u32::try_from(w_seg).ok()?;
            let work_u = self.slice_work_uniforms(base, c_seg, w_u32)?;
            for &(r_seg, h_seg, py0) in &y_segs {
                if h_seg <= 0 {
                    continue;
                }
                let mut render_u = self.slice_render_uniforms_2d(base, c_seg, r_seg, px0, py0)?;
                let inv_sx = 1.0 / self.anchor_sx;
                render_u.cull_clip_min_x = (px0 as f64 * inv_sx) as f32;
                render_u.cull_clip_max_x = ((px0 + w_seg) as f64 * inv_sx) as f32;
                let key_range =
                    visible_key_range_for_segment(&render_u, py0, h_seg, self.anchor_sy);
                let work = match key_range {
                    Some((lo, hi)) if lo <= hi => {
                        renderer.progressive_visible_work_in_keys(layer, &work_u, lo, hi)
                    }
                    _ => yinhe_wgpu::ProgressiveWork::default(),
                };
                let chunks = work.total_chunks;
                let selected_phase = split_selected_phases
                    && selected_has_notes
                    && chunks > 0
                    && renderer.progressive_has_selected_tracks();
                let rect = (px0 as u32, py0 as u32, w_seg as u32, h_seg as u32);
                if selected_phase {
                    let phase_chunks = chunks.saturating_mul(2);
                    total_chunks = total_chunks.saturating_add(phase_chunks);
                    cost = cost.saturating_add(phase_chunks.max(1));
                    any_segments |= chunks > 0;
                    let unselected = work.ranges.clone();
                    tasks.push(yinhe_wgpu::ProgressiveRectBatch {
                        rect,
                        clear_rect: true,
                        uniforms: render_u,
                        layer,
                        segments: unselected,
                        phase: yinhe_wgpu::ProgressivePhase::UnselectedOnly,
                        finish: false,
                    });
                    tasks.push(yinhe_wgpu::ProgressiveRectBatch {
                        rect,
                        clear_rect: false,
                        uniforms: render_u,
                        layer,
                        segments: work.ranges,
                        phase: yinhe_wgpu::ProgressivePhase::SelectedOnly,
                        finish: true,
                    });
                } else {
                    total_chunks = total_chunks.saturating_add(chunks);
                    cost = cost.saturating_add(chunks.max(1));
                    any_segments |= chunks > 0;
                    tasks.push(yinhe_wgpu::ProgressiveRectBatch {
                        rect,
                        clear_rect: true,
                        uniforms: render_u,
                        layer,
                        segments: work.ranges,
                        phase: yinhe_wgpu::ProgressivePhase::Both,
                        finish: true,
                    });
                }
            }
        }
        Some((tasks, total_chunks, cost, any_segments))
    }
}

/// 二维环（横向 + 纵向）平移的同步批次规划：只填充新旧覆盖矩形的差集区域。
///
/// 纵向环没有额外 spare 行：新进入的规范行恰好映射到已滚出覆盖区的物理行，
/// 因此可在一次提交内覆盖写入并推进覆盖区。若与旧覆盖区任一轴无交集或
/// 工作量超过预算则返回 None，由调用方回退整帧路径。
#[allow(clippy::too_many_arguments)]
pub(super) fn plan_diagonal_batch(
    canvas: &HorizontalCanvas,
    renderer: &yinhe_wgpu::InstanceRenderer,
    base: &Uniforms,
    layer: yinhe_wgpu::ProgressiveLayer,
    selected_has_notes: bool,
    target_x: i64,
    target_y: i64,
    budget: u64,
) -> Option<HorizontalBatchPlan> {
    let cx = canvas.covered_floor;
    let cy = canvas.covered_y_floor;
    let m = canvas.m_px;
    let h = i64::from(canvas.actual.1);
    if m <= 0 || h <= 0 {
        return None;
    }
    let tx = target_x;
    let ty = target_y;
    if tx >= cx + m || tx + m <= cx || ty >= cy + h || ty + h <= cy {
        return None;
    }
    let mut rects: Vec<(i64, i64, i64, i64)> = Vec::new();
    // 新进入的纵向行带：横跨新视口完整宽度。
    if ty > cy {
        rects.push((tx, tx + m, cy + h, ty + h));
    } else if ty < cy {
        rects.push((tx, tx + m, ty, cy));
    }
    // 新进入的横向列带：纵跨新视口完整高度。
    if tx > cx {
        rects.push((cx + m, tx + m, ty, ty + h));
    } else if tx < cx {
        rects.push((tx, cx, ty, ty + h));
    }
    let mut tasks = Vec::new();
    let mut total_chunks = 0u64;
    let mut cost = 0u64;
    let mut any_segments = false;
    for (c0, c1, r0, r1) in rects {
        let (t, chunks, co, any) = canvas.plan_region_tasks(
            renderer,
            base,
            layer,
            c0,
            c1,
            r0,
            r1,
            selected_has_notes,
            true,
            false,
        )?;
        tasks.extend(t);
        total_chunks = total_chunks.saturating_add(chunks);
        cost = cost.saturating_add(co);
        any_segments |= any;
        if cost > budget {
            return None;
        }
    }
    let mut next = canvas.clone();
    next.pending = None;
    next.covered_floor = tx;
    next.covered_y_floor = ty;
    let changed = tx != cx || ty != cy;
    Some(HorizontalBatchPlan {
        canvas: next,
        tasks,
        total_chunks,
        any_segments,
        completed_slice: changed,
        complete: true,
    })
}

/// 在预算内连续规划横向新增切片：完成一段后立即以推进后的覆盖区起点规划
/// 下一段，直到追平目标或预算耗尽；因此单次提交可包含多个切片，不再受
/// 单个键盘宽度/单切片每帧的限制。
#[allow(clippy::too_many_arguments)]
pub(super) fn plan_horizontal_batch(
    canvas: &HorizontalCanvas,
    renderer: &yinhe_wgpu::InstanceRenderer,
    base: &Uniforms,
    layer: yinhe_wgpu::ProgressiveLayer,
    selected_has_notes: bool,
    has_ghost_layer: bool,
    target_floor: i64,
    budget_chunks: u64,
) -> Option<HorizontalBatchPlan> {
    #[cfg(feature = "tracy")]
    let _plan_horizontal_span = tracy_client::span!("PR::PlanHorizontal");
    let mut canvas = canvas.clone();
    let mut budget_left = budget_chunks.max(1);
    let mut tasks = Vec::new();
    let mut total_chunks = 0u64;
    let mut any_segments = false;
    let mut completed_slice = false;
    // 已规划切片若与当前目标方向/所需宽度不符则取消重规划。
    if let Some(p) = canvas.pending.as_ref() {
        let expected_sign = (target_floor - canvas.covered_floor).signum() as i32;
        let needed = (target_floor - canvas.covered_floor).unsigned_abs();
        if p.directions_sign != expected_sign || u64::from(p.width) > needed {
            canvas.pending = None;
        }
    }
    while canvas.covered_floor != target_floor && budget_left > 0 {
        if canvas.pending.is_none() {
            let pending = HorizontalPending::plan(
                &canvas,
                canvas.covered_floor,
                target_floor,
                renderer,
                base,
                layer,
                selected_has_notes,
            )?;
            canvas.pending = Some(pending);
        }
        let mut pending = canvas.pending.take()?;
        let mut stalled = false;
        loop {
            if budget_left == 0 {
                canvas.pending = Some(pending);
                stalled = true;
                break;
            }
            let segments = pending.work.next_batch(&mut pending.cursor, budget_left);
            let cursor_done = pending.cursor.is_finished(&pending.work);
            let switch_selected = cursor_done
                && pending.selected_phase
                && pending.phase == yinhe_wgpu::ProgressivePhase::UnselectedOnly;
            let finish_slice = cursor_done && !switch_selected;
            let segments_empty = segments.is_empty();
            let chunks: u64 = segments.iter().map(|s| u64::from(s.chunks)).sum();
            let clear_rect = !pending.cleared;
            let has_ghost = finish_slice && has_ghost_layer;
            let submitted = clear_rect || !segments.is_empty() || has_ghost;
            if submitted {
                let cost = chunks.max(1);
                if cost > budget_left {
                    canvas.pending = Some(pending);
                    stalled = true;
                    break;
                }
                budget_left -= cost;
                total_chunks += chunks;
                any_segments |= !segments_empty;
                tasks.push(yinhe_wgpu::ProgressiveRectBatch {
                    rect: pending.rect,
                    clear_rect,
                    uniforms: pending.render_uniforms,
                    layer,
                    segments,
                    phase: pending.phase,
                    finish: finish_slice,
                });
                pending.cleared = true;
            }
            if finish_slice {
                canvas.covered_floor +=
                    i64::from(pending.directions_sign) * i64::from(pending.width);
                completed_slice = true;
                break;
            }
            if switch_selected {
                pending.phase = yinhe_wgpu::ProgressivePhase::SelectedOnly;
                pending.cursor = yinhe_wgpu::ProgressiveCursor::default();
                continue;
            }
            if budget_left == 0 {
                canvas.pending = Some(pending);
                stalled = true;
                break;
            }
            if !submitted && segments_empty {
                canvas.pending = Some(pending);
                stalled = true;
                break;
            }
        }
        if stalled {
            break;
        }
    }
    let complete = canvas.covered_floor == target_floor && canvas.pending.is_none();
    #[cfg(feature = "tracy")]
    tracy_client::plot!("PR rect chunks", total_chunks as f64);
    Some(HorizontalBatchPlan {
        canvas,
        tasks,
        total_chunks,
        any_segments,
        completed_slice,
        complete,
    })
}
