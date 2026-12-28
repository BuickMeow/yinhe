//! Yinhe Synth 独立软音源设置页。
//!
//! 配置与运行状态分开：开关/端口/音色库/音量/复音写入全局设置（`soft_synth`），
//! 运行状态快照与 Panic/重试请求通过 `SettingsUiSession` 与主循环交互。

use std::path::Path;
use std::time::Duration;

use eframe::egui;
use rust_i18n::t;
use yinhe_editor_core::audio_settings::{
    AudioSettings, DEFAULT_SOFT_SYNTH_VOLUME, FileDialogKind, ui_session::SoftSynthStatusState,
};

use super::{ButtonTone, icon_text_button, set_card, set_row_plain, set_separator};

pub fn show_soft_synth_tab(ui: &mut egui::Ui, settings: &mut AudioSettings) -> bool {
    let mut changed = false;
    let dialog_id = egui::Id::unique("yinhe_soft_synth_soundfont_dialog");
    if let Some(path) = crate::file_dialog::take_ui_result(ui.ctx(), dialog_id)
        .and_then(crate::file_dialog::DialogAnswer::into_single)
    {
        settings.soft_synth.soundfont_path = path.to_string_lossy().to_string();
        changed = true;
    }
    let soundfont_dir = settings
        .dialog_dir(FileDialogKind::SoundFont)
        .map(str::to_owned);

    super::page_heading(ui, t!("settings.cat.soft_synth").as_ref(), "");

    set_card(ui, |ui| {
        let enable_title = t!("settings.soft_synth.enable").to_string();
        set_row_plain(ui, &enable_title, |ui| {
            if crate::ui_kit::compat::switch(ui, &mut settings.soft_synth.enabled).changed() {
                changed = true;
            }
        });

        let port_title = t!("settings.soft_synth.port_name").to_string();
        set_row_plain(ui, &port_title, |ui| {
            let resp = ui.add(
                egui::TextEdit::singleline(&mut settings.soft_synth.port_name)
                    .id(ui.make_persistent_id("soft_synth_port_name"))
                    .font(egui::FontId::proportional(crate::scaling::scaled_font(
                        ui.ctx(),
                        crate::theme::BODY_FONT,
                    )))
                    .desired_width(200.0),
            );
            if resp.changed() {
                changed = true;
            }
        });

        let sf_title = t!("settings.soft_synth.soundfont").to_string();
        set_row_plain(ui, &sf_title, |ui| {
            let path = settings.soft_synth.soundfont_path.trim();
            let label = if path.is_empty() {
                t!("settings.soft_synth.none").to_string()
            } else {
                Path::new(path)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(path)
                    .to_string()
            };
            let resp = ui.add(
                egui::Label::new(
                    egui::RichText::new(label)
                        .size(crate::scaling::scaled_font(
                            ui.ctx(),
                            crate::theme::BODY_FONT,
                        ))
                        .color(crate::theme::text_secondary()),
                )
                .truncate(),
            );
            if !path.is_empty() {
                resp.on_hover_text(path);
            }
            if icon_text_button(
                ui,
                None,
                t!("settings.soft_synth.browse").as_ref(),
                ButtonTone::Neutral,
                true,
            )
            .clicked()
            {
                let dialog = crate::file_dialog::with_dir(soundfont_dir.as_deref())
                    .add_filter("SoundFont", &["sf2", "sfz"]);
                crate::file_dialog::request_ui(
                    ui.ctx(),
                    dialog_id,
                    crate::file_dialog::single(dialog.pick_file()),
                );
            }
        });

        let volume_title = t!("settings.soft_synth.volume").to_string();
        set_row_plain(ui, &volume_title, |ui| {
            let mut volume = settings.soft_synth.effective_volume();
            let resp = crate::ui_kit::compat::slider(
                ui,
                &mut volume,
                0.0..=1.0,
                220.0,
                &volume_title,
                true,
                Some(DEFAULT_SOFT_SYNTH_VOLUME),
            );
            ui.label(
                egui::RichText::new(format!("{:.0}%", volume * 100.0))
                    .size(crate::scaling::scaled_font(
                        ui.ctx(),
                        crate::theme::BODY_FONT,
                    ))
                    .color(crate::theme::text_secondary()),
            );
            if resp.changed() {
                settings.soft_synth.master_volume = volume;
                changed = true;
            }
        });
    });

    set_separator(ui);
    set_card(ui, |ui| {
        let max_title = t!("settings.soft_synth.max_voices").to_string();
        set_row_plain(ui, &max_title, |ui| {
            let mut v = settings.soft_synth.max_voices as usize;
            if crate::ui_kit::compat::stepper(&mut v)
                .range(0..=65536)
                .step(64.0)
                .width(120.0)
                .show(ui)
                .changed()
            {
                settings.soft_synth.max_voices = v as u32;
                changed = true;
            }
        });

        let key_title = t!("settings.soft_synth.key_voice_limit").to_string();
        set_row_plain(ui, &key_title, |ui| {
            let mut limit = settings.soft_synth.key_voice_limit as usize;
            if crate::ui_kit::compat::stepper(&mut limit)
                .range(0..=128)
                .step(1.0)
                .width(110.0)
                .show(ui)
                .changed()
            {
                settings.soft_synth.key_voice_limit = limit as u32;
                changed = true;
            }
            if settings.soft_synth.key_voice_limit == 0 {
                ui.label(
                    egui::RichText::new(t!("common.unlimited").as_ref())
                        .size(crate::scaling::scaled_font(
                            ui.ctx(),
                            crate::theme::BODY_FONT,
                        ))
                        .color(crate::theme::text_secondary()),
                );
            }
        });

        let adaptive_title = t!("settings.soft_synth.adaptive").to_string();
        set_row_plain(ui, &adaptive_title, |ui| {
            if crate::ui_kit::compat::switch(ui, &mut settings.soft_synth.adaptive_budget).changed()
            {
                changed = true;
            }
        });
    });

    set_separator(ui);
    let status = settings.ui_session.soft_synth_status.clone();
    set_card(ui, |ui| {
        let status_title = t!("settings.soft_synth.status").to_string();
        set_row_plain(ui, &status_title, |ui| {
            let (label, color) = match status.state {
                SoftSynthStatusState::Stopped => (
                    t!("settings.soft_synth.state_stopped").to_string(),
                    crate::theme::text_muted(),
                ),
                SoftSynthStatusState::Starting => (
                    t!("settings.soft_synth.state_starting").to_string(),
                    crate::theme::text_secondary(),
                ),
                SoftSynthStatusState::Running => (
                    t!("settings.soft_synth.state_running").to_string(),
                    crate::theme::accent(),
                ),
                SoftSynthStatusState::Error => (
                    t!("settings.soft_synth.state_error").to_string(),
                    crate::theme::danger(),
                ),
            };
            ui.label(
                egui::RichText::new(label)
                    .size(crate::scaling::scaled_font(
                        ui.ctx(),
                        crate::theme::BODY_FONT,
                    ))
                    .color(color),
            );
        });

        if let Some(error) = status.error.as_deref() {
            let error_title = t!("settings.soft_synth.error").to_string();
            set_row_plain(ui, &error_title, |ui| {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(error)
                            .size(crate::scaling::scaled_font(
                                ui.ctx(),
                                crate::theme::BODY_FONT,
                            ))
                            .color(crate::theme::danger()),
                    )
                    .truncate(),
                )
                .on_hover_text(error);
            });
        }

        if status.state == SoftSynthStatusState::Running {
            let stats_title = t!("settings.soft_synth.status_detail").to_string();
            set_row_plain(ui, &stats_title, |ui| {
                ui.label(
                    egui::RichText::new(t!(
                        "settings.soft_synth.stats",
                        voices = status.active_voices,
                        budget = status.effective_voice_budget,
                        dropped = status.dropped_total,
                        underrun = status.underrun_frames
                    ))
                    .size(crate::scaling::scaled_font(
                        ui.ctx(),
                        crate::theme::BODY_FONT,
                    ))
                    .color(crate::theme::text_secondary()),
                );
            });
            let queue_title = t!("settings.soft_synth.queue").to_string();
            set_row_plain(ui, &queue_title, |ui| {
                ui.label(
                    egui::RichText::new(t!(
                        "settings.soft_synth.queue_stats",
                        peak = status.queue_peak,
                        capacity = status.queue_capacity,
                        received = status.received_events,
                        panic = status.panic_count
                    ))
                    .size(crate::scaling::scaled_font(
                        ui.ctx(),
                        crate::theme::BODY_FONT,
                    ))
                    .color(crate::theme::text_secondary()),
                );
            });
            if status.output_muted_blocks > 0
                || status.output_non_finite_samples > 0
                || status.output_abnormal_samples > 0
            {
                let safety_title = t!("settings.soft_synth.safety").to_string();
                set_row_plain(ui, &safety_title, |ui| {
                    ui.label(
                        egui::RichText::new(t!(
                            "settings.soft_synth.safety_value",
                            blocks = status.output_muted_blocks,
                            nonfinite = status.output_non_finite_samples,
                            abnormal = status.output_abnormal_samples
                        ))
                        .size(crate::scaling::scaled_font(
                            ui.ctx(),
                            crate::theme::BODY_FONT,
                        ))
                        .color(crate::theme::danger()),
                    );
                });
            }
        }

        let panic_title = t!("settings.soft_synth.panic").to_string();
        set_row_plain(ui, &panic_title, |ui| {
            ui.add_enabled_ui(status.state == SoftSynthStatusState::Running, |ui| {
                if icon_text_button(
                    ui,
                    None,
                    t!("settings.soft_synth.panic").as_ref(),
                    ButtonTone::Danger,
                    true,
                )
                .clicked()
                {
                    settings.ui_session.soft_synth_panic_request = true;
                    changed = true;
                }
            });
        });

        if status.state == SoftSynthStatusState::Error
            || settings.ui_session.soft_synth_retry_request
        {
            let retry_title = t!("settings.soft_synth.retry").to_string();
            set_row_plain(ui, &retry_title, |ui| {
                if icon_text_button(
                    ui,
                    None,
                    t!("settings.soft_synth.retry").as_ref(),
                    ButtonTone::Neutral,
                    true,
                )
                .clicked()
                {
                    settings.ui_session.soft_synth_retry_request = true;
                    changed = true;
                }
            });
        }
    });

    if settings.soft_synth.enabled || settings.ui_session.show_settings {
        ui.ctx().request_repaint_after(Duration::from_millis(250));
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::kittest::Queryable as _;

    #[test]
    fn soft_synth_tab_renders_running_status_and_has_accessible_inputs() {
        let mut settings = AudioSettings::default();
        settings.soft_synth.enabled = true;
        settings.ui_session.soft_synth_status.state = SoftSynthStatusState::Running;
        settings.ui_session.soft_synth_status.sample_rate = 48_000;
        settings.ui_session.soft_synth_status.active_voices = 12;
        settings.ui_session.soft_synth_status.effective_voice_budget = 2048;
        settings.ui_session.soft_synth_status.queue_capacity = 65536;
        let mut harness = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_size(egui::vec2(1000.0, 900.0))
            .build_ui_state(
                |ui, settings: &mut AudioSettings| {
                    show_soft_synth_tab(ui, settings);
                },
                settings,
            );
        harness.step();
        harness.step();
        harness.check_accessibility();
        let toggle_label = t!("settings.soft_synth.enable").into_owned();
        let toggle = harness.get_by_role_and_label(egui::Role::CheckBox, &toggle_label);
        toggle.click();
        harness.step();
        assert!(!harness.state().soft_synth.enabled);
    }

    #[test]
    fn panic_and_retry_buttons_set_session_requests() {
        let mut settings = AudioSettings::default();
        settings.soft_synth.enabled = true;
        settings.ui_session.soft_synth_status.state = SoftSynthStatusState::Running;
        let mut harness = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(egui::vec2(1000.0, 900.0))
            .build_ui_state(
                |ui, settings: &mut AudioSettings| {
                    show_soft_synth_tab(ui, settings);
                },
                settings,
            );
        harness.step();
        harness.step();
        let panic_label = t!("settings.soft_synth.panic").into_owned();
        let buttons: Vec<_> = harness
            .query_all_by_role_and_label(egui::Role::Button, &panic_label)
            .collect();
        // 第一行标题不含按钮；按角色查找 panic 按钮。
        assert!(!buttons.is_empty());
        buttons[0].click();
        harness.step();
        assert!(harness.state().ui_session.soft_synth_panic_request);

        harness.state_mut().ui_session.soft_synth_status.state = SoftSynthStatusState::Error;
        harness.state_mut().ui_session.soft_synth_status.error = Some("boom".into());
        harness.step();
        harness.step();
        let retry_label = t!("settings.soft_synth.retry").into_owned();
        let retry = harness.get_by_role_and_label(egui::Role::Button, &retry_label);
        retry.click();
        harness.step();
        assert!(harness.state().ui_session.soft_synth_retry_request);
    }
}
