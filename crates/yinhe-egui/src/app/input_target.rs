//! 统一的输入焦点与编辑命令目标判定。
//!
//! 键盘、原生菜单、自绘菜单、工具栏和右键菜单共用同一目标链：
//! 文本输入框 → 文本编辑；快捷键录制器 → 录制快捷键；模态弹窗 → 弹窗内部；
//! PR/AR/AM → 对应编辑器；没有有效目标时不默认落到 AR 或 PR。
//!
//! 独立窗口（设置、筛选、未保存确认等）有各自 egui viewport 的焦点状态，
//! 主视口的 `text_edit_focused()` 看不到它们；因此额外汇总跨视口的文本焦点
//! 与弹窗状态，原生菜单事件到达时也必须按同一目标判定过滤。

use eframe::egui;

use crate::app::{App, AutomationFocus, ViewFocus};

/// 当前一帧命令应落到的目标。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CommandTarget {
    /// 文本输入框：编辑类命令归文本编辑（egui TextEdit 自身处理）。
    TextInput,
    /// 快捷键录制器：按键归录制器，不触发任何应用命令。
    ShortcutRecorder,
    /// 模态弹窗（内部模态或独立对话框窗口）：命令归弹窗内部。
    Modal,
    /// 钢琴卷帘音符画布。
    Pianoroll,
    /// 工程走带（AR）画布。
    Arrange,
    /// 自动化面板 / AR 自动化 lane。
    Automation,
    /// 没有有效目标（无活动文档、当前没有编辑器焦点、目标已失效等）。
    None,
}

impl CommandTarget {
    /// 该目标是否会阻塞全局快捷键与编辑命令（交给输入控件/弹窗自己处理）。
    pub(crate) fn blocks_application_commands(self) -> bool {
        matches!(self, Self::TextInput | Self::ShortcutRecorder | Self::Modal)
    }

    pub(crate) fn is_editor(self) -> bool {
        matches!(self, Self::Pianoroll | Self::Arrange | Self::Automation)
    }
}

/// 目标判定所需的纯数据（便于单测）。
#[derive(Clone, Copy, Debug)]
pub(crate) struct TargetInputs {
    pub text_input: bool,
    pub shortcut_recording: bool,
    pub modal_open: bool,
    pub has_doc: bool,
    pub view_focus: ViewFocus,
    /// 自动化焦点记录在当前文档中是否仍有效。
    pub automation_valid: bool,
}

/// 已到达的原生菜单事件是否允许按当前目标执行。
///
/// - 录制器 / 模态弹窗：除退出外一律拦截（命令属于录制器/弹窗内部）；
/// - 文本输入框：编辑/选区类命令让位给文本编辑，文件等应用级命令仍可执行；
/// - 编辑器 / 无编辑器目标：允许到达分发层（`None` 时编辑命令由分发层 no-op）。
pub(crate) fn allow_native_menu_action(
    target: CommandTarget,
    is_editor_action: bool,
    is_exit: bool,
) -> bool {
    match target {
        CommandTarget::Modal | CommandTarget::ShortcutRecorder => is_exit,
        CommandTarget::TextInput => is_exit || !is_editor_action,
        CommandTarget::Pianoroll
        | CommandTarget::Arrange
        | CommandTarget::Automation
        | CommandTarget::None => true,
    }
}

/// 目标链纯函数：顺序即优先级，无有效编辑器目标时返回 `None`。
pub(crate) fn resolve_command_target(inputs: TargetInputs) -> CommandTarget {
    if inputs.text_input {
        return CommandTarget::TextInput;
    }
    if inputs.shortcut_recording {
        return CommandTarget::ShortcutRecorder;
    }
    if inputs.modal_open {
        return CommandTarget::Modal;
    }
    if !inputs.has_doc {
        return CommandTarget::None;
    }
    match inputs.view_focus {
        ViewFocus::Pianoroll => CommandTarget::Pianoroll,
        ViewFocus::Arrange => CommandTarget::Arrange,
        ViewFocus::Automation if inputs.automation_valid => CommandTarget::Automation,
        ViewFocus::Automation | ViewFocus::None => CommandTarget::None,
    }
}

fn pending_focus_id() -> egui::Id {
    egui::Id::unique("yinhe_pending_editor_focus")
}

#[derive(Clone, Debug)]
struct PendingEditorFocus {
    focus: ViewFocus,
    automation: Option<AutomationFocus>,
}

