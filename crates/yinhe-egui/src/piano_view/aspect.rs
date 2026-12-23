//! PR「方形比例锁定」：让基准时值（N 分音符 / N tick）在屏幕上显示为正方形。
//!
//! 音符宽度的唯一来源是 `像素/tick × 时值 tick`（shader 里算），行高唯一来源是
//! `key_height × 行单位数`，所以只要本帧的
//! `pixels_per_tick × ticks == key_height` 成立，基准时值的音符就是正方形。
//! 这里只修正这两个缩放值，不碰 GPU uniform / 实例数据 / cull。
//!
//! 收口时机：每帧 `clamp_scroll` 之后、GPU 上传之前。缩放可能是横轴（时间）或
//! 纵轴（音高）发起的，按「与上一帧相比变化更大的那个轴」为准把另一个轴拉过去；
//! 某个轴被视口/常量硬范围夹住时，用夹住后的值反推另一个轴，保证等式仍成立。

use yinhe_types::{PIXELS_PER_TICK_MAX, PIXELS_PER_TICK_MIN, PianoRollView};

/// 判定「比例已经成立」的相对误差容差：低于它不再修正，避免每帧来回抖动。
pub(crate) const SQUARE_EPSILON: f32 = 1e-4;

/// 方形锁定收口：给定当前 / 上一帧两轴缩放，返回应写入的 `(ppu, key_height)`。
///
/// - `ppu`：`pixels_per_tick`（px / tick）；`key_height`：一行音的像素高。
/// - `prev`：上一帧收口后的同一对值（`None` = 首次启用 / 没有记录，以行高为准）。
/// - `ticks`：基准时值的 tick 数；0 = 无有效基准，原样返回。
/// - 两个 `_range` 为硬夹范围（ppu 常量、行高由视口换算）。
///
/// 返回值始终满足 `ppu * ticks == key_height`（除 ticks 为 0 或输入非法），
/// 除非两个夹范围互相冲突——此时 ppu 的绝对范围优先。
pub(crate) fn reconcile_square(
    ppu: f64,
    key_height: f32,
    prev: Option<(f64, f32)>,
    ticks: u32,
    ppu_range: (f64, f64),
    kh_range: (f32, f32),
) -> (f64, f32) {
    if ticks == 0 || !ppu.is_finite() || !key_height.is_finite() || ppu <= 0.0 || key_height <= 0.0
    {
        return (ppu, key_height);
    }
    let ticks_f = f64::from(ticks);
    let kh_f = f64::from(key_height);
    let (ppu_lo, ppu_hi) = ordered(ppu_range);
    let (kh_lo, kh_hi) = ordered_f32(kh_range);

    // 已成立（相对误差 < SQUARE_EPSILON）：不动。
    if (ppu * ticks_f - kh_f).abs() <= kh_f * f64::from(SQUARE_EPSILON) {
        return (ppu, key_height);
    }

    // 本帧两轴谁动得多就以谁为准；没有上一帧记录（刚启用）或两轴都没动时
    // 以行高为准反推 ppu（行高更接近「用户看到的键数」直觉）。
    let ppu_leads = match prev {
        Some((p0, k0)) if p0 > 0.0 && k0 > 0.0 => {
            (ppu / p0).ln().abs() > (kh_f / f64::from(k0)).ln().abs()
        }
        _ => false,
    };

    let (mut p, mut kh) = if ppu_leads {
        let p = ppu.clamp(ppu_lo, ppu_hi);
        (p, p * ticks_f)
    } else {
        let kh = kh_f.clamp(f64::from(kh_lo), f64::from(kh_hi));
        (kh / ticks_f, kh)
    };
    // 行高越界 → 夹住后反推 ppu。
    if kh < f64::from(kh_lo) || kh > f64::from(kh_hi) {
        kh = kh.clamp(f64::from(kh_lo), f64::from(kh_hi));
        p = kh / ticks_f;
    }
    // ppu 越界 → 夹住后反推行高；等式由这次反推保证。
    if p < ppu_lo || p > ppu_hi {
        p = p.clamp(ppu_lo, ppu_hi);
        kh = p * ticks_f;
    }
    (p, kh as f32)
}

/// 把范围摆成 `(lo, hi)`（调用方偶尔会传反，避免 clamp panic）。
fn ordered((a, b): (f64, f64)) -> (f64, f64) {
    if a <= b { (a, b) } else { (b, a) }
}

fn ordered_f32((a, b): (f32, f32)) -> (f32, f32) {
    if a <= b { (a, b) } else { (b, a) }
}

