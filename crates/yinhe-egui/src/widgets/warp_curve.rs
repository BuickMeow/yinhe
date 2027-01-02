//! 时间渐变真实映射曲线：横轴原时间，纵轴结果时间。
//!
//! 采样与提交共用 `yinhe_editor_core::time_warp::warp_curve_samples`，
//! 不画示意曲线冒充实际映射。

use eframe::egui;

use crate::ui_kit::tokens::Tokens;

/// 把归一化映射采样转成图表屏幕坐标（原点在左下，纵轴向上）。
pub(crate) fn curve_points(plot: egui::Rect, samples: &[[f64; 2]]) -> Vec<egui::Pos2> {
    samples
        .iter()
        .map(|[x, y]| {
            egui::pos2(
                plot.min.x + (x.clamp(0.0, 1.0) as f32) * plot.width(),
                plot.max.y - (y.clamp(0.0, 1.0) as f32) * plot.height(),
            )
        })
        .collect()
}

/// 在 `rect` 内绘制中轴对角线、坐标轴与当前 `bend` 的真实映射曲线。
pub(crate) fn paint_warp_curve(ui: &mut egui::Ui, tokens: &Tokens, rect: egui::Rect, bend: f32) {
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, tokens.px(4.0), tokens.palette.surface_2);
    let pad = tokens.px(8.0);
    let plot = rect.shrink(pad);
    if !plot.is_positive() {
        return;
    }
    let axis_color = tokens.palette.border_strong;
    let axis_stroke = egui::Stroke::new(tokens.px(1.0), axis_color);
    painter.line_segment(
        [
            egui::pos2(plot.min.x, plot.max.y),
            egui::pos2(plot.max.x, plot.max.y),
        ],
        axis_stroke,
    );
    painter.line_segment(
        [
            egui::pos2(plot.min.x, plot.min.y),
            egui::pos2(plot.min.x, plot.max.y),
        ],
        axis_stroke,
    );
    // 中性对角线（原时间 = 结果时间）作参照。
    let neutral = egui::Stroke::new(tokens.px(1.0), tokens.palette.text_3.gamma_multiply(0.35));
    painter.line_segment(
        [
            egui::pos2(plot.min.x, plot.max.y),
            egui::pos2(plot.max.x, plot.min.y),
        ],
        neutral,
    );
    let samples = yinhe_editor_core::time_warp::warp_curve_samples(bend, 65);
    let points = curve_points(plot, &samples);
    let curve = egui::Stroke::new(tokens.px(2.0), tokens.palette.accent);
    painter.add(egui::Shape::line(points, curve));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curve_points_map_original_x_and_result_y_to_chart_axes() {
        let plot = egui::Rect::from_min_max(egui::pos2(10.0, 20.0), egui::pos2(110.0, 120.0));
        let samples = yinhe_editor_core::time_warp::warp_curve_samples(
            yinhe_editor_core::time_warp::FULL_BEND,
            5,
        );
        let pts = curve_points(plot, &samples);
        assert_eq!(pts.len(), 5);
        // 原点 (0,0) 在左下；终点 (1,1) 在右上。
        assert!((pts[0].x - 10.0).abs() < 1e-4 && (pts[0].y - 120.0).abs() < 1e-4);
        assert!((pts[4].x - 110.0).abs() < 1e-4 && (pts[4].y - 20.0).abs() < 1e-4);
        // 正弯曲前密后疏：x=0.25 的结果时间低于对角线（屏幕 y 更靠下）。
        let mid = pts[1];
        assert!(mid.y > 120.0 - 0.25 * 100.0);
    }
}
