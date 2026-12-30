//! Yinhe UI Kit：统一设计令牌、排版、控件、布局与组件。
//! 所有尺寸以 CSS 逻辑像素为唯一来源，再经现有字体缩放比例统一缩放。

pub(crate) mod a11y;
pub(crate) mod animation;
pub(crate) mod brand;
pub(crate) mod compat;
pub(crate) mod components;
pub(crate) mod control;
pub(crate) mod controls;
pub(crate) mod layout;
pub mod numeric_input;
pub(crate) mod popup;
pub(crate) mod scroll;
pub(crate) mod switch_anim;
pub(crate) mod tokens;
pub(crate) mod typography;

pub(crate) use tokens::{ColorRole, Tokens};

#[cfg(test)]
mod tests {
    use super::tokens;
    use super::*;
    use egui_kittest::kittest::Queryable as _;

    #[test]
    fn tokens_match_redesign_css() {
        let dark = tokens::Palette::dark();
        assert_eq!(dark.bg, eframe::egui::Color32::from_rgb(0x28, 0x28, 0x28));
        assert_eq!(dark.text, eframe::egui::Color32::from_rgb(0xE8, 0xE8, 0xE8));
        assert_eq!(dark.accent, eframe::egui::Color32::from_rgb(0, 0x78, 0xD4));
        let light = tokens::Palette::light();
        assert_eq!(light.bg, eframe::egui::Color32::from_rgb(0xC3, 0xC3, 0xC3));
        assert_eq!(light.accent, eframe::egui::Color32::from_rgb(0, 0x78, 0xD4));
    }

    #[derive(Default)]
    struct Demo {
        clicked: bool,
        checked: bool,
        switched: bool,
        seg: usize,
    }

    #[test]
    fn ui_kit_controls_keep_pointer_and_keyboard_semantics() {
        let mut harness = egui_kittest::Harness::builder()
            .with_context_setup(|ctx| {
                crate::fonts::install(ctx, crate::fonts::WEIGHT_MEDIUM, "zh-CN");
            })
            .with_size(eframe::egui::vec2(360.0, 240.0))
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, state: &mut Demo| {
                    let t = Tokens::new(ui.ctx(), true);
                    if controls::button(ui, &t, "OK", controls::ButtonKind::Primary, true).clicked()
                    {
                        state.clicked = true;
                    }
                    controls::checkbox(ui, &t, &mut state.checked, "Pitch", true);
                    controls::switch(ui, &t, &mut state.switched, "Switch", true);
                    let options = ["A", "B"];
                    controls::segmented_control(ui, &t, &options, &mut state.seg, "seg", true);
                },
                Demo::default(),
            );
        harness.step();
        harness.get_by_label("OK").click();
        harness.step();
        assert!(harness.state().clicked);
        harness.get_by_label("Pitch").click();
        harness.step();
        assert!(harness.state().checked);
        harness.get_by_label("Switch").click();
        harness.step();
        assert!(harness.state().switched);
        harness
            .get_by_role_and_label(eframe::egui::Role::Button, "B")
            .click();
        harness.step();
        assert_eq!(harness.state().seg, 1);
    }
}
