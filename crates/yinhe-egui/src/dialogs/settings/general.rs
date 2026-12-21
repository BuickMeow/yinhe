use eframe::egui;
use rust_i18n::t;

use super::{ButtonTone, icon_text_button};
use crate::audio_settings::AudioSettings;

pub fn show_general_tab(ui: &mut egui::Ui, settings: &mut AudioSettings) -> bool {
    let mut changed = false;
    super::page_heading(
        ui,
        t!("settings.cat.reset").as_ref(),
        t!("settings.reset.subtitle").as_ref(),
    );

    let ctx = ui.ctx().clone();
    let confirm_id = ui.make_persistent_id("settings_factory_reset_confirm");
    let mut reset_requested = false;
    let scale = |v: f32| crate::scaling::scaled_font(&ctx, v);
    let accent = crate::theme::danger_text_bright();
    super::set_card_padded(ui, 16.0, 16.0, |ui| {
        let width = ui.available_width();
        let row_h = scale(40.0).max(crate::widgets::control::h(&ctx));
        ui.allocate_ui_with_layout(
            egui::vec2(width, row_h),
            egui::Layout::right_to_left(egui::Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = scale(8.0);
                if icon_text_button(
                    ui,
                    None,
                    t!("settings.factory_reset").as_ref(),
                    ButtonTone::Danger,
                    false,
                )
                .clicked()
                {
                    reset_requested = true;
                }
                ui.add_space(scale(16.0));
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    let icon_side = scale(40.0);
                    let (icon_rect, _) = ui.allocate_exact_size(
                        egui::vec2(icon_side, icon_side),
                        egui::Sense::hover(),
                    );
                    let radius = scale(10.0);
                    ui.painter().rect_filled(
                        icon_rect,
                        radius,
                        yinhe_theme::egui_colors::mix(crate::theme::app_bg(), accent, 0.12),
                    );
                    let icon = egui_material_icons::icons::ICON_SETTINGS;
                    ui.painter().text(
                        icon_rect.center(),
                        egui::Align2::CENTER_CENTER,
                        icon.codepoint,
                        egui::FontId::new(scale(22.0), icon.font_family()),
                        accent,
                    );
                    ui.add_space(scale(16.0));
                    let copy_w = ui.available_width().max(1.0);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = scale(2.0);
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(t!("settings.factory_reset").as_ref())
                                    .size(scale(crate::theme::SUB_TITLE_FONT))
                                    .strong()
                                    .color(crate::theme::text_primary()),
                            )
                            .truncate(),
                        );
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(t!("settings.reset.hint").as_ref())
                                    .size(scale(crate::theme::BODY_FONT))
                                    .color(crate::theme::text_secondary()),
                            )
                            .truncate(),
                        );
                    });
                    let _ = copy_w;
                });
            },
        );
    });
    if reset_requested {
        crate::dialogs::confirm::request(ui.ctx(), confirm_id);
    }
    let title = t!("confirm.factory_reset.title");
    let message = t!("confirm.factory_reset.message");
    if crate::dialogs::confirm::show_pending(
        ui.ctx(),
        confirm_id,
        title.as_ref(),
        message.as_ref(),
        t!("common.confirm").as_ref(),
    ) == Some(true)
    {
        let default_settings = AudioSettings::default();
        let devices = std::mem::take(&mut settings.ui_session.available_devices);
        let input_devices = std::mem::take(&mut settings.ui_session.available_input_devices);
        let rates = std::mem::take(&mut settings.ui_session.available_sample_rates);
        *settings = default_settings;
        settings.ui_session.available_devices = devices;
        settings.ui_session.available_input_devices = input_devices;
        settings.ui_session.available_sample_rates = rates;
        changed = true;
    }

    changed
}
