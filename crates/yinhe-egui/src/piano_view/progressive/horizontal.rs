//! PR 横向纯平移的单纹理循环寻址与局部刷新（不分配额外纹理/不扩大纹理）。
//!
//! 现有 front 纹理的全部物理列作为环：内容的物理列按世界时间规范像素
//! `c` 映射到 `(c + K) mod P`（K 为左侧键盘列、P 为纹理总宽、M=P-K 为内容宽）。
//! 初始满帧占用 `[K, P)`，键盘列 `[0, K)` 保留为免费容量，用于在保持当前
//! 覆盖区 `[C, C+M)` 完全不动的前提下写入即将进入的新列。切片完成后才推进
//! 覆盖区 C，因此：
//! - 已有效重叠像素从不清除、不重绘；
//! - GPU 渐进批次只针对新增列，取消未完成切片不会污染覆盖区；
//! - 最终合成按覆盖区循环分段采样，覆盖区外按最近有效列 Clamp。

use eframe::egui;

use super::placement::{ContentInsets, content_insets_parts};
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct HorizontalKey {
    actual_w: u32,
    actual_h: u32,
    width_bits: u32,
    height_bits: u32,
    keyboard_bits: u32,
    key_height_bits: u32,
    scroll_y_bits: u32,
    mode: u32,
    orientation: u32,
    key_count: u32,
    key_offset: u32,
    row_count: u32,
    layout_hash: u32,
    lane_height_bits: u32,
    dark_theme: u32,
    note_outline: u32,
    min_border_width_bits: u32,
    ghost_dx_bits: u32,
    ghost_dy_bits: u32,
    velocity_fill_mode: u32,
    unfilled_factor_bits: u32,
    note_label_enabled: u32,
    value_zoom_bits: u32,
    value_scroll_bits: u32,
}

impl HorizontalKey {
    fn from_uniforms(u: &Uniforms, actual: (u32, u32)) -> Self {
        Self {
            actual_w: actual.0,
            actual_h: actual.1,
            width_bits: u.width.to_bits(),
            height_bits: u.height.to_bits(),
            keyboard_bits: u.keyboard_width.to_bits(),
            key_height_bits: u.key_height.to_bits(),
            scroll_y_bits: u.scroll_y.to_bits(),
            mode: u.mode,
            orientation: u.orientation,
            key_count: u.key_count,
            key_offset: u.key_offset,
            row_count: u.row_count,
            layout_hash: u.layout_hash,
            lane_height_bits: u.lane_height.to_bits(),
            dark_theme: u.dark_theme,
            note_outline: u.note_outline,
            min_border_width_bits: u.min_border_width.to_bits(),
            ghost_dx_bits: u.ghost_dx.to_bits(),
            ghost_dy_bits: u.ghost_dy.to_bits(),
            velocity_fill_mode: u.velocity_fill_mode,
            unfilled_factor_bits: u.unfilled_factor.to_bits(),
            note_label_enabled: u.note_label_enabled,
            value_zoom_bits: u.value_zoom.to_bits(),
            value_scroll_bits: u.value_scroll.to_bits(),
        }
    }
}

/// 一段待绘制的横向新增切片（物理目标矩形连续、对应规范列 `[u0, u0+width)`）。
#[derive(Clone)]
pub(super) struct HorizontalPending {
    directions_sign: i32,
    width: u32,
    rect: (u32, u32, u32, u32),
    render_uniforms: Uniforms,
    work: yinhe_wgpu::ProgressiveWork,
    cursor: yinhe_wgpu::ProgressiveCursor,
    selected_phase: bool,
    phase: yinhe_wgpu::ProgressivePhase,
    cleared: bool,
}

