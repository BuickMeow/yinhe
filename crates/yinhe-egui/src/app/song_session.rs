//! 曲目会话的 App 动作：历史记录、来源加载/卸载、活动目标同步与显式来源管理。

use eframe::egui;
use rust_i18n::t;
use yinhe_editor_core::audio_export_preflight::{
    SessionAudioExportMode, SessionAudioExportOptions, SessionAudioSource,
    SessionAudioStemBoundary, preflight_session_audio_export,
};
use yinhe_editor_core::audio_settings::FileDialogKind;
use yinhe_editor_core::document::Document;
use yinhe_editor_core::partition_ops::{
    MergeOptions, PartitionOpError, PartitionSourceRef, extract_tracks, merge_partitions,
    merge_partitions_with_control,
};
use yinhe_editor_core::quantize::QuantizePreset;
use yinhe_editor_core::song_session::{
    SongSession, SongSourceStatus, SongTimelineSnapshot, SourceDiskState, absolute_path,
    source_disk_state,
};
use yinhe_mixer::MixerParams;

use crate::app::App;
use crate::app::PendingFileAction;
use crate::app::song_session_host::{
    ComposeSource, ComposeTarget, PendingComposeExport, PendingSessionLoad, PendingSessionUnload,
};
use crate::dialogs::song_session::{Action, HistoryRow, SourceRow, UnloadAction};
use crate::widgets::toast::model::toast_text;

impl App {
    /// 打开曲目会话管理窗口。
    pub(crate) fn open_song_session_dialog(&mut self, ctx: &egui::Context) {
        if let Some(session) = &self.song_sessions.session {
            self.song_sessions.name_draft = session.record.name.clone();
        }
        self.song_sessions.dialog_open = true;
        crate::chrome::dialog::raise_viewport(ctx, crate::dialogs::song_session::viewport_id());
    }

    fn persist_song_session(&mut self) {
        let record = match self.song_sessions.session.as_mut() {
            Some(session) => session.snapshot_record(),
            None => return,
        };
        if self.settings.audio_mut().remember_song_session(record) {
            self.settings.audio_mut().save();
        }
    }

    fn create_song_session(&mut self) {
        let name = t!("song_session.default_name").to_string();
        let session = SongSession::new(name.clone(), SongTimelineSnapshot::default());
        self.song_sessions.session = Some(session);
        self.song_sessions.name_draft = name;
        self.song_sessions.pending_load = None;
        self.song_sessions.pending_unload = None;
        self.persist_song_session();
    }

    fn open_song_session_from_history(&mut self, session_id: &str) {
        let record = match self
            .settings
            .audio()
            .song_sessions
            .iter()
            .find(|r| r.session_id == session_id)
            .cloned()
        {
            Some(record) => record,
            None => return,
        };
        match SongSession::from_record(record) {
            Ok(session) => {
                self.song_sessions.name_draft = session.record.name.clone();
                self.song_sessions.session = Some(session);
                self.song_sessions.pending_load = None;
                self.song_sessions.pending_unload = None;
                self.persist_song_session();
            }
            Err(e) => {
                self.show_error(toast_text!("toast.error_title"), e.to_string());
            }
        }
    }

    fn add_song_sources_dialog(&mut self) {
        let dir = self
            .settings
            .audio()
            .dialog_dir(FileDialogKind::Open)
            .map(str::to_string);
        let picked = crate::file_dialog::with_dir(dir.as_deref())
            .add_filter(t!("file_dialog.yinhe_project").as_ref(), &["yin"])
            .pick_files();
        let Some(paths) = picked else {
            return;
        };
        let mut errors = Vec::new();
        let added = {
            let Some(session) = &mut self.song_sessions.session else {
                return;
            };
            let before = session.sources().len();
            for path in paths {
                let path = match absolute_path(&path) {
                    Ok(p) => p,
                    Err(e) => {
                        errors.push(e.to_string());
                        continue;
                    }
                };
                if let Err(e) = session.add_source(&path) {
                    errors.push(e.to_string());
                }
            }
            session.sources().len() > before
        };
        if added {
            self.persist_song_session();
        }
        if !errors.is_empty() {
            self.show_error(toast_text!("toast.error_title"), errors.join("\n"));
        }
    }

    fn relocate_song_source_dialog(&mut self, instance_id: &str) {
        let dir = self
            .settings
            .audio()
            .dialog_dir(FileDialogKind::Open)
            .map(str::to_string);
        let Some(path) = crate::file_dialog::with_dir(dir.as_deref())
            .add_filter(t!("file_dialog.yinhe_project").as_ref(), &["yin"])
            .pick_file()
        else {
            return;
        };
        let path = match absolute_path(&path) {
            Ok(p) => p,
            Err(e) => {
                self.show_error(toast_text!("toast.error_title"), e.to_string());
                return;
            }
        };
        let error = match self.song_sessions.session.as_mut() {
            Some(session) => session.relocate_source(instance_id, &path).err(),
            None => None,
        };
        if let Some(e) = error {
            self.show_error(toast_text!("toast.error_title"), e.to_string());
        } else {
            self.persist_song_session();
        }
    }

    /// 加载会话来源：已有同路径打开文档则直接挂接，否则交给后台加载。
    fn load_song_source(&mut self, instance_id: &str) {
        if self.jobs.file_loader.is_loading() {
            return;
        }
        let (session_id, path) = {
            let Some(session) = self.song_sessions.session.as_mut() else {
                return;
            };
            match session.check_loadable(instance_id) {
                Ok(source) => (session.record.session_id.clone(), source.path.clone()),
                Err(e) => {
                    self.show_error(toast_text!("toast.error_title"), e.to_string());
                    return;
                }
            }
        };
        let open_doc = self
            .docs
            .workspace()
            .documents
            .iter()
            .find(|d| d.file_path.as_deref() == Some(path.as_str()))
            .map(|d| d.doc_id);
        if let Some(doc_id) = open_doc {
            self.attach_song_source(&session_id, instance_id, doc_id, true);
            return;
        }
        self.song_sessions.pending_load = Some(PendingSessionLoad {
            session_id: session_id.clone(),
            instance_id: instance_id.to_string(),
        });
        self.jobs
            .file_loader
            .load_path(path, self.settings.audio().file_tasks.midi_import_encoding);
    }

