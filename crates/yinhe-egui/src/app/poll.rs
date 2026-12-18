use crate::app::App;
use crate::file_loader::LoadResult;
use crate::widgets::toast::model::toast_text;
use rust_i18n::t;
use yinhe_editor_core::document::Document;
use yinhe_editor_core::quantize::QuantizePreset;
use yinhe_editor_core::track_analysis_overrides::{
    TrackAnalysisProjectIdentity, reconcile_project_overrides,
    restamp_project_overrides_after_save, set_project_override,
};

impl App {
    /// Poll all async operations: file loading, save completion, export completion.
    pub(in crate::app) fn poll_async_operations(&mut self) {
        // 插件输出拓扑：restart / I/O rescan 后重查一次。
        // 音频素材：后台解码轮询（无素材时开销可忽略）。
        self.poll_audio_library();
        // 录音：引擎丢失（切设备/关工程）时停止，避免输入流悬空。
        self.poll_audio_recording();

        // Poll async file loading
        match self.jobs.file_loader.poll_loading() {
            LoadResult::ModelLoaded {
                path,
                archive_path,
                model,
            } => {
                let (quantize_arrange, quantize_pianoroll) = self
                    .docs
                    .workspace_mut()
                    .active_doc
                    .and_then(|idx| self.docs.workspace_mut().documents.get(idx))
                    .map(|doc| (doc.edit.quantize_arrange, doc.edit.quantize_pianoroll))
                    .unwrap_or((QuantizePreset::Auto, QuantizePreset::Auto));
                match Document::from_model(
                    &path,
                    *model,
                    quantize_arrange,
                    quantize_pianoroll,
                    yinhe_yin::ProjectFile::default(),
                    yinhe_yin::MappingFile::default(),
                    None,
                ) {
                    Ok(mut doc) => {
                        doc.sync_track_caches_with_conductor_color(
                            crate::theme::conductor_color_f32(),
                        );
                        doc.mark_loaded(); // Loaded from file, not a fresh empty doc
                        // 重叠开关是全局设置：打开工程沿用当前持久化值。
                        doc.edit.allow_overlapping_notes =
                            self.settings.audio_mut().file_tasks.allow_overlapping_notes;
                        doc.edit.overlap_blocked_behavior = self
                            .settings
                            .audio_mut()
                            .file_tasks
                            .overlap_blocked_behavior;
                        // 仅首次启动的 Untitled（未修改且无 file_path）被替换，
                        // 避免另开一个空标签页；替换与否记在 pending 里由
                        // 激活时执行（见 poll_pending_doc_activate）。
                        let replace_untitled = self.should_replace_initial_untitled();
                        let insert_idx = self.docs.workspace_mut().documents.len();
                        self.docs.workspace_mut().documents.push(doc);
                        yinhe_memtrace::perf_probe::mark_commit();
                        self.restore_profile_racks(insert_idx);
                        // 音频就绪前不切换显示：保证"看到音符即可立即播放"，
                        // 避免用户看到 MIDI 就点播放而音频初始化还在跑。
                        // 不在这里 teardown：下一帧 `rebuild_audio_if_needed`
                        // 会先尝试 `try_adopt_engine`（设置/布局/音色库覆盖时
                        // 复用现有引擎，不重开流、不重传采样），不满足才拆建。
                        // 打开成功 → 记录到「最近修改的文件」
                        // 压缩包内文件记录外层压缩包路径，避免内部 entry 名（相对路径）导致「找不到文件」
                        let recent = archive_path.as_deref().unwrap_or(&path);
                        if self.settings.audio_mut().push_recent_file(recent) {
                            self.settings.audio_mut().save();
                        }
                        let fname = std::path::Path::new(&path)
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or(&path);
                        // 完成卡 detail 覆盖为加载耗时
                        let detail = self
                            .jobs
                            .file_loader
                            .load_elapsed()
                            .map(format_load_duration);
                        self.audio.state.pending_doc_activate =
                            Some(crate::app::audio_state::PendingDocActivate {
                                idx: insert_idx,
                                replace_untitled,
                                file_name: fname.to_string(),
                                detail,
                            });
                    }
                    Err(msg) => {
                        self.platform.notifications.finish_progress(
                            crate::widgets::toast::LOADING_PROGRESS_ID,
                            crate::widgets::toast::ProgressOutcome::Failed,
                            toast_text!("toast.open_failed"),
                            msg,
                            None,
                        );
                    }
                }
            }
            LoadResult::ModelFromYin {
                path,
                model,
                file_name,
                sf,
                mapping,
                mixer,
                cover,
            } => {
                let (quantize_arrange, quantize_pianoroll) = self
                    .docs
                    .workspace_mut()
                    .active_doc
                    .and_then(|idx| self.docs.workspace_mut().documents.get(idx))
                    .map(|doc| (doc.edit.quantize_arrange, doc.edit.quantize_pianoroll))
                    .unwrap_or((QuantizePreset::Auto, QuantizePreset::Auto));
                let mut project_file = yinhe_yin::ProjectFile::from_meta(&model.meta);
                project_file.cover = cover;
                let result = Document::from_model(
                    &path,
                    *model,
                    quantize_arrange,
                    quantize_pianoroll,
                    project_file,
                    mapping,
                    mixer.map(|m| *m),
                )
                .ok()
                .map(|mut d| {
                    d.sync_track_caches_with_conductor_color(crate::theme::conductor_color_f32());
                    // 拖出新窗口产生的 temp 工程：不绑定 file_path，视为未保存
                    // （Cmd+S 弹另存为、关窗弹确认），避免用户把编辑静默写进 /tmp。
                    if is_detached_temp_path(&path) {
                        d.file_path = None;
                    } else {
                        d.file_path = Some(path.clone());
                    }
                    d.mark_loaded(); // Loaded from file, not a fresh empty doc
                    d.edit.allow_overlapping_notes =
                        self.settings.audio_mut().file_tasks.allow_overlapping_notes;
                    d.edit.overlap_blocked_behavior = self
                        .settings
                        .audio_mut()
                        .file_tasks
                        .overlap_blocked_behavior;
                    d.apply_sf_overrides(&sf.overrides);
                    d.sync_sf_overrides_to_project_file();

                    d
                });
                if let Some(doc) = result {
                    // 自动保存恢复：先取出条目，**push 之后**再作用到恢复文档
                    // （此前在 push 前调用，会误改当时 active 的旧文档）。
                    let restore = self.take_restore_entry(&path);
                    let is_restored = restore.is_some();
                    // 同 ModelLoaded：先登记文档，音频就绪后再激活显示。
                    let replace_untitled = self.should_replace_initial_untitled();
                    let insert_idx = self.docs.workspace_mut().documents.len();
                    let new_doc_id = doc.doc_id;
                    self.docs.workspace_mut().documents.push(doc);
                    yinhe_memtrace::perf_probe::mark_commit();
                    if let Some(entry) = restore {
                        self.apply_restore_to(insert_idx, &entry);
                    }
                    self.restore_profile_racks(insert_idx);
                    // 曲目会话来源加载：文档登记后立即挂接会话（活动目标由后续激活步骤/显式切换维护）。
                    self.finish_pending_session_load(&path, new_doc_id);
                    // 同 ModelLoaded：不在此 teardown，交给下一帧
                    // `rebuild_audio_if_needed`（优先 try_adopt_engine 复用引擎）。
                    // 打开成功 → 记录到「最近修改的文件」
                    // 拖出 temp 不进「最近打开」（路径在 /tmp 下，重开无意义）
                    if !is_restored
                        && !is_detached_temp_path(&path)
                        && self.settings.audio_mut().push_recent_file(&path)
                    {
                        self.settings.audio_mut().save();
                    }
                    // 完成卡 detail 覆盖为加载耗时
                    let detail = self
                        .jobs
                        .file_loader
                        .load_elapsed()
                        .map(format_load_duration);
                    self.audio.state.pending_doc_activate =
                        Some(crate::app::audio_state::PendingDocActivate {
                            idx: insert_idx,
                            replace_untitled,
                            file_name: file_name.clone(),
                            detail,
                        });
                } else {
                    let msg = toast_text!("file_dialog.open_failed", name = file_name);
                    self.platform.notifications.finish_progress(
                        crate::widgets::toast::LOADING_PROGRESS_ID,
                        crate::widgets::toast::ProgressOutcome::Failed,
                        toast_text!("toast.open_failed"),
                        msg,
                        None,
                    );
                }
            }
            LoadResult::MidiSelectionNeeded(request) => {
                self.begin_open_midi_selection(request);
            }
            LoadResult::MidiLoadError(msg) => {
                self.platform.notifications.finish_progress(
                    crate::widgets::toast::LOADING_PROGRESS_ID,
                    crate::widgets::toast::ProgressOutcome::Failed,
                    toast_text!("toast.open_failed"),
                    msg,
                    None,
                );
            }
            LoadResult::ArchiveError(msg) => {
                self.platform.notifications.finish_progress(
                    crate::widgets::toast::LOADING_PROGRESS_ID,
                    crate::widgets::toast::ProgressOutcome::Failed,
                    toast_text!("toast.open_failed"),
                    msg,
                    None,
                );
            }
            // UI 层 poll_loading 已把这两个变体转换为弹框状态（返回 NotReady），
            // 这里实际不会收到，空分支只是保证 match 穷尽。
            LoadResult::ArchivePickerNeeded { .. } | LoadResult::PasswordNeeded { .. } => {}
            LoadResult::NotReady => {}
        }

        // Poll async save completion
        if let Some(rx) = self.jobs.save_rx.take() {
            match rx.try_recv() {
                Ok((doc_id, marker, mixer_revision, path, result)) => {
                    self.jobs.save_rx = None;
                    self.jobs.save_progress_rx = None;
                    let save_started_secs = self
                        .jobs
                        .save_started_at
                        .take()
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|d| d.as_secs())
                        .unwrap_or(u64::MAX);
                    if let Ok(mut s) = self.jobs.save_progress.lock() {
                        *s = None;
                    }
                    match result {
                        Ok(()) => {
                            // 成功：写入路径/文件名 + 按**发起时版本**标记已保存
                            // （保存期间的新编辑保持 dirty，不会丢）。
                            // 文档已关闭时不改任何页：文件已经写到磁盘，但不能再
                            // 按旧下标把「已保存」标到另一页上。
                            let (saved_name, saved_clean, saved_old_path) = if let Some(idx) =
                                self.docs.workspace_mut().index_of_doc(doc_id)
                            {
                                let doc = &mut self.docs.workspace_mut().documents[idx];
                                let old_path = doc.file_path.clone();
                                doc.file_path = Some(path.clone());
                                if let Some(stem) = std::path::Path::new(&path)
                                    .file_stem()
                                    .and_then(|n| n.to_str())
                                {
                                    doc.file_name = stem.to_string();
                                }
                                doc.mark_saved_at(marker, mixer_revision);
                                let name = doc.file_name.clone();
                                let clean = !doc.is_dirty();
                                // 保存期间仍有编辑时保留恢复副本，包括同秒生成的备份。
                                if clean {
                                    self.discard_autosave_saved_before(doc_id, save_started_secs);
                                }
                                (name, clean, Some(old_path))
                            } else {
                                (String::new(), false, None)
                            };
                            let mut settings_changed =
                                self.settings.audio_mut().push_recent_file(&path);
                            if let Some(old_path) = &saved_old_path {
                                // 应用自身保存会刷新源指纹并迁移 Save As 路径，
                                // 避免把本次保存误判为外部源变更而清理人工更正。
                                let audio = self.settings.audio_mut();
                                settings_changed |= restamp_project_overrides_after_save(
                                    &mut audio.track_analysis_overrides,
                                    old_path.as_deref(),
                                    &path,
                                );
                            }
                            if saved_old_path.as_ref().is_some_and(|p| p.is_none())
                                && let Some(entries) =
                                    self.jobs.track_analysis.take_ephemeral_overrides(doc_id)
                            {
                                let identity =
                                    TrackAnalysisProjectIdentity::for_document(doc_id, Some(&path));
                                if identity.persistent {
                                    let audio = self.settings.audio_mut();
                                    for entry in entries {
                                        settings_changed |= set_project_override(
                                            &mut audio.track_analysis_overrides,
                                            &identity,
                                            &entry.track_uuid,
                                            Some(entry.category),
                                        );
                                    }
                                }
                            }
                            if saved_old_path.is_some() {
                                // 保存成功后同时清理已被删除轨道的人工覆盖；
                                // 当前结果窗口若仍打开则把身份切到保存后的路径/指纹。
                                if let Some(idx) = self.docs.workspace().index_of_doc(doc_id) {
                                    let track_uuids: Vec<String> = self
                                        .docs
                                        .workspace()
                                        .documents
                                        .get(idx)
                                        .map(|doc| {
                                            doc.data
                                                .model
                                                .tracks
                                                .iter()
                                                .map(|t| t.uuid.clone())
                                                .collect()
                                        })
                                        .unwrap_or_default();
                                    let identity = TrackAnalysisProjectIdentity::for_document(
                                        doc_id,
                                        Some(&path),
                                    );
                                    let audio = self.settings.audio_mut();
                                    let (_, cleaned) = reconcile_project_overrides(
                                        &mut audio.track_analysis_overrides,
                                        &identity,
                                        &track_uuids,
                                    );
                                    settings_changed |= cleaned;
                                }
                                self.jobs
                                    .track_analysis
                                    .refresh_project_after_save(doc_id, &path);
                            }
                            if settings_changed {
                                self.settings.audio_mut().save();
                            }
                            let saved_file = std::path::Path::new(&path)
                                .file_name()
                                .and_then(|n| n.to_str())
                                .unwrap_or(&saved_name)
                                .to_string();
                            self.platform.notifications.finish_progress(
                                crate::widgets::toast::SAVE_PROGRESS_ID,
                                crate::widgets::toast::ProgressOutcome::Completed,
                                toast_text!("toast.saved_to", name = saved_file),
                                String::new(),
                                None,
                            );
                            // 保存成功才执行延迟动作（关闭/退出等）。
                            // 只推进与本次保存文档对应的动作：保存 A 期间用户关闭
                            // B 时，不能拿 A 的结果去关闭未保存的 B。
                            let pending_matches = self
                                .jobs
                                .pending_unsaved
                                .as_ref()
                                .is_some_and(|p| p.follows_saved_doc(doc_id, saved_clean));
                            if pending_matches {
                                self.execute_pending_file_action();
                            }
                        }
                        Err(e) => {
                            // 失败：不标记已保存、不改路径、不执行延迟动作，
                            // 保留确认弹窗让用户重试/取消（此前失败被当成功，
                            // 可能出现「假保存后退出」丢数据）。
                            self.platform.notifications.finish_progress(
                                crate::widgets::toast::SAVE_PROGRESS_ID,
                                crate::widgets::toast::ProgressOutcome::Failed,
                                toast_text!("toast.save_failed"),
                                e,
                                None,
                            );
                        }
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    // 还在跑：放回状态，下帧再查
                    self.jobs.save_rx = Some(rx);
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.jobs.save_rx = None;
                    self.jobs.save_progress_rx = None;
                    self.jobs.save_started_at = None;
                    if let Ok(mut s) = self.jobs.save_progress.lock() {
                        *s = None;
                    }
                    self.platform.notifications.finish_progress(
                        crate::widgets::toast::SAVE_PROGRESS_ID,
                        crate::widgets::toast::ProgressOutcome::Failed,
                        toast_text!("toast.save_failed"),
                        String::new(),
                        None,
                    );
                }
            }
        } else if let Some(rx) = &self.jobs.save_progress_rx {
            while let Ok(p) = rx.try_recv() {
                if let Ok(mut s) = self.jobs.save_progress.lock() {
                    *s = Some((p.stage, p.fraction));
                }
            }
        }

        // MIDI 导出完成轮询（后台线程；不经过音频引擎，播放不受影响）。
        if self.jobs.is_midi_exporting() {
            let recv = self
                .jobs
                .midi_export
                .rx
                .as_ref()
                .map(std::sync::mpsc::Receiver::try_recv);
            match recv {
                Some(Ok(result)) => {
                    self.jobs.midi_export.running = false;
                    self.jobs.midi_export.rx = None;
                    let path = self.jobs.midi_export.path.clone();
                    let fname = std::path::Path::new(&path)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .map(str::to_string)
                        .unwrap_or_else(|| path.clone());
                    match result {
                        Ok(()) => {
                            let id = self.platform.notifications.finish_progress(
                                crate::widgets::toast::MIDI_EXPORT_PROGRESS_ID,
                                crate::widgets::toast::ProgressOutcome::Completed,
                                toast_text!("toast.midi_export_done"),
                                fname,
                                None,
                            );
                            if !path.is_empty() {
                                self.platform.notifications.set_action_with_icon(
                                    id,
                                    toast_text!("dialog.export.open_folder"),
                                    crate::widgets::toast::model::ToastActionKind::RevealInFolder(
                                        std::path::PathBuf::from(path),
                                    ),
                                    Some(egui_material_icons::icons::ICON_FOLDER_OPEN),
                                );
                            }
                        }
                        Err(e) => {
                            tracing::error!("Failed to export MIDI: {e}");
                            self.platform.notifications.finish_progress(
                                crate::widgets::toast::MIDI_EXPORT_PROGRESS_ID,
                                crate::widgets::toast::ProgressOutcome::Failed,
                                toast_text!("toast.midi_export_failed"),
                                e,
                                None,
                            );
                        }
                    }
                }
                Some(Err(std::sync::mpsc::TryRecvError::Empty)) => {}
                Some(Err(std::sync::mpsc::TryRecvError::Disconnected)) => {
                    self.jobs.midi_export.running = false;
                    self.jobs.midi_export.rx = None;
                    self.platform.notifications.finish_progress(
                        crate::widgets::toast::MIDI_EXPORT_PROGRESS_ID,
                        crate::widgets::toast::ProgressOutcome::Failed,
                        toast_text!("toast.midi_export_failed"),
                        toast_text!("toast.export_thread_exited"),
                        None,
                    );
                }
                None => {}
            }
        }

        // LC 冻结完成轮询：写回工程素材与节点 freeze。
        self.poll_lc_freeze();

        // 导出完成轮询（复用实时引擎，含混音台/PDC）：
        // `progress.finished` 置位即收尾（取消/失败/成功三态）。
        if self.jobs.is_exporting() {
            let finished = self.jobs.export.progress.lock().ok().and_then(|p| {
                p.finished.then(|| {
                    (
                        p.error.clone(),
                        p.overall_speed,
                        p.started_at
                            .map(|t| t.elapsed().as_secs_f64())
                            .unwrap_or(0.0),
                    )
                })
            });
            if let Some((error, speed, elapsed)) = finished {
                self.jobs.export.running = false;
                let out_path = self.jobs.export.last_output_path.clone();
                let cancelled = self
                    .jobs
                    .export
                    .cancel
                    .load(std::sync::atomic::Ordering::Relaxed);
                let fname = out_path
                    .as_deref()
                    .and_then(|p| std::path::Path::new(p).file_name())
                    .and_then(|n| n.to_str())
                    .map(str::to_string)
                    .unwrap_or_else(|| t!("toast.export_label").to_string());
                if cancelled {
                    // 中止：转“已中止”卡（清理暂停 flag，下次导出开始时亦会复位）。
                    self.jobs
                        .export
                        .pause
                        .store(false, std::sync::atomic::Ordering::Relaxed);
                    let aborted = self.platform.notifications.finish_progress(
                        crate::widgets::toast::EXPORT_PROGRESS_ID,
                        crate::widgets::toast::ProgressOutcome::Aborted,
                        toast_text!("toast.export_aborted"),
                        fname,
                        None,
                    );
                    if let Some(p) = out_path {
                        self.platform.notifications.set_action_with_icon(
                            aborted,
                            toast_text!("dialog.export.open_folder"),
                            crate::widgets::toast::model::ToastActionKind::RevealInFolder(
                                std::path::PathBuf::from(p),
                            ),
                            Some(egui_material_icons::icons::ICON_FOLDER_OPEN),
                        );
                    }
                } else if let Some(e) = error {
                    self.platform.notifications.finish_progress(
                        crate::widgets::toast::EXPORT_PROGRESS_ID,
                        crate::widgets::toast::ProgressOutcome::Failed,
                        toast_text!("toast.export_failed"),
                        e,
                        None,
                    );
                } else {
                    let tag_encoding = self.settings.audio().file_tasks.midi_export_encoding;
                    if let Some((path, info)) = self.jobs.export.tags.take()
                        && let Err(e) = yinhe_audio::export::write_wav_info_tags(
                            std::path::Path::new(&path),
                            &info,
                            tag_encoding,
                        )
                    {
                        tracing::warn!("写入 WAV 元数据失败: {e}");
                    }
                    let acted = self.platform.notifications.finish_progress(
                        crate::widgets::toast::EXPORT_PROGRESS_ID,
                        crate::widgets::toast::ProgressOutcome::Completed,
                        toast_text!("toast.export_done"),
                        format!("{} ({:.1}s, {:.2}x)", fname, elapsed, speed),
                        None,
                    );
                    if let Some(p) = out_path {
                        self.platform.notifications.set_action_with_icon(
                            acted,
                            toast_text!("dialog.export.open_folder"),
                            crate::widgets::toast::model::ToastActionKind::RevealInFolder(
                                std::path::PathBuf::from(p),
                            ),
                            Some(egui_material_icons::icons::ICON_FOLDER_OPEN),
                        );
                    }
                }
            }
        }

        // Poll async PPQ rescale completion
        self.poll_rescale_completion();
    }

