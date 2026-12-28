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

/// 横向增量画布建立被拒的结构化原因（诊断/Tracy 与回归统计用）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SeedReject {
    PartialQuality = 0,
    SizeClipped = 1,
    PartialUv = 2,
    UnsupportedView = 3,
    InvalidViewport = 4,
    InvalidScale = 5,
    KeyboardNotAligned = 6,
    EmptyContent = 7,
}

pub(super) const SEED_REJECT_COUNT: usize = 8;

impl SeedReject {
    #[allow(dead_code)]
    pub(super) fn label(self) -> &'static str {
        match self {
            SeedReject::PartialQuality => "partial_quality",
            SeedReject::SizeClipped => "size_clipped",
            SeedReject::PartialUv => "partial_uv",
            SeedReject::UnsupportedView => "unsupported_view",
            SeedReject::InvalidViewport => "invalid_viewport",
            SeedReject::InvalidScale => "invalid_scale",
            SeedReject::KeyboardNotAligned => "keyboard_not_aligned",
            SeedReject::EmptyContent => "empty_content",
        }
    }
}

/// 已建立横向画布被丢弃的结构化原因。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum InvalidateReason {
    Data = 0,
    Style = 1,
    Layout = 2,
    PanMiss = 3,
}

pub(super) const INVALIDATE_REASON_COUNT: usize = 4;