    /// 后台加载完成或复用已有文档后，把文档挂到会话来源实例。
    fn attach_song_source(
        &mut self,
        session_id: &str,
        instance_id: &str,
        doc_id: u64,
        activate_workspace: bool,
    ) {
        let timeline = self.docs.workspace().index_of_doc(doc_id).map(|idx| {
            SongTimelineSnapshot::from_model(&self.docs.workspace().documents[idx].data.model)
        });
        let mut err = None;
        let active = {
            let Some(session) = self.song_sessions.session.as_mut() else {
                return;
            };
            if session.record.session_id != session_id {
                return;
            }
            if session.loaded_count() == 0
                && let Some(timeline) = timeline
            {
                session.record.timeline = timeline;
            }
            match session.mark_loaded(instance_id, doc_id) {
                Ok(()) => {
                    let _ = session.activate(instance_id);
                    true
                }
                Err(e) => {
                    err = Some(e);
                    false
                }
            }
        };
        if let Some(e) = err {
            self.show_error(toast_text!("toast.error_title"), e.to_string());
            return;
        }
        if active {
            if activate_workspace && let Some(idx) = self.docs.workspace().index_of_doc(doc_id) {
                self.docs.workspace_mut().active_doc = Some(idx);
            }
            self.persist_song_session();
        }
    }

    /// 后台加载完成后调用；返回是否确实挂接到当前会话来源。
    pub(crate) fn finish_pending_session_load(&mut self, path: &str, doc_id: u64) -> bool {
        let Some(pending) = self.song_sessions.pending_load.take() else {
            return false;
        };
        let matches = self.song_sessions.session.as_ref().is_some_and(|session| {
            session.record.session_id == pending.session_id
                && session
                    .source(&pending.instance_id)
                    .is_some_and(|source| source.path == path)
        });
        if !matches {
            return false;
        }
        self.attach_song_source(&pending.session_id, &pending.instance_id, doc_id, false);
        true
    }

    fn activate_song_source(&mut self, instance_id: &str) {
        let doc_id = match self.song_sessions.session.as_mut() {
            Some(session) => match session.activate(instance_id) {
                Ok(()) => session.active_doc_id(),
                Err(e) => {
                    self.show_error(toast_text!("toast.error_title"), e.to_string());
                    None
                }
            },
            None => None,
        };
        if let Some(doc_id) = doc_id
            && let Some(idx) = self.docs.workspace().index_of_doc(doc_id)
        {
            self.docs.workspace_mut().active_doc = Some(idx);
            self.persist_song_session();
        }
    }

    fn request_unload_song_source(&mut self, instance_id: &str) {
        let Some(session) = self.song_sessions.session.as_ref() else {
            return;
        };
        let session_id = session.record.session_id.clone();
        let Some(doc_id) = session.loaded_doc_id(instance_id) else {
            return;
        };
        let dirty = self
            .docs
            .workspace()
            .index_of_doc(doc_id)
            .and_then(|idx| self.docs.workspace().documents.get(idx))
            .map(|d| d.is_dirty())
            .unwrap_or(false);
        self.song_sessions.pending_unload = Some(PendingSessionUnload {
            session_id,
            instance_id: instance_id.to_string(),
            doc_id,
            dirty,
        });
    }

    /// 立即卸载（仅清理阶段或用户已明确放弃/保存完成后调用）。
    fn unload_song_source_now(&mut self, pending: &PendingSessionUnload) {
        let matches = self
            .song_sessions
            .session
            .as_ref()
            .is_some_and(|s| s.record.session_id == pending.session_id);
        if !matches {
            return;
        }
        if let Some(idx) = self.docs.workspace().index_of_doc(pending.doc_id) {
            // close_document 会 teardown 音频并同步解除会话挂接（take_document 钩子）
            self.close_document(idx);
        }
        if let Some(session) = self.song_sessions.session.as_mut() {
            let _ = session.mark_unloaded(&pending.instance_id);
        }
        self.song_sessions.pending_unload = None;
        self.persist_song_session();
    }

    fn save_and_unload_song_source(&mut self, pending: PendingSessionUnload) {
        let Some(idx) = self.docs.workspace().index_of_doc(pending.doc_id) else {
            self.unload_song_source_now(&pending);
            return;
        };
        let dirty = self
            .docs
            .workspace()
            .documents
            .get(idx)
            .map(|d| d.is_dirty())
            .unwrap_or(false);
        if !dirty {
            self.unload_song_source_now(&pending);
            return;
        }
        if self.jobs.is_saving() {
            self.song_sessions.pending_unload = Some(pending);
            return;
        }
        self.jobs.pending_unsaved = Some(PendingFileAction::UnloadSongSource {
            session_id: pending.session_id.clone(),
            instance_id: pending.instance_id.clone(),
            doc_id: pending.doc_id,
        });
        let path = self
            .docs
            .workspace()
            .documents
            .get(idx)
            .and_then(|d| d.file_path.clone());
        match path {
            Some(path) => self.save_project_async(idx, path),
            None => {
                if !self.save_as_dialog_for(idx) {
                    self.jobs.pending_unsaved = None;
                }
            }
        }
    }

    fn remove_song_source(&mut self, instance_id: &str) {
        let error = match self.song_sessions.session.as_mut() {
            Some(session) => session.remove_source(instance_id).err(),
            None => None,
        };
        if let Some(e) = error {
            self.show_error(toast_text!("toast.error_title"), e.to_string());
        } else {
            self.persist_song_session();
        }
    }

    fn pick_partition_save_path(&mut self, default_name: &str) -> Option<std::path::PathBuf> {
        let dir = self
            .settings
            .audio()
            .dialog_dir(FileDialogKind::SaveProject)
            .map(str::to_string);
        let file_name = if default_name.ends_with(".yin") {
            default_name.to_string()
        } else {
            format!("{default_name}.yin")
        };
        let path = crate::file_dialog::with_dir(dir.as_deref())
            .add_filter(t!("file_dialog.yinhe_project").as_ref(), &["yin"])
            .set_file_name(&file_name)
            .save_file()?;
        let mut path = path;
        if path
            .extension()
            .and_then(|e| e.to_str())
            .is_none_or(|e| !e.eq_ignore_ascii_case("yin"))
        {
            let mut name = path.file_name().unwrap_or_default().to_os_string();
            name.push(".yin");
            path.set_file_name(name);
        }
        Some(path)
    }