/// 每帧收口：把 `reconcile_square` 的结果写回视图，并更新上一帧记录。
///
/// `view.viewport_h` 由 `clamp_scroll` 写入（= 副轴视口长度），行高硬范围与
/// `clamp_scroll` / `zoom_cross_around` 完全同口径：`[视口/键数, 视口/12]`。
/// `ppu_min` 是 ppu 的实际下限（CLIP 模式会抬高到「整段 Clip 铺满视口」）。
/// `ticks == 0`（关闭或基准非法）时清掉上一帧记录，下次启用按行高重新对齐。
pub(crate) fn apply_square_lock(
    view: &mut PianoRollView,
    prev: &mut Option<(f64, f32)>,
    ticks: u32,
    ppu_min: f64,
) {
    if ticks == 0 {
        *prev = None;
        return;
    }
    let cross = view.viewport_h;
    let count = view.layout.count.max(1) as f32;
    let kh_range = if cross > 0.0 {
        (cross / count, cross / 12.0)
    } else {
        (0.0, f32::INFINITY)
    };
    let ppu_lo = ppu_min.clamp(PIXELS_PER_TICK_MIN, PIXELS_PER_TICK_MAX);
    let (ppu, key_height) = reconcile_square(
        view.base.pixels_per_tick,
        view.key_height,
        *prev,
        ticks,
        (ppu_lo, PIXELS_PER_TICK_MAX),
        kh_range,
    );
    if ppu != view.base.pixels_per_tick || key_height != view.key_height {
        view.base.pixels_per_tick = ppu;
        view.key_height = key_height;
        view.base.dirty = true;
        // 行高变了 → 副轴滚动上限跟着变，同帧夹一次，避免多滚一帧。
        if cross > 0.0 {
            view.clamp_cross_scroll(cross);
        }
    }
    *prev = Some((ppu, key_height));
}

#[cfg(test)]
mod tests {
    use super::*;
    use yinhe_types::{Orientation, TimelineViewBase};

    const PPQ: u32 = 480;
    /// 1/16 分音符在 480 PPQ 下 = 120 tick。
    const TICKS: u32 = 120;
    const PPU_RANGE: (f64, f64) = (PIXELS_PER_TICK_MIN, PIXELS_PER_TICK_MAX);
    const KH_RANGE: (f32, f32) = (5.0, 40.0);

    /// 基准常量和设置里的 1/16 默认值同一来源。
    #[test]
    fn default_base_matches_ticks() {
        assert_eq!(
            yinhe_editor_core::quantize::QuantizePreset::Fraction(1, 16).tick_interval(PPQ),
            TICKS
        );
    }

    fn assert_square(ppu: f64, key_height: f32) {
        let kh = f64::from(key_height);
        assert!(
            (ppu * f64::from(TICKS) - kh).abs() <= kh * f64::from(SQUARE_EPSILON),
            "方形不成立: ppu={ppu} kh={key_height} (ppu*ticks={})",
            ppu * f64::from(TICKS)
        );
    }

    #[test]
    fn horizontal_zoom_pulls_key_height() {
        // 横轴缩放 2×：key_height 跟着 2×。
        let (ppu, kh) = reconcile_square(0.2, 10.0, Some((0.1, 10.0)), TICKS, PPU_RANGE, KH_RANGE);
        assert!((ppu - 0.2).abs() < 1e-6);
        assert!((kh - 24.0).abs() < 1e-4);
        assert_square(ppu, kh);
    }

    #[test]
    fn vertical_zoom_pulls_pixels_per_tick() {
        // 纵轴缩放 0.5×：ppu 跟着 0.5×。
        let (ppu, kh) = reconcile_square(0.2, 12.0, Some((0.2, 24.0)), TICKS, PPU_RANGE, KH_RANGE);
        assert!((ppu - 0.1).abs() < 1e-6);
        assert!((kh - 12.0).abs() < 1e-4);
        assert_square(ppu, kh);
    }

    #[test]
    fn ppu_clamped_upper_pulls_key_height() {
        // ppu 被上限夹住：行高按夹住后的 ppu 重算。
        let ticks = 2;
        let (ppu, kh) = reconcile_square(
            PIXELS_PER_TICK_MAX * 2.0,
            30.0,
            Some((PIXELS_PER_TICK_MAX, 30.0)),
            ticks,
            PPU_RANGE,
            KH_RANGE,
        );
        assert!((ppu - PIXELS_PER_TICK_MAX).abs() < 1e-6);
        assert!((f64::from(kh) - PIXELS_PER_TICK_MAX * f64::from(ticks)).abs() < 1e-4);
    }

    #[test]
    fn key_height_clamped_pulls_pixels_per_tick() {
        // 行高触顶（视口 / 12 上限）：ppu 按夹住后的行高反推。
        let (ppu, kh) = reconcile_square(0.4, 30.0, Some((0.1, 30.0)), TICKS, PPU_RANGE, KH_RANGE);
        assert!((kh - KH_RANGE.1).abs() < 1e-4, "行高应停在 {KH_RANGE:?}");
        assert!((ppu - f64::from(KH_RANGE.1) / f64::from(TICKS)).abs() < 1e-5);
        assert_square(ppu, kh);
    }