/// 交互层在按下自动化面板/lane 时登记编辑器焦点；主循环在本帧内容渲染后应用。
///
/// 只接受主窗口（ROOT）的请求：浮动窗口的键盘由它自己的视口处理，
/// 不应改写主窗口的命令目标。
pub(crate) fn request_editor_focus(
    ctx: &egui::Context,
    focus: ViewFocus,
    automation: Option<AutomationFocus>,
) {
    if ctx.viewport_id() != egui::ViewportId::ROOT {
        return;
    }
    ctx.data_mut(|d| d.insert_temp(pending_focus_id(), PendingEditorFocus { focus, automation }));
}

impl App {
    /// 应用本帧交互层登记的编辑器焦点（内容渲染后调用，供下一帧命令路由使用）。
    pub(crate) fn apply_pending_editor_focus(&mut self, ctx: &egui::Context) {
        let pending = ctx.data_mut(|d| {
            let value = d.get_temp::<PendingEditorFocus>(pending_focus_id());
            if value.is_some() {
                d.remove::<PendingEditorFocus>(pending_focus_id());
            }
            value
        });
        if let Some(pending) = pending {
            self.view_focus = pending.focus;
            self.automation_focus = pending.automation;
        }
    }

    /// 当前主窗口的应用级命令目标。
    pub(crate) fn command_target(&self, ctx: &egui::Context) -> CommandTarget {
        let active_doc = self
            .docs
            .workspace()
            .active_doc
            .and_then(|idx| self.docs.workspace().documents.get(idx));
        let (view_focus, automation_valid) = self.effective_view_focus(active_doc);
        resolve_command_target(TargetInputs {
            text_input: crate::chrome::input_focus::any_text_edit_focused(ctx),
            shortcut_recording: self.settings.audio().ui_session.shortcut_recording,
            modal_open: self.modal_surface_open(ctx),
            has_doc: active_doc.is_some(),
            view_focus,
            automation_valid,
        })
    }

    /// 当前文档上仍然有效的编辑器焦点（视图隐藏、自动化目标失效时降级为 None）。
    fn effective_view_focus(
        &self,
        active_doc: Option<&yinhe_editor_core::document::Document>,
    ) -> (ViewFocus, bool) {
        let Some(doc) = active_doc else {
            return (ViewFocus::None, false);
        };
        let pr_visible = self.layout.show_pianoroll_in_arrange && !self.layout.float_pianoroll;
        let ar_visible = self.layout.show_arrange && !self.layout.float_arrange;
        match self.view_focus {
            ViewFocus::None => (ViewFocus::None, false),
            ViewFocus::Pianoroll if pr_visible => (ViewFocus::Pianoroll, false),
            ViewFocus::Arrange if ar_visible => (ViewFocus::Arrange, false),
            ViewFocus::Automation => match &self.automation_focus {
                Some(AutomationFocus::Pr { index, target }) if pr_visible => {
                    let valid = doc
                        .edit
                        .controller_panels
                        .get(*index)
                        .is_some_and(|panel| panel.selected_target == *target);
                    if valid {
                        (ViewFocus::Automation, true)
                    } else {
                        (ViewFocus::None, false)
                    }
                }
                Some(AutomationFocus::Ar { track, target }) if ar_visible => {
                    if doc
                        .edit
                        .arr_am_views
                        .contains_key(&(*track, target.clone()))
                    {
                        (ViewFocus::Automation, true)
                    } else {
                        (ViewFocus::None, false)
                    }
                }
                _ => (ViewFocus::None, false),
            },
            _ => (ViewFocus::None, false),
        }
    }