impl HorizontalPending {
    /// 在给定覆盖区起点 `covered_floor` 规划下一段新增切片；可连续调用，
    /// 每完成一段后以推进后的覆盖区起点规划下一段（同一提交内可包含多段）。
    #[allow(clippy::too_many_arguments)]
    fn plan(
        canvas: &HorizontalCanvas,
        covered_floor: i64,
        target_floor: i64,
        renderer: &yinhe_wgpu::InstanceRenderer,
        base: &Uniforms,
        selected_has_notes: bool,
    ) -> Option<Self> {
        let diff = target_floor - covered_floor;
        if diff == 0 {
            return None;
        }
        let direction = diff.signum() as i32;
        let remaining = diff.unsigned_abs();
        let p = canvas.p_px;
        let k = canvas.kb_phys;
        let m = canvas.m_px;
        let (max_w, u0, physical_x) = if direction > 0 {
            // 向右：免费列紧接覆盖区物理起点之前，从 C mod P 起向右不跨 P。
            let free_start = covered_floor.rem_euclid(p);
            let w = remaining.min(k as u64).min((p - free_start) as u64);
            (w, covered_floor + m, free_start)
        } else {
            // 向左：新列占免费区末尾，止于覆盖区物理起点，避免跨 P 回绕。
            let covered_start = (covered_floor + k).rem_euclid(p);
            let free_end = if covered_start == 0 { p } else { covered_start };
            let w = remaining.min(k as u64).min(free_end as u64);
            let u0 = covered_floor - w as i64;
            let physical_x = (u0 + k).rem_euclid(p);
            (w, u0, physical_x)
        };
        if max_w == 0 {
            return None;
        }
        let width = max_w as u32;
        if physical_x < 0 || physical_x as u64 + u64::from(width) > p as u64 {
            return None;
        }
        // 窄视口 uniforms 只用于把 cull 候选区间收窄到新增时间区间。
        let work_uniforms = canvas.slice_work_uniforms(base, u0, width)?;
        if work_uniforms.width <= 0.0 || !work_uniforms.width.is_finite() {
            return None;
        }
        let work =
            renderer.progressive_visible_work(yinhe_wgpu::ProgressiveLayer::Raw, &work_uniforms);
        // 绘制使用完整视口坐标系 + 整数物理像素平移，保持与整帧绘制相同的
        // NDC 量级与插值精度；矩形只通过 scissor 限制写入。
        let mut render_uniforms = canvas.slice_render_uniforms(base, u0, physical_x)?;
        if !render_uniforms.width.is_finite()
            || render_uniforms.width <= 0.0
            || !render_uniforms.scroll_x.is_finite()
        {
            return None;
        }
        // GPU compute cull 也只保留与该新增列矩形相交的音符（物理切片换算回逻辑坐标）。
        let inv_sx = 1.0 / canvas.anchor_sx;
        render_uniforms.cull_clip_min_x = (physical_x as f64 * inv_sx) as f32;
        render_uniforms.cull_clip_max_x = ((physical_x as f64 + f64::from(width)) * inv_sx) as f32;
        if !render_uniforms.cull_clip_min_x.is_finite()
            || !render_uniforms.cull_clip_max_x.is_finite()
            || render_uniforms.cull_clip_max_x <= render_uniforms.cull_clip_min_x
        {
            return None;
        }
        let has_work = work.total_chunks > 0;
        let selected_phase =
            selected_has_notes && has_work && renderer.progressive_has_selected_tracks();
        let phase = if selected_phase {
            yinhe_wgpu::ProgressivePhase::UnselectedOnly
        } else {
            yinhe_wgpu::ProgressivePhase::Both
        };
        Some(Self {
            directions_sign: direction,
            width,
            rect: (physical_x as u32, 0, width, canvas.key.actual_h),
            render_uniforms,
            work,
            cursor: yinhe_wgpu::ProgressiveCursor::default(),
            selected_phase,
            phase,
            cleared: false,
        })
    }
}

