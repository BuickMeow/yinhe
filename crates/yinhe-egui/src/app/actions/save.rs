//! 保存快照、后台保存与 MIDI / 音频导出。

use crate::widgets::toast::model::toast_text;
use std::sync::mpsc;

use eframe::egui;
use rust_i18n::t;
use yinhe_editor_core::audio_settings::FileDialogKind;

use crate::app::App;

/// 另存为取消时的补偿动作（退出队列据此取消退出）。
type SaveAsCancel = Box<dyn FnOnce(&mut App)>;

/// 离线保存所需的文档快照（用户保存与自动保存共用）。
/// 抓取后不再借用 `App`，可整体移动到后台线程。
pub(crate) struct SaveSnapshot {
    pub model: std::sync::Arc<yinhe_core::YinModel>,
    pub project_file: yinhe_yin::ProjectFile,
    pub mapping_file: yinhe_yin::MappingFile,
    pub mixer: yinhe_mixer::MixerParams,
}

impl App {
    /// 保存前把编辑态同步进 model/project_file，并抓取可离线保存的快照。
    /// 保存线程只持有快照，不再借用 `self`；保存与自动保存共用。
    pub(crate) fn take_save_snapshot(
        &mut self,
        idx: usize,
        sync_plugin_state: bool,
    ) -> SaveSnapshot {
        let doc = &mut self.docs.workspace_mut().documents[idx];
        doc.sync_overrides_to_model();
        doc.data.sync_project_file();
        doc.data.sync_mapping_file();
        doc.sync_sf_overrides_to_project_file();

        // 插件实例不是 Send（CLAP/VST3 带原生窗口/COM 对象），无法搬到后台线程；
        // 自动保存跳过这一步，避免每 5 分钟在主线程逐个插件调 save_state。
        // 手工保存仍然同步，保证插件状态落盘。
        if sync_plugin_state {
            // 混音台插件：保存前把实例的 CLAP state 写回 InsertRef（旁通标志同步）。
            if let Some(rack) = self.mix_host.mixer_racks.get_mut(idx) {
                rack.sync_states_to(&mut self.docs.workspace_mut().documents[idx].mixer);
            }
            // 乐器插件：同样把实例 state 写回 mixer.racks[channel].instruments。
            if let Some(irack) = self.mix_host.instrument_racks.get_mut(idx) {
                irack.sync_states_to(&mut self.docs.workspace_mut().documents[idx].mixer);
            }
        }
        let doc = &self.docs.workspace_mut().documents[idx];
        SaveSnapshot {
            model: doc.data.model.clone(),
            project_file: doc.data.project_file.clone(),
            mapping_file: doc.data.mapping_file.clone(),
            mixer: doc.mixer.clone(),
        }
    }

    /// Spawn a background thread to save the project.
    pub(crate) fn save_project_async(&mut self, idx: usize, path: String) {
        self.save_project_async_inner(idx, path, false);
    }

    /// 另存恢复副本：快照清除损坏标记后写新路径，原文档在保存成功前保持保护。
    pub(crate) fn save_recovery_copy_async(&mut self, idx: usize, path: String) {
        self.save_project_async_inner(idx, path, true);
    }

