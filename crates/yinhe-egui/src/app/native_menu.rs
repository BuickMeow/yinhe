//! 原生菜单事件轮询与平台边界分发。
//!
//! 菜单触发的文档/编辑/视图命令在这里按统一目标过滤后直接转交既有
//! `handle_*_action` / App 方法；需要与键盘/工具栏同帧合并的播放控制、
//! 录制、步进、循环只返回轻量标志，不引入第二套状态机。

use eframe::egui;

use crate::app::App;
use crate::chrome::action_bar;

/// 会改动文档选择或内容的编辑/选区类原生菜单命令。
/// 文本输入框聚焦时这些命令必须让位给文本编辑（例如 macOS 的 ⌘A/⌘C/⌘V）。
fn is_editor_menu_action(action: &crate::platform::MenuAction) -> bool {
    use crate::platform::MenuAction as M;
    matches!(
        action,
        M::Undo
            | M::Redo
            | M::Cut
            | M::Copy
            | M::Paste
            | M::PasteAtOriginal
            | M::PasteFlipped
            | M::SelectAll
            | M::Deselect
            | M::SelectNotesOnly
            | M::FilterSelection
            | M::Duplicate
            | M::Delete
            | M::TransposeUp
            | M::TransposeDown
            | M::OverlapRemover
            | M::Humanize
            | M::FillGaps
            | M::MergeNotes
            | M::LengthDouble
            | M::LengthHalf
            | M::FlipHorizontal
            | M::FlipVertical
            | M::GridSplit
            | M::RiffTask
            | M::WarpTask
            | M::QuantizeNotes
            | M::SplitNotes
            | M::RasterizeRegions
            | M::MirrorCopyHorizontal
            | M::MirrorCopyVertical
            | M::TrackGroup
            | M::Insert(_)
    )
}

/// 需要与键盘/工具栏同帧合并处理的顶部菜单标志。
#[derive(Default)]
pub(crate) struct NativeMenuOutcome {
    pub toggle_play: bool,
    pub pause_return: bool,
    pub stop: bool,
    pub record: bool,
    pub step: bool,
    pub toggle_loop: bool,
    pub loop_selection: bool,
}

