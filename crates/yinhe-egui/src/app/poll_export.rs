//! 后台导出完成轮询：MIDI 导出与实时引擎音频导出的结果通知。

use crate::app::App;
use crate::widgets::toast::model::toast_text;
use rust_i18n::t;

impl App {
    pub(super) fn poll_midi_export_completion(&mut self) {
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
                        Err((e, storage_full)) => {
                            tracing::error!("Failed to export MIDI: {e}");
                            let (title, message) = if storage_full {
                                (
                                    toast_text!("toast.disk_full_title"),
                                    toast_text!("toast.disk_full_export"),
                                )
                            } else {
                                (
                                    toast_text!("toast.midi_export_failed"),
                                    crate::widgets::toast::model::LocalizedText::plain(e),
                                )
                            };
                            self.platform.notifications.finish_progress(
                                crate::widgets::toast::MIDI_EXPORT_PROGRESS_ID,
                                crate::widgets::toast::ProgressOutcome::Failed,
                                title,
                                message,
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
    }

    pub(super) fn poll_audio_export_completion(&mut self) {
        // 导出完成轮询（复用实时引擎，含混音台/PDC）：
        // `progress.finished` 置位即收尾（取消/失败/成功三态）。
        if self.jobs.is_exporting() {
            let finished = self.jobs.export.progress.lock().ok().and_then(|p| {
                p.finished.then(|| {
                    (
                        p.error.clone(),
                        p.error_storage_full,
                        p.overall_speed,
                        p.started_at
                            .map(|t| t.elapsed().as_secs_f64())
                            .unwrap_or(0.0),
                    )
                })
            });
            if let Some((error, error_storage_full, speed, elapsed)) = finished {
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
                    let (title, message) = if error_storage_full {
                        (
                            toast_text!("toast.disk_full_title"),
                            toast_text!("toast.disk_full_export"),
                        )
                    } else {
                        (
                            toast_text!("toast.export_failed"),
                            crate::widgets::toast::model::LocalizedText::plain(e),
                        )
                    };
                    self.platform.notifications.finish_progress(
                        crate::widgets::toast::EXPORT_PROGRESS_ID,
                        crate::widgets::toast::ProgressOutcome::Failed,
                        title,
                        message,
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
    }
}