    #[test]
    fn no_prev_anchors_on_key_height() {
        // 首次启用：不改变用户看到的行高，按行高反推 ppu。
        let (ppu, kh) = reconcile_square(0.1, 24.0, None, TICKS, PPU_RANGE, KH_RANGE);
        assert!((kh - 24.0).abs() < 1e-4);
        assert!((ppu - 0.2).abs() < 1e-6);
        assert_square(ppu, kh);
    }

    #[test]
    fn zero_ticks_keeps_inputs() {
        assert_eq!(
            reconcile_square(0.2, 10.0, Some((0.1, 10.0)), 0, PPU_RANGE, KH_RANGE),
            (0.2, 10.0)
        );
        assert_eq!(
            reconcile_square(0.2, 10.0, None, 0, PPU_RANGE, KH_RANGE),
            (0.2, 10.0)
        );
    }

    #[test]
    fn already_square_is_untouched() {
        // 相对误差 0：完全不动。
        assert_eq!(
            reconcile_square(0.2, 24.0, Some((0.1, 12.0)), TICKS, PPU_RANGE, KH_RANGE),
            (0.2, 24.0)
        );
        // 相对误差 < 1e-4：也不动（避免每帧微抖）。
        let kh = 24.0 * (1.0 + 5e-5);
        assert_eq!(
            reconcile_square(0.2, kh, Some((0.1, 12.0)), TICKS, PPU_RANGE, KH_RANGE),
            (0.2, kh)
        );
    }

    #[test]
    fn degenerate_inputs_are_ignored() {
        assert_eq!(
            reconcile_square(0.0, 10.0, None, TICKS, PPU_RANGE, KH_RANGE),
            (0.0, 10.0)
        );
        let (ppu, kh) = reconcile_square(f64::NAN, 10.0, None, TICKS, PPU_RANGE, KH_RANGE);
        assert!(ppu.is_nan());
        assert_eq!(kh, 10.0);
        assert_eq!(
            reconcile_square(0.2, 0.0, None, TICKS, PPU_RANGE, KH_RANGE),
            (0.2, 0.0)
        );
    }

    // ── PianoRollView 级：锁定后缩放两轴仍为方形 ──

    fn make_view() -> PianoRollView {
        PianoRollView {
            base: TimelineViewBase {
                pixels_per_tick: 0.15,
                scroll_x: 0.0,
                scroll_y: 0.0,
                left_panel_width: 60.0,
                dirty: true,
                track_panel_row_height: 40.0,
                track_panel_scroll_y: 0.0,
                follow_target: None,
                follow_anim_start: 0.0,
                follow_anim_elapsed: 0.0,
            },
            key_height: 12.0,
            viewport_h: 0.0,
            main_size: 0.0,
            orientation: Orientation::Horizontal,
            layout: yinhe_types::PitchLayout::default(),
            scope_ticks: None,
            scope_viewport_w: 0.0,
            square_lock_ticks: None,
        }
    }

    /// 一帧的收口顺序：clamp_scroll → 方形锁定。
    fn frame(view: &mut PianoRollView, prev: &mut Option<(f64, f32)>) {
        view.clamp_scroll(1200.0, 800.0, 7680.0);
        apply_square_lock(view, prev, TICKS, PIXELS_PER_TICK_MIN);
    }

    #[test]
    fn view_lock_holds_after_zooming_both_axes() {
        let mut view = make_view();
        let mut prev = None;
        // 启用那一帧：按行高对齐 ppu，且 1/16 音符 = 正方形。
        frame(&mut view, &mut prev);
        assert_square(view.base.pixels_per_tick, view.key_height);
        assert_eq!(prev, Some((view.base.pixels_per_tick, view.key_height)));

        // 时间轴放大 2× 后仍为方形。
        let ppu_before = view.base.pixels_per_tick;
        view.zoom_around_x(400.0, 2.0);
        assert!(view.base.pixels_per_tick > ppu_before);
        frame(&mut view, &mut prev);
        assert_square(view.base.pixels_per_tick, view.key_height);

        // 音高轴缩小 0.5× 后仍为方形。
        let kh_before = view.key_height;
        view.zoom_around_y(300.0, 0.5, 800.0);
        assert!(view.key_height < kh_before);
        frame(&mut view, &mut prev);
        assert_square(view.base.pixels_per_tick, view.key_height);

        // 连续多帧不产生来回抖动：数值稳定。
        let stable = (view.base.pixels_per_tick, view.key_height);
        for _ in 0..5 {
            frame(&mut view, &mut prev);
            assert_eq!(
                (view.base.pixels_per_tick, view.key_height),
                stable,
                "已成立的比例不能被每帧修正"
            );
        }
    }
}
