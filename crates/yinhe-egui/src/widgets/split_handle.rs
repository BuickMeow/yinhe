use eframe::egui;

use crate::theme;

/// 命中区外扩（像素）：可视线只有 `SPLIT_HANDLE_W`(2px)，若命中区也仅 2px
/// 则极难悬停/抓取。这里把交互矩形外扩若干像素（绘制仍用原细线），既保证
/// 易抓取，又不会像 egui 默认 `interact_radius` 那样扩到 ~5px 之外误触。
const HIT_PAD: f32 = 4.0;

/// 岛间隙拖拽区：可拖拽且可双击。
///
/// 必须用 `Sense::click_and_drag()`：只用 `Sense::drag()` 时 egui 不会产生
/// `CLICKED` 标志，`Response::double_clicked()` 永远为 false。
pub fn gap(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    rect: egui::Rect,
) -> egui::Response {
    ui.interact(
        rect,
        ui.scope_id().with(id_salt),
        egui::Sense::click_and_drag(),
    )
}

/// Paint and interact with a horizontal split handle.
///
/// Returns the `Response` so the caller can inspect `dragged()`, `drag_delta()`, etc.
///
/// 只有指针真的位于（外扩后的）handle 命中区内才响应 hover/按下拖拽：egui 的
/// interact_radius 会把 handle 边缘 ~5px 外的按下也判为命中，导致拖动自动化锚点等
/// 并行交互时误拖分割线（自动化和分割线一起拖动）。这里用固定的 HIT_PAD 收紧。
/// 注意：返回的 `Response.dragged()` 在 interact_radius 扩散命中时仍可能为 true，
/// 调用方如需门控行为，请同样用 `pointer.press_origin()` 校验按下位置。
/// 画一根分割条：悬停色在 80ms 内渐变，按下拖拽时立即使用强调色保证跟手。
///
/// 横向/纵向共用同一套状态配色，避免两份逻辑漂移。
fn paint_bar(ui: &egui::Ui, id: egui::Id, rect: egui::Rect, active: bool, hovered: bool) {
    let base = theme::line_fg();
    let fill = if active {
        theme::pressed_color(base)
    } else {
        let t = crate::ui_kit::animation::animate_f32(
            ui.ctx(),
            id.with("hover_anim"),
            if hovered { 1.0 } else { 0.0 },
            crate::ui_kit::animation::duration::HOVER,
            true,
        );
        crate::ui_kit::animation::lerp_color(base, theme::hover_color(base), t)
    };
    ui.painter().rect_filled(rect, 0.0, fill);
}

fn interact_bar(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    rect: egui::Rect,
    hit_pad: egui::Vec2,
    cursor: egui::CursorIcon,
) -> egui::Response {
    let hit = rect.expand2(hit_pad);
    let resp = ui.interact(
        hit,
        ui.scope_id().with(id_salt),
        egui::Sense::click_and_drag(),
    );
    let on_rect = ui
        .input(|i| i.pointer.interact_pos())
        .is_some_and(|p| hit.contains(p));
    let press_on_rect = ui
        .input(|i| i.pointer.press_origin())
        .is_some_and(|p| hit.contains(p));
    let active = press_on_rect && resp.dragged();
    let hovered = on_rect && resp.hovered();
    paint_bar(ui, resp.id, rect, active, hovered);
    if hovered || active {
        ui.ctx().set_cursor_icon(cursor);
    }
    resp
}

pub fn horizontal(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    rect: egui::Rect,
) -> egui::Response {
    interact_bar(
        ui,
        id_salt,
        rect,
        egui::vec2(0.0, HIT_PAD),
        egui::CursorIcon::ResizeVertical,
    )
}

/// Paint and interact with a vertical split handle.
///
/// Returns the `Response` so the caller can inspect `dragged()`, `drag_delta()`, etc.
///
/// 与 `horizontal` 相同：只用固定 `HIT_PAD` 命中区（不扩散到 5px 外）。
pub fn vertical(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    rect: egui::Rect,
) -> egui::Response {
    interact_bar(
        ui,
        id_salt,
        rect,
        egui::vec2(HIT_PAD, 0.0),
        egui::CursorIcon::ResizeHorizontal,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 回归：岛间隙命中区必须能识别双击（仅 Sense::drag 时 double_clicked 永远为 false）。
    #[test]
    fn gap_detects_double_click() {
        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_step_dt(1.0 / 60.0)
            .with_size(egui::vec2(200.0, 100.0))
            .build_ui_state(
                |ui, state: &mut (bool, bool)| {
                    let rect =
                        egui::Rect::from_min_size(egui::pos2(20.0, 20.0), egui::vec2(100.0, 20.0));
                    let resp = gap(ui, "__gap_test__", rect);
                    if resp.clicked() {
                        state.0 = true;
                    }
                    if resp.double_clicked() {
                        state.1 = true;
                    }
                },
                (false, false),
            );
        h.step();
        let pos = egui::pos2(70.0, 30.0);
        h.event(egui::Event::PointerMoved(pos));
        for _ in 0..2 {
            h.event(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            });
            h.step();
            h.event(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            });
            h.step();
        }
        assert!(h.state().0, "间隙应能识别单击");
        assert!(h.state().1, "间隙应能识别双击");
    }
}
