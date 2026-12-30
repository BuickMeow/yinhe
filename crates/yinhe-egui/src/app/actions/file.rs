//! 文件菜单、最近文件、未保存确认与退出队列。

use crate::widgets::toast::model::toast_text;
use eframe::egui;

use crate::app::{App, PendingFileAction};
use crate::chrome::action_bar;
use yinhe_editor_core::profile::Cap;

/// 退出保存队列的推进结果。
enum ExitSaveStep {
    /// 已发起保存（或等待上一个保存完成），保持 pending 等回调推进。
    Started,
    /// 所有脏文档都已保存，可以退出。
    Done,
}

impl App {
    /// Handle file menu actions from the transport bar.
    /// Checks for unsaved changes before destructive actions (New, Open, Close, Exit).
    pub(crate) fn handle_file_action(
        &mut self,
        action: action_bar::FileAction,
        ctx: &egui::Context,
    ) {
        // 退出走统一的退出协调（检查全部文档而不仅是活动文档；
        // macOS Dock 退出等系统终止请求也汇入同一路径）。
        if matches!(action, action_bar::FileAction::Exit) {
            self.request_exit();
            return;
        }

        // Actions that never need the unsaved dialog
        match action {
            action_bar::FileAction::Save
            | action_bar::FileAction::SaveAs
            | action_bar::FileAction::ExportMidi
            | action_bar::FileAction::ExportMidi7z
            | action_bar::FileAction::ExportMidiMerge
            | action_bar::FileAction::ExportFlp
            | action_bar::FileAction::ExportAudio
            | action_bar::FileAction::Settings
            | action_bar::FileAction::ProjectSettings
            | action_bar::FileAction::ImportAudio
            | action_bar::FileAction::ImportMidi
            | action_bar::FileAction::Welcome
            | action_bar::FileAction::About
            | action_bar::FileAction::Open => {
                self.execute_file_action(action, ctx);
                return;
            }
            _ => {}
        }

        // Check for unsaved changes
        if let Some(idx) = self.docs.workspace_mut().active_doc
            && self.docs.workspace_mut().documents[idx].is_dirty()
        {
            let pending = match action {
                action_bar::FileAction::NewProject => PendingFileAction::NewProject,
                action_bar::FileAction::CloseDocument => PendingFileAction::CloseDocument(
                    self.docs.workspace_mut().documents[idx].doc_id,
                ),
                _ => unreachable!(), // filtered above / Exit handled at top
            };
            self.jobs.pending_unsaved = Some(pending);
            return;
        }

        self.execute_file_action(action, ctx);
    }

    /// 按文档身份关闭工程（恢复弹窗/关闭按钮共用）：有未保存修改时走确认队列。
    pub(crate) fn close_document_by_id(&mut self, doc_id: u64) {
        let Some(idx) = self.docs.workspace_mut().index_of_doc(doc_id) else {
            return;
        };
        if self.docs.workspace().documents[idx].is_dirty() {
            self.jobs.pending_unsaved = Some(PendingFileAction::CloseDocument(doc_id));
        } else {
            self.close_document(idx);
        }
    }

    /// 打开「最近修改的文件」（transport bar 子菜单 / 标题栏 popup / macOS 菜单栏共用）。
    /// 文件已被移动/删除时从列表移除并报错。
    ///
    /// 打开是**追加新文档**（不取代/关闭现有文档），因此不检查未保存修改：
    /// 触发保存确认只在会丢失当前文档的场景（关闭文档 / 新建 / 退出）。
    pub(crate) fn open_recent_file(&mut self, path: &str) {
        if self.prune_missing_recent_file(path) {
            return;
        }
        self.jobs.file_loader.load_path(
            path.to_string(),
            self.settings.audio_mut().file_tasks.midi_import_encoding,
        );
    }

