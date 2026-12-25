//! 应用动作：键盘分发、音符编辑、剪贴板、选择、文件与保存导出。

use eframe::egui;

use crate::app::App;
use crate::chrome::action_bar::{EditAction, FileAction};
use yinhe_editor_core::shortcuts;

mod clipboard;
mod dispatch;
mod file;
mod history;
mod note_edit;
mod profile;
mod save;
mod selection;
mod target;
mod timecode;
mod timeline_menu;

pub(crate) use history::undo_action_region_count;
pub(crate) use save::SaveSnapshot;

/// Actions detected from keyboard input in the current frame.
///
/// 编辑类动作收敛成单个 `edit_action`（与顶栏菜单 / macOS 原生菜单同一条分发路径
/// `App::handle_edit_action`）：否则每加一个动作都要在键盘分发里补一段 if，
/// 漏补就会「表里有快捷键但按了没反应」。
#[derive(Default)]
pub(crate) struct KeyboardActions {
    pub toggle_play: bool,
    pub pause_return: bool,
    pub stop_play: bool,
    /// 编辑动作（删除/复制/移调/变速/翻转/人性化/填缝/合并/网格切割/去重…）。
    pub edit_action: Option<EditAction>,
    /// 上下文动作 id（轨道/片段/事件类，见 `ACTION_TRACK_*` 等）。
    /// 这些动作默认没有快捷键，用户分配后走这里。
    pub context_action: Option<&'static str>,
    /// 工具切换快捷键触发的目标工具（None = 本帧未触发）。
    pub tool_to_activate: Option<crate::widgets::tools_panel::Tool>,
    /// 文件菜单动作（非 macOS 平台由键盘触发；macOS 走原生菜单栏）。
    pub file_action: Option<FileAction>,
}

impl App {
    /// Handle keyboard shortcuts.
    /// Returns a `KeyboardActions` struct describing which actions were triggered.
    pub(crate) fn handle_keyboard_shortcuts(&self, ui: &egui::Ui) -> KeyboardActions {
        let mut actions = KeyboardActions::default();

        // 弹层打开期间屏蔽全局编辑快捷键：Esc 关闭菜单不应顺带停止播放，
        // Delete 也不应作用到菜单下方被遮挡的选区。
        if crate::view_interaction::popup_blocks_pointer(ui.ctx()) {
            return actions;
        }

        // 统一输入目标：文本输入框（含独立设置窗口）、快捷键录制器、模态弹窗
        // 优先接管输入，全局快捷键一律让位。没有有效编辑器目标（None）时
        // 仍允许全局播放/文件/工具快捷键，但编辑命令在 dispatch 中不会默认
        // 落到 AR/PR。
        //
        // 注意判定用跨视口文本焦点而不是 `egui_wants_keyboard_input()`：后者
        // 在任意控件（按钮/Tab/表格 cell）有焦点时都为 true，会让 Tab 用户
        // 一旦聚焦就失去全部全局快捷键。
        if self.command_target(ui.ctx()).blocks_application_commands() {
            return actions;
        }

        // 分层 Esc：菜单/模态/文本编辑已在前面的弹层/目标检查中让位；
        // 自绘菜单/弹层仍打开时把 Esc 留给它关闭（第 ① 层），本帧不触发其它快捷键；
        // 到这里的无修饰 Esc 先进入分层状态（④ 手势取消 → ⑤ 清除选区）。
        if ui.input(|i| i.key_pressed(egui::Key::Escape))
            && crate::app::escape::overlay_visible(ui.ctx())
        {
            return actions;
        }
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            crate::app::escape::request(ui.ctx());
            return actions;
        }

        // 开关/按钮等可点击控件获得焦点时，egui 会把 Space/Enter 合成为一次
        // click；此时不要再触发「空格播放/暂停」，否则一次按键会同时点按钮和播放。
        let any_widget_focused = ui.ctx().egui_wants_keyboard_input();

        let is_playing_any = self
            .audio
            .state
            .handle
            .as_ref()
            .map(|a| a.handle.is_playing())
            .unwrap_or(false);