#[derive(Clone)]
pub(super) struct HorizontalCanvas {
    key: HorizontalKey,
    anchor_o: f64,
    anchor_ppu: f32,
    anchor_sx: f64,
    pub(super) kb_phys: i64,
    p_px: i64,
    m_px: i64,
    covered_floor: i64,
    pub(super) content_sig: u64,
    pub(super) data_sig: u64,
    pending: Option<HorizontalPending>,
}

impl HorizontalCanvas {
    pub(super) fn has_pending(&self) -> bool {
        self.pending.is_some()
    }

    pub(super) fn seed(
        uniforms: &Uniforms,
        actual: (u32, u32),
        requested: (u32, u32),
        uv_max: (f32, f32),
        content_sig: u64,
        data_sig: u64,
        quality: RenderedQuality,
    ) -> Option<Self> {
        if quality != RenderedQuality::Raw
            || actual != requested
            || uv_max.0 < 1.0 - 1e-4
            || uv_max.1 < 1.0 - 1e-4
        {
            return None;
        }
        if uniforms.mode != 1
            || uniforms.orientation != 0
            || uniforms.width <= 0.0
            || uniforms.height <= 0.0
            || uniforms.key_height <= 0.0
            || !uniforms.pixels_per_tick.is_finite()
            || uniforms.pixels_per_tick <= 0.0
            || actual.0 == 0
            || actual.1 == 0
        {
            return None;
        }
        let sx = f64::from(actual.0) / f64::from(uniforms.width);
        if !sx.is_finite() || sx <= 0.0 {
            return None;
        }
        let kb = f64::from(uniforms.keyboard_width) * sx;
        if !kb.is_finite() || (kb - kb.round()).abs() > 1e-3 {
            return None;
        }
        let kb_phys = kb.round() as i64;
        let p_px = i64::from(actual.0);
        let m_px = p_px - kb_phys;
        if kb_phys <= 0 || m_px <= 0 {
            return None;
        }
        let anchor_o = world_physical_time(uniforms, sx)?;
        Some(Self {
            key: HorizontalKey::from_uniforms(uniforms, actual),
            anchor_o,
            anchor_ppu: uniforms.pixels_per_tick,
            anchor_sx: sx,
            kb_phys,
            p_px,
            m_px,
            covered_floor: 0,
            content_sig,
            data_sig,
            pending: None,
        })
    }

    pub(super) fn layout_compatible(&self, uniforms: &Uniforms, actual: (u32, u32)) -> bool {
        self.key == HorizontalKey::from_uniforms(uniforms, actual)
    }

    fn pan_compatible(&self, uniforms: &Uniforms, actual: (u32, u32)) -> bool {
        self.layout_compatible(uniforms, actual)
            && uniforms.pixels_per_tick.to_bits() == self.anchor_ppu.to_bits()
    }

    fn shift(&self, uniforms: &Uniforms, actual: (u32, u32)) -> Option<f64> {
        if uniforms.width <= 0.0 || actual.0 == 0 || !self.pan_compatible(uniforms, actual) {
            return None;
        }
        let sx = f64::from(actual.0) / f64::from(uniforms.width);
        let o = world_physical_time(uniforms, sx)?;
        let shift = o - self.anchor_o;
        (shift.is_finite() && shift.abs() < 1e15).then_some(shift)
    }

    /// 仅用于 cull 候选区间计算：局部坐标 x = 规范像素 c - u0，宽度收窄到新增切片。
    fn slice_work_uniforms(&self, base: &Uniforms, u0: i64, width_phys: u32) -> Option<Uniforms> {
        if width_phys == 0 || self.anchor_sx <= 0.0 {
            return None;
        }
        let sx = self.anchor_sx;
        let ppu = f64::from(base.pixels_per_tick);
        let rate = ppu * sx;
        if !rate.is_finite() || rate <= 0.0 {
            return None;
        }
        let origin_f = ((self.anchor_o + u0 as f64) / rate)
            .floor()
            .clamp(0.0, f64::from(u32::MAX));
        let origin_i = origin_f as u32;
        let residual_phys = self.anchor_o + u0 as f64 - origin_f * rate;
        let scroll_logical = residual_phys / sx;
        let mut v = *base;
        v.width = (f64::from(width_phys) / sx) as f32;
        v.keyboard_width = 0.0;
        v.scroll_x = scroll_logical as f32;
        v.scroll_y = base.scroll_y;
        v.height = base.height;
        v.tick_origin = origin_i;
        if !v.width.is_finite()
            || v.width <= 0.0
            || !v.scroll_x.is_finite()
            || !v.scroll_y.is_finite()
        {
            return None;
        }
        Some(v)
    }

