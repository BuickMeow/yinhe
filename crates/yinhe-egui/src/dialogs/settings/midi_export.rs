use eframe::egui;
use rust_i18n::t;

use super::{set_card, set_row, set_separator, settings_combo_select};
use crate::audio_settings::AudioSettings;

pub fn show_midi_export_tab(ui: &mut egui::Ui, settings: &mut AudioSettings) -> bool {
    let mut changed = false;
    super::page_heading(
        ui,
        t!("settings.midi_export.heading").as_ref(),
        t!("settings.midi_export.subtitle").as_ref(),
    );

    set_card(ui, |ui| {
        // 导入编码与导出编码成对出现：同一个编码概念，用户不该去"语言"页找。
        set_row(
            ui,
            t!("settings.midi_import.encoding_title").as_ref(),
            t!("settings.midi_import.encoding_hint").as_ref(),
            |ui| {
                let enc_opt: Vec<(yinhe_midi::MidiImportEncoding, String)> =
                    yinhe_midi::MidiImportEncoding::ALL
                        .iter()
                        .map(|&e| (e, e.label().to_string()))
                        .collect();
                if settings_combo_select(
                    ui,
                    "midi_import_encoding",
                    &mut settings.file_tasks.midi_import_encoding,
                    &enc_opt,
                ) {
                    changed = true;
                }
            },
        );

        set_row(
            ui,
            t!("settings.midi_export.encoding_title").as_ref(),
            t!("settings.midi_export.encoding_hint").as_ref(),
            |ui| {
                let enc_opt: Vec<(yinhe_midi::MidiImportEncoding, String)> =
                    yinhe_midi::MidiImportEncoding::ALL
                        .iter()
                        .map(|&e| (e, e.label().to_string()))
                        .collect();
                if settings_combo_select(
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
    set_separator(ui);
    set_card(ui, |ui| {
        set_row(
            ui,
            t!("settings.midi_export.curve_interpolate_title").as_ref(),
            t!("settings.midi_export.curve_interpolate_hint").as_ref(),
            |ui| {
                if crate::ui_kit::compat::switch(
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
            set_row(
                ui,
                t!("settings.midi_export.curve_density_title").as_ref(),
                t!("settings.midi_export.curve_density_hint").as_ref(),
                |ui| {
                    let mut density = settings.file_tasks.midi_export_curve_density as i32;
                    if crate::ui_kit::compat::stepper(&mut density)
                        .range(1..=480)
                        .step(1.0)
                        .suffix(" tick")
                        .width(120.0)
                        .show(ui)
                        .changed()
                    {
                        settings.file_tasks.midi_export_curve_density = density.max(1) as u32;
                        changed = true;
                    }
                },
            );
        }

        set_row(
            ui,
            t!("settings.midi_export.rpn_full_title").as_ref(),
            t!("settings.midi_export.rpn_full_hint").as_ref(),
            |ui| {
                if crate::ui_kit::compat::switch(ui, &mut settings.file_tasks.midi_export_rpn_full)
                    .changed()
                {
                    changed = true;
                }
            },
        );

        set_row(
            ui,
            t!("settings.midi_export.strip_empty_title").as_ref(),
            t!("settings.midi_export.strip_empty_hint").as_ref(),
            |ui| {
                let mut strip = settings
                    .file_tasks
                    .effective_midi_export_strip_empty_tracks();
                if crate::ui_kit::compat::switch(ui, &mut strip).changed() {
                    settings.file_tasks.midi_export_strip_empty_tracks = strip;
                    settings.file_tasks.midi_export_strip_empty_tracks_explicit = strip;
                    changed = true;
                }
            },
        );

        set_row(
            ui,
            t!("settings.midi_export.dedup_overlaps_title").as_ref(),
            t!("settings.midi_export.dedup_overlaps_hint").as_ref(),
            |ui| {
                if crate::ui_kit::compat::switch(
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
