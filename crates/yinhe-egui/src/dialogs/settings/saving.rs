use eframe::egui;
use rust_i18n::t;

use super::{combo_width_for, note_card, set_card, set_row, set_separator};
use crate::audio_settings::AudioSettings;

pub fn show_saving_tab(ui: &mut egui::Ui, settings: &mut AudioSettings) -> bool {
    let mut changed = false;
    super::page_heading(
        ui,
        t!("settings.cat.saving").as_ref(),
        t!("settings.saving.subtitle").as_ref(),
    );

    set_card(ui, |ui| {
        set_row(
            ui,
            t!("settings.auto_save").as_ref(),
            t!("settings.auto_save_hint").as_ref(),
            |ui| {
                if crate::widgets::switch::switch(ui, &mut settings.file_tasks.auto_save_enabled)
                    .changed()
                {
                    changed = true;
                }
            },
        );

        let intervals: [u64; 5] = [60, 300, 600, 900, 1800];
        let current = settings.file_tasks.auto_save_interval_secs;
        let enabled = settings.file_tasks.auto_save_enabled;
        let current_label = t!("settings.auto_save.interval_minutes", n = current / 60).to_string();
        let interval_labels: Vec<String> = intervals
            .iter()
            .map(|secs| t!("settings.auto_save.interval_minutes", n = secs / 60).to_string())
            .collect();
        set_row(
            ui,
            t!("settings.auto_save_interval").as_ref(),
            t!("settings.auto_save_interval_hint").as_ref(),
            |ui| {
                ui.add_enabled_ui(enabled, |ui| {
                    let labels: Vec<String> = std::iter::once(current_label.clone())
                        .chain(interval_labels.iter().cloned())
                        .collect();
                    let width = combo_width_for(ui, labels.iter().map(String::as_str));
                    crate::widgets::combo::combo_box(
                        ui,
                        "auto_save_interval",
                        current_label.as_str(),
                        width,
                        |ui| {
                            for secs in intervals {
                                let label =
                                    t!("settings.auto_save.interval_minutes", n = secs / 60);
                                if crate::widgets::combo::combo_item(
                                    ui,
                                    current == secs,
                                    label.as_ref(),
                                )
                                .clicked()
                                {
                                    settings.file_tasks.auto_save_interval_secs = secs;
                                    changed = true;
                                }
                            }
                        },
                    );
                });
            },
        );
    });

    set_separator(ui);
    note_card(ui, t!("settings.saving.note").as_ref());

    changed
}
