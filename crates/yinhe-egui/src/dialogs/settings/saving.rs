use eframe::egui;
use rust_i18n::t;

use crate::audio_settings::AudioSettings;
use crate::dialogs::settings::{setting_card, setting_row, setting_row_plain};

pub fn show_saving_tab(ui: &mut egui::Ui, settings: &mut AudioSettings) -> bool {
    let mut changed = false;
    super::page_heading(ui, t!("settings.cat.saving").as_ref());

    setting_card(ui, |ui| {
        setting_row(
            ui,
            t!("settings.auto_save").as_ref(),
            t!("settings.auto_save_desc").as_ref(),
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
        setting_row_plain(ui, t!("settings.auto_save_interval").as_ref(), |ui| {
            ui.add_enabled_ui(enabled, |ui| {
                crate::widgets::combo::combo_box(
                    ui,
                    "auto_save_interval",
                    current_label.as_str(),
                    140.0,
                    |ui| {
                        for secs in intervals {
                            let label = t!("settings.auto_save.interval_minutes", n = secs / 60);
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
        });
    });

    changed
}
