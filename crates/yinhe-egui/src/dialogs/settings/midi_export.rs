use eframe::egui;
use rust_i18n::t;

use crate::audio_settings::AudioSettings;
use crate::dialogs::settings::{setting_card, setting_row};

pub fn show_midi_export_tab(ui: &mut egui::Ui, settings: &mut AudioSettings) -> bool {
    let mut changed = false;
    super::page_heading(ui, t!("settings.midi_export.heading").as_ref());

    setting_card(ui, |ui| {
        // 导入编码与导出编码成对出现：同一个编码概念，用户不该去"语言"页找。
        setting_row(
            ui,
            t!("settings.midi_import.encoding").as_ref(),
            t!("settings.midi_import.encoding_desc").as_ref(),
            |ui| {
                let enc_opt: Vec<(yinhe_midi::MidiImportEncoding, String)> =
                    yinhe_midi::MidiImportEncoding::ALL
                        .iter()
                        .map(|&e| (e, e.label().to_string()))
                        .collect();
                if crate::widgets::combo::combo_select_auto(
                    ui,
                    "midi_import_encoding",
                    &mut settings.file_tasks.midi_import_encoding,
                    &enc_opt,
                ) {
                    changed = true;
                }
            },
        );

        setting_row(
            ui,
            t!("settings.midi_export.encoding").as_ref(),
            t!("settings.midi_export.encoding_desc").as_ref(),
            |ui| {
                let enc_opt: Vec<(yinhe_midi::MidiImportEncoding, String)> =
                    yinhe_midi::MidiImportEncoding::ALL
                        .iter()
                        .map(|&e| (e, e.label().to_string()))
                        .collect();
                if crate::widgets::combo::combo_select_auto(
                    ui,
                    "midi_export_encoding",
                    &mut settings.file_tasks.midi_export_encoding,
                    &enc_opt,
                ) {
                    changed = true;
                }
            },
        );
    });
    ui.add_space(crate::theme::GAP_SM);
    setting_card(ui, |ui| {
        setting_row(
            ui,
            t!("settings.midi_export.curve_interpolate").as_ref(),
            t!("settings.midi_export.curve_interpolate_desc").as_ref(),
            |ui| {
                if crate::widgets::switch::switch(
                    ui,
                    &mut settings.file_tasks.midi_export_curve_interpolate,
                )
                .changed()
                {
                    changed = true;
                }
            },
        );

        if settings.file_tasks.midi_export_curve_interpolate {
            setting_row(
                ui,
                t!("settings.midi_export.curve_density").as_ref(),
                t!("settings.midi_export.curve_density_desc").as_ref(),
                |ui| {
                    let mut density = settings.file_tasks.midi_export_curve_density as i32;
                    if crate::widgets::stepper::stepper(&mut density)
                        .range(1..=480)
                        .step(1.0)
                        .suffix(" tick")
                        .width(140.0)
                        .show(ui)
                        .changed()
                    {
                        settings.file_tasks.midi_export_curve_density = density.max(1) as u32;
                        changed = true;
                    }
                },
            );
        }

        setting_row(
            ui,
            t!("settings.midi_export.rpn_full").as_ref(),
            t!("settings.midi_export.rpn_full_desc").as_ref(),
            |ui| {
                if crate::widgets::switch::switch(ui, &mut settings.file_tasks.midi_export_rpn_full)
                    .changed()
                {
                    changed = true;
                }
            },
        );

        setting_row(
            ui,
            t!("settings.midi_export.strip_empty").as_ref(),
            t!("settings.midi_export.strip_empty_desc").as_ref(),
            |ui| {
                if crate::widgets::switch::switch(
                    ui,
                    &mut settings.file_tasks.midi_export_strip_empty_tracks,
                )
                .changed()
                {
                    changed = true;
                }
            },
        );

        setting_row(
            ui,
            t!("settings.midi_export.dedup_overlaps").as_ref(),
            t!("settings.midi_export.dedup_overlaps_desc").as_ref(),
            |ui| {
                if crate::widgets::switch::switch(
                    ui,
                    &mut settings.file_tasks.midi_export_dedup_overlaps,
                )
                .changed()
                {
                    changed = true;
                }
            },
        );
    });

    changed
}
