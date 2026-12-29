//! 异步文件加载结果落地：创建文档、恢复条目、最近文件与激活排队。

use crate::app::App;
use crate::app::poll::{format_load_duration, is_detached_temp_path};
use crate::file_loader::LoadResult;
use crate::widgets::toast::model::toast_text;
use yinhe_editor_core::document::Document;
use yinhe_editor_core::quantize::QuantizePreset;

impl App {
    pub(super) fn poll_file_load_result(&mut self) {
        // Poll async file loading
        match self.jobs.file_loader.poll_loading() {
            LoadResult::ModelLoaded {
                path,
                archive_path,
                model,
            } => {
                #[cfg(feature = "tracy")]
                let _create_doc_span = tracy_client::span!("Load::CreateDocument");
                let (quantize_arrange, quantize_pianoroll) = self
                    .docs
                    .workspace_mut()
                    .active_doc
                    .and_then(|idx| self.docs.workspace_mut().documents.get(idx))
                    .map(|doc| (doc.edit.quantize_arrange, doc.edit.quantize_pianoroll))
                    .unwrap_or((QuantizePreset::Auto, QuantizePreset::Auto));
                match Document::from_built_model(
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
                #[cfg(feature = "tracy")]
                let _create_doc_span = tracy_client::span!("Load::CreateDocument");
                let (quantize_arrange, quantize_pianoroll) = self
                    .docs
                    .workspace_mut()
                    .active_doc
                    .and_then(|idx| self.docs.workspace_mut().documents.get(idx))
                    .map(|doc| (doc.edit.quantize_arrange, doc.edit.quantize_pianoroll))
                    .unwrap_or((QuantizePreset::Auto, QuantizePreset::Auto));
                let mut project_file = yinhe_yin::ProjectFile::from_meta(&model.meta);
                project_file.cover = cover;
                let result = Document::from_built_model(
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
                    // 区域段读取失败：普通保存已被模型保护拦截，打开后立即提示
                    // 未恢复内容并提供关闭/继续/另存恢复副本。
                    let mirinae_recovery =
                        doc.data.model.mirinae_load_error.clone().map(|reason| {
                            crate::dialogs::mirinae_recovery::MirinaeRecoveryNotice {
                                doc_id: doc.doc_id,
                                reason,
                            }
                        });
                    // 自动保存恢复：先取出条目，**push 之后**再作用到恢复文档
                    // （此前在 push 前调用，会误改当时 active 的旧文档）。
                    let restore = self.take_restore_entry(&path);
                    let is_restored = restore.is_some();
                    // 同 ModelLoaded：先登记文档，音频就绪后再激活显示。
                    let replace_untitled = self.should_replace_initial_untitled();
                    let insert_idx = self.docs.workspace_mut().documents.len();
                    self.docs.workspace_mut().documents.push(doc);
                    if let Some(notice) = mirinae_recovery {
                        self.dialogs.mirinae_recovery = Some(notice);
                    }
                    yinhe_memtrace::perf_probe::mark_commit();
                    if let Some(entry) = restore {
                        self.apply_restore_to(insert_idx, &entry);
                    }
                    self.restore_profile_racks(insert_idx);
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
    }
}