    fn save_project_async_inner(&mut self, idx: usize, path: String, recovery: bool) {
        // 同一时刻只允许一个保存任务：否则两个后台线程会同时写同一路径，
        // 且 `jobs.save_rx` 会被后来的覆盖，前一次结果丢失、脏标记错乱。
        if self.jobs.is_saving() {
            tracing::warn!("[save] 上一次保存尚未完成，忽略本次请求: {path}");
            return;
        }
        let mut snap = self.take_save_snapshot(idx, true);
        if recovery {
            // 损坏区域段没有可用区域数据；副本只保存其余已加载内容。
            // 只改快照，不提前清除原文档的 mirinae_load_error 保护。
            std::sync::Arc::make_mut(&mut snap.model).mirinae_load_error = None;
        }
        let path_for_thread = path.clone();
        // 发起时的状态标记：保存期间的新编辑不应被误标为已保存
        let (doc_id, saved_marker, saved_mixer_revision) = self
            .docs
            .workspace_mut()
            .documents
            .get(idx)
            .map(|d| (d.doc_id, d.undo_marker(), d.mixer_revision))
            .unwrap_or((0, None, 0));

        let (tx, rx) = mpsc::channel();
        let (progress_tx, progress_rx) = mpsc::channel();
        let pause = self.jobs.save_pause.clone();
        pause.store(false, std::sync::atomic::Ordering::Relaxed);
        std::thread::spawn(move || {
            let result = yinhe_yin::save_yin_with_files_progress(
                &snap.model,
                &path_for_thread,
                &snap.project_file,
                &snap.mapping_file,
                Some(&snap.mixer),
                |p| {
                    while pause.load(std::sync::atomic::Ordering::Relaxed) {
                        std::thread::sleep(std::time::Duration::from_millis(20));
                    }
                    let _ = progress_tx.send(p);
                },
            );
            let storage_full = result.as_ref().is_err_and(|e| e.is_storage_full());
            let result = result.map_err(|e| e.to_string());
            if let Err(e) = &result {
                tracing::error!("Failed to save project: {}", e);
            }
            // 回传 (目标文档 doc_id, 版本快照, 路径, 磁盘满, 结果)：失败不得标记已保存/
            // 不得改路径/不得执行延迟动作（此前失败被当成功，可能丢数据）。
            let _ = tx.send((
                doc_id,
                saved_marker,
                saved_mixer_revision,
                path_for_thread,
                storage_full,
                result,
            ));
        });

        self.jobs.save_rx = Some(rx);
        self.jobs.save_progress_rx = Some(progress_rx);
        self.jobs.save_started_at = Some(std::time::SystemTime::now());
    }

    pub(crate) fn save_as_dialog(&mut self) {
        if let Some(idx) = self.docs.workspace_mut().active_doc {
            self.save_as_dialog_for(idx);
        }
    }

    /// 另存为（指定文档；未保存确认弹窗的目标可能是非 active 文档）。
    /// 路径/文件名在**保存成功后**才写入（见 poll 的保存完成处理）。
    ///
    /// 对话框走非阻塞 sheet：这里立即返回，选定路径后在主循环回调里发起保存；
    /// 取消时保持原状态（未保存确认弹窗会继续显示）。
    pub(crate) fn save_as_dialog_for(&mut self, idx: usize) {
        self.begin_save_as(idx, None);
    }

    /// 退出队列里的另存为：取消对话框即取消退出（清掉等待推进的动作）。
    pub(crate) fn save_as_dialog_for_exit(&mut self, idx: usize) {
        self.begin_save_as(
            idx,
            Some(Box::new(|app| {
                app.jobs.pending_unsaved = None;
                app.cancel_exit();
            })),
        );
    }

    fn begin_save_as(&mut self, idx: usize, on_cancel: Option<SaveAsCancel>) {
        let Some(doc_id) = self
            .docs
            .workspace()
            .documents
            .get(idx)
            .map(|doc| doc.doc_id)
        else {
            if let Some(on_cancel) = on_cancel {
                on_cancel(self);
            }
            return;
        };
        let default_name = match self.docs.workspace().documents.get(idx) {
            Some(doc) => format!("{}.yin", doc.file_name),
            None => t!("file_dialog.untitled").to_string(),
        };
        let dialog =
            crate::file_dialog::dialog(self.settings.audio_mut(), FileDialogKind::SaveProject)
                .add_filter(t!("file_dialog.yinhe_project").as_ref(), &["yin"])
                .set_file_name(&default_name);
        self.begin_file_dialog(
            move || crate::file_dialog::single(dialog.save_file()),
            move |app, answer| {
                if let Some(path) = answer.into_single() {
                    let mut path_str = path.to_string_lossy().to_string();
                    // Ensure .yin extension
                    if !path_str.ends_with(".yin") {
                        path_str.push_str(".yin");
                    }
                    if let Some(idx) = app.docs.workspace_mut().index_of_doc(doc_id) {
                        app.save_project_async(idx, path_str);
                        return;
                    }
                }
                // 取消，或对话框期间目标文档已不存在：交给调用方处理。
                if let Some(on_cancel) = on_cancel {
                    on_cancel(app);
                }
            },
        );
    }