    fn save_generated_partition(
        &mut self,
        mut model: yinhe_core::YinModel,
        sf_overrides: Vec<yinhe_yin::SfChannelOverride>,
        mixer: Option<MixerParams>,
        path: &std::path::Path,
    ) {
        if let Some(stem) = path
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.trim().is_empty())
        {
            model.meta.name = stem.to_string();
        }
        let project = yinhe_yin::ProjectFile::from_meta_with_sf(&model.meta, sf_overrides);
        let mut mapping = yinhe_yin::MappingFile::from_tracks(&model.tracks);
        mapping.channel_instruments = model.channel_instruments.clone();
        mapping.synth_params = model
            .synth_params
            .iter()
            .enumerate()
            .filter(|(_, p)| !p.is_default())
            .map(|(ch, p)| yinhe_yin::ChannelSynthParams {
                channel: ch as u8,
                params: *p,
            })
            .collect();
        match yinhe_yin::save_yin_with_files(&model, path, &project, &mapping, mixer.as_ref()) {
            Ok(()) => {
                let path_str = path.to_string_lossy().to_string();
                if self.settings.audio_mut().push_recent_file(&path_str) {
                    self.settings.audio_mut().save();
                }
            }
            Err(e) => {
                self.show_error(toast_text!("toast.save_failed"), e.to_string());
            }
        }
    }

    /// 校验所有来源仍可用，生成“合成导出”确认快照（不读取音符）。
    fn request_compose_export(&mut self, ctx: &egui::Context, target: ComposeTarget) {
        if self.jobs.compose_export.is_running()
            || self.jobs.is_midi_exporting()
            || self.jobs.midi_split_pending.is_some()
        {
            return;
        }
        let Some(session) = self.song_sessions.session.as_ref() else {
            return;
        };
        if session.sources().is_empty() {
            self.show_error(
                toast_text!("toast.error_title"),
                PartitionOpError::NoSources.to_string(),
            );
            return;
        }
        for source in session.sources() {
            if matches!(
                source_disk_state(source),
                SourceDiskState::Missing | SourceDiskState::Changed
            ) {
                self.show_error(
                    toast_text!("toast.error_title"),
                    t!("song_session.compose_blocked").to_string(),
                );
                return;
            }
        }
        let pending = PendingComposeExport {
            session_id: session.record.session_id.clone(),
            session_name: session.record.name.clone(),
            targets: target,
            sources: session
                .sources()
                .iter()
                .map(|source| ComposeSource {
                    path: source.path.clone(),
                    display_name: source.display_name.clone(),
                    alignment_origin: source.alignment_origin,
                })
                .collect(),
            audio_stems: false,
        };
        self.song_sessions.pending_compose = Some(pending);
        crate::chrome::dialog::raise_viewport(
            ctx,
            crate::dialogs::song_compose_confirm::viewport_id(),
        );
    }

    fn pick_midi_export_path(&mut self, default_name: &str) -> Option<std::path::PathBuf> {
        let dir = self
            .settings
            .audio()
            .dialog_dir(FileDialogKind::ExportMidi)
            .map(str::to_string);
        let file_name = if default_name.to_ascii_lowercase().ends_with(".mid")
            || default_name.to_ascii_lowercase().ends_with(".midi")
        {
            default_name.to_string()
        } else {
            format!("{default_name}.mid")
        };
        let path = crate::file_dialog::with_dir(dir.as_deref())
            .add_filter("MIDI", &["mid", "midi"])
            .set_file_name(&file_name)
            .save_file()?;
        Some(path)
    }

    fn pick_audio_export_path(&mut self, default_name: &str) -> Option<std::path::PathBuf> {
        let dir = self
            .settings
            .audio()
            .dialog_dir(FileDialogKind::ExportAudio)
            .map(str::to_string);
        let file_name = if default_name.to_ascii_lowercase().ends_with(".wav") {
            default_name.to_string()
        } else {
            format!("{default_name}.wav")
        };
        let path = crate::file_dialog::with_dir(dir.as_deref())
            .add_filter("WAV", &["wav"])
            .set_file_name(&file_name)
            .save_file()?;
        Some(
            if path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("wav"))
            {
                path
            } else {
                path.with_extension("wav")
            },
        )
    }

    /// 用户确认后才在后台线程读取会话来源；MIDI 目标合并后接 MIDI 分卷预检，
    /// 音频目标完成预检后按受控离线整曲路径渲染 WAV，未验证语义仍明确阻止。
    /// 只读文件，不改会话加载状态、历史或任何 `.yin`。
    fn start_compose_export(&mut self, pending: PendingComposeExport) {
        if self.jobs.compose_export.is_running() {
            return;
        }
        let target = pending.targets;
        let audio_stems = pending.audio_stems;
        let mut audio_cfg = None;
        let (opts, path) = match target {
            ComposeTarget::Midi => {
                let default_name = if pending.session_name.trim().is_empty() {
                    t!("song_session.default_name").to_string()
                } else {
                    pending.session_name.clone()
                };
                let Some(path) = self.pick_midi_export_path(&default_name) else {
                    return;
                };
                (Some(self.current_midi_export_options()), Some(path))
            }
            ComposeTarget::Audio => {
                let default_name = if pending.session_name.trim().is_empty() {
                    "audio".to_string()
                } else {
                    pending.session_name.trim().to_string()
                };
                let Some(path) = self.pick_audio_export_path(&default_name) else {
                    return;
                };
                let bit_depth = self.jobs.export.bit_depth;
                let sample_rate = {
                    let configured = self.settings.audio().sample_rate;
                    if configured > 0 { configured } else { 48_000 }
                };
                let global_sf_paths: Vec<String> = self
                    .settings
                    .audio()
                    .global_sf_config
                    .entries
                    .iter()
                    .filter(|e| e.enabled)
                    .map(|e| e.path.clone())
                    .collect();
                let builtin_sf = yinhe_editor_core::config::builtin_soundfont_path()
                    .map(|p| p.to_string_lossy().to_string());
                audio_cfg = Some((bit_depth, sample_rate, global_sf_paths, builtin_sf));
                (None, Some(path))
            }
        };
        let session_name = pending.session_name.clone();
        let sources = pending.sources.clone();
        let path_for_thread = path.clone();
        let progress = std::sync::Arc::new(std::sync::Mutex::new(0.0f32));
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let progress_thread = std::sync::Arc::clone(&progress);
        let cancel_thread = std::sync::Arc::clone(&cancel);
        let (tx, rx) = std::sync::mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("yinhe-compose-export".into())
            .stack_size(8 * 1024 * 1024)
            .spawn(move || {
                let result =
                    (|| -> Result<crate::app::export_state::ComposeExportSuccess, String> {
                        use std::sync::atomic::Ordering;
                        let total_sources = sources.len().max(1) as f32;
                        let load_weight = if target == ComposeTarget::Audio {
                            0.6
                        } else {
                            0.7
                        };
                        let mut midi_sources: Vec<(yinhe_core::YinModel, u32)> =
                            Vec::with_capacity(sources.len());
                        let mut loaded_audio: Vec<(
                            yinhe_core::YinModel,
                            yinhe_yin::ProjectSoundFonts,
                            yinhe_yin::MappingFile,
                            Option<yinhe_mixer::MixerParams>,
                            u32,
                        )> = Vec::with_capacity(sources.len());
                        for (idx, source) in sources.iter().enumerate() {
                            if cancel_thread.load(Ordering::Relaxed) {
                                return Err(PartitionOpError::Cancelled.to_string());
                            }
                            let span = load_weight / total_sources;
                            let base = idx as f32 * span;
                            let p_cb = std::sync::Arc::clone(&progress_thread);
                            let cancel_cb = std::sync::Arc::clone(&cancel_thread);
                            let loaded =
                                yinhe_yin::load_yin_with_sf_progress(&source.path, move |prog| {
                                    if cancel_cb.load(Ordering::Relaxed) {
                                        return;
                                    }
                                    if let Ok(mut p) = p_cb.lock() {
                                        *p = base + span * prog.fraction.clamp(0.0, 1.0);
                                    }
                                });
                            if cancel_thread.load(Ordering::Relaxed) {
                                return Err(PartitionOpError::Cancelled.to_string());
                            }
                            match loaded {
                                Ok((model, sf, mapping, mixer, _cover)) => {
                                    if target == ComposeTarget::Audio {
                                        loaded_audio.push((
                                            model,
                                            sf,
                                            mapping,
                                            mixer,
                                            source.alignment_origin,
                                        ));
                                    } else {
                                        midi_sources.push((model, source.alignment_origin));
                                    }
                                }
                                Err(e) => return Err(e.to_string()),
                            }
                        }
                        if cancel_thread.load(Ordering::Relaxed) {
                            return Err(PartitionOpError::Cancelled.to_string());
                        }
                        match target {
                            ComposeTarget::Midi => {
                                let refs: Vec<PartitionSourceRef<'_>> = midi_sources
                                    .iter()
                                    .map(|(model, alignment_origin)| PartitionSourceRef {
                                        model,
                                        selected_tracks: None,
                                        alignment_origin: *alignment_origin,
                                    })
                                    .collect();
                                let p_cb = std::sync::Arc::clone(&progress_thread);
                                let merged = merge_partitions_with_control(
                                    &refs,
                                    MergeOptions::default(),
                                    move |f| {
                                        if let Ok(mut p) = p_cb.lock() {
                                            *p = 0.7 + f.clamp(0.0, 1.0) * 0.3;
                                        }
                                    },
                                    Some(cancel_thread.as_ref()),
                                );
                                match merged {
                                    Ok(model) => {
                                        Ok(crate::app::export_state::ComposeExportSuccess::Midi(
                                            Box::new(model),
                                        ))
                                    }
                                    Err(PartitionOpError::Cancelled) => {
                                        Err(PartitionOpError::Cancelled.to_string())
                                    }
                                    Err(e) => Err(e.to_string()),
                                }
                            }
                            ComposeTarget::Audio => {
                                let (bit_depth, sample_rate, global_sf_paths, builtin_sf) =
                                    audio_cfg.ok_or_else(|| "缺少音频导出参数".to_string())?;
                                let mut docs: Vec<(Document, u32)> =
                                    Vec::with_capacity(loaded_audio.len());
                                for (idx, (model, sf, mapping, mixer, alignment_origin)) in
                                    loaded_audio.into_iter().enumerate()
                                {
                                    let project_file = yinhe_yin::ProjectFile::from_meta(&model.meta);
                                    let path = sources
                                        .get(idx)
                                        .map(|s| s.path.as_str())
                                        .unwrap_or_default();
                                    let mut doc = Document::from_model(
                                        path,
                                        model,
                                        QuantizePreset::default(),
                                        QuantizePreset::default(),
                                        project_file,
                                        mapping,
                                        mixer,
                                    )?;
                                    doc.apply_sf_overrides(&sf.overrides);
                                    docs.push((doc, alignment_origin));
                                }
                                let refs: Vec<SessionAudioSource<'_>> = docs
                                    .iter()
                                    .map(|(doc, alignment_origin)| SessionAudioSource {
                                        model: &doc.data.model,
                                        mixer: &doc.mixer,
                                        alignment_origin: *alignment_origin,
                                    })
                                    .collect();
                                let mode = if audio_stems {
                                    SessionAudioExportMode::Stems
                                } else {
                                    SessionAudioExportMode::WholeMix
                                };
                                let preflight = preflight_session_audio_export(
                                    mode,
                                    &refs,
                                    &SessionAudioExportOptions {
                                        shared_mixer_verified: true,
                                        renderer_available: true,
                                        stems_boundary: audio_stems
                                            .then_some(SessionAudioStemBoundary::SourceMix),
                                        ..Default::default()
                                    },
                                );
                                if !preflight.passes() {
                                    if let Ok(mut p) = progress_thread.lock() {
                                        *p = 1.0;
                                    }
                                    return Ok(
                                        crate::app::export_state::ComposeExportSuccess::AudioBlocked(
                                            preflight,
                                        ),
                                    );
                                }
                                let offline_sources: Vec<
                                    yinhe_audio::offline_render::OfflineAudioSource,
                                > = docs
                                    .iter()
                                    .map(|(doc, alignment_origin)| {
                                        let overrides: Vec<(u8, Vec<String>)> = doc
                                            .edit
                                            .project_sf
                                            .overrides
                                            .iter()
                                            .map(|(channel, entries)| {
                                                (
                                                    *channel,
                                                    entries
                                                        .iter()
                                                        .filter(|e| e.enabled)
                                                        .map(|e| e.path.clone())
                                                        .collect(),
                                                )
                                            })
                                            .collect();
                                        let sf_configs =
                                            yinhe_audio::offline_render::resolve_model_sf_configs(
                                                &doc.data.model,
                                                &overrides,
                                                &global_sf_paths,
                                                builtin_sf.as_deref(),
                                            );
                                        yinhe_audio::offline_render::OfflineAudioSource {
                                            model: std::sync::Arc::clone(&doc.data.model),
                                            mixer: doc.mixer.clone(),
                                            sf_configs,
                                            alignment_origin: *alignment_origin,
                                        }
                                    })
                                    .collect();
                                drop(docs);
                                let path = path_for_thread
                                    .ok_or_else(|| "缺少音频输出路径".to_string())?;
                                let rendered = if audio_stems {
                                    let stem_paths: Vec<std::path::PathBuf> =
                                        (0..offline_sources.len())
                                            .map(|index| {
                                                compose_stem_path(
                                                    &path,
                                                    index,
                                                    offline_sources.len(),
                                                )
                                            })
                                            .collect();
                                    let p_cb = std::sync::Arc::clone(&progress_thread);
                                    let cancel_cb = std::sync::Arc::clone(&cancel_thread);
                                    yinhe_audio::offline_render::render_session_stems_to_wav(
                                        &offline_sources,
                                        &stem_paths,
                                        yinhe_audio::offline_render::OfflineAudioRenderOptions {
                                            sample_rate,
                                            bit_depth:
                                                yinhe_audio::export::WavBitDepth::Bit32Float,
                                        },
                                        move |fraction| {
                                            if let Ok(mut p) = p_cb.lock() {
                                                *p = load_weight
                                                    + fraction.clamp(0.0, 1.0)
                                                        * (1.0 - load_weight);
                                            }
                                        },
                                        cancel_cb,
                                    )
                                } else {
                                    let p_cb = std::sync::Arc::clone(&progress_thread);
                                    let cancel_cb = std::sync::Arc::clone(&cancel_thread);
                                    yinhe_audio::offline_render::render_session_mix_to_wav(
                                        &offline_sources,
                                        &path,
                                        yinhe_audio::offline_render::OfflineAudioRenderOptions {
                                            sample_rate,
                                            bit_depth,
                                        },
                                        move |fraction| {
                                            if let Ok(mut p) = p_cb.lock() {
                                                *p = load_weight
                                                    + fraction.clamp(0.0, 1.0)
                                                        * (1.0 - load_weight);
                                            }
                                        },
                                        cancel_cb,
                                    )
                                };
                                match rendered {
                                    Ok(()) => Ok(
                                        crate::app::export_state::ComposeExportSuccess::AudioDone,
                                    ),
                                    Err(yinhe_audio::export::ExportError::Cancelled) => {
                                        Err(PartitionOpError::Cancelled.to_string())
                                    }
                                    Err(e) => Err(e.to_string()),
                                }
                            }
                        }
                    })();
                let _ = tx.send(result);
            });
        if let Err(e) = spawned {
            self.show_error(
                toast_text!("toast.compose_export_failed"),
                toast_text!("toast.export_thread_start_failed", e = e),
            );
            return;
        }
        self.jobs.compose_export.progress = progress;
        self.jobs.compose_export.cancel = cancel;
        self.jobs.compose_export.pending = Some(crate::app::export_state::ComposeExportPending {
            session_name,
            target,
            opts,
            path,
        });
        self.jobs.compose_export.rx = Some(rx);
    }

    /// 轮询后台合成导出：不阻塞主线程，提供进度/取消。
    /// MIDI 目标完成后接分卷预检；音频目标输出预检阻止项或完成通知。
    pub(crate) fn poll_compose_export(&mut self, ctx: &egui::Context) {
        let Some(rx) = self.jobs.compose_export.rx.take() else {
            return;
        };
        let id = crate::widgets::toast::COMPOSE_EXPORT_PROGRESS_ID;
        if !self.platform.notifications.is_dismissed(id) {
            self.platform.notifications.ensure_progress(
                id,
                crate::widgets::toast::ToastKind::Info,
                std::sync::Arc::new(crate::app::export_state::ComposeExportToastSource {
                    progress: std::sync::Arc::clone(&self.jobs.compose_export.progress),
                    cancel: std::sync::Arc::clone(&self.jobs.compose_export.cancel),
                }),
            );
        }
        let cancel_flag = std::sync::Arc::clone(&self.jobs.compose_export.cancel);
        let cancelled = cancel_flag.load(std::sync::atomic::Ordering::Relaxed);
        let fname = self
            .jobs
            .compose_export
            .pending
            .as_ref()
            .map(|p| {
                p.path
                    .as_ref()
                    .and_then(|path| path.file_name())
                    .and_then(|n| n.to_str())
                    .map(str::to_string)
                    .unwrap_or_else(|| {
                        if p.session_name.trim().is_empty() {
                            "audio.wav".to_string()
                        } else {
                            format!("{}.wav", p.session_name.trim())
                        }
                    })
            })
            .unwrap_or_default();
        match rx.try_recv() {
            Ok(result) => {
                let pending = self.jobs.compose_export.pending.take();
                let is_audio = pending
                    .as_ref()
                    .is_some_and(|p| p.target == ComposeTarget::Audio);
                match result {
                    Ok(success) => {
                        if cancelled {
                            self.platform.notifications.finish_progress(
                                id,
                                crate::widgets::toast::ProgressOutcome::Aborted,
                                toast_text!("toast.export_aborted"),
                                fname,
                                None,
                            );
                            return;
                        }
                        let display_name = pending
                            .as_ref()
                            .map(|p| {
                                if p.session_name.trim().is_empty() {
                                    fname.clone()
                                } else {
                                    p.session_name.clone()
                                }
                            })
                            .unwrap_or_else(|| fname.clone());
                        match success {
                            crate::app::export_state::ComposeExportSuccess::AudioBlocked(
                                preflight,
                            ) => {
                                self.platform.notifications.finish_progress(
                                    id,
                                    crate::widgets::toast::ProgressOutcome::Failed,
                                    toast_text!("toast.compose_audio_blocked"),
                                    preflight.blocker_text(),
                                    None,
                                );
                            }
                            crate::app::export_state::ComposeExportSuccess::AudioDone => {
                                self.platform.notifications.finish_progress(
                                    id,
                                    crate::widgets::toast::ProgressOutcome::Completed,
                                    toast_text!("toast.export_done"),
                                    display_name,
                                    None,
                                );
                            }
                            crate::app::export_state::ComposeExportSuccess::Midi(mut model) => {
                                self.platform.notifications.finish_progress(
                                    id,
                                    crate::widgets::toast::ProgressOutcome::Completed,
                                    toast_text!("toast.composing_done"),
                                    display_name,
                                    None,
                                );
                                let Some(pending) = pending else {
                                    return;
                                };
                                let (Some(opts), Some(path)) = (pending.opts, pending.path) else {
                                    return;
                                };
                                if !pending.session_name.trim().is_empty() {
                                    model.meta.name = pending.session_name.trim().to_string();
                                }
                                let model = *model;
                                let plan = yinhe_midi::plan_midi_volumes(&model, &opts, &path);
                                if plan.needs_split {
                                    self.jobs.midi_split_pending =
                                        Some(crate::app::export_state::PendingMidiSplitExport {
                                            model: std::sync::Arc::new(model),
                                            opts,
                                            base_path: path,
                                            plan,
                                        });
                                    crate::chrome::dialog::raise_viewport(
                                        ctx,
                                        crate::dialogs::midi_split_confirm::viewport_id(),
                                    );
                                } else {
                                    self.start_midi_export(
                                        std::sync::Arc::new(model),
                                        opts,
                                        path,
                                        true,
                                    );
                                }
                            }
                        }
                    }
                    Err(msg) => {
                        if cancelled {
                            self.platform.notifications.finish_progress(
                                id,
                                crate::widgets::toast::ProgressOutcome::Aborted,
                                toast_text!("toast.export_aborted"),
                                fname,
                                None,
                            );
                        } else {
                            let title = if is_audio {
                                toast_text!("toast.export_failed")
                            } else {
                                toast_text!("toast.compose_export_failed")
                            };
                            self.platform.notifications.finish_progress(
                                id,
                                crate::widgets::toast::ProgressOutcome::Failed,
                                title,
                                msg,
                                None,
                            );
                        }
                    }
                }
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                self.jobs.compose_export.rx = Some(rx);
                ctx.request_repaint_after(std::time::Duration::from_millis(80));
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                let was_audio = self
                    .jobs
                    .compose_export
                    .pending
                    .take()
                    .is_some_and(|p| p.target == ComposeTarget::Audio);
                self.platform.notifications.finish_progress(
                    id,
                    crate::widgets::toast::ProgressOutcome::Failed,
                    if was_audio {
                        toast_text!("toast.export_failed")
                    } else {
                        toast_text!("toast.compose_export_failed")
                    },
                    toast_text!("toast.export_thread_exited"),
                    None,
                );
            }
        }
    }

    /// 把当前活动分区的选中轨另存为独立 `.yin`；源工程保持不变。
    fn save_selected_tracks_partition(&mut self) {
        let Some(idx) = self.docs.workspace().active_doc else {
            self.show_error(
                toast_text!("toast.error_title"),
                PartitionOpError::EmptySelection.to_string(),
            );
            return;
        };
        let (selected, default_name) = {
            let Some(doc) = self.docs.workspace().documents.get(idx) else {
                return;
            };
            (
                doc.edit
                    .track_selected
                    .iter()
                    .copied()
                    .collect::<std::collections::BTreeSet<u16>>(),
                format!("{}-选中轨", doc.file_name),
            )
        };
        if selected.is_empty() {
            self.show_error(
                toast_text!("toast.error_title"),
                PartitionOpError::EmptySelection.to_string(),
            );
            return;
        }
        let Some(path) = self.pick_partition_save_path(&default_name) else {
            return;
        };
        let (model, sf, mixer) = {
            let Some(doc) = self.docs.workspace().documents.get(idx) else {
                return;
            };
            match extract_tracks(&doc.data.model, &selected) {
                Ok(model) => (
                    model,
                    doc.data.project_file.sf_channel_overrides.clone(),
                    Some(doc.mixer.clone()),
                ),
                Err(e) => {
                    self.show_error(toast_text!("toast.error_title"), e.to_string());
                    return;
                }
            }
        };
        self.save_generated_partition(model, sf, mixer, &path);
    }

    /// 把曲目会话里所有已加载来源合并成一个新的普通 `.yin`；原分区保持不变。
    fn merge_loaded_sources_partition(&mut self) {
        let Some(session) = self.song_sessions.session.as_ref() else {
            return;
        };
        let loaded: Vec<(u64, u32)> = session
            .sources()
            .iter()
            .filter_map(|source| {
                session
                    .loaded_doc_id(&source.instance_id)
                    .map(|doc_id| (doc_id, source.alignment_origin))
            })
            .collect();
        if loaded.is_empty() {
            self.show_error(
                toast_text!("toast.error_title"),
                PartitionOpError::NoSources.to_string(),
            );
            return;
        }
        let default_name = if session.record.name.trim().is_empty() {
            t!("song_session.default_name").to_string()
        } else {
            session.record.name.clone()
        };
        let Some(path) = self.pick_partition_save_path(&default_name) else {
            return;
        };
        let (model, sf, mixer) = {
            let docs = &self.docs.workspace().documents;
            let mut refs = Vec::with_capacity(loaded.len());
            let mut first_doc_idx = None;
            for (doc_id, alignment_origin) in &loaded {
                let Some(idx) = docs.iter().position(|d| d.doc_id == *doc_id) else {
                    continue;
                };
                first_doc_idx.get_or_insert(idx);
                refs.push(PartitionSourceRef {
                    model: &docs[idx].data.model,
                    selected_tracks: None,
                    alignment_origin: *alignment_origin,
                });
            }
            if refs.is_empty() {
                drop(refs);
                self.show_error(
                    toast_text!("toast.error_title"),
                    PartitionOpError::NoSources.to_string(),
                );
                return;
            }
            let model = match merge_partitions(&refs, MergeOptions::default()) {
                Ok(model) => model,
                Err(e) => {
                    self.show_error(toast_text!("toast.error_title"), e.to_string());
                    return;
                }
            };
            let (sf, mixer) = first_doc_idx
                .and_then(|i| docs.get(i))
                .map(|doc| {
                    (
                        doc.data.project_file.sf_channel_overrides.clone(),
                        Some(doc.mixer.clone()),
                    )
                })
                .unwrap_or_default();
            (model, sf, mixer)
        };
        self.save_generated_partition(model, sf, mixer, &path);
    }

    /// 正常关闭标签或拖出新窗口后解除会话挂接（不删除会话来源记录）。
    pub(crate) fn detach_song_session_doc(&mut self, doc_id: u64) {
        let detached = self
            .song_sessions
            .session
            .as_mut()
            .and_then(|session| session.unload_by_doc_id(doc_id));
        if detached.is_some() {
            self.persist_song_session();
        }
    }

    /// 工作区切页时同步会话活动目标：只有已加载分区能被激活，不回退。
    pub(crate) fn sync_song_session_active_from_workspace(&mut self) {
        let Some(session) = self.song_sessions.session.as_mut() else {
            return;
        };
        let active_doc_id = self
            .docs
            .workspace()
            .active_doc
            .and_then(|i| self.docs.workspace().documents.get(i))
            .map(|d| d.doc_id);
        let matching = active_doc_id.and_then(|doc_id| {
            session
                .sources()
                .iter()
                .find(|s| session.loaded_doc_id(&s.instance_id) == Some(doc_id))
                .map(|s| s.instance_id.clone())
        });
        let changed = match matching {
            Some(instance_id) => {
                if session.active_instance_id() == Some(instance_id.as_str()) {
                    false
                } else {
                    session.activate(&instance_id).is_ok()
                }
            }
            None => {
                let had = session.active_instance_id().is_some();
                session.clear_active();
                had
            }
        };
        if changed {
            self.persist_song_session();
        }
    }

    pub(crate) fn show_song_session_dialogs(&mut self, ctx: &egui::Context) {
        let mut open = self.song_sessions.dialog_open;
        let session_name = self
            .song_sessions
            .session
            .as_ref()
            .map(|s| s.record.name.clone());
        let mut name_draft = self.song_sessions.name_draft.clone();

        let sources: Vec<SourceRow> = match self.song_sessions.session.as_ref() {
            Some(session) => session
                .sources()
                .iter()
                .map(|source| {
                    let status = session.source_status(&source.instance_id);
                    let (loaded, disk) = match status {
                        Some(SongSourceStatus::Loaded { disk, .. }) => (true, disk),
                        Some(SongSourceStatus::Unloaded { disk }) => (false, disk),
                        None => (false, SourceDiskState::Missing),
                    };
                    SourceRow {
                        instance_id: source.instance_id.clone(),
                        name: source.display_name.clone(),
                        loaded,
                        active: session.active_instance_id() == Some(source.instance_id.as_str()),
                        disk,
                        track_count: source.summary.track_count,
                    }
                })
                .collect(),
            None => Vec::new(),
        };

        let history: Vec<HistoryRow> = self
            .settings
            .audio()
            .song_sessions
            .iter()
            .map(|record| HistoryRow {
                session_id: record.session_id.clone(),
                name: if record.name.trim().is_empty() {
                    t!("song_session.default_name").to_string()
                } else {
                    record.name.clone()
                },
                detail: t!(
                    "song_session.history_detail",
                    n = record.sources.len(),
                    time = crate::chrome::recent_files::format_opened_at(record.opened_at_unix)
                )
                .to_string(),
            })
            .collect();

        let action = crate::dialogs::song_session::show_viewport(
            ctx,
            &mut open,
            session_name.as_deref(),
            &mut name_draft,
            &sources,
            &history,
        );
        self.song_sessions.dialog_open = open;
        self.song_sessions.name_draft = name_draft.clone();

        // 名称编辑先写回当前会话；仅在动作/关闭时落盘，避免逐字写设置。
        let mut name_changed = false;
        if let Some(session) = self.song_sessions.session.as_mut() {
            let trimmed = name_draft.trim();
            if !trimmed.is_empty() && session.record.name != trimmed {
                session.record.name = trimmed.to_string();
                name_changed = true;
            }
        }

        match action {
            Action::None => {}
            Action::Close => {
                if name_changed {
                    self.persist_song_session();
                }
            }
            Action::NewSession => self.create_song_session(),
            Action::OpenHistory(id) => self.open_song_session_from_history(&id),
            Action::RemoveHistory(id) => {
                self.settings.audio_mut().remove_song_session(&id);
                self.settings.audio_mut().save();
            }
            Action::AddSources => {
                self.add_song_sources_dialog();
            }
            Action::Load(id) => self.load_song_source(&id),
            Action::Unload(id) => {
                if name_changed {
                    self.persist_song_session();
                }
                self.request_unload_song_source(&id);
            }
            Action::Activate(id) => {
                if name_changed {
                    self.persist_song_session();
                }
                self.activate_song_source(&id);
            }
            Action::RemoveSource(id) => self.remove_song_source(&id),
            Action::Relocate(id) => self.relocate_song_source_dialog(&id),
            Action::MergeSources => {
                if name_changed {
                    self.persist_song_session();
                }
                self.merge_loaded_sources_partition();
            }
            Action::SaveSelectedTracks => {
                if name_changed {
                    self.persist_song_session();
                }
                self.save_selected_tracks_partition();
            }
            Action::ComposeExport => {
                if name_changed {
                    self.persist_song_session();
                }
                self.request_compose_export(ctx, ComposeTarget::Midi);
            }
            Action::ComposeAudio => {
                if name_changed {
                    self.persist_song_session();
                }
                self.request_compose_export(ctx, ComposeTarget::Audio);
            }
        }

        // 卸载确认窗口（独立于主会话窗口）。
        let pending = self.song_sessions.pending_unload.clone();
        match crate::dialogs::song_session::show_unload_viewport(ctx, pending.as_ref()) {
            UnloadAction::None => {}
            UnloadAction::Cancel => {
                self.song_sessions.pending_unload = None;
            }
            UnloadAction::Unload | UnloadAction::DiscardAndUnload => {
                if let Some(pending) = pending {
                    self.unload_song_source_now(&pending);
                }
            }
            UnloadAction::SaveAndUnload => {
                if let Some(pending) = pending {
                    self.song_sessions.pending_unload = None;
                    self.save_and_unload_song_source(pending);
                }
            }
        }

        // 合成导出确认窗口（确认后才临时读取来源）。
        match crate::dialogs::song_compose_confirm::show_viewport(
            ctx,
            self.song_sessions.pending_compose.as_mut(),
        ) {
            crate::dialogs::song_compose_confirm::Action::None => {}
            crate::dialogs::song_compose_confirm::Action::Cancel => {
                self.song_sessions.pending_compose = None;
            }
            crate::dialogs::song_compose_confirm::Action::Confirm => {
                if let Some(pending) = self.song_sessions.pending_compose.take() {
                    self.start_compose_export(pending);
                }
            }
        }
    }

    pub(crate) fn finish_saved_unload(&mut self, session_id: &str, instance_id: &str, doc_id: u64) {
        let pending = PendingSessionUnload {
            session_id: session_id.to_string(),
            instance_id: instance_id.to_string(),
            doc_id,
            dirty: false,
        };
        self.unload_song_source_now(&pending);
    }
}

