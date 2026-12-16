use eframe::egui;
use rust_i18n::t;
use yinhe_editor_core::audio_settings::{OverlapBlockedBehavior, QuickDeleteMode};

use super::{set_card, set_row, set_separator, settings_combo_select};
use crate::audio_settings::AudioSettings;

pub fn show_editing_tab(ui: &mut egui::Ui, settings: &mut AudioSettings) -> bool {
    let mut changed = false;
    super::page_heading(
        ui,
        t!("settings.editing.heading").as_ref(),
        t!("settings.editing.subtitle").as_ref(),
    );

    set_card(ui, |ui| {
        set_row(
            ui,
            t!("settings.editing.allow_overlap").as_ref(),
            t!("settings.editing.allow_overlap_desc").as_ref(),
            |ui| {
                if crate::widgets::switch::switch(
                    ui,
                    &mut settings.file_tasks.allow_overlapping_notes,
                )
                .on_hover_text(t!("settings.editing.allow_overlap_hint").as_ref())
                .changed()
                {
                    changed = true;
                }
            },
        );

        if !settings.file_tasks.allow_overlapping_notes {
            set_row(
                ui,
                t!("settings.editing.blocked_behavior_title").as_ref(),
                t!("settings.editing.blocked_behavior_hint").as_ref(),
                |ui| {
                    let blocked_opt = vec![
                        (
                            OverlapBlockedBehavior::ReplaceTarget,
                            t!("pr_bar.blocked_replace").to_string(),
                        ),
                        (
                            OverlapBlockedBehavior::DeleteOriginal,
                            t!("pr_bar.blocked_delete").to_string(),
                        ),
                        (
                            OverlapBlockedBehavior::KeepOriginal,
                            t!("pr_bar.blocked_keep").to_string(),
                        ),
                    ];
                    if settings_combo_select(
                        ui,
                        "blocked_behavior",
                        &mut settings.file_tasks.overlap_blocked_behavior,
                        &blocked_opt,
                    ) {
                        changed = true;
                    }
                },
            );
        }
    });
    set_separator(ui);
    set_card(ui, |ui| {
        set_row(
            ui,
            t!("settings.editing.clip_title").as_ref(),
            t!("settings.editing.clip_hint").as_ref(),
            |ui| {
                if crate::widgets::switch::switch(ui, &mut settings.clip_enabled)
                    .on_hover_text(t!("settings.editing.clip_enabled_hint").as_ref())
                    .changed()
                {
                    changed = true;
                }
            },
        );

        set_row(
            ui,
            t!("settings.editing.quick_delete_title").as_ref(),
            t!("settings.editing.quick_delete_hint").as_ref(),
            |ui| {
                let quick_opt = vec![
                    (
                        QuickDeleteMode::Off,
                        t!("settings.editing.quick_delete.off").to_string(),
                    ),
                    (
                        QuickDeleteMode::DoubleClick,
                        t!("settings.editing.quick_delete.double").to_string(),
                    ),
                    (
                        QuickDeleteMode::RightClick,
                        t!("settings.editing.quick_delete.right").to_string(),
                    ),
                    (
                        QuickDeleteMode::Both,
                        t!("settings.editing.quick_delete.both").to_string(),
                    ),
                ];
                if settings_combo_select(
                    ui,
                    "quick_delete_mode",
                    &mut settings.quick_delete_mode,
                    &quick_opt,
                ) {
                    changed = true;
                }
            },
        );
    });

    changed
}
