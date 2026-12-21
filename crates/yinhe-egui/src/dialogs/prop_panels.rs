//! 工程设置内部模态。
//!
//! 编辑期用草稿缓存，「保存」才写回绑定的文档，支持「取消」；取消/关闭不改
//! 工程、不写 undo、不置脏。

use eframe::egui;
use rust_i18n::t;

use yinhe_editor_core::document::Document;

use crate::dialogs::project_info::ProjectSettingsDraft;

/// 工程设置模态状态（草稿在 App 侧持有，取消/关闭不改 doc）。
#[derive(Default)]
pub(crate) struct ProjectSettingsState {
    pub open: bool,
    owner: egui::ViewportId,
    doc_id: u64,
    draft: Option<ProjectSettingsDraft>,
}

impl ProjectSettingsState {
    pub(crate) fn open(&mut self, owner: egui::ViewportId, doc: &Document) {
        if self.open && self.doc_id == doc.doc_id && self.draft.is_some() {
            self.owner = owner;
            return;
        }
        self.open = true;
        self.owner = owner;
        self.doc_id = doc.doc_id;
        self.draft = Some(ProjectSettingsDraft::from_doc(doc));
    }

    pub(crate) fn owner(&self) -> egui::ViewportId {
        self.owner
    }

    pub(crate) fn doc_id(&self) -> u64 {
        self.doc_id
    }

    pub(crate) fn is_open_for(&self, owner: egui::ViewportId) -> bool {
        self.open && self.owner == owner
    }

    pub(crate) fn cancel(&mut self) {
        self.open = false;
        self.draft = None;
    }

    pub(crate) fn take_draft(&mut self) -> Option<ProjectSettingsDraft> {
        self.draft.take()
    }
}

/// 工程设置模态结果。
pub(crate) enum ProjectSettingsAction {
    None,
    Save,
    Cancel,
}

/// 渲染工程设置内部模态；只编辑状态里的草稿，不直接改 doc。
pub(crate) fn show_project_settings_modal(
    ctx: &egui::Context,
    state: &mut ProjectSettingsState,
    work_time_secs: u64,
    cover_dir: Option<&str>,
) -> ProjectSettingsAction {
    if !state.open || state.owner != ctx.viewport_id() {
        return ProjectSettingsAction::None;
    }
    let Some(draft) = state.draft.as_mut() else {
        state.open = false;
        return ProjectSettingsAction::Cancel;
    };
    draft.work_time_secs = work_time_secs;
    let title = t!("dialog.project_settings.title").to_string();
    let save_label = t!("common.save").to_string();
    let cancel_label = t!("common.cancel").to_string();
    let doc_id = state.doc_id;
    let mut action = ProjectSettingsAction::None;
    let screen_h = ctx.input(|i| i.content_rect().height());
    let outcome = crate::chrome::modal::show(
        ctx,
        crate::chrome::modal::ModalOptions {
            id: egui::Id::unique("project_settings_modal"),
            title: &title,
            width: 520.0,
            dismiss: crate::chrome::modal::ModalDismiss::CANCEL,
            alert: false,
            scope: crate::chrome::modal::ModalScope::Viewport,
            doc_id: Some(doc_id),
        },
        |ui, tokens| {
            egui::ScrollArea::vertical()
                .id_salt("project_settings_scroll")
                .max_height((screen_h * 0.62).clamp(tokens.px(180.0), tokens.px(560.0)))
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    crate::dialogs::project_info::show(ui, draft, cover_dir);
                });
            let (cancel_clicked, save_clicked) =
                crate::chrome::modal::footer_buttons(ui, tokens, &save_label, &cancel_label, true);
            if save_clicked {
                action = ProjectSettingsAction::Save;
            } else if cancel_clicked {
                action = ProjectSettingsAction::Cancel;
            }
        },
    );
    let Some(outcome) = outcome else {
        return ProjectSettingsAction::None;
    };
    if outcome.dismissed && matches!(action, ProjectSettingsAction::None) {
        action = ProjectSettingsAction::Cancel;
    }
    if !matches!(action, ProjectSettingsAction::None) {
        crate::chrome::modal::release_current(ctx);
    }
    action
}
