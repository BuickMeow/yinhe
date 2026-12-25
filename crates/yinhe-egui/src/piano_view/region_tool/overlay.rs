//! MIRINAE 区域轮廓、锚点、手柄与橡皮筋绘制。

use eframe::egui;
use yinhe_editor_core::region::Region;
use yinhe_types::PianoRollView;
use yinhe_types::region::Pt;

use super::geometry::{edge_count, free_point, point_px, screen, seg_controls};
use super::hit::visible_anchor_indices;
use super::state::{HandleSide, HoverKind, load_mem};

/// 绘制区域轮廓、锚点、手柄与橡皮筋（预览音符走 ghost，由 GPU 层渲染）。
pub(crate) fn paint(
    ui: &egui::Ui,
    painter: &egui::Painter,
    content_rect: egui::Rect,
    view: &PianoRollView,
    region: &Region,
    drawing: bool,
    mouse_pos: Option<egui::Pos2>,
) {
    let color = crate::theme::accent();
    let s = |p: Pt| screen(content_rect, point_px(view, p.0, p.1));
    let mem = load_mem(ui);

    for (ci, contour) in region.contours.iter().enumerate() {
        let edges = edge_count(contour, drawing);
        for seg in 0..edges {
            let active = ci == 0 && mem.active_edge == Some(seg);
            let hovered = ci == 0 && mem.hover == Some(HoverKind::Edge(seg));
            let show_all = drawing || (ci == 0 && mem.active_edge.is_none());
            if !(show_all || active || hovered || ci > 0) {
                continue;
            }
            let Some((p0, c0, c1, p1)) = seg_controls(contour, seg) else {
                continue;
            };
            let stroke = if hovered {
                egui::Stroke::new(2.5, color)
            } else if active || show_all {
                egui::Stroke::new(1.6, color.gamma_multiply(0.9))
            } else {
                egui::Stroke::new(1.0, color.gamma_multiply(0.25))
            };
            painter.add(egui::epaint::CubicBezierShape::from_points_stroke(
                [s(p0), s(c0), s(c1), s(p1)],
                false,
                egui::Color32::TRANSPARENT,
                stroke,
            ));
        }

        // 锚点：正常只显示当前激活边/选中锚点；绘制中显示全部。
        let visible_anchors = if ci == 0 {
            visible_anchor_indices(&mem, contour)
        } else {
            Vec::new()
        };
        let selected = if ci == 0 { mem.selected_anchor } else { None };
        // 只有选中的锚点显示方向手柄。
        if let Some(si) = selected
            && let Some(a) = contour.anchors.get(si)
        {
            let ap = s(a.pos());
            for (side, h) in [
                (HandleSide::In, a.in_handle),
                (HandleSide::Out, a.out_handle),
            ] {
                if let Some(h) = h {
                    let hp = s((a.tick + h.0, a.key + h.1));
                    let hovered = ci == 0 && mem.hover == Some(HoverKind::Handle(si, side));
                    let hc = if hovered {
                        color
                    } else {
                        color.gamma_multiply(0.65)
                    };
                    painter.line_segment([ap, hp], egui::Stroke::new(1.0, hc));
                    painter.circle_filled(hp, if hovered { 4.5 } else { 3.2 }, hc);
                }
            }
        }
        for i in visible_anchors {
            let Some(a) = contour.anchors.get(i) else {
                continue;
            };
            let p = s(a.pos());
            let hovered = ci == 0 && mem.hover == Some(HoverKind::Anchor(i));
            let col = if hovered || Some(i) == selected {
                color
            } else {
                color.gamma_multiply(0.85)
            };
            let radius = if Some(i) == selected || hovered {
                4.8
            } else {
                3.6
            };
            if a.is_smooth() {
                painter.circle_filled(p, radius, col);
            } else {
                painter.rect_filled(
                    egui::Rect::from_center_size(p, egui::vec2(radius * 1.7, radius * 1.7)),
                    0.0,
                    col,
                );
            }
            if Some(i) == selected {
                painter.circle_stroke(p, radius + 2.5, egui::Stroke::new(1.0, color));
            }
        }

        // 首锚点始终带外环：它同时是区域对象起点（框选/命中语义），
        // 绘制中提示可点击闭合，激活时明确显示起点位置。
        if ci == 0
            && let Some(first) = contour.anchors.first()
        {
            let p = s(first.pos());
            let radius = if drawing { 8.0 } else { 7.0 };
            painter.circle_stroke(
                p,
                radius,
                egui::Stroke::new(
                    if drawing { 1.5 } else { 1.0 },
                    color.gamma_multiply(if drawing { 1.0 } else { 0.7 }),
                ),
            );
        }
    }

    // 橡皮筋：绘制中从末锚点到鼠标。
    if drawing
        && let Some(mouse) = mouse_pos
        && let Some(last) = region.primary_contour().and_then(|c| c.anchors.last())
    {
        let a = s(last.pos());
        let f = free_point(view, content_rect, mouse);
        let b = s((f.0, f.1));
        painter.line_segment([a, b], egui::Stroke::new(1.0, color.gamma_multiply(0.5)));
    }
}