    /// 最近文件已被移动/删除：移除记录、保存并报错，返回 true（调用方直接返回）。
    /// 「打开为文档」与「新窗口打开」两个入口共用。
    pub(crate) fn prune_missing_recent_file(&mut self, path: &str) -> bool {
        if std::path::Path::new(path).exists() {
            return false;
        }
        self.settings.audio_mut().remove_recent_file(path);
        self.settings.audio_mut().save();
        let name = std::path::Path::new(path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(path);
        self.show_error(
            toast_text!("toast.file_missing"),
            toast_text!("file_dialog.not_found", name = name),
        );
        true
    }

    /// 执行欢迎与统一面板动作（启动欢迎窗口 / 主界面无工程占位 / 标题栏统一面板共用入口）。
    ///
    /// 映射到现有文件动作与文档/最近文件逻辑，保证与菜单/快捷操作栏入口行为一致。
    pub(crate) fn handle_welcome_action(
        &mut self,
        action: crate::chrome::welcome::WelcomeAction,
        ctx: &egui::Context,
    ) {
        use crate::chrome::welcome::WelcomeAction;
        match action {
            // 新建 / 打开 / 最近：目标动作内部会关闭统一面板（进入编辑语义）。
            WelcomeAction::NewProject => {
                self.handle_file_action(action_bar::FileAction::NewProject, ctx);
            }
            WelcomeAction::OpenProject => {
                self.handle_file_action(action_bar::FileAction::Open, ctx);
            }
            WelcomeAction::OpenRecent(path) => {
                crate::chrome::title_bar::close_launcher(ctx);
                self.open_recent_file(&path);
            }
            WelcomeAction::OpenSettings => {
                self.handle_file_action(action_bar::FileAction::Settings, ctx);
            }
            WelcomeAction::SwitchDocument(idx) => {
                if idx < self.docs.workspace().documents.len() {
                    self.docs.workspace_mut().active_doc = Some(idx);
                }
            }
            WelcomeAction::CloseDocument(idx) => {
                let doc_id = self
                    .docs
                    .workspace()
                    .documents
                    .get(idx)
                    .map(|d| (d.doc_id, d.is_dirty()));
                if let Some((doc_id, dirty)) = doc_id {
                    if dirty {
                        self.jobs.pending_unsaved = Some(PendingFileAction::CloseDocument(doc_id));
                    } else {
                        self.close_document(idx);
                    }
                }
            }
            WelcomeAction::DetachDocument(idx) => {
                self.detach_tab_to_new_window(idx);
            }
            WelcomeAction::RemoveRecent(path) => {
                self.settings.audio_mut().remove_recent_file(&path);
                self.settings.audio_mut().save();
            }
            WelcomeAction::OpenRecentInNewWindow(path) => {
                crate::chrome::title_bar::close_launcher(ctx);
                self.open_recent_in_new_window(&path);
            }
        }
    }

    /// Execute a file action immediately without checking for unsaved changes.
    fn execute_file_action(&mut self, action: action_bar::FileAction, ctx: &egui::Context) {
        match action {
            action_bar::FileAction::NewProject => {
                crate::chrome::title_bar::close_launcher(ctx);
                self.new_project();
            }
            action_bar::FileAction::Open => {
                // 打开意图是"进入编辑"，关闭可能显示中的统一面板。
                crate::chrome::title_bar::close_launcher(ctx);
                if self.jobs.file_loader.is_loading() {
                    return;
                }
                let encoding = self.settings.audio_mut().file_tasks.midi_import_encoding;
                let dialog = crate::file_loader::FileLoader::open_dialog(self.settings.audio_mut());
                self.begin_file_dialog(
                    move || crate::file_dialog::single(dialog.pick_file()),
                    move |app, answer| {
                        if let Some(path) = answer.into_single()
                            && !app.jobs.file_loader.is_loading()
                        {
                            app.jobs
                                .file_loader
                                .load_path(path.to_string_lossy().to_string(), encoding);
                        }
                    },
                );
            }
            action_bar::FileAction::ImportAudio => {
                if !self.cap(Cap::AudioTrack) {
                    self.platform
                        .notifications
                        .error(toast_text!("toast.workspace_audio_disabled"), String::new());
                    return;
                }
                self.import_audio_dialog();
            }
            action_bar::FileAction::ImportMidi => {
                self.import_midi_dialog(ctx);
            }
            action_bar::FileAction::Save => {
                if let Some(idx) = self.docs.workspace_mut().active_doc {
                    if let Some(reason) = self
                        .docs
                        .workspace()
                        .documents
                        .get(idx)
                        .and_then(|doc| doc.data.model.mirinae_load_error.clone())
                    {
                        let doc_id = self.docs.workspace().documents[idx].doc_id;
                        self.dialogs.mirinae_recovery =
                            Some(crate::dialogs::mirinae_recovery::MirinaeRecoveryNotice {
                                doc_id,
                                reason,
                            });
                        return;
                    }
                    let path = self.docs.workspace_mut().documents[idx].file_path.clone();
                    if let Some(path) = path {
                        self.save_project_async(idx, path);
                    } else {
                        self.save_as_dialog();
                    }
                }
            }
            action_bar::FileAction::SaveAs => {
                if let Some(idx) = self.docs.workspace().active_doc
                    && let Some(reason) = self
                        .docs
                        .workspace()
                        .documents
                        .get(idx)
                        .and_then(|doc| doc.data.model.mirinae_load_error.clone())
                {
                    let doc_id = self.docs.workspace().documents[idx].doc_id;
                    self.dialogs.mirinae_recovery =
                        Some(crate::dialogs::mirinae_recovery::MirinaeRecoveryNotice {
                            doc_id,
                            reason,
                        });
                    return;
                }
                self.save_as_dialog();
            }
            action_bar::FileAction::CloseDocument => {
                if let Some(idx) = self.docs.workspace_mut().active_doc {
                    self.close_document(idx);
                }
            }
            action_bar::FileAction::ExportMidi => {
                self.export_midi_dialog();
            }
            action_bar::FileAction::ExportMidi7z => {
                self.export_midi_archive_dialog();
            }
            action_bar::FileAction::ExportMidiMerge => {
                self.export_midi_merge_dialog();
            }
            action_bar::FileAction::ExportFlp => {
                self.export_flp_dialog();
            }
            action_bar::FileAction::ExportAudio => {
                self.export_audio_dialog(ctx);
            }
            action_bar::FileAction::Exit => {
                // handle_file_action 已在最前面转给 request_exit；这里兜底同一条路。
                self.request_exit();
            }
            action_bar::FileAction::Settings => {
                self.settings.audio_mut().ui_session.show_settings = true;
                crate::chrome::dialog::raise_viewport(
                    ctx,
                    egui::ViewportId::from_hash_of("settings_dialog"),
                );
            }
            action_bar::FileAction::Welcome => {
                // 主窗口存在时打开标题栏统一面板（不再另开独立欢迎窗口）。
                crate::chrome::title_bar::open_launcher(ctx);
            }
            action_bar::FileAction::About => {
                self.show_about = true;
            }
            action_bar::FileAction::ProjectSettings => {
                if let Some(doc) = self
                    .docs
                    .workspace()
                    .active_doc
                    .and_then(|idx| self.docs.workspace().documents.get(idx))
                {
                    let owner = ctx.viewport_id();
                    self.dialogs.project_settings.open(owner, doc);
                }
            }
        }
    }

    /// 保存完成后推进延迟动作。用户明确放弃修改走 discard_pending_file_action。
    pub(crate) fn execute_pending_file_action(&mut self) {
        let Some(pending) = self.jobs.pending_unsaved.take() else {
            return;
        };
        match pending {
            PendingFileAction::NewProject => {
                self.new_project();
            }
            PendingFileAction::CloseDocument(doc_id) => {
                if let Some(idx) = self.docs.workspace_mut().index_of_doc(doc_id) {
                    self.close_document(idx);
                }
            }
            PendingFileAction::Exit => {
                // 退出 = 保存所有脏文档，而不是只保存当前活动文档（此前其余
                // 脏标签会被直接丢弃）。逐个保存，每次保存完成后由 poll 再次
                // 进入这里推进队列。
                match self.save_next_dirty_for_exit() {
                    ExitSaveStep::Started => {
                        self.jobs.pending_unsaved = Some(PendingFileAction::Exit);
                    }
                    ExitSaveStep::Done => {
                        self.finish_exit();
                    }
                }
            }
        }
    }

    /// 用户明确选择“不保存”：直接执行目标动作，不做任何保存。
    pub(crate) fn discard_pending_file_action(&mut self) {
        let Some(pending) = self.jobs.pending_unsaved.take() else {
            return;
        };
        match pending {
            PendingFileAction::NewProject => self.new_project(),
            PendingFileAction::CloseDocument(doc_id) => {
                if let Some(idx) = self.docs.workspace_mut().index_of_doc(doc_id) {
                    self.close_document(idx);
                }
            }
            PendingFileAction::Exit => self.finish_exit(),
        }
    }

    /// 退出流程：保存下一个脏文档。全部保存完返回 `Done`。
    /// 无路径文档的“另存为”走非阻塞对话框，这里返回 `Started` 等回调推进；
    /// 用户取消对话框时由 `save_as_dialog_for_exit` 清掉 pending，取消退出。
    fn save_next_dirty_for_exit(&mut self) -> ExitSaveStep {
        // 上一个保存任务或另存为对话框还没结束：保持 pending，等回调推进。
        if self.jobs.is_saving() || self.jobs.dialogs.is_busy() {
            return ExitSaveStep::Started;
        }
        let Some(idx) = self
            .docs
            .workspace_mut()
            .documents
            .iter()
            .position(|d| d.is_dirty())
        else {
            return ExitSaveStep::Done;
        };
        match self.docs.workspace_mut().documents[idx].file_path.clone() {
            Some(path) => {
                self.save_project_async(idx, path);
                ExitSaveStep::Started
            }
            None => {
                self.save_as_dialog_for_exit(idx);
                ExitSaveStep::Started
            }
        }
    }
}
