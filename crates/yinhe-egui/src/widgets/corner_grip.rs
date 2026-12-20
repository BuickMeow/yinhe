//! AR / PR 右下角缩放抓手的统一绘制。

use eframe::egui;
use egui_material_icons::icons::ICON_PAN_ZOOM;

/// 画右下角缩放抓手：填充随 hover / 按下变化，左、上留一圈 workspace_bg 缝，
/// 右、下贴岛角不留缝（岛外本就是 workspace_bg，再描会显出多余台阶）。
///
/// AR 与 PR 共用本函数保证视觉一致；拖动缩放 / 双击 fit / 提示文案等交互仍各自处理。
pub(crate) fn paint(painter: &egui::Painter, rect: egui::Rect, active: bool, hovered: bool) {
    let base = crate::theme::island_bg();
    let fill = if active {
        crate::theme::pressed_color(base)
    } else if hovered {
        crate::theme::hover_color(base)
    } else {
        base
    };
    painter.rect_filled(rect, 0.0, fill);

    // 只在左、上两条边描 workspace_bg（基线落在内侧半个线宽处，等效 Inside 描边）；
    // 右边、下边与岛外沿齐平，不描。
    let edge = crate::theme::ISLAND_OUTLINE;
    let stroke = egui::Stroke::new(edge, crate::theme::workspace_bg());
    painter.vline(rect.min.x + edge * 0.5, rect.y_range(), stroke);
    painter.hline(rect.x_range(), rect.min.y + edge * 0.5, stroke);

    // 中心 pan_zoom 图标：拖拽同时缩放横竖两轴，双击 fit。
    let icon_color = if active {
        crate::theme::accent_active()
    } else if hovered {
        crate::theme::text_primary()
    } else {
        crate::theme::text_secondary()
    };
    painter.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        ICON_PAN_ZOOM.codepoint,
        egui::FontId::new(crate::theme::ICON_FONT, ICON_PAN_ZOOM.font_family()),
        icon_color,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn walk(shape: &egui::Shape, found: &mut bool) {
        match shape {
            egui::Shape::Text(t) if t.galley.text() == ICON_PAN_ZOOM.codepoint => *found = true,
            egui::Shape::Vec(v) => {
                for s in v {
                    walk(s, found);
                }
            }
            _ => {}
        }
    }

    #[test]
    fn paint_draws_pan_zoom_icon() {
        let ctx = egui::Context::default();
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(100.0, 100.0),
            )),
            ..Default::default()
        };
        let mut found = false;
        let mut output = ctx.run_ui(raw, |ui| {
            let rect = egui::Rect::from_min_size(egui::pos2(60.0, 60.0), egui::vec2(24.0, 24.0));
            paint(ui.painter(), rect, false, false);
        });
        for cs in &output.shapes {
            walk(&cs.shape, &mut found);
        }
        output.textures_delta.clear();
        assert!(found, "缩放抓手应绘制 pan_zoom 图标");
    }
}
