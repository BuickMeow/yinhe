use deunicode::deunicode_char;
use eframe::egui;
use pinyin::ToPinyinMulti;
use rust_i18n::t;

use crate::audio_settings::AudioSettings;

use super::appearance::show_appearance_tab;
use super::audio::show_audio_tab;
use super::constants::{CATEGORY_KEYS, SETTING_ITEMS, SettingItem};
use super::editing::show_editing_tab;
use super::files::show_files_tab;
use super::general::show_general_tab;
use super::language::show_language_tab;
use super::midi_export::show_midi_export_tab;
use super::saving::show_saving_tab;
use super::shortcuts::show_shortcuts_tab;
use super::soft_synth::show_soft_synth_tab;
use super::soundfont::show_soundfont_tab;
use super::theme::show_theme_tab;

/// 归一化：小写并去掉所有空白（拼音/罗马音的带空格输入也能匹配）。
pub fn norm(s: &str) -> String {
    s.to_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect()
}

/// 把任意语言文本折叠成检索键：`(全拼/原文变体, 首字母缩写变体)`。
///
/// 多音字展开全部读音组合（「去重」→ quchong/quzhong，缩写 qc/qz），
/// 任一读音都能命中；非汉字不参与首字母缩写（走原文匹配）。
pub fn to_search_keys(s: &str) -> (Vec<String>, Vec<String>) {
    let mut fulls = vec![String::new()];
    let mut initials = vec![String::new()];
    for c in s.chars() {
        let mut plains: Vec<String> = Vec::new();
        let mut heads: Vec<String> = Vec::new();
        if let Some(multi) = c.to_pinyin_multi() {
            for py in multi {
                let p = py.plain().replace('ü', "v");
                if !plains.contains(&p) {
                    plains.push(p);
                }
                let h = py.first_letter().to_string();
                if !heads.contains(&h) {
                    heads.push(h);
                }
            }
        } else if let Some(lat) = deunicode_char(c) {
            plains.push(lat.to_string());
        } else if !c.is_whitespace() {
            plains.push(c.to_string());
        }
        if !plains.is_empty() {
            fulls = cross_join(&fulls, &plains);
        }
        if !heads.is_empty() {
            initials = cross_join(&initials, &heads);
        }
    }
    (fulls.into_iter().map(|v| norm(&v)).collect(), initials)
}

/// 前缀集合 × 候选读音集合的笛卡尔积（每个候选追加到每个前缀后）。
fn cross_join(prefixes: &[String], suffixes: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(prefixes.len() * suffixes.len());
    for p in prefixes {
        for s in suffixes {
            out.push(format!("{p}{s}"));
        }
    }
    out
}

/// 搜索词是否匹配设置项：任意语言名称原文、中文拼音（含多音字）或其首字母缩写。
pub fn item_matches(item: &SettingItem, query: &str) -> bool {
    let q = norm(query);
    let (q_fulls, _) = to_search_keys(query);
    [item.zh, item.en, item.ja, item.ko].iter().any(|name| {
        let (fulls, initials) = to_search_keys(name);
        fulls
            .iter()
            .any(|f| q_fulls.iter().any(|qf| !qf.is_empty() && f.contains(qf)))
            || initials
                .iter()
                .any(|i| !i.is_empty() && !q.is_empty() && i.contains(&q))
    })
}

/// 隐藏的弹窗演示查询词：设置搜索框输入这些词才显示，不占正常分类。
pub(crate) fn is_demo_dialog_query(query: &str) -> bool {
    let q = query.trim().trim_start_matches('/').to_lowercase();
    matches!(
        q.as_str(),
        "dialogs" | "dialog" | "demo" | "弹窗" | "演示" | "弹窗演示"
    )
}

