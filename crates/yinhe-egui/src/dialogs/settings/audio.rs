use eframe::egui;
use rust_i18n::t;

use crate::audio_settings::{AudioSettings, Interpolation};
use crate::dialogs::settings::{setting_card, setting_row, setting_row_plain};

pub fn show_audio_tab(ui: &mut egui::Ui, settings: &mut AudioSettings) -> bool {
    let mut changed = false;
    super::page_heading(ui, t!("settings.audio.heading").as_ref());

    setting_card(ui, |ui| {
        setting_row(
            ui,
            t!("settings.audio.output_device").as_ref(),
            t!("settings.audio.output_device_desc").as_ref(),
            |ui| {
                let default_device = t!("settings.audio.default_device").to_string();
                let current_device = settings
                    .output_device_name
                    .clone()
                    .unwrap_or(default_device);
                crate::widgets::combo::combo_box(
                    ui,
                    "output_device",
                    current_device,
                    200.0,
                    |ui| {
                        for device_name in settings.available_devices().to_vec() {
                            let selected =
                                settings.output_device_name.as_ref() == Some(&device_name);
                            if crate::widgets::combo::combo_item(ui, selected, &device_name)
                                .clicked()
                            {
                                settings.output_device_name = Some(device_name);
                                changed = true;
                            }
                        }
                        let is_default = settings.output_device_name.is_none();
                        if crate::widgets::combo::combo_item(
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

        setting_row(
            ui,
            t!("settings.audio.midi_input_device").as_ref(),
            t!("settings.audio.midi_input_device_desc").as_ref(),
            |ui| {
                let no_device = t!("settings.audio.midi_no_device").to_string();
                let current_midi = settings.midi_input_device.clone().unwrap_or(no_device);
                crate::widgets::combo::combo_box(
                    ui,
                    "midi_input_device",
                    current_midi,
                    200.0,
                    |ui| {
                        for device_name in settings.ui_session.available_midi_inputs.clone() {
                            let selected =
                                settings.midi_input_device.as_ref() == Some(&device_name);
                            if crate::widgets::combo::combo_item(ui, selected, &device_name)
                                .clicked()
                            {
                                settings.midi_input_device = Some(device_name);
                                changed = true;
                            }
                        }
                        let is_none = settings.midi_input_device.is_none();
                        if crate::widgets::combo::combo_item(
                            ui,
                            is_none,
                            t!("settings.audio.midi_no_device").as_ref(),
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

        setting_row(
            ui,
            t!("settings.audio.input_device").as_ref(),
            t!("settings.audio.input_device_desc").as_ref(),
            |ui| {
                let default_input = t!("settings.audio.default_input").to_string();
                let current_input = settings.input_device_name.clone().unwrap_or(default_input);
                crate::widgets::combo::combo_box(ui, "input_device", current_input, 200.0, |ui| {
                    for device_name in settings.ui_session.available_input_devices.clone() {
                        let selected = settings.input_device_name.as_ref() == Some(&device_name);
                        if crate::widgets::combo::combo_item(ui, selected, &device_name).clicked() {
                            settings.input_device_name = Some(device_name);
                            changed = true;
                        }
                    }
                    let is_default = settings.input_device_name.is_none();
                    if crate::widgets::combo::combo_item(
                        ui,
                        is_default,
                        t!("settings.audio.default_input").as_ref(),
                    )
                    .clicked()
                    {
                        settings.input_device_name = None;
                        changed = true;
                    }
                });
            },
        );

        // 设备列表变更（热插拔等）后手动刷新
        setting_row_plain(ui, t!("settings.refresh_devices").as_ref(), |ui| {
            if crate::widgets::flat::flat_button_filled_auto(
                ui,
                t!("settings.refresh").as_ref(),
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
    ui.add_space(crate::theme::GAP_SM);
    setting_card(ui, |ui| {
        setting_row(
            ui,
            t!("settings.audio.record_monitor").as_ref(),
            t!("settings.audio.record_monitor_desc").as_ref(),
            |ui| {
                if crate::widgets::switch::switch(ui, &mut settings.record_monitor).changed() {
                    changed = true;
                }
            },
        );

        setting_row(
            ui,
            t!("settings.audio.record_offset").as_ref(),
            t!("settings.audio.record_offset_desc").as_ref(),
            |ui| {
                if crate::widgets::stepper::stepper(&mut settings.record_offset_ms)
                    .range(0.0..=500.0)
                    .step(10.0)
                    .suffix(" ms")
                    .decimals(1)
                    .width(140.0)
                    .show(ui)
                    .changed()
                {
                    changed = true;
                }
            },
        );
    });
    ui.add_space(crate::theme::GAP_SM);
    setting_card(ui, |ui| {
        setting_row(
            ui,
            t!("settings.audio.sample_rate").as_ref(),
            t!("settings.audio.sample_rate_desc").as_ref(),
            |ui| {
                // 拔插设备后当前值可能不在可用列表，仍需展示用户保存的值。
                let current = settings.sample_rate;
                let mut selected = current;
                crate::widgets::combo::combo_box(
                    ui,
                    "sample_rate",
                    format!("{current} Hz"),
                    crate::widgets::combo::DEFAULT_WIDTH,
                    |ui| {
                        for &rate in settings.available_sample_rates() {
                            if crate::widgets::combo::combo_item(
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

        setting_row(
            ui,
            t!("settings.audio.buffer_size").as_ref(),
            t!("settings.audio.buffer_size_desc").as_ref(),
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
                if crate::widgets::combo::combo_select_auto(
                    ui,
                    "buffer_size",
                    &mut settings.buffer_size,
                    &buf_opt,
                ) {
                    changed = true;
                }
            },
        );

        setting_row(
            ui,
            t!("settings.audio.key_voice_limit").as_ref(),
            t!("settings.audio.key_voice_limit_desc").as_ref(),
            |ui| {
                let mut limit = settings.key_voice_limit as usize;

                // 右侧布局下先加的在最右；先放步进框，再放「无限制」，文字就在左侧。
                if crate::widgets::stepper::stepper(&mut limit)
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

        setting_row(
            ui,
            t!("settings.audio.ignore_velocity").as_ref(),
            t!("settings.audio.ignore_velocity_desc").as_ref(),
            |ui| {
                let mut threshold = settings.ignore_velocity as usize;
                if crate::widgets::stepper::stepper(&mut threshold)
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

        {
            setting_row(
                ui,
                t!("settings.audio.max_voices").as_ref(),
                t!("settings.audio.max_voices_desc").as_ref(),
                |ui| {
                    let mut v = settings.max_voices as usize;

                    // 右侧布局下先加的在最右；先放步进框，再放提示，文字就在左侧。
                    if crate::widgets::stepper::stepper(&mut v)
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
                        ui.label(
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
                        );
                    }
                },
            );
        }

        setting_row(
            ui,
            t!("settings.audio.interpolation").as_ref(),
            t!("settings.audio.interpolation_desc").as_ref(),
            |ui| {
                let interp_opt = vec![
                    (
                        Interpolation::Nearest,
                        t!("settings.audio.interp_nearest").to_string(),
                    ),
                    (
                        Interpolation::Linear,
                        t!("settings.audio.interp_linear").to_string(),
                    ),
                    (
                        Interpolation::Cubic,
                        t!("settings.audio.interp_cubic").to_string(),
                    ),
                ];
                if crate::widgets::combo::combo_select_auto(
                    ui,
                    "interpolation",
                    &mut settings.interpolation,
                    &interp_opt,
                ) {
                    changed = true;
                }
            },
        );

        setting_row(
            ui,
            t!("settings.render.automation_density").as_ref(),
            t!("settings.render.automation_density_desc").as_ref(),
            |ui| {
                let mut density = settings.automation_event_density as i32;
                if crate::widgets::stepper::stepper(&mut density)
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
