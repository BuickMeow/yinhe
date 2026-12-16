//! 音色库设置页：**全局音色库**（所有未单独配置通道的默认音色库）。
//!
//! 单通道覆盖在设备栏 XSynth 卡片的「音色库」窗口里配置（随工程保存）。

use eframe::egui;
use egui_material_icons::icons::{ICON_ADD, ICON_REMOVE};
use rust_i18n::t;
use yinhe_editor_core::audio_settings::FileDialogKind;
use yinhe_editor_core::config::SfEntry;

use super::{ButtonTone, icon_text_button, icon_text_button_width, note_card, set_card_padded};
use crate::audio_settings::AudioSettings;

fn sf_type(path: &str) -> String {
    std::path::Path::new(path)
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_uppercase())
        .unwrap_or_else(|| "SF".to_string())
}

pub fn show_soundfont_tab(ui: &mut egui::Ui, settings: &mut AudioSettings) -> bool {
    let mut changed = false;
    super::page_heading(
        ui,
        t!("settings.cat.soundfont").as_ref(),
        t!("settings.soundfont.subtitle").as_ref(),
    );

    note_card(ui, t!("settings.soundfont.hint_card").as_ref());
    ui.add_space(crate::scaling::scaled_font(ui.ctx(), 12.0));

    // 工具栏在列表上方：主按钮「添加音色库」+ 幽灵「清空」。
    // 两列宽度按按钮自身文案实测，槽位与绘制共用同一宽度公式。
    let add_text = t!("soundfont.add");
    let clear_text = t!("common.clear");
    let add_w = icon_text_button_width(ui, Some(ICON_ADD), add_text.as_ref(), true);
    let clear_w = icon_text_button_width(ui, Some(ICON_REMOVE), clear_text.as_ref(), true);
    let gap = crate::scaling::scaled_font(ui.ctx(), 8.0);
    let h = crate::scaling::scaled_font(ui.ctx(), 28.0);
    crate::ui_kit::layout::SlotRow::new()
        .content()
        .content()
        .gap(gap)
        .height(h)
        .show(ui, &[add_w, clear_w], |cells| {
            cells.child_centered(0, |ui| {
                if icon_text_button(
                    ui,
                    Some(ICON_ADD),
                    add_text.as_ref(),
                    ButtonTone::Primary,
                    true,
                )
                .clicked()
                    && let Some(paths) =
                        crate::file_dialog::dialog(settings, FileDialogKind::SoundFont)
                            .add_filter("SoundFont", &["sf2", "sfz"])
                            .pick_files()
                {
                    for path in paths {
                        let name = path
                            .file_stem()
                            .and_then(|n| n.to_str())
                            .unwrap_or("SoundFont")
                            .to_string();
                        settings.global_sf_config.entries.push(SfEntry {
                            path: path.to_string_lossy().to_string(),
                            name,
                            enabled: true,
                        });
                    }
                    changed = true;
                }
            });
            cells.child_centered(1, |ui| {
                if icon_text_button(
                    ui,
                    Some(ICON_REMOVE),
                    clear_text.as_ref(),
                    ButtonTone::Ghost,
                    true,
                )
                .clicked()
                {
                    settings.global_sf_config.entries.clear();
                    changed = true;
                }
            });
        });
    ui.add_space(crate::scaling::scaled_font(ui.ctx(), 12.0));

    if settings.global_sf_config.entries.is_empty() {
        let ctx = ui.ctx().clone();
        let size = crate::scaling::scaled_font(&ctx, crate::theme::BODY_FONT);
        set_card_padded(ui, 14.0, 14.0, |ui| {
            ui.label(
                egui::RichText::new(t!("settings.soundfont.empty").as_ref())
                    .size(size)
                    .color(crate::theme::text_muted()),
            );
        });
        return changed;
    }

    let ctx = ui.ctx().clone();
    let scale = |v: f32| crate::scaling::scaled_font(&ctx, v);
    let row_h = scale(38.0);
    let mut action: Option<(usize, RowAction)> = None;
    set_card_padded(ui, 6.0, 6.0, |ui| {
        for i in 0..settings.global_sf_config.entries.len() {
            let width = ui.available_width();
            let (row_rect, row_resp) =
                ui.allocate_exact_size(egui::vec2(width, row_h), egui::Sense::click());
            if row_resp.hovered() {
                ui.painter().rect_filled(
                    row_rect,
                    scale(8.0),
                    crate::theme::hover_color(crate::theme::control_bg()),
                );
            }
            let entry_name = settings.global_sf_config.entries[i].name.clone();
            let entry_path = settings.global_sf_config.entries[i].path.clone();
            let mut enabled = settings.global_sf_config.entries[i].enabled;
            let inner = row_rect.shrink2(egui::vec2(scale(10.0), 0.0));
            ui.scope_builder(
                egui::UiBuilder::new()
                    .max_rect(inner)
                    .layout(egui::Layout::right_to_left(egui::Align::Center)),
                |ui| {
                    ui.spacing_mut().item_spacing.x = scale(10.0);
                    let sw_changed = ui
                        .push_id(("soundfont_row", i), |ui| {
                            ui.name_inputs(entry_name.clone(), |ui| {
                                crate::ui_kit::compat::switch(ui, &mut enabled)
                            })
                        })
                        .inner
                        .changed();
                    if sw_changed {
                        settings.global_sf_config.entries[i].enabled = enabled;
                        changed = true;
                    }
                    let status_text = if enabled {
                        t!("settings.soundfont.enabled").to_string()
                    } else {
                        t!("settings.soundfont.disabled").to_string()
                    };
                    ui.label(
                        egui::RichText::new(status_text)
                            .size(scale(crate::theme::SMALL_FONT))
                            .color(if enabled {
                                crate::theme::text_secondary()
                            } else {
                                crate::theme::text_muted()
                            }),
                    );
                    ui.label(
                        egui::RichText::new(sf_type(&entry_path))
                            .size(scale(crate::theme::BODY_FONT))
                            .color(crate::theme::text_secondary()),
                    );
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(&entry_name)
                                    .size(scale(crate::theme::SUB_TITLE_FONT))
                                    .color(crate::theme::text_primary()),
                            )
                            .truncate(),
                        );
                    });
                },
            );
            crate::widgets::menu::context_menu(&row_resp, 120.0, |ui| {
                if i > 0
                    && ui
                        .add(crate::widgets::menu::menu_item_button(
                            ui,
                            false,
                            t!("sf_list.move_up"),
                        ))
                        .clicked()
                {
                    action = Some((i, RowAction::MoveUp));
                    ui.close();
                }
                if i + 1 < settings.global_sf_config.entries.len()
                    && ui
                        .add(crate::widgets::menu::menu_item_button(
                            ui,
                            false,
                            t!("sf_list.move_down"),
                        ))
                        .clicked()
                {
                    action = Some((i, RowAction::MoveDown));
                    ui.close();
                }
                crate::widgets::menu::separator(ui);
                if ui
                    .add(crate::widgets::menu::menu_item_button(
                        ui,
                        false,
                        t!("sf_list.delete"),
                    ))
                    .clicked()
                {
                    action = Some((i, RowAction::Remove));
                    ui.close();
                }
            });
        }
    });

    if let Some((i, act)) = action {
        let entries = &mut settings.global_sf_config.entries;
        match act {
            RowAction::MoveUp => {
                entries.swap(i, i - 1);
                changed = true;
            }
            RowAction::MoveDown => {
                entries.swap(i, i + 1);
                changed = true;
            }
            RowAction::Remove => {
                entries.remove(i);
                changed = true;
            }
        }
    }

    changed
}

enum RowAction {
    MoveUp,
    MoveDown,
    Remove,
}
