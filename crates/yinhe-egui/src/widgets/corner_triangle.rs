//! 纯图标菜单按钮右下角的实心小三角。
//!
//! 复用旧版 `draw_corner_triangle` 的几何：边长随控件高度缩放并夹在 3..6px，
//! 贴在右下角内侧，不占布局空间、不改按钮填充，只叠加前景色。

use eframe::egui;

/// 在 `rect` 右下角画一个朝下的实心小三角。
pub(crate) fn paint(painter: &egui::Painter, rect: egui::Rect, color: egui::Color32) {
    let s = (rect.height() * 0.16).clamp(3.0, 6.0);
    let pad = s * 0.6;
    let br = egui::pos2(rect.max.x - pad, rect.max.y - pad);
    painter.add(egui::Shape::convex_polygon(
        vec![
            egui::pos2(br.x - s, br.y),
            egui::pos2(br.x, br.y),
            egui::pos2(br.x, br.y - s),
        ],
        color,
        egui::Stroke::NONE,
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn triangle_fits_inside_rect() {
        let ctx = egui::Context::default();
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(32.0, 32.0));
        let mut found = false;
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            paint(ui.painter(), rect, egui::Color32::WHITE);
        });
        output.textures_delta.clear();
        for cs in &output.shapes {
            if let egui::Shape::Path(path) = &cs.shape {
                for p in &path.points {
                    assert!(rect.contains(*p), "三角应完全位于按钮内: {p:?}");
                }
                found = true;
            }
        }
        assert!(found, "应绘制右下角三角");
    }
}