/// 按来源分轨文件名：`<basename>.stem001.wav` 起，按来源顺序从 001 编号。
fn compose_stem_path(base: &std::path::Path, index: usize, total: usize) -> std::path::PathBuf {
    let stem = base
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("audio");
    let width = total.max(1).to_string().len().max(3);
    base.with_file_name(format!("{stem}.stem{:0width$}.wav", index + 1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use yinhe_editor_core::song_session::SongSessionRecord;

    #[test]
    fn compose_stem_paths_are_derived_from_base_with_fixed_width() {
        let base = std::path::Path::new("/tmp/作品.wav");
        assert_eq!(
            compose_stem_path(base, 0, 2),
            std::path::PathBuf::from("/tmp/作品.stem001.wav")
        );
        assert_eq!(
            compose_stem_path(base, 9, 12),
            std::path::PathBuf::from("/tmp/作品.stem010.wav")
        );
        assert_eq!(
            compose_stem_path(std::path::Path::new("/tmp/noext"), 0, 1),
            std::path::PathBuf::from("/tmp/noext.stem001.wav")
        );
    }

    #[test]
    fn pending_record_helpers_are_pure() {
        let mut record = SongSessionRecord::new("测试", SongTimelineSnapshot::default());
        record.sources.clear();
        assert!(yinhe_editor_core::song_session::validate_session_record(&record).is_ok());
    }

    #[test]
    fn extracted_sources_roundtrip_and_render_combined_wav() {
        use std::collections::BTreeSet;
        use std::sync::Arc;

        use yinhe_audio::export::WavBitDepth;
        use yinhe_audio::offline_render::{
            OfflineAudioRenderOptions, OfflineAudioSource, render_session_mix_to_wav,
            resolve_model_sf_configs,
        };
        use yinhe_core::NoteEvent;
        use yinhe_editor_core::audio_export_preflight::{
            SessionAudioExportMode, SessionAudioExportOptions, SessionAudioSource,
            preflight_session_audio_export,
        };
        use yinhe_editor_core::partition_ops::extract_tracks;

        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "yinhe-session-audio-test-{}-{unique}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let wav_bytes =
            yinhe_audio::encode_wav_bytes(&vec![0.25f32; 4_800], &vec![0.25f32; 4_800], 48_000)
                .unwrap();
        std::fs::write(dir.join("tone.wav"), wav_bytes).unwrap();
        let sfz = dir.join("tone.sfz");
        std::fs::write(&sfz, "<region>\nsample=tone.wav key=60\n").unwrap();

        let mut base = Document::empty();
        {
            let model = Arc::make_mut(&mut base.data.model);
            let track_count = model.tracks.len();
            assert!(track_count >= 3);
            let mut per_track = vec![Vec::new(); track_count];
            per_track[1].push(NoteEvent {
                id: 1,
                start_tick: 0,
                end_tick: 480,
                key: 60,
                velocity: 100,
            });
            per_track[2].push(NoteEvent {
                id: 2,
                start_tick: 0,
                end_tick: 480,
                key: 64,
                velocity: 100,
            });
            model.load_track_notes(per_track);
            model.rebuild();
        }

        let mut paths = Vec::new();
        for track in [1u16, 2u16] {
            let model = extract_tracks(&base.data.model, &BTreeSet::from([track])).unwrap();
            let path = dir.join(format!("source-{track}.yin"));
            let project = yinhe_yin::ProjectFile::from_meta(&model.meta);
            let mapping = yinhe_yin::MappingFile::from_tracks(&model.tracks);
            yinhe_yin::save_yin_with_files(&model, &path, &project, &mapping, Some(&base.mixer))
                .unwrap();
            paths.push(path);
        }

        let mut docs = Vec::new();
        for path in &paths {
            let (model, sf, mapping, mixer, _cover) =
                yinhe_yin::load_yin_with_sf_progress(path, |_| {}).unwrap();
            let project_file = yinhe_yin::ProjectFile::from_meta(&model.meta);
            let mut doc = Document::from_model(
                path.to_string_lossy().as_ref(),
                model,
                QuantizePreset::default(),
                QuantizePreset::default(),
                project_file,
                mapping,
                mixer,
            )
            .unwrap();
            doc.apply_sf_overrides(&sf.overrides);
            docs.push(doc);
        }

        let refs: Vec<SessionAudioSource<'_>> = docs
            .iter()
            .map(|doc| SessionAudioSource {
                model: &doc.data.model,
                mixer: &doc.mixer,
                alignment_origin: 0,
            })
            .collect();
        let preflight = preflight_session_audio_export(
            SessionAudioExportMode::WholeMix,
            &refs,
            &SessionAudioExportOptions {
                shared_mixer_verified: true,
                renderer_available: true,
                ..Default::default()
            },
        );
        assert!(
            preflight.passes(),
            "独立路由来源应通过预检：{}",
            preflight.blocker_text()
        );

        let sfz_str = sfz.to_string_lossy().to_string();
        let offline_sources: Vec<OfflineAudioSource> = docs
            .iter()
            .map(|doc| {
                let overrides: Vec<(u8, Vec<String>)> = doc
                    .edit
                    .project_sf
                    .overrides
                    .iter()
                    .map(|(channel, entries)| {
                        (
                            *channel,
                            entries
                                .iter()
                                .filter(|e| e.enabled)
                                .map(|e| e.path.clone())
                                .collect(),
                        )
                    })
                    .collect();
                OfflineAudioSource {
                    model: Arc::clone(&doc.data.model),
                    mixer: doc.mixer.clone(),
                    sf_configs: resolve_model_sf_configs(
                        &doc.data.model,
                        &overrides,
                        std::slice::from_ref(&sfz_str),
                        None,
                    ),
                    alignment_origin: 0,
                }
            })
            .collect();
        let out = dir.join("mix.wav");
        render_session_mix_to_wav(
            &offline_sources,
            &out,
            OfflineAudioRenderOptions {
                sample_rate: 48_000,
                bit_depth: WavBitDepth::Bit16,
            },
            |_| {},
            Arc::new(std::sync::atomic::AtomicBool::new(false)),
        )
        .unwrap();
        let decoded = yinhe_audio::decode_audio(&std::fs::read(&out).unwrap(), 48_000).unwrap();
        let peak = decoded
            .left
            .iter()
            .chain(decoded.right.iter())
            .fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(decoded.frames > 1_000);
        assert!(peak > 0.01, "合成 WAV 应含两来源内容：peak={peak}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