impl App {
    /// 轮询 macOS 原生菜单并分发给统一动作执行点；播放类动作返回给主循环合并。
    pub(crate) fn poll_native_menu(&mut self, ui: &mut egui::Ui) -> NativeMenuOutcome {
        let command_target = self.command_target(ui.ctx());
        let suspend_menu_accels = command_target.blocks_application_commands();
        // 播放菜单触发的播放/暂停/停止（与键盘、transport bar 合并处理）
        let mut outcome = NativeMenuOutcome::default();
        // 视图菜单（macOS 原生）同步：卷帘方向、自动化面板显隐、有无活动文档。
        let (pr_vertical, show_automation_panels, loop_enabled) = self
            .docs
            .workspace_mut()
            .active_doc
            .and_then(|idx| self.docs.workspace_mut().documents.get(idx))
            .map(|d| {
                (
                    d.edit.pianoroll_view.is_vertical(),
                    d.edit.show_controller_panels,
                    d.edit.playback.loop_enabled(),
                )
            })
            .unwrap_or((false, false, false));
        let has_active_doc = self.docs.workspace_mut().active_doc.is_some();
        let (show_edit_hud, show_edit_hud_resting_line) = {
            let hud = &self.settings.audio().layout.edit_hud;
            (!hud.hidden, hud.show_resting)
        };
        let view_menu_state = crate::platform::ViewMenuState {
            profile: self.settings.audio_mut().profile,
            pr_vertical,
            show_automation_panels,
            has_active_doc,
            loop_enabled,
            show_edit_hud,
            show_edit_hud_resting_line,
        };
        for action in self.platform.menu_bar.poll(
            &self.settings.audio().keybindings,
            suspend_menu_accels,
            &self.settings.audio().recent_files,
            self.follow_mode,
            self.active_tool,
            view_menu_state,
        ) {
            use crate::platform::MenuAction;
            // 录制器/模态除退出外全部拦截；文本输入框聚焦时编辑/选区类动作
            // 让位给文本编辑。双保险：加速键暂停依据上一帧焦点状态，菜单事件
            // 仍可能本帧到达。
            if !crate::app::input_target::allow_native_menu_action(
                command_target,
                is_editor_menu_action(&action),
                matches!(action, MenuAction::Exit),
            ) {
                continue;
            }
            let ui_ctx = ui.ctx();
            let file_action = match action {
                MenuAction::NewProject => action_bar::FileAction::NewProject,
                MenuAction::Open => action_bar::FileAction::Open,
                MenuAction::ImportAudio => action_bar::FileAction::ImportAudio,
                MenuAction::ImportMidi => action_bar::FileAction::ImportMidi,
                MenuAction::Welcome => action_bar::FileAction::Welcome,
                MenuAction::Save => action_bar::FileAction::Save,
                MenuAction::SaveAs => action_bar::FileAction::SaveAs,
                MenuAction::CloseDocument => action_bar::FileAction::CloseDocument,
                MenuAction::ExportAudio => action_bar::FileAction::ExportAudio,
                MenuAction::ExportMidi => action_bar::FileAction::ExportMidi,
                MenuAction::ExportMidi7z => action_bar::FileAction::ExportMidi7z,
                MenuAction::ExportMidiMerge => action_bar::FileAction::ExportMidiMerge,
                MenuAction::ExportFlp => action_bar::FileAction::ExportFlp,
                MenuAction::ProjectSettings => action_bar::FileAction::ProjectSettings,
                MenuAction::Undo => {
                    self.handle_edit_action(crate::edit_action::EditAction::Undo, ui_ctx);
                    continue;
                }
                MenuAction::Redo => {
                    self.handle_edit_action(crate::edit_action::EditAction::Redo, ui_ctx);
                    continue;
                }
                MenuAction::Cut => {
                    self.handle_edit_action(crate::edit_action::EditAction::Cut, ui_ctx);
                    continue;
                }
                MenuAction::Copy => {
                    self.handle_edit_action(crate::edit_action::EditAction::Copy, ui_ctx);
                    continue;
                }
                MenuAction::Paste => {
                    self.handle_edit_action(crate::edit_action::EditAction::Paste, ui_ctx);
                    continue;
                }
                MenuAction::PasteAtOriginal => {
                    self.handle_edit_action(
                        crate::edit_action::EditAction::PasteAtOriginal,
                        ui_ctx,
                    );
                    continue;
                }
                MenuAction::PasteFlipped => {
                    self.handle_edit_action(crate::edit_action::EditAction::PasteFlipped, ui_ctx);
                    continue;
                }
                MenuAction::SelectAll => {
                    self.handle_edit_action(crate::edit_action::EditAction::SelectAll, ui_ctx);
                    continue;
                }
                MenuAction::Deselect => {
                    self.handle_edit_action(crate::edit_action::EditAction::Deselect, ui_ctx);
                    continue;
                }
                MenuAction::SelectNotesOnly => {
                    self.handle_edit_action(
                        crate::edit_action::EditAction::SelectNotesOnly,
                        ui_ctx,
                    );
                    continue;
                }
                MenuAction::FilterSelection => {
                    self.handle_edit_action(
                        crate::edit_action::EditAction::FilterSelection,
                        ui_ctx,
                    );
                    continue;
                }
                MenuAction::Duplicate => {
                    self.handle_edit_action(crate::edit_action::EditAction::Duplicate, ui_ctx);
                    continue;
                }
                MenuAction::Delete => {
                    self.handle_edit_action(crate::edit_action::EditAction::Delete, ui_ctx);
                    continue;
                }
                MenuAction::TransposeUp => {
                    self.handle_edit_action(crate::edit_action::EditAction::TransposeUp, ui_ctx);
                    continue;
                }
                MenuAction::TransposeDown => {
                    self.handle_edit_action(crate::edit_action::EditAction::TransposeDown, ui_ctx);
                    continue;
                }
                MenuAction::OverlapRemover => {
                    self.handle_edit_action(crate::edit_action::EditAction::OverlapRemover, ui_ctx);
                    continue;
                }
                MenuAction::Humanize => {
                    self.handle_edit_action(crate::edit_action::EditAction::Humanize, ui_ctx);
                    continue;
                }
                MenuAction::FillGaps => {
                    self.handle_edit_action(crate::edit_action::EditAction::FillGaps, ui_ctx);
                    continue;
                }
                MenuAction::MergeNotes => {
                    self.handle_edit_action(crate::edit_action::EditAction::MergeNotes, ui_ctx);
                    continue;
                }
                MenuAction::LengthDouble => {
                    self.handle_edit_action(crate::edit_action::EditAction::LengthDouble, ui_ctx);
                    continue;
                }
                MenuAction::LengthHalf => {
                    self.handle_edit_action(crate::edit_action::EditAction::LengthHalf, ui_ctx);
                    continue;
                }
                MenuAction::FlipHorizontal => {
                    self.handle_edit_action(crate::edit_action::EditAction::FlipHorizontal, ui_ctx);
                    continue;
                }
                MenuAction::FlipVertical => {
                    self.handle_edit_action(crate::edit_action::EditAction::FlipVertical, ui_ctx);
                    continue;
                }
                MenuAction::GridSplit => {
                    self.handle_edit_action(crate::edit_action::EditAction::GridSplit, ui_ctx);
                    continue;
                }
                MenuAction::RiffTask => {
                    self.handle_edit_action(crate::edit_action::EditAction::RiffTask, ui_ctx);
                    continue;
                }
                MenuAction::WarpTask => {
                    self.handle_edit_action(crate::edit_action::EditAction::WarpTask, ui_ctx);
                    continue;
                }
                MenuAction::QuantizeNotes => {
                    self.handle_edit_action(crate::edit_action::EditAction::QuantizeNotes, ui_ctx);
                    continue;
                }
                MenuAction::SplitNotes => {
                    self.handle_edit_action(crate::edit_action::EditAction::SplitNotes, ui_ctx);
                    continue;
                }
                MenuAction::RasterizeRegions => {
                    self.handle_edit_action(
                        crate::edit_action::EditAction::RasterizeRegions,
                        ui_ctx,
                    );
                    continue;
                }
                MenuAction::MirrorCopyHorizontal => {
                    self.handle_edit_action(
                        crate::edit_action::EditAction::MirrorCopyHorizontal,
                        ui_ctx,
                    );
                    continue;
                }
                MenuAction::MirrorCopyVertical => {
                    self.handle_edit_action(
                        crate::edit_action::EditAction::MirrorCopyVertical,
                        ui_ctx,
                    );
                    continue;
                }
                MenuAction::TrackGroup => {
                    self.handle_context_action(
                        yinhe_editor_core::shortcuts::ACTION_TRACK_GROUP,
                        ui_ctx,
                    );
                    continue;
                }
                MenuAction::Insert(action) => {
                    self.handle_insert_action(action, ui.ctx());
                    continue;
                }
                MenuAction::TogglePlay => {
                    let is_playing = self
                        .audio
                        .state
                        .handle
                        .as_ref()
                        .map(|a| a.handle.is_playing())
                        .unwrap_or(false);
                    if is_playing {
                        outcome.pause_return = true;
                    } else {
                        outcome.toggle_play = true;
                    }
                    continue;
                }
                MenuAction::Stop => {
                    outcome.stop = true;
                    continue;
                }
                MenuAction::ToggleRecord => {
                    outcome.record = true;
                    continue;
                }
                MenuAction::ToggleStepInput => {
                    outcome.step = true;
                    continue;
                }
                MenuAction::TapTempo => {
                    self.open_tap_tempo_dialog(ui.ctx());
                    continue;
                }
                MenuAction::ToggleLoop => {
                    outcome.toggle_loop = true;
                    continue;
                }
                MenuAction::LoopSelection => {
                    outcome.loop_selection = true;
                    continue;
                }
                MenuAction::SetFollowMode(mode) => {
                    self.follow_mode = mode;
                    continue;
                }
                MenuAction::SetOrientation(orientation) => {
                    self.set_pr_orientation(orientation);
                    continue;
                }
                MenuAction::ToggleAutomationPanels => {
                    // 与工具栏开关同款切换语义（本帧初值取反）。
                    self.set_automation_panels(!show_automation_panels);
                    continue;
                }
                MenuAction::ToggleEditHud => {
                    if !show_edit_hud {
                        self.cancel_humanize_task(ui.ctx());
                        self.cancel_precision_task(ui.ctx());
                    }
                    let settings = self.settings.audio_mut();
                    settings.layout.edit_hud.set_menu_visible(show_edit_hud);
                    settings.save();
                    self.layout.edit_hud.drag = None;
                    self.layout.edit_hud.visible_last_frame = false;
                    continue;
                }
                MenuAction::ToggleEditHudRestingLine => {
                    let settings = self.settings.audio_mut();
                    settings.layout.edit_hud.show_resting = !show_edit_hud_resting_line;
                    settings.save();
                    continue;
                }
                MenuAction::CustomizePanels => {
                    crate::panel_customize::open(
                        self.settings.audio_mut(),
                        yinhe_editor_core::audio_settings::ui_session::PanelContainer::Right,
                    );
                    continue;
                }
                MenuAction::SetTool(tool) => {
                    self.active_tool = tool;
                    continue;
                }
                MenuAction::SetProfile(profile) => {
                    self.switch_profile(profile, ui.ctx());
                    continue;
                }
                MenuAction::OpenRecent(path) => {
                    self.open_recent_file(&path);
                    continue;
                }
                MenuAction::Settings => {
                    self.settings.audio_mut().ui_session.show_settings = true;
                    crate::dialog::raise_viewport(
                        ui.ctx(),
                        egui::ViewportId::from_hash_of("settings_dialog"),
                    );
                    continue;
                }
                MenuAction::About => {
                    // 自定义关于窗口（替代 macOS 系统标准关于面板）。
                    self.handle_file_action(action_bar::FileAction::About, ui.ctx());
                    continue;
                }
                MenuAction::Exit => action_bar::FileAction::Exit,
                // 系统级动作（Hide 等）已在平台层就地处理，不会到达这里
                MenuAction::Hide | MenuAction::HideOthers | MenuAction::ShowAll => continue,
            };
            self.handle_file_action(file_action, ui.ctx());
        }
        outcome
    }
}
