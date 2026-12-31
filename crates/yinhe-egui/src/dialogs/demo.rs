//! 隐藏的弹窗演示入口：在设置搜索框输入 `dialogs` / `演示` 时列出所有可演示弹窗，
//! 点击即可直接打开对应窗口，用于集中检查各弹窗的排版。
//!
//! 不自带持久的设置项，也不出现在正常分类/搜索结果中；请求经 egui 临时数据
//! 传给主循环，在 `App::show_dialogs` 里落地。

use eframe::egui;

use crate::app::PendingFileAction;
use crate::app::autosave::AutoSaveEntry;

/// 演示弹窗种类。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum DemoDialog {
    #[default]
    About,
    Memory,
    Unsaved,
    NewTrack,
    AutomationPicker,
    TapTempo,
    Filter,
    Scale,
    InsertBpm,
    InsertTimeSig,
    InsertPc,
    SysexEditor,
    AudioSwitch,
    AutosaveRecovery,
    ArchivePicker,
    ArchivePassword,
    ExportSettings,
    Midi7z,
    ProjectSettings,
    SynthConfig,
    InstrumentParams,
    PluginPicker,
    ErrorModal,
    Batch,
}

impl DemoDialog {
    pub(crate) const ALL: [Self; 24] = [
        Self::About,
        Self::Memory,
        Self::ErrorModal,
        Self::Unsaved,
        Self::NewTrack,
        Self::AutomationPicker,
        Self::TapTempo,
        Self::Filter,
        Self::Scale,
        Self::InsertBpm,
        Self::InsertTimeSig,
        Self::InsertPc,
        Self::SysexEditor,
        Self::AudioSwitch,
        Self::AutosaveRecovery,
        Self::ArchivePicker,
        Self::ArchivePassword,
        Self::ExportSettings,
        Self::Midi7z,
        Self::ProjectSettings,
        Self::SynthConfig,
        Self::InstrumentParams,
        Self::PluginPicker,
        Self::Batch,
    ];

    /// 按钮文案复用各弹窗已有的标题 key。
    pub(crate) fn label_key(self) -> &'static str {
        match self {
            Self::About => "menu.about",
            Self::Memory => "dialog.memory.title",
            Self::ErrorModal => "toast.error_title",
            Self::Unsaved => "dialog.unsaved.title",
            Self::NewTrack => "dialog.new_track.title",
            Self::AutomationPicker => "menu.insert.automation",
            Self::TapTempo => "dialog.tap_tempo.title",
            Self::Filter => "dialog.filter.title",
            Self::Scale => "timecode.keysig_dialog_title",
            Self::InsertBpm => "dialog.insert_bpm.title",
            Self::InsertTimeSig => "dialog.insert_timesig.title",
            Self::InsertPc => "dialog.insert_pc.title",
            Self::SysexEditor => "dialog.sysex.edit_title",
            Self::AudioSwitch => "dialog.audio_switch.title",
            Self::AutosaveRecovery => "dialog.autosave_recovery.title",
            Self::ArchivePicker => "dialog.archive.title",
            Self::ArchivePassword => "dialog.archive.password_title",
            Self::ExportSettings => "dialog.export.settings_title",
            Self::Midi7z => "midi7z.choose_title",
            Self::ProjectSettings => "dialog.project_settings.title",
            Self::SynthConfig => "soundfont.title",
            Self::InstrumentParams => "synth_params.title",
            Self::PluginPicker => "mix.picker_title",
            Self::Batch => "panel.tab.batch",
        }
    }
}

fn request_id() -> egui::Id {
    egui::Id::unique("yinhe_demo_dialog_request")
}

/// 设置窗口按钮点击：把演示请求写入主窗口上下文的临时数据。
pub(crate) fn request(ctx: &egui::Context, dialog: DemoDialog) {
    ctx.data_mut(|d| d.insert_temp(request_id(), dialog));
}

/// 主循环取出本帧请求（只取一次）。
pub(crate) fn take_request(ctx: &egui::Context) -> Option<DemoDialog> {
    ctx.data_mut(|d| d.remove_temp::<DemoDialog>(request_id()))
}

