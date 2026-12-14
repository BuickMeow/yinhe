//! 自绘电平表。
//!
//! - [`level_meter`]：混音台通道条用，向上 L/R 双条 + dB 数字刻度；
//! - [`compact_meter`]：音轨面板每轨用，向上 L/R 双条，无数字刻度；
//! - [`compact_meter_horizontal`]：底部播放栏时间码用，L/R 两条上下排列、
//!   从左向右填充，无数字刻度。
//!
//! 三者共用同一套增益映射/着色（[`gain_frac`] / [`meter_color`]）。

use eframe::egui;

/// 立体声电平显示值：`((level L, level R), (hold L, hold R))`（线性增益）。
pub(crate) type StereoMeter = ((f32, f32), (f32, f32));

/// 电平表单条宽 + 条间距（px）。
pub(crate) const METER_W: f32 = 6.0;
pub(crate) const METER_GAP: f32 = 2.0;
/// 电平表左侧 dB 数字刻度栏宽（px）。推子三角贴在数字与 L/R 条之间，
/// 因此比纯数字宽度略宽。
pub(crate) const SCALE_W: f32 = 24.0;
/// 推子/电平表 dB 范围。
pub(crate) const DB_MIN: f32 = -60.0;
pub(crate) const DB_MAX: f32 = 6.0;

/// 线性增益 → dB（0 以下按 -60 显示）。
pub(crate) fn gain_to_db(g: f32) -> f32 {
    if g <= 0.0001 { -60.0 } else { 20.0 * g.log10() }
}

/// dB → 线性增益（≤ -60 dB 视为静音）。
pub(crate) fn db_to_gain(db: f32) -> f32 {
    if db <= -59.9 {
        0.0
    } else {
        10f32.powf(db / 20.0)
    }
}

/// 线性增益 → 推子/电平表纵向占比（0 = 静音，1 = DB_MAX）。
///
/// 推子采用三次方增益曲线（不是 dB 线性）：
/// `position = cbrt(gain / gain(DB_MAX))`。
/// 0 dB 位于约 79.4% 高度，低电平段有足够行程，底部是真正的 -∞。
pub(crate) fn gain_frac(gain: f32) -> f32 {
    if gain <= 0.0 {
        return 0.0;
    }
    let max_gain = db_to_gain(DB_MAX);
    (gain / max_gain).max(0.0).cbrt().clamp(0.0, 1.0)
}

/// 推子/电平表纵向占比 → 线性增益（`gain_frac` 的逆）。
pub(crate) fn gain_at_frac(frac: f32) -> f32 {
    let t = frac.clamp(0.0, 1.0);
    db_to_gain(DB_MAX) * t * t * t
}

/// 电平表刻度：`(dB, 是否标注数字)`。行业惯用标注点。
const METER_TICKS: &[(f32, bool)] = &[
    (0.0, true),
    (-6.0, true),
    (-12.0, true),
    (-18.0, false),
    (-24.0, true),
    (-36.0, false),
    (-48.0, true),
];

/// 电平表刻度文字：去掉负号，只显示绝对值（-6 → 6）。
fn db_tick_label(db: f32) -> String {
    format!("{}", (db as i32).abs())
}

