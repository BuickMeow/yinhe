//! Stub implementations for non-macOS platforms.

use super::MenuAction;
use yinhe_editor_core::shortcuts::Keybindings;

pub(crate) struct MenuBarInner {
    _rx: std::sync::mpsc::Receiver<MenuAction>,
}

impl MenuBarInner {
    pub fn new() -> Self {
        let (_, rx) = std::sync::mpsc::channel();
        Self { _rx: rx }
    }

    pub fn poll(
        &mut self,
        _keybindings: &Keybindings,
        _suspend: bool,
        _recent_files: &[String],
        _follow_mode: yinhe_editor_core::follow::FollowMode,
        _active_tool: crate::widgets::tools_panel::Tool,
        _view: super::ViewMenuState,
    ) -> Vec<MenuAction> {
        Vec::new()
    }

    pub fn poll_open_files(&mut self) -> Vec<String> {
        Vec::new()
    }
}

pub(crate) fn set_document_edited(_frame: &eframe::Frame, _edited: bool) {
    // No-op on non-macOS platforms
}

pub(crate) fn request_user_attention() {
    // No-op on non-macOS platforms
}

pub(crate) fn set_app_nap_enabled(_enabled: bool) {
    // No-op on non-macOS platforms
}

pub(crate) fn disable_background_window_drag(_frame: &eframe::Frame) {
    // No-op on non-macOS platforms
}

pub(crate) fn set_terminate_notifier(_ctx: &eframe::egui::Context) {
    // No-op on non-macOS platforms
}

pub(crate) fn take_terminate_request() -> bool {
    // No-op on non-macOS platforms
    false
}

pub(crate) fn reply_terminate(_allow: bool) {
    // No-op on non-macOS platforms
}