impl crate::app::App {
    /// 打开一个演示弹窗；不满足条件的（例如无工程时的工程类窗口）静默忽略。
    pub(crate) fn open_demo_dialog(&mut self, ctx: &egui::Context, dialog: DemoDialog) {
        match dialog {
            DemoDialog::About => {
                self.show_about = true;
            }
            DemoDialog::Memory => self.show_mem_breakdown = true,
            DemoDialog::ErrorModal => {
                self.platform
                    .notifications
                    .report_error("Demo error", "This is a demo error message.");
            }
            DemoDialog::Unsaved => {
                // 不存在的 doc_id：保存/丢弃分支都找不到文档而无副作用，仅用于展示。
                self.jobs.pending_unsaved = Some(PendingFileAction::CloseDocument(u64::MAX));
                let _ = ctx;
            }
            DemoDialog::NewTrack => {
                if let Some(doc_id) = self
                    .docs
                    .workspace()
                    .active_doc
                    .and_then(|idx| self.docs.workspace().documents.get(idx))
                    .map(|doc| doc.doc_id)
                {
                    self.dialogs.new_track.open(ctx.viewport_id(), doc_id);
                }
            }
            DemoDialog::AutomationPicker => {
                if let Some(idx) = self.docs.workspace_mut().active_doc {
                    let has_track = !self.docs.workspace_mut().documents[idx]
                        .data
                        .model
                        .tracks
                        .is_empty();
                    if has_track {
                        self.open_automation_picker(ctx, 0);
                    }
                }
            }
            DemoDialog::TapTempo => self.open_tap_tempo_dialog(ctx),
            DemoDialog::Filter => self.open_filter_dialog(),
            DemoDialog::Scale => {
                let doc_id = self
                    .docs
                    .workspace()
                    .active_doc
                    .and_then(|idx| self.docs.workspace().documents.get(idx))
                    .map(|doc| doc.doc_id)
                    .unwrap_or(0);
                self.dialogs.scale.open_at(ctx.viewport_id(), doc_id, None);
            }
            DemoDialog::InsertBpm => {
                let doc_id = self
                    .docs
                    .workspace()
                    .active_doc
                    .and_then(|idx| self.docs.workspace().documents.get(idx))
                    .map(|doc| doc.doc_id)
                    .unwrap_or(0);
                self.dialogs.insert_bpm.open(
                    ctx.viewport_id(),
                    doc_id,
                    0,
                    120.0,
                    "1.1.0".to_string(),
                );
            }
            DemoDialog::InsertTimeSig => {
                let doc_id = self
                    .docs
                    .workspace()
                    .active_doc
                    .and_then(|idx| self.docs.workspace().documents.get(idx))
                    .map(|doc| doc.doc_id)
                    .unwrap_or(0);
                self.dialogs.insert_timesig.open(
                    ctx.viewport_id(),
                    doc_id,
                    0,
                    4,
                    2,
                    "1.1.0".to_string(),
                );
            }
            DemoDialog::InsertPc => {
                let doc_id = self
                    .docs
                    .workspace()
                    .active_doc
                    .and_then(|idx| self.docs.workspace().documents.get(idx))
                    .map(|doc| doc.doc_id)
                    .unwrap_or(0);
                self.dialogs.insert_pc.open(
                    ctx.viewport_id(),
                    doc_id,
                    0,
                    "1.1.0".to_string(),
                    "Demo".to_string(),
                    Vec::new(),
                    0,
                );
            }
            DemoDialog::SysexEditor => {
                if let Some(idx) = self.docs.workspace_mut().active_doc {
                    let doc = &self.docs.workspace().documents[idx];
                    let doc_id = doc.doc_id;
                    let options = crate::dialogs::sysex_editor::track_options(doc);
                    let event = doc.data.model.sysex_events.first().cloned();
                    if let Some(event) = event {
                        self.dialogs.sysex_editor.open_edit(
                            ctx.viewport_id(),
                            doc_id,
                            &event,
                            options,
                        );
                    }
                }
            }
            DemoDialog::AudioSwitch => {
                self.audio.state.device_switch_pending = true;
                self.audio.state.device_switch_required = false;
                self.audio.state.device_switch_error = None;
                if self
                    .settings
                    .audio()
                    .ui_session
                    .available_devices
                    .is_empty()
                {
                    let mut devices = yinhe_audio::list_output_devices();
                    if devices.is_empty() {
                        devices.push("Demo Output".to_string());
                    }
                    self.settings.audio_mut().ui_session.available_devices = devices;
                }
            }
            DemoDialog::AutosaveRecovery => {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                // 不覆盖真实的恢复队列；演示条目 backup=false 且由 demo_recovery 拦住
                // 丢弃/恢复分支，避免清理真实 manifest。
                if self.jobs.autosave.recovery.is_none() {
                    self.jobs.autosave.recovery = Some(vec![AutoSaveEntry {
                        doc_id: 0,
                        file: "demo.yin".to_string(),
                        original: Some("demo.yin".to_string()),
                        name: "demo.yin".to_string(),
                        saved_at: now,
                        backup: false,
                    }]);
                    self.jobs.autosave.demo_recovery = true;
                }
                self.jobs.autosave.show_recovery_dialog = true;
            }
            DemoDialog::ArchivePicker => {
                let (_tx, rx) = std::sync::mpsc::channel();
                self.jobs.file_loader.archive_picker = Some(
                    crate::dialogs::archive_picker::ArchivePickerState::Opening {
                        path: "demo.7z".to_string(),
                        rx,
                    },
                );
            }
            DemoDialog::ArchivePassword => {
                self.jobs.file_loader.password_prompt =
                    Some(crate::dialogs::archive_picker::PasswordPrompt::new(
                        "demo.7z".to_string(),
                        false,
                    ));
            }
            DemoDialog::ExportSettings => {
                self.jobs.export.dialog_owner = ctx.viewport_id();
                self.jobs.export.dialog_doc_id = self
                    .docs
                    .workspace()
                    .active_doc
                    .and_then(|idx| self.docs.workspace().documents.get(idx))
                    .map(|doc| doc.doc_id);
                self.jobs.export.show_bit_depth = true;
            }
            DemoDialog::Midi7z => self.jobs.midi7z.choose = true,
            DemoDialog::ProjectSettings => {
                if let Some(doc) = self
                    .docs
                    .workspace()
                    .active_doc
                    .and_then(|idx| self.docs.workspace().documents.get(idx))
                {
                    self.dialogs.project_settings.open(ctx.viewport_id(), doc);
                }
            }
            DemoDialog::SynthConfig => {
                if self.docs.workspace_mut().active_doc.is_some() {
                    self.mix_host.ui.synth_config_for = Some(0);
                }
            }
            DemoDialog::InstrumentParams => {
                if self.docs.workspace_mut().active_doc.is_some() {
                    self.mix_host.ui.synth_params_panel =
                        Some(crate::dialogs::instrument_params::InstrumentParamsPanel::new(0));
                }
            }
            DemoDialog::PluginPicker => {
                if self.docs.workspace_mut().active_doc.is_some()
                    && self.cap(yinhe_editor_core::profile::Cap::PluginInstrument)
                {
                    self.mix_host.ui.instrument_picker_for = Some(0);
                    self.mix_host.ui.picker_owner = ctx.viewport_id();
                    self.mix_host.ui.picker_doc_id = self
                        .docs
                        .workspace()
                        .active_doc
                        .and_then(|idx| self.docs.workspace().documents.get(idx))
                        .map(|doc| doc.doc_id);
                }
            }
            DemoDialog::Batch => {
                self.dialogs.batch_open = true;
                crate::dialog::raise_viewport(ctx, crate::dialogs::batch::viewport_id());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_roundtrip_and_consumed_once() {
        let ctx = egui::Context::default();
        request(&ctx, DemoDialog::Scale);
        assert_eq!(take_request(&ctx), Some(DemoDialog::Scale));
        assert_eq!(take_request(&ctx), None);
    }

    #[test]
    fn every_demo_label_has_translation() {
        for d in DemoDialog::ALL {
            let key = d.label_key();
            let text = rust_i18n::t!(key).to_string();
            assert_ne!(text, key, "{key} 缺少翻译");
        }
    }
}
