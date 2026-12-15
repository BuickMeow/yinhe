use eframe::egui;
use rust_i18n::t;

use crate::audio_settings::AudioSettings;
use crate::dialogs::settings::{setting_card, setting_row};

pub fn show_general_tab(ui: &mut egui::Ui, settings: &mut AudioSettings) -> bool {
    let mut changed = false;
    super::page_heading(ui, t!("settings.cat.reset").as_ref());

    setting_card(ui, |ui| {
        setting_row(
            ui,
            t!("settings.factory_reset").as_ref(),
            t!("settings.factory_reset_desc").as_ref(),
            |ui| {
                if crate::widgets::flat::flat_button_filled_stroked_danger(
                    ui,
                    t!("settings.factory_reset").as_ref(),
                    true,
                )
                .clicked()
                {
                    let default_settings = AudioSettings::default();
                    let devices = std::mem::take(&mut settings.ui_session.available_devices);
                    let input_devices =
                        std::mem::take(&mut settings.ui_session.available_input_devices);
                    let rates = std::mem::take(&mut settings.ui_session.available_sample_rates);
                    *settings = default_settings;
                    settings.ui_session.available_devices = devices;
                    settings.ui_session.available_input_devices = input_devices;
                    settings.ui_session.available_sample_rates = rates;
                    changed = true;
                }
            },
        );
    });

    changed
}
