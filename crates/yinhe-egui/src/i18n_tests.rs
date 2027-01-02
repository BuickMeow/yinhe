//! 语言文件一致性测试：15 个 locale 的 key 集合必须完全一致。
//!
//! 只做静态文本解析（`^key:` 非缩进行），不依赖 YAML 库：
//! 项目内文案均为单行 `key: "value"` 格式，无需处理块语法。

use std::collections::BTreeSet;
use std::path::PathBuf;

const LOCALES: [&str; 15] = [
    "en-US.yml",
    "zh-CN.yml",
    "zh-HK.yml",
    "zh-TW.yml",
    "ja-JP.yml",
    "ko-KR.yml",
    "fr-FR.yml",
    "de-DE.yml",
    "es-ES.yml",
    "it-IT.yml",
    "pt-BR.yml",
    "ru-RU.yml",
    "pl-PL.yml",
    "cs-CZ.yml",
    "tr-TR.yml",
];

/// 提取一个 locale 文件的所有 key。
fn keys_of(path: &PathBuf) -> BTreeSet<String> {
    let content =
        std::fs::read_to_string(path).unwrap_or_else(|e| panic!("读取 {path:?} 失败: {e}"));
    content
        .lines()
        .filter_map(|line| {
            if line.starts_with(|c: char| c.is_whitespace()) || line.starts_with('#') {
                return None;
            }
            let (key, _) = line.split_once(':')?;
            let key = key.trim();
            if key.is_empty() || key.contains(char::is_whitespace) {
                return None;
            }
            Some(key.to_string())
        })
        .collect()
}

#[test]
fn all_locales_have_same_keys() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("locales");
    let mut names = LOCALES.iter();
    let base_name = names.next().expect("至少一个基准语言");
    let base = keys_of(&dir.join(base_name));
    assert!(!base.is_empty(), "基准语言 {base_name} 未解析出任何 key");

    let mut problems = Vec::new();
    for name in names {
        let keys = keys_of(&dir.join(name));
        let missing: Vec<&String> = base.difference(&keys).collect();
        let extra: Vec<&String> = keys.difference(&base).collect();
        if !missing.is_empty() {
            problems.push(format!(
                "{name} 缺少 {} 个 key: {:?}",
                missing.len(),
                missing
            ));
        }
        if !extra.is_empty() {
            problems.push(format!("{name} 多出 {} 个 key: {:?}", extra.len(), extra));
        }
    }
    assert!(
        problems.is_empty(),
        "各语言 key 不一致（基准 {base_name}）:\n{}",
        problems.join("\n")
    );
}

/// 提取 locale 的 key -> 单行值（用于占位符与英文占位检查）。
fn values_of(path: &PathBuf) -> std::collections::BTreeMap<String, String> {
    let content =
        std::fs::read_to_string(path).unwrap_or_else(|e| panic!("读取 {path:?} 失败: {e}"));
    let mut out = std::collections::BTreeMap::new();
    for line in content.lines() {
        if line.starts_with(|c: char| c.is_whitespace()) || line.starts_with('#') {
            continue;
        }
        let Some((key, rest)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim();
        let rest = rest.trim();
        if key.is_empty() || key.contains(char::is_whitespace) {
            continue;
        }
        let value = rest
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .unwrap_or(rest)
            .replace("\\\"", "\"");
        out.insert(key.to_string(), value);
    }
    out
}

fn placeholders(text: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut rest = text;
    while let Some(pos) = rest.find("%{") {
        rest = &rest[pos + 2..];
        if let Some(end) = rest.find('}') {
            out.insert(rest[..end].to_string());
            rest = &rest[end + 1..];
        } else {
            break;
        }
    }
    out
}

#[test]
fn placeholders_match_across_locales() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("locales");
    let base = values_of(&dir.join("en-US.yml"));
    let mut problems = Vec::new();
    for name in LOCALES.iter().skip(1) {
        let values = values_of(&dir.join(name));
        for (key, base_val) in &base {
            let Some(val) = values.get(key) else {
                continue;
            };
            if placeholders(base_val) != placeholders(val) {
                problems.push(format!(
                    "{name} {key}: 期望 {:?}，实际 {:?}",
                    placeholders(base_val),
                    placeholders(val)
                ));
            }
        }
    }
    assert!(
        problems.is_empty(),
        "占位符不一致:\n{}",
        problems.join("\n")
    );
}

