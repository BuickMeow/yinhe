//! 异步保存完成归属判定、脏状态更新、通知与延迟动作推进。
//!
//! 结果按发起时 doc_id/历史标记/混音版本绑定；文档切换或后续编辑不能吞掉或误标其他页。

use crate::app::App;
use crate::widgets::toast::model::toast_text;

impl App {
    pub(super) fn poll_save_completion(&mut self) {
        // Poll async save completion
        if let Some(rx) = self.jobs.save_rx.take() {
            match rx.try_recv() {
                Ok((doc_id, marker, mixer_revision, path, storage_full, result)) => {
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
                            let (saved_name, saved_clean) = if let Some(idx) =
                                self.docs.workspace_mut().index_of_doc(doc_id)
                            {
                                let doc = &mut self.docs.workspace_mut().documents[idx];
                                // 保存成功且模型仍带损坏标记：本次必为恢复副本保存
                                // （普通保存会被该标记拒绝），清除保护标记并绑定副本路径。
                                if doc.data.model.mirinae_load_error.is_some() {
                                    std::sync::Arc::make_mut(&mut doc.data.model)
                                        .mirinae_load_error = None;
                                }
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
                                (name, clean)
                            } else {
                                (String::new(), false)
                            };
                            if self.settings.audio_mut().push_recent_file(&path) {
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
                            let pending_matches =
                                self.jobs.pending_unsaved.as_ref().is_some_and(|p| {
                                    p.advance_on_save_result(true, doc_id, saved_clean)
                                });
                            if pending_matches {
                                self.execute_pending_file_action();
                            }
                        }
                        Err(e) => {
                            // 失败：不标记已保存、不改路径、不执行延迟动作，
                            // 保留确认弹窗让用户重试/取消（此前失败被当成功，
                            // 可能出现「假保存后退出」丢数据）。
                            let (title, message) = if storage_full {
                                (
                                    toast_text!("toast.disk_full_title"),
                                    toast_text!("toast.disk_full_save"),
                                )
                            } else {
                                (
                                    toast_text!("toast.save_failed"),
                                    crate::widgets::toast::model::LocalizedText::plain(e),
                                )
                            };
                            self.platform.notifications.finish_progress(
                                crate::widgets::toast::SAVE_PROGRESS_ID,
                                crate::widgets::toast::ProgressOutcome::Failed,
                                title,
                                message,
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
    }
}
