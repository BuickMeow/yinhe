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

use super::placement::content_insets_parts;
use super::*;

mod display;
mod plan;

pub(crate) use display::HorizontalDisplay;
use plan::{plan_diagonal_batch, plan_horizontal_batch};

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
