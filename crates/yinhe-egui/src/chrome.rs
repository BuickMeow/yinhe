pub mod device_chain;
pub mod dialog;
pub mod dialog_buttons;
#[cfg(test)]
mod dialog_layout_tests;
pub mod insert_actions;
pub mod meter_panel;
pub mod playback_bar;
pub mod status_bar;
pub mod title_bar;
pub mod titlebar_layout;
pub mod tool_bar;
pub mod transport_bar;
pub mod transport_bar_actions;
pub mod transport_bar_menus;
pub mod transport_bar_recent;

/// 平台主修饰键：macOS 用 ⌘，其他平台用 Ctrl+。
pub(crate) fn mod_key() -> &'static str {
    if cfg!(target_os = "macos") {
        "⌘"
    } else {
        "Ctrl+"
    }
}