    /// Sync `automation_event_density` to the audio engine when it changes.
    pub(in crate::app) fn sync_automation_density(&mut self) {
        let density = self.settings.audio_mut().automation_event_density;
        if density != self.last_automation_density {
            self.last_automation_density = density;
            if let Some(audio) = &self.audio.state.handle {
                audio
                    .handle
                    .send(yinhe_audio::AudioCommand::SetAutomationDensity { density });
            }
        }
    }

    /// Refresh system resource monitoring (CPU, memory) if enough time has elapsed.
    /// 音频就绪后激活"加载完成"的文档（延迟显示）：切换标签页 + 弹完成 toast。
    /// 音频初始化（GpuSynth/采样上传/管线预热）完成前，音符不显示、完成
    /// 提示不弹——保证用户看到音符时点播放能立即响应。
    pub(crate) fn poll_pending_doc_activate(&mut self) {
        let Some(pending) = self.audio.state.pending_doc_activate.take() else {
            return;
        };
        let ready = self
            .audio
            .state
            .handle
            .as_ref()
            .is_some_and(|a| a.handle.audio_ready());
        if !ready {
            // 未就绪：放回，下一帧再看（进度条仍在"初始化音频"）。
            self.audio.state.pending_doc_activate = Some(pending);
            return;
        }

        if pending.replace_untitled && pending.idx > 0 {
            // 替换初始 Untitled：删除 index 0，新文档前移一位。
            self.docs.workspace_mut().documents.remove(0);
            if !self.mix_host.mixer_racks.is_empty() {
                self.mix_host.mixer_racks.remove(0);
            }
            if !self.mix_host.instrument_racks.is_empty() {
                self.mix_host.instrument_racks.remove(0);
            }
            let new_idx = pending.idx - 1;
            self.docs.workspace_mut().active_doc = Some(new_idx);
            // 音频已绑定同一文档（rebuild_audio_if_needed 用的 pending idx），
            // 索引前移后同步，避免误判"文档切换"触发重建。
            self.audio.state.active_doc = Some(new_idx);
        } else {
            self.docs.workspace_mut().active_doc = Some(pending.idx);
        }
        // 替换路径下 active_doc 数值可能不变（0→0），main_loop 的 switch
        // 检测不到：主动清 cull，避免旧文档空 buffer 状态让新工程首帧走错。
        self.invalidate_cull_state();
        // 完成 toast 延迟到这里：真正可播放时才宣布"加载完成"。
        self.platform.notifications.finish_progress(
            crate::widgets::toast::LOADING_PROGRESS_ID,
            crate::widgets::toast::ProgressOutcome::Completed,
            toast_text!("toast.load_done"),
            pending.file_name,
            pending.detail,
        );
    }

