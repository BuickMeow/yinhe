use eframe::egui;
use rust_i18n::t;

use super::{set_card, set_row, settings_combo_select};
use crate::audio_settings::{AudioSettings, VelocityFillMode};

pub fn show_render_tab(ui: &mut egui::Ui, settings: &mut AudioSettings) -> bool {
    let mut changed = false;

    set_card(ui, |ui| {
        set_row(
            ui,
            t!("settings.render.font_hinting_title").as_ref(),
            t!("settings.render.font_hinting_hint").as_ref(),
            |ui| {
                if crate::ui_kit::compat::switch(ui, &mut settings.font_hinting).changed() {
                    changed = true;
                }
            },
        );

        set_row(
            ui,
            t!("settings.render.note_outline").as_ref(),
            t!("settings.render.note_outline_hint").as_ref(),
            |ui| {
                if crate::ui_kit::compat::switch(ui, &mut settings.note_outline).changed() {
                    changed = true;
                }
            },
        );

        set_row(
            ui,
            t!("settings.render.min_border_width").as_ref(),
            t!("settings.render.min_border_width_hint").as_ref(),
            |ui| {
                if crate::ui_kit::compat::stepper(&mut settings.min_border_width)
                    .range(0.0..=5.0)
                    .step(0.1)
                    .decimals(2)
                    .width(110.0)
                    .show(ui)
                    .changed()
                {
                    changed = true;
                }
            },
        );

        set_row(
            ui,
            t!("settings.render.note_unfilled_title").as_ref(),
            t!("settings.render.note_unfilled_hint").as_ref(),
            |ui| {
                if crate::ui_kit::compat::stepper(&mut settings.note_unfilled_factor)
                    .range(0.0..=1.0)
                    .step(0.05)
                    .decimals(2)
                    .width(110.0)
                    .show(ui)
                    .changed()
                {
                    settings.note_unfilled_factor = settings.note_unfilled_factor.clamp(0.0, 1.0);
                    changed = true;
                }
            },
        );

        set_row(
            ui,
            t!("settings.render.velocity_style_title").as_ref(),
            t!("settings.render.velocity_style_hint").as_ref(),
            |ui| {
                let options = vec![
                    (
                        VelocityFillMode::BottomUp,
                        t!("settings.render.velocity_style_bottom_up").to_string(),
                    ),
                    (
                        VelocityFillMode::LeftToRight,
                        t!("settings.render.velocity_style_left_right").to_string(),
                    ),
                    (
                        VelocityFillMode::ColorFade,
                        t!("settings.render.velocity_style_color_fade").to_string(),
                    ),
                ];
                if settings_combo_select(
                    ui,
                    "velocity_fill_mode",
                    &mut settings.velocity_fill_mode,
                    &options,
                ) {
                    changed = true;
                }
            },
        );

        set_row(
            ui,
            t!("settings.render.gpu_cull").as_ref(),
            t!("settings.render.gpu_cull_hint").as_ref(),
            |ui| {
                if crate::ui_kit::compat::switch(ui, &mut settings.use_gpu_cull).changed() {
                    changed = true;
                }
            },
        );

        set_row(
            ui,
            t!("settings.render.gray_other_tracks_title").as_ref(),
            t!("settings.render.gray_other_tracks_hint").as_ref(),
            |ui| {
                if crate::ui_kit::compat::switch(ui, &mut settings.gray_other_tracks).changed() {
                    changed = true;
                }
            },
        );

        set_row(
            ui,
            t!("settings.render.lod_title").as_ref(),
            t!("settings.render.lod_hint").as_ref(),
            |ui| {
                if crate::ui_kit::compat::switch(ui, &mut settings.lod_enabled).changed() {
                    changed = true;
                }
            },
        );
    });

    changed
}