    /// 用于实际绘制：保持完整视口宽度/缩放，使 NDC 量与整帧绘制一致；
    /// 平移整个世界坐标，使规范列 c 落到目标物理列 `physical_x + (c - u0)`。
    fn slice_render_uniforms(&self, base: &Uniforms, u0: i64, physical_x: i64) -> Option<Uniforms> {
        if self.anchor_sx <= 0.0 {
            return None;
        }
        let sx = self.anchor_sx;
        let ppu = f64::from(base.pixels_per_tick);
        let rate = ppu * sx;
        if !rate.is_finite() || rate <= 0.0 {
            return None;
        }
        let origin = f64::from(base.tick_origin);
        let k_eff = physical_x as f64 - u0 as f64;
        let scroll_logical = (self.anchor_o - origin * rate - k_eff) / sx;
        let mut v = *base;
        v.keyboard_width = 0.0;
        v.scroll_x = scroll_logical as f32;
        if !v.width.is_finite()
            || v.width <= 0.0
            || !v.scroll_x.is_finite()
            || !v.scroll_y.is_finite()
        {
            return None;
        }
        Some(v)
    }

    pub(super) fn display(
        &self,
        uniforms: &Uniforms,
        actual: (u32, u32),
    ) -> Option<HorizontalDisplay> {
        if !self.layout_compatible(uniforms, actual) {
            return None;
        }
        if uniforms.pixels_per_tick <= 0.0 || !uniforms.pixels_per_tick.is_finite() {
            return None;
        }
        let sx = f64::from(actual.0) / f64::from(uniforms.width);
        let cur_o = world_physical_time(uniforms, sx)?;
        let old_rate = f64::from(self.anchor_ppu) * self.anchor_sx;
        let cur_rate = f64::from(uniforms.pixels_per_tick) * sx;
        if old_rate <= 0.0 || cur_rate <= 0.0 {
            return None;
        }
        Some(HorizontalDisplay {
            texture_w: actual.0,
            texture_h: actual.1,
            view_w: uniforms.width,
            view_h: uniforms.height,
            insets: content_insets_parts(
                uniforms.orientation,
                uniforms.width,
                uniforms.height,
                uniforms.keyboard_width,
            ),
            old_anchor_o: self.anchor_o,
            old_kb_phys: self.kb_phys,
            covered_c0: self.covered_floor,
            covered_len: self.m_px,
            ratio: old_rate / cur_rate,
            cur_o,
            cur_sx: sx,
        })
    }
}

fn world_physical_time(u: &Uniforms, sx: f64) -> Option<f64> {
    let ppu = f64::from(u.pixels_per_tick);
    let origin = f64::from(u.tick_origin);
    let scroll = f64::from(u.scroll_x);
    let o = sx * (origin * ppu + scroll);
    (o.is_finite() && ppu > 0.0).then_some(o)
}

/// 单纹理循环覆盖区合成：把当前视口有效内容区映射到已有纹理的循环列。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct HorizontalDisplay {
    texture_w: u32,
    texture_h: u32,
    view_w: f32,
    view_h: f32,
    insets: ContentInsets,
    old_anchor_o: f64,
    old_kb_phys: i64,
    covered_c0: i64,
    covered_len: i64,
    ratio: f64,
    cur_o: f64,
    cur_sx: f64,
}

