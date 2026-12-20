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
use crate::dialogs::sf_list::{SfListOptions, SfListStyle, sf_list_with};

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

    // 与设置页共用紧凑单行列表组件：支持拖拽排序、右键上移/下移/删除、
    // 启用开关；滚动由设置页外层 ScrollArea 负责，不嵌套内嵌滚动。
    set_card_padded(ui, 6.0, 6.0, |ui| {
        changed |= sf_list_with(
            ui,
            &mut settings.global_sf_config.entries,
            SfListOptions {
                salt: "settings_global_soundfont",
                style: SfListStyle::Compact,
                own_scroll: false,
                multi_select: false,
            },
        );
    });

    changed
}