    /// 损坏区域段工程的「另存恢复副本」：默认新文件名，禁止覆盖原工程路径。
    pub(crate) fn save_recovery_copy_dialog_for(&mut self, doc_id: u64) {
        let Some(idx) = self.docs.workspace().index_of_doc(doc_id) else {
            return;
        };
        let doc = &self.docs.workspace().documents[idx];
        let original_path = doc.file_path.clone();
        let stem = std::path::Path::new(&doc.file_name)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(doc.file_name.as_str())
            .to_string();
        let mut default_name = t!(
            "dialog.mirinae_recovery.copy_file_name",
            name = stem.as_str()
        )
        .to_string();
        if !default_name.ends_with(".yin") {
            default_name.push_str(".yin");
        }
        let dialog =
            crate::file_dialog::dialog(self.settings.audio_mut(), FileDialogKind::SaveProject)
                .add_filter(t!("file_dialog.yinhe_project").as_ref(), &["yin"])
                .set_file_name(&default_name);
        self.begin_file_dialog(
            move || crate::file_dialog::single(dialog.save_file()),
            move |app, answer| {
                let Some(path) = answer.into_single() else {
                    return;
                };
                let mut path_str = path.to_string_lossy().to_string();
                if !path_str.ends_with(".yin") {
                    path_str.push_str(".yin");
                }
                if let Some(original) = original_path.as_deref()
                    && same_file_path(&path_str, original)
                {
                    app.show_error(
                        toast_text!("toast.save_failed"),
                        toast_text!("dialog.mirinae_recovery.same_path"),
                    );
                    return;
                }
                if let Some(idx) = app.docs.workspace_mut().index_of_doc(doc_id) {
                    app.save_recovery_copy_async(idx, path_str);
                }
            },
        );
    }

    /// 当前 MIDI 导出选项（普通导出与合并多工程导出共用）。
    pub(crate) fn current_midi_export_options(&self) -> yinhe_midi::MidiExportOptions {
        yinhe_midi::MidiExportOptions {
            encoding: self.settings.audio().file_tasks.midi_export_encoding,
            rpn_full: self.settings.audio().file_tasks.midi_export_rpn_full,
            curve_interpolate: self
                .settings
                .audio()
                .file_tasks
                .midi_export_curve_interpolate,
            curve_density: self.settings.audio().file_tasks.midi_export_curve_density,
            strip_empty_tracks: self
                .settings
                .audio()
                .file_tasks
                .effective_midi_export_strip_empty_tracks(),
            dedup_overlaps: self.settings.audio().file_tasks.midi_export_dedup_overlaps,
            midi_only_automation: self.midi_only_automation(),
        }
    }

    pub(super) fn export_midi_dialog(&mut self) {
        if self.jobs.is_midi_exporting() {
            return;
        }
        let default_name = if let Some(idx) = self.docs.workspace_mut().active_doc {
            format!("{}.mid", self.docs.workspace_mut().documents[idx].file_name)
        } else {
            t!("file_dialog.export_mid").to_string()
        };
        let dialog =
            crate::file_dialog::dialog(self.settings.audio_mut(), FileDialogKind::ExportMidi)
                .add_filter("MIDI", &["mid", "midi"])
                .set_file_name(&default_name);
        self.begin_file_dialog(
            move || crate::file_dialog::single(dialog.save_file()),
            |app, answer| {
                let Some(path) = answer.into_single() else {
                    return;
                };
                app.start_midi_export(path);
            },
        );
    }