impl HorizontalDisplay {
    /// 当前合成在内容区左右两侧的钳制像素宽度与占比（物理像素）。
    pub(crate) fn clamp_metrics(&self) -> (f32, f32, f32) {
        if self.texture_w == 0
            || self.view_w <= 0.0
            || self.view_h <= 0.0
            || self.cur_sx <= 0.0
            || self.ratio <= 0.0
            || self.covered_len <= 0
            || !self.cur_o.is_finite()
            || !self.old_anchor_o.is_finite()
        {
            return (0.0, 0.0, 0.0);
        }
        let m_cur = (f64::from(self.view_w - self.insets.left - self.insets.right)) * self.cur_sx;
        if m_cur <= 0.0 {
            return (0.0, 0.0, 0.0);
        }
        let c0 = self.covered_c0 as f64;
        let c1 = c0 + self.covered_len as f64;
        let p_at = |c: f64| (c + self.old_anchor_o) / self.ratio - self.cur_o;
        let valid_p0 = p_at(c0).clamp(0.0, m_cur);
        let valid_p1 = p_at(c1).clamp(0.0, m_cur);
        let left = valid_p0;
        let right = (m_cur - valid_p1).max(0.0);
        let ratio = ((left + right) / m_cur) as f32;
        (left as f32, right as f32, ratio)
    }

    /// 生成最终合成片段（逻辑目标矩形 + 归一化 UV 矩形），保证只覆盖有效音乐内容区。
    pub(crate) fn pieces(&self, content_rect: egui::Rect) -> Vec<(egui::Rect, egui::Rect)> {
        let mut out = Vec::new();
        if self.texture_w == 0
            || self.texture_h == 0
            || self.view_w <= 0.0
            || self.view_h <= 0.0
            || self.cur_sx <= 0.0
            || self.ratio <= 0.0
            || self.covered_len <= 0
            || !self.cur_o.is_finite()
            || !self.old_anchor_o.is_finite()
            || content_rect.width() <= 0.0
            || content_rect.height() <= 0.0
        {
            return out;
        }
        let ins = self.insets;
        if ins.top > 1e-3 || ins.bottom > 1e-3 {
            return out;
        }
        let p_tex = f64::from(self.texture_w);
        let cur_o = self.cur_o;
        let ratio = self.ratio;
        let anchor = self.old_anchor_o;
        let c0 = self.covered_c0 as f64;
        let c1 = c0 + self.covered_len as f64;
        let m_cur = (f64::from(self.view_w - self.insets.left - self.insets.right)) * self.cur_sx;
        if m_cur <= 0.0 {
            return out;
        }
        let c_at = |p: f64| ratio * (p + cur_o) - anchor;
        let p_at = |c: f64| (c + anchor) / ratio - cur_o;
        let valid_p0 = p_at(c0).clamp(0.0, m_cur);
        let valid_p1 = p_at(c1).clamp(0.0, m_cur);
        let x_frac = |p: f64| -> f32 {
            let logical = f64::from(self.insets.left) + p / self.cur_sx;
            (logical / f64::from(self.view_w)) as f32
        };
        let y0 = content_rect.min.y;
        let y1 = content_rect.max.y;
        let push_piece =
            |out: &mut Vec<(egui::Rect, egui::Rect)>, p0: f64, p1: f64, uv: egui::Rect| {
                if p1 <= p0 + 1e-9 {
                    return;
                }
                let x0 = content_rect.min.x + x_frac(p0) * content_rect.width();
                let x1 = content_rect.min.x + x_frac(p1) * content_rect.width();
                let dest = egui::Rect::from_min_max(egui::pos2(x0, y0), egui::pos2(x1, y1));
                if dest.width() > 0.0 {
                    out.push((dest, uv));
                }
            };
        let clamp_uv = |canonical_pixel: i64| -> egui::Rect {
            let x = ((canonical_pixel + self.old_kb_phys).rem_euclid(self.texture_w as i64)) as f64;
            let u = ((x + 0.5) / p_tex) as f32;
            egui::Rect::from_min_max(egui::pos2(u, 0.0), egui::pos2(u, 1.0))
        };
        // 覆盖区外：左右 Clamp 到最近有效列（显示旧画面，不闪白）。
        if valid_p0 > 0.0 {
            push_piece(&mut out, 0.0, valid_p0, clamp_uv(self.covered_c0));
        }
        if valid_p1 < m_cur {
            push_piece(
                &mut out,
                valid_p1,
                m_cur,
                clamp_uv(self.covered_c0 + self.covered_len - 1),
            );
        }
        if valid_p1 <= valid_p0 {
            return out;
        }
        // 覆盖区内：c 线性映射到物理列 (c + K) mod P，按物理 P 接缝拆段。
        let kf = self.old_kb_phys as f64;
        let mut p = valid_p0;
        let mut x_raw = c_at(p) + kf;
        let end_x = c_at(valid_p1) + kf;
        let mut guard = 0;
        while p < valid_p1 - 1e-9 && guard < 8 {
            guard += 1;
            let q = x_raw.rem_euclid(p_tex);
            let remaining_x = end_x - x_raw;
            let take_x = remaining_x.min(p_tex - q).max(0.0);
            if take_x <= 1e-9 {
                break;
            }
            let p_end = (p + take_x / ratio).min(valid_p1);
            if p_end <= p + 1e-9 {
                break;
            }
            let uv = egui::Rect::from_min_max(
                egui::pos2((q / p_tex) as f32, 0.0),
                egui::pos2(((q + take_x) / p_tex).clamp(0.0, 1.0) as f32, 1.0),
            );
            push_piece(&mut out, p, p_end, uv);
            let advanced_px = (p_end - p) * ratio;
            p = p_end;
            x_raw += advanced_px;
        }
        out
    }

