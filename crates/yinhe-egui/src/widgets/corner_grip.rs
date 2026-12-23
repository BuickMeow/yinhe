//! AR / PR 右下角缩放抓手的统一绘制与交互。

use eframe::egui;
use egui_material_icons::icons::ICON_PAN_ZOOM;

use crate::widgets::relative_drag::RelativeDrag;

/// 右下角缩放抓手的本帧动作；调用方只负责各自视图的缩放/适配计算。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum CornerGripAction {
    /// 相对拖动位移（逻辑点，x 向右、y 向下）。
    Drag(egui::Vec2),
    /// 双击：横竖两轴一起 fit。
    Fit,
}

/// 画并驱动右下角缩放抓手：填充随 hover / 按下变化，拖动走相对拖动并锁定指针，
/// 双击回调 fit。左、上留一圈 workspace_bg 缝，右、下贴岛角不留缝。
pub(crate) fn show(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    id_salt: &str,
    hint: &str,
) -> Option<CornerGripAction> {
    let id = ui.scope_id().with(id_salt);
    let resp = ui.interact(rect, id, egui::Sense::click_and_drag());
    let press_on = ui
        .input(|i| i.pointer.press_origin())
        .is_some_and(|p| rect.contains(p));
    let relative = RelativeDrag::new(id);
    let delta = relative.update(ui, &resp, press_on);
    let active = relative.is_active(ui);
    paint(ui.painter(), rect, active, resp.hovered());
    if active {
        ui.ctx().set_cursor_icon(egui::CursorIcon::None);
    } else if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeNwSe);
    }
    if crate::view_interaction::pointer_hits(ui, rect) {
        crate::widgets::hint::set(ui.ctx(), hint.to_owned());
    }
    if let Some(delta) = delta {
        return Some(CornerGripAction::Drag(delta));
    }
    if !active && crate::widgets::scrollbar::double_clicked_in(ui, rect) {
        return Some(CornerGripAction::Fit);
    }
    None
}

/// 画右下角缩放抓手：填充随 hover / 按下变化，左、上留一圈 workspace_bg 缝，
/// 右、下贴岛角不留缝（岛外本就是 workspace_bg，再描会显出多余台阶）。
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
    let edge = crate::theme::ISLAND_GAP * 0.5;
    let stroke = egui::Stroke::new(edge, crate::theme::workspace_bg());
    painter.vline(rect.min.x + edge * 0.5, rect.y_range(), stroke);
    painter.hline(rect.x_range(), rect.min.y + edge * 0.5, stroke);

    // 中心 pan_zoom 图标：拖拽同时缩放横竖两轴，双击 fit。
    let icon_color = if active {
        crate::theme::accent()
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
    fn show_drag_returns_relative_delta_and_locks_pointer() {
        let ctx = egui::Context::default();
        let rect = egui::Rect::from_min_size(egui::pos2(60.0, 60.0), egui::vec2(24.0, 24.0));
        let raw = |events: Vec<egui::Event>| egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(200.0, 200.0),
            )),
            events,
            ..Default::default()
        };
        let run = |input: egui::RawInput| -> (Option<CornerGripAction>, egui::FullOutput) {
            let mut action = None;
            let mut out = ctx.run_ui(input, |ui| {
                action = show(ui, rect, "corner_test", "hint");
            });
            out.textures_delta.clear();
            (action, out)
        };
        let start = egui::pos2(72.0, 72.0);
        let _ = run(raw(vec![egui::Event::PointerMoved(start)]));
        let _ = run(raw(vec![egui::Event::PointerButton {
            pos: start,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        }]));
        let (action, out) = run(raw(vec![egui::Event::PointerMoved(egui::pos2(92.0, 72.0))]));
        assert_eq!(action, Some(CornerGripAction::Drag(egui::vec2(20.0, 0.0))));
        let cmds: Vec<_> = out
            .viewport_output
            .values()
            .flat_map(|v| v.commands.iter().cloned())
            .collect();
        assert!(cmds.iter().any(|c| matches!(
            c,
            egui::ViewportCommand::CursorGrab(egui::CursorGrab::Locked)
        )));
        assert!(
            cmds.iter()
                .any(|c| matches!(c, egui::ViewportCommand::CursorVisible(false)))
        );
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