    fn start_midi_export(&mut self, path: std::path::PathBuf) {
        if self.jobs.is_midi_exporting() {
            return;
        }
        let Some(idx) = self.docs.workspace_mut().active_doc else {
            return;
        };
        let path_str = path.to_string_lossy().to_string();
        let model = std::sync::Arc::clone(&self.docs.workspace().documents[idx].data.model);
        let opts = self.current_midi_export_options();
        let live = std::sync::Arc::new(std::sync::Mutex::new(
            crate::app::export_state::MidiExportLive {
                progress: None,
                fraction: None,
            },
        ));
        self.jobs.midi_export.live = std::sync::Arc::clone(&live);
        self.jobs.midi_export.path = path_str;
        let (tx, rx) = mpsc::channel();
        self.jobs.midi_export.rx = Some(rx);
        self.jobs.midi_export.running = true;
        let path_buf = path.clone();
        let pause = self.jobs.midi_export.pause.clone();
        pause.store(false, std::sync::atomic::Ordering::Relaxed);
        let spawned = std::thread::Builder::new()
            .name("midi-export".into())
            .spawn(move || {
                let result = yinhe_memtrace::with_tag(yinhe_memtrace::AllocTag::Midi, || {
                    let control = yinhe_midi::MidiExportControl {
                        cancel: None,
                        pause: Some(pause.as_ref()),
                    };
                    yinhe_midi::write_to_file_with_progress_and_control(
                        &model,
                        &path_buf,
                        &opts,
                        control,
                        |p| {
                            if let Ok(mut l) = live.lock() {
                                l.progress = Some(p);
                            }
                        },
                    )
                })
                .map_err(|e| (e.to_string(), e.is_storage_full()));
                let _ = tx.send(result);
            });
        if let Err(e) = spawned {
            self.jobs.midi_export.running = false;
            self.jobs.midi_export.rx = None;
            self.platform.notifications.error(
                toast_text!("toast.midi_export_failed"),
                toast_text!("toast.export_thread_start_failed", e = e),
            );
        } else {
            self.warn_midi_mix_automation_losses(idx);
        }
    }

    /// 文件菜单「合并导出 MIDI…」：手动多选独立 `.yin`，按选择顺序在内存中
    /// 拼成临时模型后由后台线程写出一份 `.mid`；不修改源工程或当前文档。
    pub(super) fn export_midi_merge_dialog(&mut self) {
        if self.jobs.is_midi_exporting() {
            return;
        }
        let dialog = crate::file_dialog::dialog(self.settings.audio_mut(), FileDialogKind::Open)
            .add_filter(t!("file_dialog.yinhe_project").as_ref(), &["yin"]);
        self.begin_file_dialog(
            move || crate::file_dialog::multiple(dialog.pick_files()),
            |app, answer| {
                let Some(files) = answer.into_multiple() else {
                    return;
                };
                if files.is_empty() {
                    return;
                }
                let default_name = files
                    .first()
                    .and_then(|path| path.file_stem())
                    .and_then(|stem| stem.to_str())
                    .map(|stem| format!("{stem}.mid"))
                    .unwrap_or_else(|| "merged.mid".to_string());
                let dialog = crate::file_dialog::dialog(
                    app.settings.audio_mut(),
                    FileDialogKind::ExportMidi,
                )
                .add_filter("MIDI", &["mid", "midi"])
                .set_file_name(&default_name);
                app.begin_file_dialog(
                    move || crate::file_dialog::single(dialog.save_file()),
                    move |app, answer| {
                        let Some(path) = answer.into_single() else {
                            return;
                        };
                        app.start_midi_merge_export(&files, path);
                    },
                );
            },
        );
    }