    pub(crate) fn paint(
        &self,
        render_ctx: &RenderContext,
        painter: &egui::Painter,
        content_rect: egui::Rect,
    ) {
        for (dest, uv) in self.pieces(content_rect) {
            render_ctx.paint_front_placed(painter, content_rect, dest, uv);
        }
    }
}

/// 一帧内按预算编排的横向平移任务集合（可跨多段新增切片）。
pub(super) struct HorizontalBatchPlan {
    pub(super) canvas: HorizontalCanvas,
    pub(super) tasks: Vec<yinhe_wgpu::ProgressiveRectBatch>,
    pub(super) total_chunks: u64,
    pub(super) any_segments: bool,
    pub(super) completed_slice: bool,
    pub(super) complete: bool,
}

/// 在预算内连续规划横向新增切片：完成一段后立即以推进后的覆盖区起点规划
/// 下一段，直到追平目标或预算耗尽；因此单次提交可包含多个切片，不再受
/// 单个键盘宽度/单切片每帧的限制。
pub(super) fn plan_horizontal_batch(
    canvas: &HorizontalCanvas,
    renderer: &yinhe_wgpu::InstanceRenderer,
    base: &Uniforms,
    selected_has_notes: bool,
    has_ghost_layer: bool,
    target_floor: i64,
    budget_chunks: u64,
) -> Option<HorizontalBatchPlan> {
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
                    layer: yinhe_wgpu::ProgressiveLayer::Raw,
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
    Some(HorizontalBatchPlan {
        canvas,
        tasks,
        total_chunks,
        any_segments,
        completed_slice,
        complete,
    })
}

impl ProgressiveState {
    #[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
    pub(super) fn seed_horizontal(
        &mut self,
        uniforms: &Uniforms,
        actual: (u32, u32),
        requested: (u32, u32),
        uv_max: (f32, f32),
        content_sig: u64,
        data_sig: u64,
        quality: RenderedQuality,
    ) {
        self.horizontal = HorizontalCanvas::seed(
            uniforms,
            actual,
            requested,
            uv_max,
            content_sig,
            data_sig,
            quality,
        );
    }

