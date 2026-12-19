//! 听感开关图标。
//!
//! 发声对象用音量图标（`volume_up` / `volume_off`）；自动化 lane 不发声、
//! 只影响参数，用单独的自动化曲线图标（`auto_graph`）。图标无外框，
//! 命中区固定 14px，颜色区分激活与关闭状态。

use eframe::egui;
use egui_material_icons::icons::{ICON_AUTO_GRAPH, ICON_VOLUME_OFF, ICON_VOLUME_UP};

/// 命中区边长（px）。图标视觉尺寸与命中区一致，方便点击。
pub(crate) const HIT: f32 = 14.0;
const ICON_SIZE: f32 = 14.0;

fn icon(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    glyph: &str,
    family: egui::FontFamily,
    lit: bool,
    id: egui::Id,
) -> egui::Response {
    let resp = ui.interact(rect, id, egui::Sense::click());
    let color = if lit {
        crate::theme::accent_active()
    } else if resp.hovered() {
        crate::theme::text_primary()
    } else {
        crate::theme::text_secondary()
    };
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        glyph,
        egui::FontId::new(ICON_SIZE, family),
        color,
    );
    if resp.has_focus() {
        super::a11y::paint_focus_ring(ui, rect, crate::scaling::scaled_font(ui.ctx(), 4.0));
    }
    resp
}

/// 发声对象（轨道/通道）的听感开关：亮 = `volume_up`，静音 = `volume_off`。
pub(crate) fn sound(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    audible: bool,
    id: egui::Id,
) -> egui::Response {
    let (glyph, family) = if audible {
        (ICON_VOLUME_UP.codepoint, ICON_VOLUME_UP.font_family())
    } else {
        (ICON_VOLUME_OFF.codepoint, ICON_VOLUME_OFF.font_family())
    };
    icon(ui, rect, glyph, family, audible, id)
}

/// 自动化 lane 的听感开关：不发声、影响参数，固定用自动化曲线图标。
pub(crate) fn automation(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    active: bool,
    id: egui::Id,
) -> egui::Response {
    icon(
        ui,
        rect,
        ICON_AUTO_GRAPH.codepoint,
        ICON_AUTO_GRAPH.font_family(),
        active,
        id,
    )
}

#[cfg(test)]
mod tests {
    use eframe::egui::{self, pos2, vec2};

    use super::*;

    fn click(secondary: bool) -> bool {
        let ctx = egui::Context::default();
        let mut clicked = false;
        let mut run = |events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    pos2(0.0, 0.0),
                    vec2(200.0, 200.0),
                )),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                let rect = egui::Rect::from_center_size(pos2(50.0, 50.0), vec2(HIT, HIT));
                let resp = sound(ui, rect, true, egui::Id::unique("audibility_icon_test"));
                clicked |= if secondary {
                    resp.secondary_clicked()
                } else {
                    resp.clicked()
                };
            });
            output.textures_delta.clear();
        };
        let p = pos2(50.0, 50.0);
        let modifiers = egui::Modifiers::default();
        let button = if secondary {
            egui::PointerButton::Secondary
        } else {
            egui::PointerButton::Primary
        };
        run(vec![]);
        run(vec![egui::Event::PointerMoved(p)]);
        run(vec![egui::Event::PointerButton {
            pos: p,
            button,
            pressed: true,
            modifiers,
        }]);
        run(vec![egui::Event::PointerButton {
            pos: p,
            button,
            pressed: false,
            modifiers,
        }]);
        clicked
    }

    /// 图标命中区虽小，必须能接到主键点击。
    #[test]
    fn sound_click_registers() {
        assert!(click(false));
    }

    #[test]
    fn sound_secondary_click_registers() {
        assert!(click(true));
    }

    #[test]
    fn automation_icon_uses_third_glyph() {
        assert_ne!(ICON_AUTO_GRAPH.codepoint, ICON_VOLUME_UP.codepoint);
        assert_ne!(ICON_AUTO_GRAPH.codepoint, ICON_VOLUME_OFF.codepoint);
    }
}