    fn start_midi_merge_export(&mut self, files: &[std::path::PathBuf], path: std::path::PathBuf) {
        if self.jobs.is_midi_exporting() {
            return;
        }
        let mut path_str = path.to_string_lossy().to_string();
        if !path_str.ends_with(".mid") && !path_str.ends_with(".midi") {
            path_str.push_str(".mid");
        }
        let paths: Vec<String> = files
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect();
        let opts = self.current_midi_export_options();
        let live = std::sync::Arc::new(std::sync::Mutex::new(
            crate::app::export_state::MidiExportLive {
                progress: None,
                fraction: Some(0.0),
            },
        ));
        self.jobs.midi_export.live = std::sync::Arc::clone(&live);
        self.jobs.midi_export.path = path_str.clone();
        let (tx, rx) = mpsc::channel();
        self.jobs.midi_export.rx = Some(rx);
        self.jobs.midi_export.running = true;
        let path_buf = std::path::PathBuf::from(path_str);
        let pause = self.jobs.midi_export.pause.clone();
        pause.store(false, std::sync::atomic::Ordering::Relaxed);
        let spawned = std::thread::Builder::new()
            .name("midi-merge-export".into())
            .spawn(move || {
                let wait_pause = || {
                    while pause.load(std::sync::atomic::Ordering::Relaxed) {
                        std::thread::sleep(std::time::Duration::from_millis(20));
                    }
                };
                let result = yinhe_memtrace::with_tag(yinhe_memtrace::AllocTag::Midi, || {
                    let merged =
                        yinhe_editor_core::multi_project_midi::load_and_merge_yin_files_for_midi(
                            &paths,
                            |fraction| {
                                wait_pause();
                                if let Ok(mut live) = live.lock() {
                                    live.fraction = Some(fraction.clamp(0.0, 1.0) * 0.35);
                                }
                            },
                        )
                        .map_err(|error| (error.to_string(), false))?;
                    wait_pause();
                    let write_control = yinhe_midi::MidiExportControl {
                        cancel: None,
                        pause: Some(pause.as_ref()),
                    };
                    let result = yinhe_midi::write_to_file_with_progress_and_control(
                        &merged,
                        &path_buf,
                        &opts,
                        write_control,
                        |progress| {
                            if let Ok(mut live) = live.lock() {
                                live.progress = Some(progress);
                                live.fraction =
                                    Some(0.35 + 0.65 * progress.fraction().clamp(0.0, 1.0));
                            }
                        },
                    )
                    .map_err(|error| (error.to_string(), error.is_storage_full()));
                    if result.is_ok()
                        && let Ok(mut live) = live.lock()
                    {
                        live.fraction = Some(1.0);
                    }
                    result
                });
                let _ = tx.send(result);
            });
        if let Err(e) = spawned {
            self.jobs.midi_export.running = false;
            self.jobs.midi_export.rx = None;
            self.platform.notifications.error(
                toast_text!("toast.midi_export_failed"),
                toast_text!("toast.export_thread_start_failed", e = e),
            );
        }
    }

    /// MIDI 导出前提示：混音自动化（MIX 层推子/声像/发送）不是 MIDI 事件，
    /// 导出只写 `track.automation_lanes`。宁可提前说明，也不让用户在 AR 里
    /// 编辑后以为已经导出。
    pub(crate) fn warn_midi_mix_automation_losses(&mut self, idx: usize) {
        let Some(doc) = self.docs.workspace_mut().documents.get(idx) else {
            return;
        };
        let lanes = doc.mixer.automation_lane_count();
        if lanes == 0 {
            return;
        }
        self.platform.notifications.push(
            crate::widgets::toast::ToastKind::Warning,
            toast_text!("toast.midi_export_lossy_title"),
            toast_text!("toast.midi_export_lossy", n = lanes),
        );
    }

    pub(super) fn export_audio_dialog(&mut self, ctx: &egui::Context) {
        if self.docs.workspace_mut().active_doc.is_none() {
            return;
        }

        if self.jobs.is_exporting() {
            return; // already exporting
        }

        // 导出设置改为内部模态：绑定当前窗口与发起导出的文档。
        let Some(doc_id) = self
            .docs
            .workspace()
            .active_doc
            .and_then(|idx| self.docs.workspace().documents.get(idx))
            .map(|doc| doc.doc_id)
        else {
            return;
        };
        self.jobs.export.dialog_owner = ctx.viewport_id();
        self.jobs.export.dialog_doc_id = Some(doc_id);
        self.jobs.export.show_bit_depth = true;
    }