    #[cfg(test)]
    pub(super) fn horizontal_test_status(&self) -> Option<(i64, bool)> {
        self.horizontal
            .as_ref()
            .map(|c| (c.covered_floor, c.pending.is_some()))
    }

    #[cfg(test)]
    pub(super) fn horizontal_test_shift_floor(
        &self,
        uniforms: &Uniforms,
        actual: (u32, u32),
    ) -> Option<i64> {
        self.horizontal
            .as_ref()?
            .shift(uniforms, actual)
            .map(|s| s.floor() as i64)
    }

    pub(super) fn horizontal_output(
        &mut self,
        req: &FrameRequest<'_>,
        display: HorizontalDisplay,
        repaint: bool,
    ) -> FrameOutput {
        self.front = Some(FrontInfo {
            content_sig: req.content_sig,
            data_sig: req.data_sig,
            scene: SceneKey::new(req.uniforms),
            quality: RenderedQuality::Raw,
            uv_max: (1.0, 1.0),
        });
        self.output(PaintPlan::Horizontal(display), repaint)
    }

    /// 执行一帧内的一个或多个局部矩形渐进批次（单次提交）。
    pub(super) fn execute_horizontal_rect_tasks(
        &mut self,
        req: &mut FrameRequest<'_>,
        actual: (u32, u32),
        tasks: &[yinhe_wgpu::ProgressiveRectBatch],
        total_chunks: u64,
        any_segments: bool,
    ) -> bool {
        if tasks.is_empty() {
            return true;
        }
        let target_view = req.render_ctx.preview_view().clone();
        let restore = *req.uniforms;
        let ok =
            req.renderer
                .render_progressive_rect_batches(&target_view, actual, &restore, tasks);
        if !ok {
            return false;
        }
        if any_segments {
            self.note_texture_update();
        }
        let gpu_timed = req.renderer.last_submit_gpu_timed();
        self.watch_submit(
            req.render_ctx,
            total_chunks,
            total_chunks > 0,
            gpu_timed,
            false,
        );
        true
    }

    /// 低负载快速路径：先尝试在一次提交内完成局部更新，否则仅当整帧耗时
    /// 预测在预算内才直接整帧绘制；真正超预算才进入跨帧增量。
    pub(super) fn raw_full_frame_fits(&self, req: &FrameRequest<'_>) -> bool {
        let work = req
            .renderer
            .progressive_visible_work(yinhe_wgpu::ProgressiveLayer::Raw, req.uniforms);
        self.full_render_fits(work.total_chunks, req.paint_budget)
    }