/// 把电平表画进给定矩形（左侧刻度栏 + 右侧双条）。供需要自定义交互
/// （例如在电平表上拖拽增益菱形）的调用方复用。
pub(crate) fn paint_level_meter(
    painter: &egui::Painter,
    rect: egui::Rect,
    level: (f32, f32),
    hold: (f32, f32),
) {
    let bars_w = METER_W * 2.0 + METER_GAP;
    let height = rect.height();
    let bars = egui::Rect::from_min_size(
        egui::pos2(rect.min.x + SCALE_W, rect.min.y),
        egui::vec2(bars_w, height),
    );
    painter.rect_filled(bars, 0.0, crate::theme::track_bg());

    // 刻度线 + 数字标注（只显示刻度绝对值：-6 显示 6）。
    let font = egui::FontId::proportional(crate::theme::SMALL_LABEL_FONT);
    for &(db, labeled) in METER_TICKS {
        let y = bars.max.y - gain_frac(db_to_gain(db)) * bars.height();
        painter.hline(
            bars.x_range(),
            y,
            egui::Stroke::new(
                1.0,
                crate::theme::text_muted().gamma_multiply(if labeled { 0.7 } else { 0.35 }),
            ),
        );
        if labeled {
            painter.text(
                egui::pos2(bars.min.x - 12.0, y),
                egui::Align2::RIGHT_CENTER,
                db_tick_label(db),
                font.clone(),
                crate::theme::text_secondary(),
            );
        }
    }

    // L/R 填充条。
    for (i, &p) in [level.0, level.1].iter().enumerate() {
        let x0 = bars.min.x + i as f32 * (METER_W + METER_GAP);
        let bar = egui::Rect::from_min_size(
            egui::pos2(x0, bars.min.y),
            egui::vec2(METER_W, bars.height()),
        );
        let frac = gain_frac(p);
        if frac > 0.0 {
            let h = bar.height() * frac;
            let fill = egui::Rect::from_min_max(egui::pos2(bar.min.x, bar.max.y - h), bar.max);
            painter.rect_filled(fill, 0.0, meter_color(p));
        }
    }

    // 峰值保持线（比当前电平高时显示）。
    for (i, (&l, &h)) in [level.0, level.1]
        .iter()
        .zip([hold.0, hold.1].iter())
        .enumerate()
    {
        if h <= l + 1e-4 {
            continue;
        }
        let x0 = bars.min.x + i as f32 * (METER_W + METER_GAP);
        let y = bars.max.y - gain_frac(h) * bars.height();
        painter.hline(
            egui::Rangef::new(x0, x0 + METER_W),
            y,
            egui::Stroke::new(1.0, meter_color(h)),
        );
    }
}

/// 无刻度的窄版电平表（音轨面板每轨用）：L/R 双条铺满给定矩形，带峰值保持线。
pub(crate) fn compact_meter(
    painter: &egui::Painter,
    rect: egui::Rect,
    level: (f32, f32),
    hold: (f32, f32),
) {
    painter.rect_filled(rect, 0.0, crate::theme::track_bg());
    let bar_w = (rect.width() - METER_GAP) * 0.5;
    for (i, &p) in [level.0, level.1].iter().enumerate() {
        let x0 = rect.min.x + i as f32 * (bar_w + METER_GAP);
        let frac = gain_frac(p);
        if frac > 0.0 {
            let h = rect.height() * frac;
            let fill = egui::Rect::from_min_max(
                egui::pos2(x0, rect.max.y - h),
                egui::pos2(x0 + bar_w, rect.max.y),
            );
            painter.rect_filled(fill, 0.0, meter_color(p));
        }
    }
    for (i, (&l, &h)) in [level.0, level.1]
        .iter()
        .zip([hold.0, hold.1].iter())
        .enumerate()
    {
        if h <= l + 1e-4 {
            continue;
        }
        let x0 = rect.min.x + i as f32 * (bar_w + METER_GAP);
        let y = rect.max.y - gain_frac(h) * rect.height();
        painter.hline(
            egui::Rangef::new(x0, x0 + bar_w),
            y,
            egui::Stroke::new(1.0, meter_color(h)),
        );
    }
}

/// 横向窄版电平表（底部播放栏时间码用）：L/R 两条上下排列，从左向右填充，
/// 带峰值保持线。
pub(crate) fn compact_meter_horizontal(
    painter: &egui::Painter,
    rect: egui::Rect,
    level: (f32, f32),
    hold: (f32, f32),
) {
    painter.rect_filled(rect, 0.0, crate::theme::track_bg());
    let bar_h = (rect.height() - METER_GAP) * 0.5;
    let bar_y = |i: usize| rect.min.y + i as f32 * (bar_h + METER_GAP);
    for (i, &p) in [level.0, level.1].iter().enumerate() {
        let frac = gain_frac(p);
        if frac > 0.0 {
            let w = rect.width() * frac;
            painter.rect_filled(
                egui::Rect::from_min_max(
                    egui::pos2(rect.min.x, bar_y(i)),
                    egui::pos2(rect.min.x + w, bar_y(i) + bar_h),
                ),
                0.0,
                meter_color(p),
            );
        }
    }
    for (i, (&l, &h)) in [level.0, level.1]
        .iter()
        .zip([hold.0, hold.1].iter())
        .enumerate()
    {
        if h <= l + 1e-4 {
            continue;
        }
        let x = rect.min.x + rect.width() * gain_frac(h);
        painter.vline(
            x,
            egui::Rangef::new(bar_y(i), bar_y(i) + bar_h),
            egui::Stroke::new(1.0, meter_color(h)),
        );
    }
}

