use eframe::egui;
use rust_i18n::t;

use super::{
    ButtonTone, combo_width_for, icon_text_button, set_card, set_row, set_row_plain, set_separator,
    settings_combo_select,
};
use crate::audio_settings::{AudioSettings, Interpolation};
use yinhe_editor_core::profile::Cap;

pub fn show_audio_tab(ui: &mut egui::Ui, settings: &mut AudioSettings) -> bool {
    let mut changed = false;
    // 录音输入设备 / 监听 / 延迟补偿是 DAW 录音专属；黑乐谱隐藏。
    let recording = settings.profile.has(Cap::Recording);
    super::page_heading(
        ui,
        t!("settings.audio.heading").as_ref(),
        t!("settings.audio.subtitle").as_ref(),
    );

    set_card(ui, |ui| {
        set_row(
            ui,
            t!("settings.audio.output_device").as_ref(),
            t!("settings.audio.output_device_hint").as_ref(),
            |ui| {
                let default_device = t!("settings.audio.default_device").to_string();
                let current_device = settings
                    .output_device_name
                    .clone()
                    .unwrap_or_else(|| default_device.clone());
                let labels: Vec<String> = std::iter::once(default_device)
                    .chain(settings.available_devices().iter().cloned())
                    .collect();
                let width = combo_width_for(ui, labels.iter().map(String::as_str));
                crate::ui_kit::compat::combo_box(
                    ui,
                    "output_device",
                    current_device,
                    width,
                    |ui| {
                        for device_name in settings.available_devices().to_vec() {
                            let selected =
                                settings.output_device_name.as_ref() == Some(&device_name);
                            if crate::ui_kit::compat::combo_item(ui, selected, &device_name)
                                .clicked()
                            {
                                settings.output_device_name = Some(device_name);
                                changed = true;
                            }
                        }
                        let is_default = settings.output_device_name.is_none();
                        if crate::ui_kit::compat::combo_item(
                            ui,
                            is_default,
                            t!("settings.audio.default_device").as_ref(),
                        )
                        .clicked()
                        {
                            settings.output_device_name = None;
                            changed = true;
                        }
                    },
                );
            },
        );

        set_row(
            ui,
            t!("settings.audio.midi_input_device").as_ref(),
            t!("settings.audio.midi_input_device_hint").as_ref(),
            |ui| {
                let no_device = t!("settings.audio.midi_no_device_short").to_string();
                let current_midi = settings
                    .midi_input_device
                    .clone()
                    .unwrap_or_else(|| no_device.clone());
                let labels: Vec<String> = std::iter::once(no_device)
                    .chain(settings.ui_session.available_midi_inputs.iter().cloned())
                    .collect();
                let width = combo_width_for(ui, labels.iter().map(String::as_str));
                crate::ui_kit::compat::combo_box(
                    ui,
                    "midi_input_device",
                    current_midi,
                    width,
                    |ui| {
                        for device_name in settings.ui_session.available_midi_inputs.clone() {
                            let selected =
                                settings.midi_input_device.as_ref() == Some(&device_name);
                            if crate::ui_kit::compat::combo_item(ui, selected, &device_name)
                                .clicked()
                            {
                                settings.midi_input_device = Some(device_name);
                                changed = true;
                            }
                        }
                        let is_none = settings.midi_input_device.is_none();
                        if crate::ui_kit::compat::combo_item(
                            ui,
                            is_none,
                            t!("settings.audio.midi_no_device_short").as_ref(),
                        )
                        .clicked()
                        {
                            settings.midi_input_device = None;
                            changed = true;
                        }
                    },
                );
            },
        );

        if recording {
            set_row(
                ui,
                t!("settings.audio.input_title").as_ref(),
                t!("settings.audio.input_hint").as_ref(),
                |ui| {
                    let default_input = t!("settings.audio.default_input_short").to_string();
                    let current_input = settings
                        .input_device_name
                        .clone()
                        .unwrap_or_else(|| default_input.clone());
                    let labels: Vec<String> = std::iter::once(default_input)
                        .chain(settings.ui_session.available_input_devices.iter().cloned())
                        .collect();
                    let width = combo_width_for(ui, labels.iter().map(String::as_str));
                    crate::ui_kit::compat::combo_box(
                        ui,
                        "input_device",
                        current_input,
                        width,
                        |ui| {
                            for device_name in settings.ui_session.available_input_devices.clone() {
                                let selected =
                                    settings.input_device_name.as_ref() == Some(&device_name);
                                if crate::ui_kit::compat::combo_item(ui, selected, &device_name)
                                    .clicked()
                                {
                                    settings.input_device_name = Some(device_name);
                                    changed = true;
                                }
                            }
                            let is_default = settings.input_device_name.is_none();
                            if crate::ui_kit::compat::combo_item(
                                ui,
                                is_default,
                                t!("settings.audio.default_input_short").as_ref(),
                            )
                            .clicked()
                            {
                                settings.input_device_name = None;
                                changed = true;
                            }
                        },
                    );
                },
            );
        }

        // 设备列表变更（热插拔等）后手动刷新
        set_row_plain(ui, t!("settings.refresh_devices").as_ref(), |ui| {
            if icon_text_button(
                ui,
                None,
                t!("settings.refresh").as_ref(),
                ButtonTone::Neutral,
                true,
            )
            .clicked()
            {
                let devices = crate::audio_settings::list_output_devices();
                let (_default_rate, rates) = crate::audio_settings::discover_sample_rates();
                settings.refresh_devices(devices, rates);
                crate::audio_settings::refresh_midi_inputs(settings);
                changed = true;
            }
        });
    });

    if recording {
        set_separator(ui);
        set_card(ui, |ui| {
            set_row(
                ui,
                t!("settings.audio.record_monitor").as_ref(),
                t!("settings.audio.record_monitor_hint").as_ref(),
                |ui| {
                    if crate::ui_kit::compat::switch(ui, &mut settings.record_monitor).changed() {
                        changed = true;
                    }
                },
            );

            set_row(
                ui,
                t!("settings.audio.record_offset_title").as_ref(),
                t!("settings.audio.record_offset_hint").as_ref(),
                |ui| {
                    if crate::ui_kit::compat::stepper(&mut settings.record_offset_ms)
                        .range(0.0..=500.0)
                        .step(10.0)
                        .suffix(" ms")
                        .decimals(1)
                        .width(120.0)
                        .show(ui)
                        .changed()
                    {
                        changed = true;
                    }
                },
            );
        });
    }

    set_separator(ui);
    set_card(ui, |ui| {
        set_row(
            ui,
            t!("settings.audio.sample_rate").as_ref(),
            t!("settings.audio.sample_rate_hint").as_ref(),
            |ui| {
                // 拔插设备后当前值可能不在可用列表，仍需展示用户保存的值。
                let current = settings.sample_rate;
                let mut selected = current;
                let mut labels: Vec<String> = settings
                    .available_sample_rates()
                    .iter()
                    .map(|rate| format!("{rate} Hz"))
                    .collect();
                labels.push(format!("{current} Hz"));
                let width = combo_width_for(ui, labels.iter().map(String::as_str));
                crate::ui_kit::compat::combo_box(
                    ui,
                    "sample_rate",
                    format!("{current} Hz"),
                    width,
                    |ui| {
                        for &rate in settings.available_sample_rates() {
                            if crate::ui_kit::compat::combo_item(
                                ui,
                                rate == current,
                                format!("{rate} Hz"),
                            )
                            .clicked()
                            {
                                selected = rate;
                            }
                        }
                    },
                );
                if selected != current {
                    settings.sample_rate = selected;
                    changed = true;
                }
            },
        );

        set_row(
            ui,
            t!("settings.audio.buffer_size").as_ref(),
            t!("settings.audio.buffer_size_hint").as_ref(),
            |ui| {
                let buf_sizes: &[(u32, String)] = &[
                    (0, t!("settings.audio.buffer.default").to_string()),
                    (128, t!("settings.audio.buffer.frames", n = 128).to_string()),
                    (256, t!("settings.audio.buffer.frames", n = 256).to_string()),
                    (512, t!("settings.audio.buffer.frames", n = 512).to_string()),
                    (
                        1024,
                        t!("settings.audio.buffer.frames", n = 1024).to_string(),
                    ),
                    (
                        2048,
                        t!("settings.audio.buffer.frames", n = 2048).to_string(),
                    ),
                    (
                        4096,
                        t!("settings.audio.buffer.frames", n = 4096).to_string(),
                    ),
                ];
                let buf_opt: Vec<(u32, String)> =
                    buf_sizes.iter().map(|(v, l)| (*v, l.clone())).collect();
                if settings_combo_select(ui, "buffer_size", &mut settings.buffer_size, &buf_opt) {
                    changed = true;
                }
            },
        );

        set_row(
            ui,
            t!("settings.audio.key_voice_limit").as_ref(),
            t!("settings.audio.key_voice_limit_hint").as_ref(),
            |ui| {
                let mut limit = settings.key_voice_limit as usize;

                // 右侧布局下先加的在最右；先放步进框，再放「无限制」，文字就在左侧。
                if crate::ui_kit::compat::stepper(&mut limit)
                    .range(0..=128)
                    .step(1.0)
                    .width(110.0)
                    .show(ui)
                    .changed()
                {
                    settings.key_voice_limit = limit as u32;
                    changed = true;
                }
                if settings.key_voice_limit == 0 {
                    ui.label(
                        egui::RichText::new(t!("common.unlimited").as_ref())
                            .size(crate::scaling::scaled_font(
                                ui.ctx(),
                                crate::theme::BODY_FONT,
                            ))
                            .color(crate::theme::text_secondary()),
                    );
                }
            },
        );

        set_row(
            ui,
            t!("settings.audio.ignore_velocity").as_ref(),
            t!("settings.audio.ignore_velocity_hint").as_ref(),
            |ui| {
                let mut threshold = settings.ignore_velocity as usize;
                if crate::ui_kit::compat::stepper(&mut threshold)
                    .range(0..=127)
                    .step(1.0)
                    .width(110.0)
                    .show(ui)
                    .changed()
                {
                    settings.ignore_velocity = threshold.min(127) as u8;
                    changed = true;
                }
            },
        );

        set_row(
            ui,
            t!("settings.audio.interpolation_title").as_ref(),
            t!("settings.audio.interpolation_hint").as_ref(),
            |ui| {
                let interp_opt = vec![
                    (
                        Interpolation::Nearest,
                        t!("settings.audio.interp_nearest_short").to_string(),
                    ),
                    (
                        Interpolation::Linear,
                        t!("settings.audio.interp_linear_short").to_string(),
                    ),
                    (
                        Interpolation::Cubic,
                        t!("settings.audio.interp_cubic_short").to_string(),
                    ),
                ];
                if settings_combo_select(
                    ui,
                    "interpolation",
                    &mut settings.interpolation,
                    &interp_opt,
                ) {
                    changed = true;
                }
            },
        );

        set_row(
            ui,
            t!("settings.audio.max_voices").as_ref(),
            t!("settings.audio.max_voices_hint").as_ref(),
            |ui| {
                let mut v = settings.max_voices as usize;
                if crate::ui_kit::compat::stepper(&mut v)
                    .range(0..=65536)
                    .step(64.0)
                    .width(120.0)
                    .show(ui)
                    .changed()
                {
                    settings.max_voices = v as u32;
                    changed = true;
                }
                if settings.max_voices == 0 {
                    // 尺寸需求服从父级：right_to_left 槽里先放了固定宽 stepper，
                    // 提示文案必须截断到剩余宽度，否则英文长翻译会左溢控制列。
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(format!(
                                "{} {})",
                                t!("settings.audio.max_voices_auto").as_ref(),
                                yinhe_types::DEFAULT_MAX_VOICES
                            ))
                            .size(crate::scaling::scaled_font(
                                ui.ctx(),
                                crate::theme::BODY_FONT,
                            ))
                            .color(crate::theme::text_secondary()),
                        )
                        .truncate(),
                    );
                }
            },
        );

        set_row(
            ui,
            t!("settings.render.automation_density").as_ref(),
            t!("settings.audio.automation_density_hint").as_ref(),
            |ui| {
                let mut density = settings.automation_event_density as i32;
                if crate::ui_kit::compat::stepper(&mut density)
                    .range(1..=480)
                    .step(1.0)
                    .suffix(" tick")
                    .width(140.0)
                    .show(ui)
                    .changed()
                {
                    settings.automation_event_density = density.max(1) as u32;
                    changed = true;
                }
            },
        );
    });

    changed
}

#[test]
fn unavailable_sample_rate_keeps_saved_value() {
    let mut settings = AudioSettings {
        sample_rate: 48000,
        ..Default::default()
    };
    settings.refresh_devices(vec![], vec![44100]);
    egui_kittest::Harness::builder()
        .allow_missing_glyphs()
        .with_size(egui::vec2(840., 900.))
        .build_ui(|ui| {
            show_audio_tab(ui, &mut settings);
        })
        .run();
    assert_eq!(settings.sample_rate, 48000);
}
