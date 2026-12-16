use eframe::egui;
use rust_i18n::t;

use super::{note_card, set_card, set_row, set_separator, settings_combo_select};
use crate::audio_settings::AudioSettings;

pub fn show_language_tab(ui: &mut egui::Ui, settings: &mut AudioSettings) -> bool {
    let mut changed = false;
    super::page_heading(
        ui,
        t!("settings.language").as_ref(),
        t!("settings.language.subtitle").as_ref(),
    );

    set_card(ui, |ui| {
        set_row(
            ui,
            t!("settings.language.title").as_ref(),
            t!("settings.language.desc").as_ref(),
            |ui| {
                let locales = [
                    ("zh-CN", "简体中文"),
                    ("zh-HK", "繁體中文（香港）"),
                    ("zh-TW", "繁體中文（台灣）"),
                    ("en-US", "English"),
                    ("ja-JP", "日本語"),
                    ("ko-KR", "한국어"),
                    ("fr-FR", "Français"),
                    ("de-DE", "Deutsch"),
                    ("es-ES", "Español"),
                    ("it-IT", "Italiano"),
                    ("pt-BR", "Português (Brasil)"),
                    ("ru-RU", "Русский"),
                    ("pl-PL", "Polski"),
                    ("cs-CZ", "Čeština"),
                    ("tr-TR", "Türkçe"),
                ];
                let locale_opt: Vec<(String, String)> = locales
                    .iter()
                    .map(|(c, n)| {
                        (
                            c.to_string(),
                            t!("settings.language.locale_format", name = *n, code = *c).to_string(),
                        )
                    })
                    .collect();
                let mut selected = settings.locale.clone();
                if settings_combo_select(ui, "locale_select", &mut selected, &locale_opt) {
                    settings.locale = selected;
                    rust_i18n::set_locale(&settings.locale);
                    // 按新语言重装系统字体（CJK 主字体随语言变化）。
                    crate::fonts::install(ui.ctx(), crate::fonts::WEIGHT_MEDIUM, &settings.locale);
                    changed = true;
                }
            },
        );
    });

    set_separator(ui);
    note_card(ui, t!("settings.language.note").as_ref());

    changed
}