fn show_dialog_gallery(ui: &mut egui::Ui, main_ctx: &egui::Context) -> bool {
    use crate::dialogs::demo::DemoDialog;
    super::page_heading(ui, t!("settings.dialogs.title").as_ref(), "");
    // D5 普通下拉/列表：控件高 24 + 行距 4 = 28 行步长，不继承设置分类的 8。
    let tokens = crate::ui_kit::tokens::Tokens::active(ui.ctx());
    ui.spacing_mut().item_spacing.y = tokens.px(4.0);
    for d in DemoDialog::ALL {
        let label = t!(d.label_key()).to_string();
        if ui
            .add(crate::widgets::menu::menu_item_button(ui, false, label))
            .clicked()
        {
            crate::dialogs::demo::request(main_ctx, d);
        }
    }
    false
}

/// 右侧内容：有搜索词时显示跨分类搜索结果，否则显示当前分类。/// 右侧内容：有搜索词时显示跨分类搜索结果，否则显示当前分类。
pub fn show_search_results(
    ui: &mut egui::Ui,
    settings: &mut AudioSettings,
    main_ctx: &egui::Context,
) -> bool {
    let query = settings.ui_session.settings_search.trim().to_string();
    if is_demo_dialog_query(&query) {
        return show_dialog_gallery(ui, main_ctx);
    }
    if query.is_empty() {
        return match settings.ui_session.settings_tab {
            0 => show_theme_tab(ui, settings, main_ctx),
            1 => show_appearance_tab(ui, settings, main_ctx),
            2 => show_language_tab(ui, settings),
            3 => show_audio_tab(ui, settings),
            4 => show_midi_export_tab(ui, settings),
            5 => show_editing_tab(ui, settings),
            6 => show_shortcuts_tab(ui, settings),
            7 => show_saving_tab(ui, settings),
            8 => show_soundfont_tab(ui, settings),
            9 => show_soft_synth_tab(ui, settings),
            10 => show_files_tab(ui, settings),
            // 11 = 恢复（通用页只剩恢复出厂设置）
            _ => show_general_tab(ui, settings),
        };
    }

    super::page_heading(ui, t!("settings.search_results").as_ref(), "");
    let mut matched = 0usize;
    for item in SETTING_ITEMS {
        if !item_matches(item, &query) {
            continue;
        }
        matched += 1;
        let cat = item.cat;
        let cat_name = t!(CATEGORY_KEYS[cat]).to_string();
        if ui
            .add(crate::widgets::menu::menu_item_button(
                ui,
                false,
                format!("{}  ·  {}", cat_name, item.zh),
            ))
            .clicked()
        {
            settings.ui_session.settings_tab = cat;
            settings.ui_session.settings_search.clear();
        }
    }
    if matched == 0 {
        ui.colored_label(
            crate::theme::text_disabled(),
            t!("settings.search_none").as_ref(),
        );
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 弹窗演示列表按 D5 普通下拉步长 28（控件 24 + 行距 4）排布，不受设置分类 8px 间距影响。
    #[test]
    fn dialog_gallery_rows_use_28px_pitch() {
        let mut settings = AudioSettings::default();
        settings.ui_session.settings_search = "dialogs".into();
        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(egui::vec2(600.0, 500.0))
            .build_ui_state(
                |ui, settings: &mut AudioSettings| {
                    let ctx = ui.ctx().clone();
                    show_search_results(ui, settings, &ctx);
                },
                settings,
            );
        h.step();
        h.step();
        let labels: Vec<String> = crate::dialogs::demo::DemoDialog::ALL
            .iter()
            .map(|d| t!(d.label_key()).to_string())
            .collect();
        let mut ys: Vec<(f32, String)> = h
            .output()
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(text) if labels.iter().any(|l| l == text.galley.text()) => {
                    Some((
                        text.pos.y + text.galley.size().y * 0.5,
                        text.galley.text().to_owned(),
                    ))
                }
                _ => None,
            })
            .collect();
        ys.sort_by(|a, b| a.0.total_cmp(&b.0));
        assert!(ys.len() >= 4, "应至少绘制四行弹窗入口，实际 {ys:?}");
        for pair in ys.windows(2) {
            let pitch = pair[1].0 - pair[0].0;
            assert!(
                (pitch - 28.0).abs() <= 0.5,
                "{} -> {} 行步长 {pitch:.1} 应为 28",
                pair[0].1,
                pair[1].1
            );
        }
    }
}