    /// Called after the bit-depth dialog is confirmed.
    /// Opens the file-save dialog and starts the export.
    ///
    /// 含插件链的导出在渲染线程内复用**实时引擎**（insert/乐器/PDC 全量参与）；
    /// GPU 合成器模式仍走独立 GPU 导出线程（不经混音台，不含插件链）。
    pub(crate) fn start_export(&mut self) {
        let idx = match self.docs.workspace_mut().active_doc {
            Some(idx) => idx,
            None => return,
        };

        // 真实计时起点：点击「开始导出」按钮的瞬间（包含后续文件对话框等待）。
        let button_time = std::time::Instant::now();
        let default_name = format!("{}.wav", self.docs.workspace_mut().documents[idx].file_name);
        let dialog =
            crate::file_dialog::dialog(self.settings.audio_mut(), FileDialogKind::ExportAudio)
                .add_filter("WAV", &["wav"])
                .set_file_name(&default_name);
        self.begin_file_dialog(
            move || crate::file_dialog::single(dialog.save_file()),
            move |app, answer| {
                let Some(path) = answer.into_single() else {
                    return;
                };
                app.start_export_to_path(path, button_time);
            },
        );
    }

    fn start_export_to_path(&mut self, path: std::path::PathBuf, button_time: std::time::Instant) {
        if self.docs.workspace_mut().active_doc.is_none() {
            return;
        }
        let mut path_str = path.to_string_lossy().to_string();
        if !path_str.ends_with(".wav") {
            path_str.push_str(".wav");
        }

        let sr = if self.jobs.export.sample_rate > 0 {
            self.jobs.export.sample_rate
        } else {
            self.settings.audio_mut().sample_rate
        };
        // 导出复用实时引擎（含插件链与 PDC），采样率必须与当前设备一致：
        // 插件实例按设备采样率激活，无法在不重载插件的情况下换采样率。
        if sr != self.settings.audio_mut().sample_rate {
            self.platform.notifications.error(
                toast_text!("toast.export_sample_rate_mismatch"),
                toast_text!(
                    "toast.export_sample_rate_mismatch_desc",
                    sr = self.settings.audio_mut().sample_rate
                ),
            );
            return;
        }

        let bit_depth = self.jobs.export.bit_depth;
        let export_progress = self.jobs.export.progress.clone();
        let cancel_flag = self.jobs.export.cancel.clone();
        let pause_flag = self.jobs.export.pause.clone();
        // 记下输出路径：中止卡“打开文件夹”按钮用。
        self.jobs.export.last_output_path = Some(path_str.clone());
        // 音频完成后写 WAV LIST/INFO；元数据取发起导出时的快照。
        self.jobs.export.tags = if self.jobs.export.write_metadata {
            self.docs.workspace_mut().active_doc.map(|i| {
                (
                    path_str.clone(),
                    yinhe_core::SongInfo::from_meta(
                        &self.docs.workspace_mut().documents[i].data.model.meta,
                    ),
                )
            })
        } else {
            None
        };
        cancel_flag.store(false, std::sync::atomic::Ordering::Relaxed);
        pause_flag.store(false, std::sync::atomic::Ordering::Relaxed);
        // Reset progress state（计时起点为按钮点击时刻，保证壁钟时间真实）。
        if let Ok(mut p) = export_progress.lock() {
            p.reset();
            p.started_at = Some(button_time);
        }

        // 含插件链的导出：交给渲染线程复用实时引擎（沿用当前复音/每键设置）。
        if let Some(h) = &self.audio.state.handle {
            h.handle.send(yinhe_audio::AudioCommand::ExportStart {
                path: std::path::PathBuf::from(&path_str),
                bit_depth,
                progress: export_progress,
                cancel: cancel_flag,
                pause: pause_flag,
            });
            self.jobs.export.running = true;
        }
    }
}

/// 路径是否指向同一个磁盘文件（原工程已存在，优先 canonicalize）。
fn same_file_path(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::same_file_path;

    #[test]
    fn same_file_path_detects_same_and_different_paths() {
        assert!(same_file_path("/tmp/a.yin", "/tmp/a.yin"));
        assert!(!same_file_path("/tmp/a.yin", "/tmp/b.yin"));
    }
}