    /// 尝试横向循环寻址路径；返回 None 表示需要走现有完整渐进/重绘路径。
    pub(super) fn try_horizontal_frame(
        &mut self,
        req: &mut FrameRequest<'_>,
        actual: (u32, u32),
        uv_max: (f32, f32),
    ) -> Option<FrameOutput> {
        if self.horizontal_zoom.is_some() {
            return self.try_horizontal_zoom_frame(req, actual, uv_max);
        }
        let canvas = self.horizontal.as_ref()?.clone();
        let base_compatible = canvas.data_sig == req.data_sig
            && canvas.content_sig == req.content_sig
            && canvas.layout_compatible(req.uniforms, actual);
        if !base_compatible {
            self.horizontal = None;
            self.horizontal_zoom = None;
            self.front = None;
            return None;
        }
        if !canvas.pan_compatible(req.uniforms, actual) {
            // GPU 正忙：只重投影拉伸旧画面，不启动新的整帧/分带提交。
            if self.in_flight.is_some() {
                let display = self.horizontal.as_ref()?.display(req.uniforms, actual)?;
                return Some(self.horizontal_output(req, display, true));
            }
            // 低负载缩放直接整帧精确绘制，不创建音高带/多视口快照。
            if self.raw_full_frame_fits(req) {
                self.horizontal = None;
                self.horizontal_zoom = None;
                let scene = SceneKey::new(req.uniforms);
                let full_req = req.reborrow();
                return Some(self.draw_full_to_front(full_req, scene, uv_max, false, 0));
            }
            // 仅 ppu 变化的超预算横向缩放：旧纹理拉伸显示，按音高带逐步替换。
            let mut old = self.horizontal.take()?;
            old.pending = None;
            let Some(zoom) = horizontal_zoom::HorizontalZoom::new(
                old,
                req.uniforms,
                actual,
                req.requested_physical,
            ) else {
                self.horizontal_zoom = None;
                self.front = None;
                return None;
            };
            self.horizontal_zoom = Some(zoom);
            return self.try_horizontal_zoom_frame(req, actual, uv_max);
        }
        let shift = match canvas.shift(req.uniforms, actual) {
            Some(s) => s,
            None => {
                self.horizontal = None;
                self.front = None;
                return None;
            }
        };
        let covered_start = canvas.covered_floor as f64;
        let covered_end = covered_start + canvas.m_px as f64;
        // 当前可见规范区间与已有覆盖区完全无交集：旧像素已无参考价值，回退重绘。
        if !(shift < covered_end && shift + canvas.m_px as f64 > covered_start) {
            self.horizontal = None;
            self.front = None;
            return None;
        }
        // 在途期间只读复用旧画面，待完成回调后再推进待更新切片。
        if self.in_flight.is_some() {
            let display = self.horizontal.as_ref()?.display(req.uniforms, actual)?;
            return Some(self.horizontal_output(req, display, true));
        }

        let target_floor = shift.floor() as i64;
        let budget = self.budget_chunks();
        let Some(plan) = plan_horizontal_batch(
            &canvas,
            req.renderer,
            req.uniforms,
            req.selected_has_notes,
            req.renderer.progressive_has_ghost_layer(),
            target_floor,
            budget,
        ) else {
            self.horizontal = None;
            self.front = None;
            return None;
        };
        if !plan.complete && self.raw_full_frame_fits(req) {
            // 局部更新一次提交放不进预算，但整帧本身在预算内：直接整帧完成。
            self.horizontal = None;
            self.horizontal_zoom = None;
            let scene = SceneKey::new(req.uniforms);
            let full_req = req.reborrow();
            return Some(self.draw_full_to_front(full_req, scene, uv_max, false, 0));
        }
        let completed_slice = plan.completed_slice;
        let tasks = plan.tasks;
        let total_chunks = plan.total_chunks;
        let any_segments = plan.any_segments;
        self.horizontal = Some(plan.canvas);
        if !tasks.is_empty() {
            let ok =
                self.execute_horizontal_rect_tasks(req, actual, &tasks, total_chunks, any_segments);
            if !ok {
                self.horizontal = None;
                self.front = None;
                return Some(FrameOutput {
                    paint: PaintPlan::LegacyDraw,
                    repaint: false,
                });
            }
            if completed_slice {
                self.front_changed_at = Some(Instant::now());
            }
        }
        let display = match self
            .horizontal
            .as_ref()
            .and_then(|c| c.display(req.uniforms, actual))
        {
            Some(d) => d,
            None => {
                self.horizontal = None;
                self.front = None;
                return Some(FrameOutput {
                    paint: PaintPlan::LegacyDraw,
                    repaint: false,
                });
            }
        };
        let more = self.horizontal.as_ref().is_some_and(|c| {
            c.pending.is_some()
                || c.shift(req.uniforms, actual)
                    .is_some_and(|shift| shift.floor() as i64 != c.covered_floor)
        });
        Some(self.horizontal_output(req, display, more))
    }
}
