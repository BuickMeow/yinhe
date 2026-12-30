pub mod action_bar;
pub mod device_chain;
pub mod dialog;
pub mod dialog_buttons;
#[cfg(test)]
mod dialog_layout_tests;
pub mod input_focus;
pub mod insert_actions;
pub mod menu_actions;
pub mod menu_popups;
pub mod meter_panel;
pub mod modal;
pub mod playback_bar;
pub mod pr_toolbar;
pub mod recent_files;
pub mod status_bar;
pub mod title_bar;
pub mod titlebar_layout;
pub mod top_bar_customize;
pub mod top_bar_registry;
pub mod top_toolbar;

/// 平台主修饰键：macOS 用 ⌘，其他平台用 Ctrl+。
pub(crate) fn mod_key() -> &'static str {
    if cfg!(target_os = "macos") {
        "⌘"
    } else {
        "Ctrl+"
    }
}

/// 搜索输入框的聚焦快捷键显示文本：macOS 为 `⌘K`，其他平台为 `Ctrl+K`。
pub(crate) fn search_shortcut_label() -> String {
    format!("{}K", mod_key())
}
pub(crate) mod welcome;