/// 自动化表：竖向单条，显示某条自动化在编辑/播放光标处的当前值
/// （0..1 归一化）。基线由调用方给出（`AutomationTarget::bar_baseline`：
/// 一般参数 0.0 底部起；声像/弯音/调音类 0.5 中部起、按差值方向上下填充）。
/// `value = None`（无光标 / 首个事件之前）时空表。
pub(crate) fn automation_meter(
    painter: &egui::Painter,
    rect: egui::Rect,
    value: Option<f32>,
    baseline: f32,
    color: egui::Color32,
) {
    painter.rect_filled(rect, 0.0, crate::theme::track_bg());
    let Some(v) = value else {
        return;
    };
    painter.rect_filled(automation_meter_fill_rect(rect, v, baseline), 0.0, color);
    // 中部基线刻度线（对称量：中心位置的读取参考）。
    if baseline > 0.0 {
        let y = rect.min.y + (1.0 - baseline.clamp(0.0, 1.0)) * rect.height();
        painter.hline(
            rect.x_range(),
            y,
            egui::Stroke::new(1.0, crate::theme::line_fg()),
        );
    }
}

/// 自动化表的填充矩形（纯函数，便于测试）：基线 → 值的竖向区间。
pub(crate) fn automation_meter_fill_rect(
    rect: egui::Rect,
    value: f32,
    baseline: f32,
) -> egui::Rect {
    let v = value.clamp(0.0, 1.0);
    let base = baseline.clamp(0.0, 1.0);
    let y_base = rect.min.y + (1.0 - base) * rect.height();
    let y_val = rect.min.y + (1.0 - v) * rect.height();
    egui::Rect::from_min_max(
        egui::pos2(rect.min.x, y_base.min(y_val)),
        egui::pos2(rect.max.x, y_base.max(y_val)),
    )
}

/// 电平着色：≥0dBFS 红、> -6dB 金、其余强调色。
fn meter_color(p: f32) -> egui::Color32 {
    if p >= 1.0 {
        crate::theme::danger_text()
    } else if gain_to_db(p) > -6.0 {
        crate::theme::warning_gold()
    } else {
        crate::theme::accent_active()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 电平表刻度不显示负号。
    #[test]
    fn meter_tick_labels_have_no_minus_sign() {
        assert_eq!(db_tick_label(0.0), "0");
        assert_eq!(db_tick_label(-6.0), "6");
        assert_eq!(db_tick_label(-24.0), "24");
        assert_eq!(db_tick_label(-48.0), "48");
    }

    /// 自动化表填充：底部基线从底部填充；中部基线按差值方向上下填充；值 clamp。
    #[test]
    fn automation_meter_fill_uses_baseline() {
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(5.0, 100.0));
        // 底部基线：值 0.75 → y 25..100（从底到 3/4 高）。
        let f = automation_meter_fill_rect(rect, 0.75, 0.0);
        assert_eq!((f.min.y, f.max.y), (25.0, 100.0));
        // 中部基线：0.75 → 25..50（从中部向上）。
        let f = automation_meter_fill_rect(rect, 0.75, 0.5);
        assert_eq!((f.min.y, f.max.y), (25.0, 50.0));
        // 中部基线：0.25 → 50..75（从中部向下）。
        let f = automation_meter_fill_rect(rect, 0.25, 0.5);
        assert_eq!((f.min.y, f.max.y), (50.0, 75.0));
        // 越界 clamp：值 1.5 → 满量程；值 -0.5 / 中部基线 → 中部到底。
        let f = automation_meter_fill_rect(rect, 1.5, 0.0);
        assert_eq!((f.min.y, f.max.y), (0.0, 100.0));
        let f = automation_meter_fill_rect(rect, -0.5, 0.5);
        assert_eq!((f.min.y, f.max.y), (50.0, 100.0));
    }
}
