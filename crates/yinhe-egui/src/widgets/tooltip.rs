//! 拖拽/悬停提示框：屏幕坐标右上方绘制多行文本。
//!
//! 各工具只负责拼接要显示的行内容，绘制和主题色统一在这里处理。

use eframe::egui;

/// 计算提示框左上角：优先鼠标右上方，越界时翻到左侧/下方并夹在屏幕内。
pub(crate) fn place_tooltip(
    pointer: egui::Pos2,
    tooltip_size: egui::Vec2,
    screen: egui::Rect,
    gap: f32,
) -> egui::Pos2 {
    let mut left = pointer.x + gap;
    if left + tooltip_size.x > screen.max.x {
        left = pointer.x - gap - tooltip_size.x;
    }
    let mut top = pointer.y - gap - tooltip_size.y;
    if top < screen.min.y {
        top = pointer.y + gap;
    }
    let max_x = (screen.max.x - tooltip_size.x).max(screen.min.x);
    let max_y = (screen.max.y - tooltip_size.y).max(screen.min.y);
    egui::pos2(
        left.clamp(screen.min.x, max_x),
        top.clamp(screen.min.y, max_y),
    )
}

/// 拖拽提示统一行模板：`label 有效绝对值 (相对变化量)`。
///
/// 所有移动/伸缩/缩放/力度拖拽都用这一模板，避免同一类提示各写各的
/// `+ tick` / `span N` / `vel +N` 文案。
pub(crate) fn drag_line(
    label: &str,
    absolute: impl std::fmt::Display,
    delta: impl std::fmt::Display,
) -> String {
    format!("{label} {absolute} ({delta})")
}

/// 整数版拖拽提示行：`label 绝对值 (+N/-N)`。
pub(crate) fn drag_line_i(label: &str, absolute: i64, delta: i64) -> String {
    format!("{label} {absolute} ({delta:+})")
}

/// 在屏幕坐标 `(x, y)` 附近绘制多行悬浮提示。
///
/// 提示框优先位于鼠标右上方（留 24px 间隙避免盖住指针）；靠近屏幕边缘时
/// 翻到另一侧并夹回视口内。使用实际文字 galley 高度排布，避免多行/高 DPI 截断。
pub(crate) fn draw_hover_tooltip(ctx: &egui::Context, lines: &[String], x: f32, y: f32) {
    if lines.is_empty() {
        return;
    }
    let painter = ctx.debug_painter();
    let font_id = egui::FontId::proportional(crate::theme::TOOLTIP_FONT);
    let gap = 24.0;
    let pad = 6.0;
    let line_gap = 2.0;
    let galleys: Vec<_> = lines
        .iter()
        .map(|line| {
            painter.layout_no_wrap(line.clone(), font_id.clone(), crate::theme::contrast_fg())
        })
        .collect();
    let max_w = galleys.iter().map(|g| g.size().x).fold(0.0_f32, f32::max);
    let total_h = galleys.iter().map(|g| g.size().y).sum::<f32>()
        + line_gap * lines.len().saturating_sub(1) as f32;
    let size = egui::vec2(max_w + pad * 2.0, total_h + pad * 2.0);
    let screen = ctx.content_rect();
    let origin = place_tooltip(egui::pos2(x, y), size, screen, gap);
    let bg_rect = egui::Rect::from_min_size(origin, size);
    // 背景跟随主题：取 app_bg 再提高不透明度（暗色=近黑、亮色=近白），
    // 避免固定半透明黑在亮色主题下变成脏块；文字用 contrast_fg 已随主题反转。
    let base = crate::theme::app_bg();
    let bg = egui::Color32::from_rgba_unmultiplied(base.r(), base.g(), base.b(), 235);
    painter.rect_filled(bg_rect, 4.0, bg);
    painter.rect_stroke(
        bg_rect,
        4.0,
        egui::Stroke::new(1.0, crate::theme::line_fg()),
        egui::StrokeKind::Inside,
    );
    let mut ly = origin.y + pad;
    for galley in galleys {
        let h = galley.size().y;
        painter.galley(
            egui::pos2(origin.x + pad, ly),
            galley,
            crate::theme::contrast_fg(),
        );
        ly += h + line_gap;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn place_tooltip_avoids_screen_edges() {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
        let size = egui::vec2(120.0, 40.0);
        // 中间偏左：右上方
        let p = place_tooltip(egui::pos2(100.0, 200.0), size, screen, 24.0);
        assert_eq!(p, egui::pos2(124.0, 136.0));
        // 靠右：翻到左侧
        let p = place_tooltip(egui::pos2(760.0, 200.0), size, screen, 24.0);
        assert!(
            p.x + size.x <= 760.0 - 24.0 + 0.01,
            "不应盖住指针或越出右缘: {p:?}"
        );
        assert!(p.x >= 0.0);
        // 靠顶：翻到下方
        let p = place_tooltip(egui::pos2(100.0, 10.0), size, screen, 24.0);
        assert!(p.y >= 34.0, "顶部越界应翻到指针下方: {p:?}");
        assert!(p.y + size.y <= screen.max.y);
    }

    #[test]
    fn drag_lines_use_shared_absolute_and_delta_template() {
        assert_eq!(drag_line_i("tick", 1240, 240), "tick 1240 (+240)");
        assert_eq!(drag_line_i("gate", 120, -30), "gate 120 (-30)");
        assert_eq!(drag_line("span", 480, "+96"), "span 480 (+96)");
    }
}