    /// 是否有任意模态/独立对话框正在占用应用命令。
    ///
    /// 内部模态已由 `chrome::modal` 登记；独立 viewport 的弹窗状态在此汇总，
    /// 避免原生菜单事件只在 `modal_open` 上过滤而漏掉设置/筛选/未保存等窗口。
    fn modal_surface_open(&self, ctx: &egui::Context) -> bool {
        if crate::view_interaction::modal_input::any_modal_open(ctx) {
            return true;
        }
        let ui = &self.settings.audio().ui_session;
        if ui.show_settings
            || self.platform.notifications.front_error().is_some()
            || self.jobs.pending_unsaved.is_some()
            || self.jobs.autosave.show_recovery_dialog
            || self.audio.state.device_switch_pending
            || self.jobs.file_loader.archive_picker.is_some()
            || self.jobs.file_loader.password_prompt.is_some()
            || self.jobs.midi_import.is_modal_active()
            || self.jobs.midi7z.choose
            || self.jobs.export.show_bit_depth
        {
            return true;
        }
        self.dialogs.filter.open
            || self.dialogs.batch_open
            || self.dialogs.tap_tempo.open
            || self.dialogs.scale.open
            || self.dialogs.new_track.open
            || self.dialogs.automation_picker.open
            || self.dialogs.insert_bpm.open
            || self.dialogs.insert_timesig.open
            || self.dialogs.insert_pc.open
            || self.dialogs.humanize.open
            || self.dialogs.overlap_remover.open
            || self.dialogs.project_settings.open
            || self.dialogs.pending_ppq_paste.is_some()
            || self.mix_host.ui.picker_for.is_some()
            || self.mix_host.ui.instrument_picker_for.is_some()
            || self.mix_host.ui.relocate_picker_for.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inputs() -> TargetInputs {
        TargetInputs {
            text_input: false,
            shortcut_recording: false,
            modal_open: false,
            has_doc: true,
            view_focus: ViewFocus::Pianoroll,
            automation_valid: false,
        }
    }

    #[test]
    fn priority_chain_matches_documented_order() {
        // 文本输入优先于录制/模态/编辑器。
        assert_eq!(
            resolve_command_target(TargetInputs {
                text_input: true,
                shortcut_recording: true,
                modal_open: true,
                ..inputs()
            }),
            CommandTarget::TextInput
        );
        // 录制优先于模态与编辑器。
        assert_eq!(
            resolve_command_target(TargetInputs {
                shortcut_recording: true,
                modal_open: true,
                ..inputs()
            }),
            CommandTarget::ShortcutRecorder
        );
        // 模态优先于 PR/AR/AM。
        assert_eq!(
            resolve_command_target(TargetInputs {
                modal_open: true,
                view_focus: ViewFocus::Automation,
                automation_valid: true,
                ..inputs()
            }),
            CommandTarget::Modal
        );
    }

    #[test]
    fn no_valid_target_never_falls_back_to_arrange_or_pianoroll() {
        assert_eq!(
            resolve_command_target(TargetInputs {
                has_doc: false,
                view_focus: ViewFocus::Pianoroll,
                ..inputs()
            }),
            CommandTarget::None
        );
        assert_eq!(
            resolve_command_target(TargetInputs {
                view_focus: ViewFocus::None,
                ..inputs()
            }),
            CommandTarget::None
        );
        assert_eq!(
            resolve_command_target(TargetInputs {
                view_focus: ViewFocus::Automation,
                automation_valid: false,
                ..inputs()
            }),
            CommandTarget::None
        );
    }

    #[test]
    fn editor_focus_targets_each_surface() {
        assert_eq!(resolve_command_target(inputs()), CommandTarget::Pianoroll);
        assert_eq!(
            resolve_command_target(TargetInputs {
                view_focus: ViewFocus::Arrange,
                ..inputs()
            }),
            CommandTarget::Arrange
        );
        assert_eq!(
            resolve_command_target(TargetInputs {
                view_focus: ViewFocus::Automation,
                automation_valid: true,
                ..inputs()
            }),
            CommandTarget::Automation
        );
    }

    #[test]
    fn native_menu_select_all_cannot_penetrate_input_or_modal_targets() {
        // 设置窗口 / 录制器 / 文本输入框中的 SelectAll 不得落到主窗口文档。
        for target in [
            CommandTarget::TextInput,
            CommandTarget::ShortcutRecorder,
            CommandTarget::Modal,
        ] {
            assert!(
                !allow_native_menu_action(target, true, false),
                "{target:?} 必须拦截编辑类原生菜单事件"
            );
        }
        // 文本输入框中文件菜单等非编辑命令仍可执行；录制器/模态只让退出通过。
        assert!(allow_native_menu_action(
            CommandTarget::TextInput,
            false,
            false
        ));
        assert!(!allow_native_menu_action(
            CommandTarget::ShortcutRecorder,
            false,
            false
        ));
        assert!(allow_native_menu_action(CommandTarget::Modal, false, true));
        // 编辑器目标与无目标：交给分发层处理（无目标时再按 PR/AR 规则 no-op）。
        assert!(allow_native_menu_action(
            CommandTarget::Pianoroll,
            true,
            false
        ));
        assert!(allow_native_menu_action(CommandTarget::None, true, false));
    }

    #[test]
    fn modal_blocks_editor_commands_but_not_independent_of_target_state() {
        assert!(
            CommandTarget::TextInput.blocks_application_commands()
                && CommandTarget::ShortcutRecorder.blocks_application_commands()
                && CommandTarget::Modal.blocks_application_commands()
        );
        assert!(!CommandTarget::Pianoroll.blocks_application_commands());
        assert!(!CommandTarget::None.blocks_application_commands());
        assert!(CommandTarget::Automation.is_editor());
        assert!(!CommandTarget::None.is_editor());
    }
}
