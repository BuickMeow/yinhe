//! 侧栏「音色库」面板：只管理**全局音色库**（与设置 → 音色库同一份数据）。
//!
//! 改动立即写回 `AudioSettings.global_sf_config`；调用方收到 `changed` 后
//! 保存设置并在线替换引擎音色库（见 `App::sync_soundfonts_online`）。

use eframe::egui;
use rust_i18n::t;

use yinhe_editor_core::audio_settings::AudioSettings;

use crate::dialogs::sf_list::{SfListOptions, SfListStyle, sf_list_with, soundfont_toolbar};

/// 渲染侧栏音色库面板。返回列表是否被修改。
pub(crate) fn show(ui: &mut egui::Ui, settings: &mut AudioSettings) -> bool {
    crate::widgets::hint::region_hint(ui, t!("hint.panel.soundfont").as_ref());

    let mut changed = soundfont_toolbar(ui, settings);
    ui.add_space(crate::scaling::scaled_font(ui.ctx(), 8.0));

    if settings.global_sf_config.entries.is_empty() {
        crate::widgets::hint::empty_hint(ui, t!("settings.soundfont.empty").as_ref());
        return changed;
    }

    crate::right_panel::panel_ui::row_card(ui, |ui| {
        changed |= sf_list_with(
            ui,
            &mut settings.global_sf_config.entries,
            SfListOptions {
                salt: "side_global_soundfont",
                style: SfListStyle::Compact,
                own_scroll: true,
                multi_select: false,
            },
        );
    });
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::kittest::Queryable;
    use yinhe_editor_core::config::SfEntry;
    use yinhe_editor_core::profile::Profile;
    use yinhe_editor_core::right_panel_layout::{PanelColumn, PanelKind, RightPanelLayout};

    use crate::right_panel::event_browser::EventBrowserState;
    use crate::right_panel::{InfoContent, RightTab};

    struct PanelState {
        settings: AudioSettings,
        layout: RightPanelLayout,
        other: RightPanelLayout,
        tab: Option<RightTab>,
        info: Option<InfoContent>,
        browser: EventBrowserState,
        changed: bool,
    }

    fn harness(entries: Vec<SfEntry>) -> egui_kittest::Harness<'static, PanelState> {
        let mut settings = AudioSettings::default();
        settings.global_sf_config.entries = entries;
        let layout = RightPanelLayout {
            columns: vec![PanelColumn::single(PanelKind::Soundfont)],
        };
        egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_size(egui::vec2(340.0, 320.0))
            .build_ui_state(
                |ui, state: &mut PanelState| {
                    let PanelState {
                        settings,
                        layout,
                        other,
                        tab,
                        info,
                        browser,
                        changed,
                    } = state;
                    let mut width = 340.0;
                    let out = crate::right_panel::show(
                        ui,
                        ui.max_rect(),
                        &mut width,
                        tab,
                        layout,
                        other,
                        false,
                        Profile::Daw,
                        None,
                        Some(settings),
                        None,
                        browser,
                        info,
                        None,
                    );
                    *changed = out.8;
                },
                PanelState {
                    settings,
                    layout,
                    other: RightPanelLayout::default(),
                    tab: Some(RightTab::Info),
                    info: Some(InfoContent::Track),
                    browser: EventBrowserState::default(),
                    changed: false,
                },
            )
    }

    fn entry(name: &str) -> SfEntry {
        SfEntry {
            path: format!("/tmp/{name}.sf2"),
            name: name.to_string(),
            enabled: true,
        }
    }

    /// 侧栏音色库面板直接读写全局音色库数据，并返回 changed 供调用方同步。
    #[test]
    fn side_panel_toggles_global_soundfont_and_reports_changed() {
        let mut h = harness(vec![entry("Piano")]);
        h.step();
        h.step();
        let center = h
            .query_by_role_and_label(egui::Role::CheckBox, "Piano")
            .expect("音色库行应有启用开关")
            .rect()
            .center();
        h.event(egui::Event::PointerMoved(center));
        h.step();
        h.event(egui::Event::PointerButton {
            pos: center,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        });
        h.step();
        h.event(egui::Event::PointerButton {
            pos: center,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        h.step();
        assert!(!h.state().settings.global_sf_config.entries[0].enabled);
        assert!(h.state().changed, "侧栏音色库改动应返回 changed");
    }

    fn click_button(h: &mut egui_kittest::Harness<'_, PanelState>, label: &str) {
        let center = h
            .query_by_role_and_label(egui::Role::Button, label)
            .unwrap_or_else(|| {
                use egui_kittest::kittest::{NodeT as _, Queryable as _};
                let labels: Vec<_> = h
                    .query_all_by_role(egui::Role::Button)
                    .filter_map(|n| n.accesskit_node().label())
                    .collect();
                panic!("找不到按钮 {label}，现有按钮: {labels:?}")
            })
            .rect()
            .center();
        h.event(egui::Event::PointerMoved(center));
        h.step();
        h.event(egui::Event::PointerButton {
            pos: center,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        });
        h.step();
        h.event(egui::Event::PointerButton {
            pos: center,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        h.step();
    }

    #[test]
    fn side_panel_clear_requires_confirmation() {
        let mut h = harness(vec![entry("Piano")]);
        h.step();
        h.step();
        let clear_label = t!("common.clear").to_string();
        click_button(&mut h, &clear_label);
        // 首次点击只请求确认，列表尚不能清空。
        assert_eq!(
            h.state().settings.global_sf_config.entries.len(),
            1,
            "清空音色库应先弹确认框，不能立即执行"
        );
        // 弹窗首帧是 Area sizing pass，下一帧才可见/可查询。
        h.step();
        h.step();
        let cancel_label = t!("common.cancel").to_string();
        click_button(&mut h, &cancel_label);
        assert_eq!(
            h.state().settings.global_sf_config.entries.len(),
            1,
            "取消确认应保留音色库"
        );
        h.step();
        assert!(
            h.query_by_role_and_label(egui::Role::Button, cancel_label.as_str())
                .is_none(),
            "取消后确认框应关闭"
        );

        // 再次打开并确认 → 清空。
        click_button(&mut h, &clear_label);
        h.step();
        h.step();
        let confirm_label = t!("common.confirm").to_string();
        click_button(&mut h, &confirm_label);
        assert!(h.state().settings.global_sf_config.entries.is_empty());
        assert!(h.state().changed);
    }
}