    pub(crate) fn refresh_system_stats(&mut self) {
        self.sys_monitor.refresh_if_needed();
    }
}

/// 加载耗时文案：不足一分钟省略“分”，不足一秒省略“秒”。
/// 例：2分15秒321毫秒 / 15秒321毫秒 / 321毫秒。
pub(crate) fn format_load_duration(d: std::time::Duration) -> String {
    let total_ms = d.as_millis();
    let mins = total_ms / 60_000;
    let secs = (total_ms % 60_000) / 1_000;
    let ms = total_ms % 1_000;
    if mins > 0 {
        format!("加载时间：{}分{}秒{}毫秒", mins, secs, ms)
    } else if secs > 0 {
        format!("加载时间：{}秒{}毫秒", secs, ms)
    } else {
        format!("加载时间：{}毫秒", ms)
    }
}

/// 判断路径是否为「拖出新窗口」产生的 temp 工程
/// （命名约定见 `App::detach_tab_to_new_window`；uuid 后缀保证不会撞名）。
fn is_detached_temp_path(path: &str) -> bool {
    std::path::Path::new(path)
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.starts_with("yinhe-detached-") && n.ends_with(".yin"))
}

#[cfg(test)]
mod tests {
    use super::format_load_duration;

    #[test]
    fn load_duration_omits_leading_units() {
        assert_eq!(
            format_load_duration(std::time::Duration::from_millis(135_321)),
            "加载时间：2分15秒321毫秒"
        );
        assert_eq!(
            format_load_duration(std::time::Duration::from_millis(15_321)),
            "加载时间：15秒321毫秒"
        );
        assert_eq!(
            format_load_duration(std::time::Duration::from_millis(321)),
            "加载时间：321毫秒"
        );
        assert_eq!(
            format_load_duration(std::time::Duration::from_millis(0)),
            "加载时间：0毫秒"
        );
    }
}