impl InvalidateReason {
    #[allow(dead_code)]
    pub(super) fn label(self) -> &'static str {
        match self {
            InvalidateReason::Data => "data",
            InvalidateReason::Style => "style",
            InvalidateReason::Layout => "layout",
            InvalidateReason::PanMiss => "pan_miss",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct HorizontalKey {
    actual_w: u32,
    actual_h: u32,
    width_bits: u32,
    height_bits: u32,
    keyboard_bits: u32,
    key_height_bits: u32,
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
        let work = {
            #[cfg(feature = "tracy")]
            let _visible_work_span = tracy_client::span!("PR::VisibleWork");
            renderer.progressive_visible_work(canvas.layer, &work_uniforms)
        };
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
    pub(super) anchor_o: f64,
    pub(super) anchor_ppu: f32,
    pub(super) anchor_sx: f64,
    /// 种子帧的纵向滚动值与物理像素缩放（垂直环坐标锚点）。
    pub(super) anchor_scroll_y: f32,
    pub(super) anchor_sy: f64,
    pub(super) kb_phys: i64,
    pub(super) p_px: i64,
    pub(super) m_px: i64,
    pub(super) covered_floor: i64,
    /// 垂直环覆盖区规范起点（物理行坐标 mod 纹理高）。
    pub(super) covered_y_floor: i64,
    pub(super) content_sig: u64,
    pub(super) data_sig: u64,
    pub(super) style_sig: u64,
    pub(super) quality: RenderedQuality,
    pub(super) layer: yinhe_wgpu::ProgressiveLayer,
    pending: Option<HorizontalPending>,
}

impl HorizontalCanvas {
    pub(super) fn has_pending(&self) -> bool {
        self.pending.is_some()
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn seed(
        uniforms: &Uniforms,
        actual: (u32, u32),
        requested: (u32, u32),
        uv_max: (f32, f32),
        content_sig: u64,
        data_sig: u64,
        style_sig: u64,
        quality: RenderedQuality,
    ) -> Result<Self, SeedReject> {
        let layer = match quality {
            RenderedQuality::Raw => yinhe_wgpu::ProgressiveLayer::Raw,
            RenderedQuality::Summary(level) => yinhe_wgpu::ProgressiveLayer::Summary(level),
            RenderedQuality::Partial => return Err(SeedReject::PartialQuality),
        };
        if actual != requested {
            return Err(SeedReject::SizeClipped);
        }
        if uv_max.0 < 1.0 - 1e-4 || uv_max.1 < 1.0 - 1e-4 {
            return Err(SeedReject::PartialUv);
        }
        if uniforms.mode != 1 || uniforms.orientation != 0 {
            return Err(SeedReject::UnsupportedView);
        }
        if uniforms.width <= 0.0
            || uniforms.height <= 0.0
            || uniforms.key_height <= 0.0
            || !uniforms.pixels_per_tick.is_finite()
            || uniforms.pixels_per_tick <= 0.0
            || actual.0 == 0
            || actual.1 == 0
        {
            return Err(SeedReject::InvalidViewport);
        }
        let sx = f64::from(actual.0) / f64::from(uniforms.width);
        if !sx.is_finite() || sx <= 0.0 {
            return Err(SeedReject::InvalidScale);
        }
        let kb = f64::from(uniforms.keyboard_width) * sx;
        if !kb.is_finite() || (kb - kb.round()).abs() > 1e-3 {
            return Err(SeedReject::KeyboardNotAligned);
        }
        let kb_phys = kb.round() as i64;
        let p_px = i64::from(actual.0);
        let m_px = p_px - kb_phys;
        if kb_phys <= 0 || m_px <= 0 {
            return Err(SeedReject::EmptyContent);
        }
        let anchor_o = world_physical_time(uniforms, sx).ok_or(SeedReject::InvalidScale)?;
        let sy = f64::from(actual.1) / f64::from(uniforms.height);
        if !sy.is_finite() || sy <= 0.0 {
            return Err(SeedReject::InvalidScale);
        }
        Ok(Self {
            key: HorizontalKey::from_uniforms(uniforms, actual),
            anchor_o,
            anchor_ppu: uniforms.pixels_per_tick,
            anchor_sx: sx,
            anchor_scroll_y: uniforms.scroll_y,
            anchor_sy: sy,
            kb_phys,
            p_px,
            m_px,
            covered_floor: 0,
            covered_y_floor: 0,
            content_sig,
            data_sig,
            style_sig,
            quality,
            layer,
            pending: None,
        })
    }

    pub(super) fn update_signatures(&mut self, content_sig: u64, data_sig: u64, style_sig: u64) {
        self.content_sig = content_sig;
        self.data_sig = data_sig;
        self.style_sig = style_sig;
    }

    pub(super) fn layout_compatible(&self, uniforms: &Uniforms, actual: (u32, u32)) -> bool {
        self.key == HorizontalKey::from_uniforms(uniforms, actual)
    }

    pub(super) fn pan_compatible(&self, uniforms: &Uniforms, actual: (u32, u32)) -> bool {
        self.layout_compatible(uniforms, actual)
            && uniforms.pixels_per_tick.to_bits() == self.anchor_ppu.to_bits()
    }

    pub(super) fn shift(&self, uniforms: &Uniforms, actual: (u32, u32)) -> Option<f64> {
        if uniforms.width <= 0.0 || actual.0 == 0 || !self.pan_compatible(uniforms, actual) {
            return None;
        }
        let sx = f64::from(actual.0) / f64::from(uniforms.width);
        let o = world_physical_time(uniforms, sx)?;
        let shift = o - self.anchor_o;
        (shift.is_finite() && shift.abs() < 1e15).then_some(shift)
    }

    /// 当前视口相对种子帧的纵向规范物理位移（正值 = 可见内容规范起点下移）。
    pub(super) fn vertical_shift(&self, uniforms: &Uniforms) -> Option<f64> {
        let shift = self.anchor_sy * f64::from(uniforms.scroll_y - self.anchor_scroll_y);
        (shift.is_finite() && shift.abs() < 1e15).then_some(shift)
    }

    /// 仅用于 cull 候选区间计算：局部坐标 x = 规范像素 c - u0，宽度收窄到新增切片。
    pub(super) fn slice_work_uniforms(
        &self,
        base: &Uniforms,
        u0: i64,
        width_phys: u32,
    ) -> Option<Uniforms> {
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
    pub(super) fn slice_render_uniforms(
        &self,
        base: &Uniforms,
        u0: i64,
        physical_x: i64,
    ) -> Option<Uniforms> {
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

    /// 当前目标是否仍有等待补画的平移（横向或纵向覆盖区未追平/超出覆盖区）。
    pub(super) fn pending_for(&self, uniforms: &Uniforms, actual: (u32, u32)) -> bool {
        if !self.pan_compatible(uniforms, actual) {
            return true;
        }
        let Some(shift) = self.shift(uniforms, actual) else {
            return true;
        };
        let Some(shift_y) = self.vertical_shift(uniforms) else {
            return true;
        };
        let tx = shift.floor() as i64;
        let ty = shift_y.floor() as i64;
        if tx != self.covered_floor || ty != self.covered_y_floor {
            return true;
        }
        let covered_start = self.covered_floor as f64;
        let covered_end = covered_start + self.m_px as f64;
        if !(shift < covered_end && shift + self.m_px as f64 > covered_start) {
            return true;
        }
        let h = i64::from(self.key.actual_h) as f64;
        let covered_y_start = self.covered_y_floor as f64;
        let covered_y_end = covered_y_start + h;
        !(shift_y < covered_y_end && shift_y + h > covered_y_start)
    }

    /// 二维环局部批次的实际绘制 uniforms：把规范矩形起点 `(c0, r0)` 映射到
    /// 物理目标左上角 `(px0, py0)`；视口仍保持完整物理范围，由 scissor 限定写入。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn slice_render_uniforms_2d(
        &self,
        base: &Uniforms,
        c0: i64,
        r0: i64,
        px0: i64,
        py0: i64,
    ) -> Option<Uniforms> {
        if self.anchor_sx <= 0.0 || self.anchor_sy <= 0.0 {
            return None;
        }
        let sx = self.anchor_sx;
        let sy = self.anchor_sy;
        let ppu = f64::from(base.pixels_per_tick);
        let rate = ppu * sx;
        if !rate.is_finite() || rate <= 0.0 {
            return None;
        }
        let origin = f64::from(base.tick_origin);
        let k_eff = px0 as f64 - c0 as f64;
        let scroll_logical = (self.anchor_o - origin * rate - k_eff) / sx;
        let scroll_y_logical = f64::from(self.anchor_scroll_y) + (r0 - py0) as f64 / sy;
        let mut v = *base;
        v.keyboard_width = 0.0;
        v.scroll_x = scroll_logical as f32;
        v.scroll_y = scroll_y_logical as f32;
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
            old_sy: self.anchor_sy,
            anchor_scroll_y: self.anchor_scroll_y,
            cur_scroll_y: uniforms.scroll_y,
            covered_r0: self.covered_y_floor,
            covered_r_len: i64::from(actual.1),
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
    old_sy: f64,
    anchor_scroll_y: f32,
    cur_scroll_y: f32,
    covered_r0: i64,
    covered_r_len: i64,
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
    ///
    /// 横向与纵向都按环寻址：规范列 `(c + K) mod P`、规范行 `r mod H`；
    /// 任一轴在物理纹理接缝处拆分片段，覆盖区外按最近有效列/行 Clamp。
    pub(crate) fn pieces(&self, content_rect: egui::Rect) -> Vec<(egui::Rect, egui::Rect)> {
        let mut out = Vec::new();
        if self.texture_w == 0
            || self.texture_h == 0
            || self.view_w <= 0.0
            || self.view_h <= 0.0
            || self.cur_sx <= 0.0
            || self.old_sy <= 0.0
            || self.ratio <= 0.0
            || self.covered_len <= 0
            || self.covered_r_len <= 0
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
        let h_tex = f64::from(self.texture_h);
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
        let y_frac = |q: f64| -> f32 {
            let cur_sy = h_tex / f64::from(self.view_h);
            let logical = f64::from(self.insets.top) + q / cur_sy;
            (logical / f64::from(self.view_h)) as f32
        };
        // X 方向物理内容坐标片段 -> UV u。
        let mut x_segs: Vec<(f64, f64, f32, f32)> = Vec::new();
        let clamp_u = |canonical_pixel: i64| -> f32 {
            let x = ((canonical_pixel + self.old_kb_phys).rem_euclid(self.texture_w as i64)) as f64;
            ((x + 0.5) / p_tex) as f32
        };
        if valid_p0 > 0.0 {
            let u = clamp_u(self.covered_c0);
            x_segs.push((0.0, valid_p0, u, u));
        }
        if valid_p1 < m_cur {
            let u = clamp_u(self.covered_c0 + self.covered_len - 1);
            x_segs.push((valid_p1, m_cur, u, u));
        }
        if valid_p1 > valid_p0 + 1e-9 {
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
                x_segs.push((
                    p,
                    p_end,
                    (q / p_tex) as f32,
                    ((q + take_x) / p_tex).clamp(0.0, 1.0) as f32,
                ));
                let advanced_px = (p_end - p) * ratio;
                p = p_end;
                x_raw += advanced_px;
            }
        }
        if x_segs.is_empty() {
            let u = clamp_u(self.covered_c0);
            x_segs.push((0.0, m_cur, u, u));
        }
        // Y 方向：当前屏幕物理行 q -> 规范 r = q + d，物理行 = r mod H。
        let d = self.old_sy * f64::from(self.cur_scroll_y - self.anchor_scroll_y);
        let r0 = self.covered_r0 as f64;
        let r1 = r0 + self.covered_r_len as f64;
        let valid_q0 = (r0 - d).clamp(0.0, h_tex);
        let valid_q1 = (r1 - d).clamp(0.0, h_tex);
        let clamp_v = |canonical_row: i64| -> f32 {
            let row = canonical_row.rem_euclid(self.texture_h as i64) as f64;
            ((row + 0.5) / h_tex) as f32
        };
        let mut y_segs: Vec<(f64, f64, f32, f32)> = Vec::new();
        if valid_q0 > 0.0 {
            let v = clamp_v(self.covered_r0);
            y_segs.push((0.0, valid_q0, v, v));
        }
        if valid_q1 < h_tex {
            let v = clamp_v(self.covered_r0 + self.covered_r_len - 1);
            y_segs.push((valid_q1, h_tex, v, v));
        }
        if valid_q1 > valid_q0 + 1e-9 {
            let phys_start = r0.rem_euclid(h_tex);
            let mut q = valid_q0;
            let mut guard = 0;
            while q < valid_q1 - 1e-9 && guard < 8 {
                guard += 1;
                let raw = (phys_start + (q + d - r0)).rem_euclid(h_tex);
                let raw = if raw >= h_tex - 1e-9 { 0.0 } else { raw };
                let remaining = valid_q1 - q;
                let take = remaining.min((h_tex - raw).max(1e-9));
                if take <= 1e-9 {
                    break;
                }
                let q_end = (q + take).min(valid_q1);
                if q_end <= q + 1e-9 {
                    break;
                }
                y_segs.push((
                    q,
                    q_end,
                    (raw / h_tex) as f32,
                    ((raw + take) / h_tex).clamp(0.0, 1.0) as f32,
                ));
                q = q_end;
            }
        }
        if y_segs.is_empty() {
            let v = clamp_v(self.covered_r0);
            y_segs.push((0.0, h_tex, v, v));
        }
        for &(px0, px1, u0, u1) in &x_segs {
            if px1 <= px0 + 1e-9 {
                continue;
            }
            let x0 = content_rect.min.x + x_frac(px0) * content_rect.width();
            let x1 = content_rect.min.x + x_frac(px1) * content_rect.width();
            if x1 <= x0 {
                continue;
            }
            for &(q0, q1, v0, v1) in &y_segs {
                if q1 <= q0 + 1e-9 {
                    continue;
                }
                let y0 = content_rect.min.y + y_frac(q0) * content_rect.height();
                let y1 = content_rect.min.y + y_frac(q1) * content_rect.height();
                if y1 <= y0 {
                    continue;
                }
                let dest = egui::Rect::from_min_max(egui::pos2(x0, y0), egui::pos2(x1, y1));
                let uv = egui::Rect::from_min_max(egui::pos2(u0, v0), egui::pos2(u1, v1));
                if dest.width() > 0.0 && dest.height() > 0.0 {
                    out.push((dest, uv));
                }
            }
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
    pub(super) fn plan_region_tasks(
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
            let h = i64::from(self.key.actual_h);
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
        let h_tex = i64::from(self.key.actual_h);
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
fn plan_diagonal_batch(
    canvas: &HorizontalCanvas,
    renderer: &yinhe_wgpu::InstanceRenderer,
    base: &Uniforms,
    selected_has_notes: bool,
    target_x: i64,
    target_y: i64,
    budget: u64,
) -> Option<HorizontalBatchPlan> {
    let cx = canvas.covered_floor;
    let cy = canvas.covered_y_floor;
    let m = canvas.m_px;
    let h = i64::from(canvas.key.actual_h);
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
            canvas.layer,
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
pub(super) fn plan_horizontal_batch(
    canvas: &HorizontalCanvas,
    renderer: &yinhe_wgpu::InstanceRenderer,
    base: &Uniforms,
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
                    layer: canvas.layer,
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

impl ProgressiveState {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn seed_horizontal(
        &mut self,
        uniforms: &Uniforms,
        actual: (u32, u32),
        requested: (u32, u32),
        uv_max: (f32, f32),
        content_sig: u64,
        data_sig: u64,
        style_sig: u64,
        quality: RenderedQuality,
    ) {
        match HorizontalCanvas::seed(
            uniforms,
            actual,
            requested,
            uv_max,
            content_sig,
            data_sig,
            style_sig,
            quality,
        ) {
            Ok(canvas) => {
                self.horizontal = Some(canvas);
                self.perf_horizontal_seed_ok = self.perf_horizontal_seed_ok.saturating_add(1);
            }
            Err(reason) => {
                self.horizontal = None;
                self.perf_horizontal_seed_rejects[reason as usize] =
                    self.perf_horizontal_seed_rejects[reason as usize].saturating_add(1);
                #[cfg(feature = "tracy")]
                tracy_client::plot!("PR horizontal seed reject code", reason as usize as f64);
            }
        }
    }

    /// 记录横向画布失效原因并清空（诊断/Tracy 用）。
    pub(super) fn drop_horizontal(&mut self, reason: InvalidateReason) {
        self.perf_horizontal_invalidations[reason as usize] =
            self.perf_horizontal_invalidations[reason as usize].saturating_add(1);
        #[cfg(feature = "tracy")]
        tracy_client::plot!("PR horizontal invalidated code", reason as usize as f64);
        self.horizontal = None;
    }

    #[cfg(test)]
    pub(super) fn horizontal_test_status(&self) -> Option<(i64, bool)> {
        self.horizontal
            .as_ref()
            .map(|c| (c.covered_floor, c.pending.is_some()))
    }

    #[cfg(test)]
    pub(super) fn horizontal_test_status_2d(&self) -> Option<(i64, i64, bool)> {
        self.horizontal
            .as_ref()
            .map(|c| (c.covered_floor, c.covered_y_floor, c.pending.is_some()))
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

    #[cfg(test)]
    pub(super) fn horizontal_test_shift_y_floor(&self, uniforms: &Uniforms) -> Option<i64> {
        self.horizontal
            .as_ref()?
            .vertical_shift(uniforms)
            .map(|s| s.floor() as i64)
    }

    pub(super) fn horizontal_output(
        &mut self,
        ctx: &FrameCtx,
        display: HorizontalDisplay,
        repaint: bool,
    ) -> FrameOutput {
        // 缩放期间横向画布只用于拉伸旧画面预览：纹理内容仍是旧锚定比例，
        // 不能把 front.scene 记成当前视口，否则停稳后整帧重绘判断会误判已是最新。
        let pan_quality = self
            .horizontal
            .as_ref()
            .filter(|c| c.pan_compatible(&ctx.uniforms, ctx.actual))
            .map(|c| c.quality);
        if let Some(quality) = pan_quality {
            self.front = Some(FrontInfo {
                content_sig: ctx.content_sig,
                data_sig: ctx.data_sig,
                style_sig: ctx.style_sig,
                scene: SceneKey::new(&ctx.uniforms),
                quality,
                uv_max: (1.0, 1.0),
            });
        }
        self.output(PaintPlan::Horizontal(display), repaint)
    }

    /// 执行一帧内的一个或多个局部矩形渐进批次（单次提交）。
    pub(super) fn execute_horizontal_rect_tasks(
        &mut self,
        renderer: &mut yinhe_wgpu::InstanceRenderer,
        ctx: &FrameCtx,
        tasks: &[yinhe_wgpu::ProgressiveRectBatch],
        total_chunks: u64,
        any_segments: bool,
    ) -> bool {
        if tasks.is_empty() {
            return true;
        }
        let ok = {
            #[cfg(feature = "tracy")]
            let _draw_rects_span = tracy_client::span!("PR::DrawRects");
            renderer.render_progressive_rect_batches(&ctx.target, ctx.actual, &ctx.uniforms, tasks)
        };
        if !ok {
            return false;
        }
        if any_segments {
            self.note_texture_update();
        }
        let gpu_timed = renderer.last_submit_gpu_timed();
        // 局部矩形批次通常只有几十个 chunk，固定完成延迟占主导，
        // 不参与时长片预算校准。
        self.watch_submit(ctx, total_chunks, false, gpu_timed, false);
        true
    }

    /// 单步推进横向平移 / 缩放创建；返回 None 表示横向状态作废、应回退通用整帧路径。
    pub(super) fn pump_horizontal(
        &mut self,
        renderer: &mut yinhe_wgpu::InstanceRenderer,
        ctx: &FrameCtx,
        budget: u64,
        capped: bool,
        mut render_ctx: Option<&mut RenderContext>,
    ) -> Option<bool> {
        let canvas = self.horizontal.as_ref()?.clone();
        if canvas.data_sig != ctx.data_sig
            || canvas.content_sig != ctx.content_sig
            || !canvas.layout_compatible(&ctx.uniforms, ctx.actual)
        {
            let reason = if canvas.data_sig != ctx.data_sig {
                horizontal::InvalidateReason::Data
            } else if canvas.content_sig != ctx.content_sig {
                horizontal::InvalidateReason::Style
            } else {
                horizontal::InvalidateReason::Layout
            };
            self.drop_horizontal(reason);
            return None;
        }
        if !canvas.pan_compatible(&ctx.uniforms, ctx.actual) {
            // 单纹理内混合「旧画面拉伸」与「新比例区域」会覆盖旧画面在其它屏幕
            // 位置需要的源像素；缩放只在 GPU 空闲时整帧原子重绘，忙时由 compose
            // 继续显示旧纹理拉伸。后台推进器不在剩余小窗口里启动整帧，交给下一 UI 帧。
            // 连续缩放导致的每帧视图变化若整帧超出预算则暂缓，停稳后走统一预算补全。
            if capped {
                return Some(false);
            }
            // 连续缩放（视图参数每帧都在变）且整帧重绘超出统一帧预算时，
            // 保留旧画布拉伸预览，不逐帧提交超大整帧；停稳后按预算原子重绘或渐近补全。
            let full_chunks = {
                #[cfg(feature = "tracy")]
                let _visible_work_span = tracy_client::span!("PR::VisibleWork");
                renderer
                    .progressive_visible_work(canvas.layer, &ctx.uniforms)
                    .total_chunks
            };
            let fits = self.zoom_full_render_fits(full_chunks);
            #[cfg(feature = "tracy")]
            {
                tracy_client::plot!("PR zoom full chunks", full_chunks as f64);
                tracy_client::plot!(
                    "PR zoom deferred",
                    f64::from(!fits && self.projection_changed)
                );
            }
            if !fits {
                if self.projection_changed {
                    // 连续缩放进行中：保留旧画布拉伸预览，下一帧视图稳定后再推进。
                    return Some(false);
                }
                // 缩放停稳但整帧超出帧预算：交给统一渐进调度按预算补全；
                // 保留旧横向画布作为隐藏重建期间的预览，避免清屏扫描。
                return None;
            }
            self.horizontal = None;
            let ok = self.draw_full_to_front(renderer, ctx, false, 0, render_ctx.as_deref_mut());
            return Some(ok);
        }
        let shift = match canvas.shift(&ctx.uniforms, ctx.actual) {
            Some(s) => s,
            None => {
                self.drop_horizontal(horizontal::InvalidateReason::PanMiss);
                self.front = None;
                return None;
            }
        };
        // 纵向或斜向平移走二维环同步批次：新进入的规范行写入已滚出覆盖区的
        // 物理行，不保留 pending（无 spare 行时不能边写边继续显示旧覆盖）。
        let planar_only = canvas.covered_y_floor == 0
            && ctx.uniforms.scroll_y.to_bits() == canvas.anchor_scroll_y.to_bits();
        if !planar_only {
            let Some(shift_y) = canvas.vertical_shift(&ctx.uniforms) else {
                self.drop_horizontal(horizontal::InvalidateReason::PanMiss);
                self.front = None;
                return None;
            };
            let target_x = shift.floor() as i64;
            let target_y = shift_y.floor() as i64;
            let Some(plan) = plan_diagonal_batch(
                &canvas,
                renderer,
                &ctx.uniforms,
                ctx.selected_has_notes,
                target_x,
                target_y,
                budget,
            ) else {
                self.drop_horizontal(horizontal::InvalidateReason::PanMiss);
                self.front = None;
                return None;
            };
            let changed = plan.completed_slice;
            let tasks = plan.tasks;
            let total_chunks = plan.total_chunks;
            let any_segments = plan.any_segments;
            self.horizontal = Some(plan.canvas);
            if tasks.is_empty() {
                return Some(false);
            }
            let ok = self.execute_horizontal_rect_tasks(
                renderer,
                ctx,
                &tasks,
                total_chunks,
                any_segments,
            );
            if !ok {
                self.horizontal = None;
                self.front = None;
                self.legacy_fallback = true;
                return Some(false);
            }
            if changed {
                self.front_changed_at = Some(Instant::now());
            }
            return Some(true);
        }
        let covered_start = canvas.covered_floor as f64;
        let covered_end = covered_start + canvas.m_px as f64;
        // 当前可见规范区间与已有覆盖区完全无交集：旧像素已无参考价值，回退重绘。
        if !(shift < covered_end && shift + canvas.m_px as f64 > covered_start) {
            self.drop_horizontal(horizontal::InvalidateReason::PanMiss);
            self.front = None;
            return None;
        }
        let target_floor = shift.floor() as i64;
        let Some(plan) = plan_horizontal_batch(
            &canvas,
            renderer,
            &ctx.uniforms,
            ctx.selected_has_notes,
            renderer.progressive_has_ghost_layer(),
            target_floor,
            budget,
        ) else {
            self.drop_horizontal(horizontal::InvalidateReason::PanMiss);
            self.front = None;
            return None;
        };
        if !plan.complete && !capped {
            // 局部更新一次提交放不进预算，但整帧在预算内：直接整帧完成。
            let raw_work = {
                #[cfg(feature = "tracy")]
                let _visible_work_span = tracy_client::span!("PR::VisibleWork");
                renderer.progressive_visible_work(canvas.layer, &ctx.uniforms)
            };
            if self.full_render_fits(raw_work.total_chunks) {
                self.horizontal = None;
                let ok = self.draw_full_to_front(renderer, ctx, false, 0, render_ctx);
                return Some(ok);
            }
        }
        let completed_slice = plan.completed_slice;
        let tasks = plan.tasks;
        let total_chunks = plan.total_chunks;
        let any_segments = plan.any_segments;
        self.horizontal = Some(plan.canvas);
        if tasks.is_empty() {
            return Some(false);
        }
        let ok =
            self.execute_horizontal_rect_tasks(renderer, ctx, &tasks, total_chunks, any_segments);
        if !ok {
            self.horizontal = None;
            self.front = None;
            self.legacy_fallback = true;
            return Some(false);
        }
        if completed_slice {
            self.front_changed_at = Some(Instant::now());
        }
        Some(true)
    }
}
