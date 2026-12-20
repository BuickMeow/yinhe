//! 音色库设置页：**全局音色库**（所有未单独配置通道的默认音色库）。
//!
//! 单通道覆盖在设备栏 XSynth 卡片的「音色库」窗口里配置（随工程保存）。

use eframe::egui;
use rust_i18n::t;

use super::{note_card, set_card_padded};
use crate::audio_settings::AudioSettings;
use crate::dialogs::sf_list::{SfListOptions, SfListStyle, sf_list_with, soundfont_toolbar};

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
    changed |= soundfont_toolbar(ui, settings);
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