        // 本帧唯一一次主键按下（排除纯修饰键）。
        let pressed = ui.input(|i| {
            i.events.iter().find_map(|ev| match ev {
                egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } if crate::shortcuts::is_recordable_key(*key) => Some((*key, *modifiers)),
                _ => None,
            })
        });

        let kb = &self.settings.audio().keybindings;
        // 一个动作可绑定多个快捷键，任一匹配即触发。
        // macOS：第一个快捷键若带修饰键（⌘/⇧/⌥），由原生菜单加速键在系统层面
        // 处理（AppKit 拦截，egui 收不到那个键），这里跳过它避免双触发；
        // 无修饰键的快捷键（如 Space）AppKit 不会拦截菜单加速键，必须由 egui
        // 处理，否则按键会失效。其余快捷键（第二个及以后）同样由 egui 处理。
        let matches_app_menu = |id: &str, key: egui::Key, modifiers: egui::Modifiers| {
            kb.get(id).iter().enumerate().any(|(i, c)| {
                #[cfg(target_os = "macos")]
                {
                    if i == 0 && crate::shortcuts::native_menu_handles(c) {
                        return false;
                    }
                }
                #[cfg(not(target_os = "macos"))]
                let _ = i;
                crate::shortcuts::matches_combo(c, modifiers, key)
            })
        };
        // 上下文动作不一定在原生菜单里（例如编组），第一快捷键不能按
        // “原生菜单已处理”跳过，否则 Cmd+G 会两头落空。
        let matches_context = |id: &str, key: egui::Key, modifiers: egui::Modifiers| {
            kb.get(id)
                .iter()
                .any(|c| crate::shortcuts::matches_combo(c, modifiers, key))
        };

        if let Some((key, modifiers)) = pressed {
            // ── 文件动作 ──
            // macOS：第一个快捷键走原生菜单；其余快捷键在这里分发。
            for action in FileAction::ALL {
                if matches_app_menu(action.action_id(), key, modifiers) {
                    actions.file_action = Some(action);
                    break;
                }
            }

            // ── 播放/停止 ──
            // 聚焦按钮/开关时 Space/Enter 已经用于激活控件，不再重复触发播放。
            let key_activates_focused_widget = any_widget_focused
                && !modifiers.any()
                && matches!(key, egui::Key::Space | egui::Key::Enter);
            if !key_activates_focused_widget
                && matches_app_menu(shortcuts::ACTION_TOGGLE_PLAY, key, modifiers)
            {
                if is_playing_any {
                    actions.pause_return = true;
                } else {
                    actions.toggle_play = true;
                }
            }
            if matches_app_menu(shortcuts::ACTION_STOP, key, modifiers) {
                actions.stop_play = true;
            }

            // ── 编辑动作 ──
            // 全部走 `EditAction::ALL` + `handle_edit_action`：单一分发路径，
            // 不会出现「配置表里有这个动作、键盘却没人检查」的漏项。
            // macOS：第一个快捷键由原生菜单加速键处理（上面的 matches 已跳过）。
            for action in EditAction::ALL {
                let id = action.action_id();
                if !id.is_empty() && matches_app_menu(id, key, modifiers) {
                    actions.edit_action = Some(action);
                    break;
                }
            }

            // ── 上下文动作（轨道 / 片段 / 事件，默认无快捷键）──
            // 用户若在设置页分配了键位，这里才能触发；未分配时 `kb.get` 返回空列表。
            if actions.edit_action.is_none() {
                for &id in yinhe_editor_core::shortcuts::CONTEXT_ACTION_IDS {
                    if matches_context(id, key, modifiers) {
                        actions.context_action = Some(id);
                        break;
                    }
                }
            }

            // ── 工具切换 ──
            // 工具动作不在 macOS 原生菜单中，egui 一定能收到按键，
            // 因此这里不跳过第一个快捷键（与文件/编辑动作的 macOS 处理不同）。
            for tool in crate::widgets::tools_panel::ALL_TOOLS {
                if kb
                    .get(tool.action_id())
                    .iter()
                    .any(|c| crate::shortcuts::matches_combo(c, modifiers, key))
                {
                    actions.tool_to_activate = Some(tool);
                    break;
                }
            }
        }

        // ── 兼容别名（配置表之外的历史默认）──
        ui.input(|i| {
            // Backspace 等同 Delete
            if i.key_pressed(egui::Key::Backspace) {
                actions.edit_action = Some(EditAction::Delete);
            }
            // Cmd/Ctrl+Y 也触发重做
            let cmd = i.modifiers.command || i.modifiers.ctrl;
            if cmd && i.key_pressed(egui::Key::Y) {
                actions.edit_action = Some(EditAction::Redo);
            }
        });

        actions
    }

    /// 切换应用级窗口置顶：主窗口立即生效，子窗口由共同 builder 下一帧继承。
    pub(crate) fn toggle_window_pinned(&mut self, ctx: &egui::Context) {
        self.window_pinned = !self.window_pinned;
        crate::chrome::dialog::sync_window_pinned(ctx, self.window_pinned);
        ctx.request_repaint();
    }
}