#[test]
fn feature_status_and_result_texts_are_translated() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("locales");
    let en = values_of(&dir.join("en-US.yml"));
    let feature_keys: Vec<&String> = en
        .keys()
        .filter(|k| {
            k.starts_with("status.")
                || k.starts_with("hint.status.")
                || k.starts_with("toast.disk_full")
                || matches!(
                    k.as_str(),
                    "toast.copy_done"
                        | "toast.cut_done"
                        | "toast.paste_done"
                        | "toast.delete_done"
                        | "toast.undo_done"
                        | "toast.redo_done"
                        | "toast.tracks_created"
                        | "toast.automation_paste_done"
                        | "toast.automation_delete_done"
                )
        })
        .collect();
    assert!(feature_keys.len() >= 30);
    let mut problems = Vec::new();
    for name in LOCALES.iter().skip(1) {
        let values = values_of(&dir.join(name));
        for key in &feature_keys {
            if values.get(*key) == en.get(*key) {
                problems.push(format!("{name} {key} 仍是英文占位"));
            }
        }
    }
    assert!(problems.is_empty(), "未翻译占位:\n{}", problems.join("\n"));
}

/// 源码里引用的 `t!("...")` key 必须在所有语言中存在（防手滑写错 key）。
#[test]
fn referenced_keys_exist() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("locales");
    let mut all_keys: Option<BTreeSet<String>> = None;
    for name in LOCALES {
        let keys = keys_of(&dir.join(name));
        all_keys = Some(match all_keys {
            Some(acc) => acc.intersection(&keys).cloned().collect(),
            None => keys,
        });
    }
    let known = all_keys.unwrap_or_default();

    let src_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut referenced = BTreeSet::new();
    collect_t_keys(&src_dir, &mut referenced);

    let missing: Vec<&String> = referenced.difference(&known).collect();
    assert!(
        missing.is_empty(),
        "源码引用了不存在的 i18n key: {missing:?}"
    );
}

/// 反向校验：`hint.*` key 必须都在源码里被引用，避免讲解文案变成孤立 key
/// （`referenced_keys_exist` 只做正向校验，孤立 key 是它的盲区）。
#[test]
fn all_hint_keys_are_referenced() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("locales");
    let hint_keys: BTreeSet<String> = keys_of(&dir.join("en-US.yml"))
        .into_iter()
        .filter(|k| k.starts_with("hint."))
        .collect();
    assert!(!hint_keys.is_empty(), "未解析出任何 hint.* key");

    let src_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut referenced = BTreeSet::new();
    collect_t_keys(&src_dir, &mut referenced);

    let orphans: Vec<&String> = hint_keys.difference(&referenced).collect();
    assert!(
        orphans.is_empty(),
        "存在源码未引用的孤立 hint.* key（应删除或接上）: {orphans:?}"
    );
}

/// 回归：已本地化的界面文案不得重新写死成字面量（否则会绕过 15 语言同步）。
#[test]
fn event_browser_and_toolbar_texts_use_i18n() {
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let checks: [(&str, &[&str]); 4] = [
        (
            "right_panel/event_browser/unified.rs",
            &[
                "format!(\"(track #",
                "format!(\"key ",
                "\"Tempo\".to_string()",
                "format!(\"program ",
            ],
        ),
        (
            "right_panel/event_browser.rs",
            &["\"PPQ\"", "\"Tracks\"", "\"Notes\"", "\\u{ff08}\\u{672a}"],
        ),
        (
            "chrome/pr_toolbar.rs",
            &["\"CLIP\"", "\"SONG\"", "\"Scale\""],
        ),
        (
            "widgets/quantize_button.rs",
            &["\"AUTO\".to_string()", "\"OFF\".to_string()"],
        ),
    ];
    for (rel, needles) in checks {
        let text = std::fs::read_to_string(src.join(rel))
            .unwrap_or_else(|e| panic!("读取 {rel} 失败: {e}"));
        for needle in needles {
            assert!(
                !text.contains(needle),
                "{rel} 仍硬编码界面文案 {needle:?}，应改用 t! 多语言键"
            );
        }
    }
}

/// 递归扫描 rs 文件里的 `t!("key"` 字面量。
fn collect_t_keys(dir: &PathBuf, out: &mut BTreeSet<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_t_keys(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            collect_t_keys_in_file(&text, out);
        }
    }
}

/// 扫描单个源文件：先剥掉行内注释，再匹配 `t!("key")`。
fn collect_t_keys_in_file(text: &str, out: &mut BTreeSet<String>) {
    for line in text.lines() {
        let code = match line.find("//") {
            Some(p) => &line[..p],
            None => line,
        };
        let mut rest = code;
        while let Some(pos) = rest.find("t!(\"") {
            // `format!("` 等标识符结尾也含 `t!(`，只认前面不是标识符字符的 `t!`。
            let before = if pos > 0 {
                rest.as_bytes()[pos - 1]
            } else {
                b' '
            };
            let is_ident = before.is_ascii_alphanumeric() || before == b'_';
            let after = &rest[pos + 4..];
            if !is_ident && let Some(end) = after.find('"') {
                let key = &after[..end];
                if !key.is_empty() {
                    out.insert(key.to_string());
                }
            }
            rest = &rest[pos + 4..];
        }
    }
}

