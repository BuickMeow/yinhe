//! 主题化单选圆点（自绘）：外圈 + 选中实心内点，随字体缩放。
//!
//! 供「添加自动化」窗口的整行单选与 `synth_config` 的模式选择等复用，
//! 替代 egui 原生 `radio_value`（原生样式不随主题/字号统一）。

use eframe::egui;

/// 圆点半径（逻辑像素，随字体缩放）。
pub(crate) fn radius(ctx: &egui::Context) -> f32 {
    crate::scaling::scaled_font(ctx, 8.0)
}

/// 纯绘制：在 `center` 画一个半径 `r` 的单选圆点（无交互）。
pub(crate) fn paint_radio(
    painter: &egui::Painter,
    center: egui::Pos2,
    r: f32,
    selected: bool,
    hovered: bool,
) {
    let stroke_color = if selected {
        crate::theme::accent_active()
    } else if hovered {
        crate::theme::text_secondary()
    } else {
        crate::theme::text_label()
    };
    painter.circle_stroke(center, r, egui::Stroke::new(1.5, stroke_color));
    if selected {
        painter.circle_filled(center, r * 0.5, crate::theme::accent_active());
    }
}
