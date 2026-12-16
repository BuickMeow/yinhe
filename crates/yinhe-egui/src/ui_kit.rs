//! Yinhe UI Kit：对标桌面设计稿的统一设计令牌、排版、控件、布局与组件。
//!
//! 目前作为并行的新组件层存在，不改现有生产页面；页面迁移验收通过后再替换旧实现。
//! 所有尺寸以 CSS 逻辑像素为唯一来源，再经现有字体缩放比例统一缩放。
//! 展示厅评审阶段生产页面尚未迁移，暂时关闭 dead_code；迁移完成后移除。
#![allow(dead_code)]

pub(crate) mod compat;
pub(crate) mod components;
pub(crate) mod controls;
pub(crate) mod inspector_page;
pub(crate) mod layout;
pub(crate) mod settings_page;
#[cfg(test)]
pub(crate) mod showcase;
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
        assert_eq!(dark.bg, eframe::egui::Color32::from_rgb(25, 25, 28));
        assert_eq!(dark.text, eframe::egui::Color32::from_rgb(220, 220, 220));
        assert_eq!(dark.accent, eframe::egui::Color32::from_rgb(100, 180, 255));
        let light = tokens::Palette::light();
        assert_eq!(light.bg, eframe::egui::Color32::from_rgb(240, 240, 244));
        assert_eq!(light.accent, eframe::egui::Color32::from_rgb(30, 110, 220));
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
