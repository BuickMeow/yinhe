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
    SongSession,
    MidiSplitConfirm,
    ComposeExportConfirm,
    ComposeAudioConfirm,
    MidiImportScan,
    MidiOpenSelect,
    TrackAnalysisRunning,
    TrackAnalysisResult,
    Batch,
}

impl DemoDialog {
    pub(crate) const ALL: [Self; 31] = [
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
        Self::SongSession,
        Self::MidiSplitConfirm,
        Self::ComposeExportConfirm,
        Self::ComposeAudioConfirm,
        Self::MidiImportScan,
        Self::MidiOpenSelect,
        Self::TrackAnalysisRunning,
        Self::TrackAnalysisResult,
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
            Self::SongSession => "file.song_session",
            Self::MidiSplitConfirm => "dialog.midi_split.title",
            Self::ComposeExportConfirm => "dialog.compose_export.title",
            Self::ComposeAudioConfirm => "dialog.compose_audio.title",
            Self::MidiImportScan => "midi_import.scanning",
            Self::MidiOpenSelect => "midi_import.title",
            Self::TrackAnalysisRunning => "track_analysis.running",
            Self::TrackAnalysisResult => "track_analysis.title",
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
                crate::chrome::dialog::raise_viewport(ctx, crate::dialogs::about::viewport_id());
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
                crate::chrome::dialog::raise_viewport(
                    ctx,
                    egui::ViewportId::from_hash_of("unsaved_dialog"),
                );
            }
            DemoDialog::NewTrack => {
                self.dialogs.new_track.open();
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
            DemoDialog::Scale => self.dialogs.scale.open_at(None),
            DemoDialog::InsertBpm => {
                self.dialogs.insert_bpm.open(0, 120.0, "1.1.0".to_string());
            }
            DemoDialog::InsertTimeSig => {
                self.dialogs
                    .insert_timesig
                    .open(0, 4, 2, "1.1.0".to_string());
            }
            DemoDialog::InsertPc => {
                self.dialogs
                    .insert_pc
                    .open(0, "1.1.0".to_string(), "Demo".to_string(), Vec::new());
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
            DemoDialog::ExportSettings => self.jobs.export.show_bit_depth = true,
            DemoDialog::Midi7z => self.jobs.midi7z.choose = true,
            DemoDialog::ProjectSettings => {
                if self.docs.workspace_mut().active_doc.is_some() {
                    self.set_float_panel(
                        ctx,
                        Some(crate::right_panel::FloatPanel::ProjectSettings),
                    );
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
                }
            }
            DemoDialog::SongSession => {
                use yinhe_editor_core::song_session::{
                    SongSession, SongSourceKind, SongSourceRecord, SongSourceSummary,
                    SongTimelineSnapshot,
                };
                let mut session = SongSession::new("作品", SongTimelineSnapshot::default());
                let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
                let demo_path = |rel: &str| manifest_dir.join(rel).to_string_lossy().into_owned();
                let demos = [
                    ("音乐", demo_path("../../Cargo.toml"), 128u32, 0u32),
                    (
                        "音符画 A",
                        demo_path("../../docs/2026-12/spec-partitioned-song.md"),
                        1000,
                        0,
                    ),
                    ("音符画 B", demo_path("../../AGENTS.md"), 1000, 0),
                    ("FX", demo_path("../../Cargo.lock"), 16, 0),
                ];
                let mut instance_ids = Vec::new();
                for (i, (name, path, tracks, origin)) in demos.into_iter().enumerate() {
                    let instance_id = format!("demo-session-{i}");
                    instance_ids.push(instance_id.clone());
                    let _ = session.add_source_record(SongSourceRecord {
                        instance_id,
                        path,
                        display_name: name.to_string(),
                        kind: SongSourceKind::Yin,
                        alignment_origin: origin,
                        expected_modified_unix: None,
                        expected_size_bytes: None,
                        summary: SongSourceSummary {
                            track_count: Some(tracks),
                            note_count: None,
                            duration_ticks: None,
                            ppq: Some(480),
                        },
                    });
                }
                let _ = session.mark_loaded(&instance_ids[0], 100);
                let _ = session.mark_loaded(&instance_ids[1], 101);
                let _ = session.activate(&instance_ids[0]);
                self.song_sessions.session = Some(session);
                self.song_sessions.name_draft = "作品".to_string();
                self.song_sessions.pending_compose = None;
                self.song_sessions.pending_unload = None;
                self.song_sessions.dialog_open = true;
                crate::chrome::dialog::raise_viewport(
                    ctx,
                    crate::dialogs::song_session::viewport_id(),
                );
            }
            DemoDialog::MidiSplitConfirm => {
                let volumes = vec![
                    yinhe_midi::MidiVolumeOutput {
                        index: 1,
                        path: std::path::PathBuf::from("/demo/作品.part001.mid"),
                        content_tracks: 65_534,
                        content_track_start: 0,
                        content_track_end: 65_534,
                    },
                    yinhe_midi::MidiVolumeOutput {
                        index: 2,
                        path: std::path::PathBuf::from("/demo/作品.part002.mid"),
                        content_tracks: 1,
                        content_track_start: 65_534,
                        content_track_end: 65_535,
                    },
                ];
                self.jobs.midi_split_pending =
                    Some(crate::app::export_state::PendingMidiSplitExport {
                        model: std::sync::Arc::new(yinhe_core::YinModel::default()),
                        opts: yinhe_midi::MidiExportOptions::default(),
                        base_path: std::path::PathBuf::from("/demo/作品.mid"),
                        plan: yinhe_midi::MidiVolumePlan {
                            content_tracks: 65_535,
                            total_mtrks: 65_536,
                            needs_split: true,
                            volumes,
                            conflicts: Vec::new(),
                        },
                    });
                crate::chrome::dialog::raise_viewport(
                    ctx,
                    crate::dialogs::midi_split_confirm::viewport_id(),
                );
            }
            DemoDialog::ComposeExportConfirm => self.open_compose_demo(
                ctx,
                crate::app::song_session_host::ComposeTarget::Midi,
                false,
            ),
            DemoDialog::ComposeAudioConfirm => self.open_compose_demo(
                ctx,
                crate::app::song_session_host::ComposeTarget::Audio,
                false,
            ),
            DemoDialog::MidiImportScan => self.open_midi_import_scan_demo(),
            DemoDialog::MidiOpenSelect => self.open_midi_open_select_demo(),
            DemoDialog::TrackAnalysisRunning => self.open_track_analysis_running_demo(),
            DemoDialog::TrackAnalysisResult => self.open_track_analysis_result_demo(),
            DemoDialog::Batch => {
                self.dialogs.batch_open = true;
                crate::chrome::dialog::raise_viewport(ctx, crate::dialogs::batch::viewport_id());
            }
        }
    }

    /// 合成导出演示：MIDI 目标与音频目标共用同一确认窗口，音频默认整曲总混。
    fn open_compose_demo(
        &mut self,
        ctx: &egui::Context,
        target: crate::app::song_session_host::ComposeTarget,
        audio_stems: bool,
    ) {
        use crate::app::song_session_host::{ComposeSource, PendingComposeExport};
        self.song_sessions.pending_compose = Some(PendingComposeExport {
            session_id: "demo-compose".to_string(),
            session_name: "作品".to_string(),
            targets: target,
            sources: vec![
                ComposeSource {
                    path: "/demo/音乐.yin".to_string(),
                    display_name: "音乐".to_string(),
                    alignment_origin: 0,
                },
                ComposeSource {
                    path: "/demo/音符画-A.yin".to_string(),
                    display_name: "音符画 A".to_string(),
                    alignment_origin: 0,
                },
                ComposeSource {
                    path: "/demo/FX.yin".to_string(),
                    display_name: "FX".to_string(),
                    alignment_origin: 0,
                },
            ],
            audio_stems,
        });
        crate::chrome::dialog::raise_viewport(
            ctx,
            crate::dialogs::song_compose_confirm::viewport_id(),
        );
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