/// 面板系统新增文案必须在全部桌面语言中本地化，不能以英文回退充数。
#[test]
fn panel_system_new_keys_are_translated() {
    const NEW_KEYS: &[&str] = &[
        "catalog.reason.command_blocked",
        "catalog.reason.no_document",
        "catalog.reason.no_selection",
        "catalog.reason.task_active",
        "edit_hud.nav.add",
        "edit_hud.nav.home",
        "edit_hud.page.channel",
        "edit_hud.page.enter_region_tool",
        "edit_hud.page.no_document",
        "edit_hud.page.no_note_target",
        "edit_hud.page.no_region_target",
        "edit_hud.page.no_selection",
        "edit_hud.page.no_track",
        "edit_hud.page.ppq",
        "edit_hud.page.project_name",
        "edit_hud.page.project_notes",
        "edit_hud.page.selected_track",
        "edit_hud.page.selection_notes",
        "edit_hud.page.selection_rects",
        "edit_hud.page.tick_span",
        "edit_hud.page.track_count",
        "edit_hud.page.track_events",
        "edit_hud.page.track_notes",
        "edit_hud.task.active_other",
        "edit_hud.task.humanize",
        "edit_hud.task.return",
        "edit_hud.task.start",
        "panel.category.browse_manage",
        "panel.category.info_stats",
        "panel.category.mirinae",
        "panel.category.note_edit",
        "panel.category.transform",
        "panel.empty.add_panel",
        "panel.empty.hud",
        "panel.home.no_results",
        "panel.home.recent",
        "panel.home.search",
        "panel.menu.add_content",
        "panel.menu.add_group",
        "panel.menu.add_panel",
        "panel.menu.collapse_all",
        "panel.menu.collapse_group",
        "panel.menu.collapse_others",
        "panel.menu.customize",
        "panel.menu.expand_all",
        "panel.menu.expand_group",
        "panel.menu.group_n",
        "panel.menu.locate_tab",
        "panel.menu.move_group_down",
        "panel.menu.move_group_up",
        "panel.menu.move_other_side",
        "panel.menu.move_to_group",
        "panel.menu.new_group",
        "panel.menu.open_sidebar",
        "panel.menu.pin_current_group",
        "panel.menu.pin_hud",
        "panel.menu.pin_new_group",
        "panel.menu.remove_tab",
        "panel.menu.reset_container",
        "panel.menu.reset_hud",
        "panel.menu.unpin_hud",
        "panel.tab.mirinae",
        "panel.tab.notes",
        "panel.tab.smart",
        "panel.tab.unknown",
        "edit_hud.task.active_elsewhere",
        "menu.view.customize_panels",
        "panel.customize.title",
        "panel.customize.left",
        "panel.customize.right",
        "panel.customize.hud",
        "panel.customize.in_other_sidebar",
        "panel.customize.move_here",
        "panel.customize.sidebar_only",
        "panel.customize.empty",
        "panel.customize.reset_confirm",
        "panel.customize.reset_conflicts",
        "panel.customize.reset_current",
        "panel.customize.reset_all",
        "panel.customize.done",
        "panel.action.execute",
        "catalog.reason.task_inactive",
    ];
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("locales");
    let en = values_of(&dir.join("en-US.yml"));
    let mut problems = Vec::new();
    for name in LOCALES.iter().skip(1) {
        let values = values_of(&dir.join(name));
        for key in NEW_KEYS {
            let Some(en_val) = en.get(*key) else {
                problems.push(format!("{name} 缺少新 key {key}"));
                continue;
            };
            let Some(val) = values.get(*key) else {
                problems.push(format!("{name} 缺少新 key {key}"));
                continue;
            };
            if val == en_val {
                let proper_name = matches!(en_val.as_str(), "MIRINAE" | "PPQ");
                let zh_hud =
                    name.starts_with("zh-") && *key == "panel.customize.hud" && val == "HUD";
                if !proper_name && !zh_hud {
                    problems.push(format!("{name} {key} 仍是英文回退: {val}"));
                }
            }
        }
    }
    assert!(
        problems.is_empty(),
        "面板系统新增文案未完整翻译:\n{}",
        problems.join("\n")
    );
}
