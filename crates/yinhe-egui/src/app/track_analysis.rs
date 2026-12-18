//! 当前分区按需轨道深度分析：后台单次遍历、可取消；结果只读并可人工更正类别。

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, TryRecvError};

use eframe::egui;
use rust_i18n::t;
use yinhe_editor_core::audio_settings::AudioSettings;
use yinhe_editor_core::track_analysis::{
    PartitionTrackAnalysis, TrackAnalysisError, TrackAnalysisMetrics, TrackCategory,
    analyze_partition_with_control,
};
use yinhe_editor_core::track_analysis_overrides::{
    TrackAnalysisOverrideEntry, TrackAnalysisProjectIdentity, reconcile_override_entries,
    reconcile_project_overrides, set_override_entry, set_project_override,
};

use crate::app::App;
use crate::widgets::toast::model::toast_text;

const CATEGORIES: [TrackCategory; 5] = [
    TrackCategory::Music,
    TrackCategory::HeavyFx,
    TrackCategory::NoteArt,
    TrackCategory::Mixed,
    TrackCategory::Unknown,
];

type AnalysisResult = Result<(u64, u64, PartitionTrackAnalysis), TrackAnalysisError>;

struct AnalysisView {
    analysis: PartitionTrackAnalysis,
    /// 人工更正：下标对齐 `analysis.tracks`；None = 使用建议类别。
    overrides: Vec<Option<TrackCategory>>,
    doc_id: u64,
    /// 分析完成时固定的工程身份与源指纹；更正写入沿用同一身份。
    project: TrackAnalysisProjectIdentity,
    /// 图册演示只展示，不写本地设置或会话内覆盖表。
    persist: bool,
}

pub(crate) struct TrackAnalysisState {
    rx: Option<mpsc::Receiver<AnalysisResult>>,
    progress: Arc<AtomicU32>,
    cancel: Arc<AtomicBool>,
    result: Option<AnalysisView>,
    /// 未保存工程的人工更正仅保存在当前进程（按 doc_id），不进入本地设置。
    ephemeral_overrides: HashMap<u64, Vec<TrackAnalysisOverrideEntry>>,
}

impl TrackAnalysisState {
    pub(crate) fn new() -> Self {
        Self {
            rx: None,
            progress: Arc::new(AtomicU32::new(0)),
            cancel: Arc::new(AtomicBool::new(false)),
            result: None,
            ephemeral_overrides: HashMap::new(),
        }
    }

    /// 未保存工程另存成功后取走会话内覆盖，迁入本地工程记录。
    pub(crate) fn take_ephemeral_overrides(
        &mut self,
        doc_id: u64,
    ) -> Option<Vec<TrackAnalysisOverrideEntry>> {
        self.ephemeral_overrides.remove(&doc_id)
    }

    /// 当前结果窗口对应工程保存成功后刷新身份/源指纹，后续更正写入新记录。
    pub(crate) fn refresh_project_after_save(&mut self, doc_id: u64, path: &str) {
        if let Some(view) = self.result.as_mut()
            && view.persist
            && view.doc_id == doc_id
        {
            view.project = TrackAnalysisProjectIdentity::for_document(doc_id, Some(path));
        }
    }
}

/// 打开分析结果时按工程身份恢复人工类别覆盖。
/// 返回对齐轨道的覆盖与“本地设置记录是否被清理/变更”（调用方决定是否保存设置）。
fn restore_track_analysis_overrides(
    state: &mut TrackAnalysisState,
    audio: &mut AudioSettings,
    doc_id: u64,
    identity: &TrackAnalysisProjectIdentity,
    track_uuids: &[String],
) -> (Vec<Option<TrackCategory>>, bool) {
    if identity.persistent {
        reconcile_project_overrides(&mut audio.track_analysis_overrides, identity, track_uuids)
    } else {
        let entries = state.ephemeral_overrides.entry(doc_id).or_default();
        let (overrides, _) = reconcile_override_entries(entries, track_uuids);
        if entries.is_empty() {
            state.ephemeral_overrides.remove(&doc_id);
        }
        (overrides, false)
    }
}

/// 写入单轨人工类别覆盖（`None` = 清除覆盖、回退建议）。
/// 返回本地设置记录是否需要保存；未保存工程只写会话内表。
fn store_track_analysis_override(
    state: &mut TrackAnalysisState,
    audio: &mut AudioSettings,
    doc_id: u64,
    identity: &TrackAnalysisProjectIdentity,
    track_uuid: &str,
    category: Option<TrackCategory>,
) -> bool {
    if identity.persistent {
        set_project_override(
            &mut audio.track_analysis_overrides,
            identity,
            track_uuid,
            category,
        )
    } else {
        let entries = state.ephemeral_overrides.entry(doc_id).or_default();
        set_override_entry(entries, track_uuid, category);
        if entries.is_empty() {
            state.ephemeral_overrides.remove(&doc_id);
        }
        false
    }
}

impl App {
    pub(crate) fn start_track_analysis(&mut self, ctx: &egui::Context) {
        if self.jobs.track_analysis.rx.is_some() {
            return;
        }
        let Some(idx) = self.docs.workspace().active_doc else {
            self.show_error(
                toast_text!("track_analysis.failed"),
                toast_text!("common.no_document"),
            );
            return;
        };
        let Some(doc) = self.docs.workspace().documents.get(idx) else {
            return;
        };
        let doc_id = doc.doc_id;
        let revision = doc.data.revision;
        let model = Arc::clone(&doc.data.model);
        let progress = Arc::new(AtomicU32::new(0));
        let cancel = Arc::new(AtomicBool::new(false));
        let progress_thread = Arc::clone(&progress);
        let cancel_thread = Arc::clone(&cancel);
        let (tx, rx) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("yinhe-track-analysis".into())
            .stack_size(8 * 1024 * 1024)
            .spawn(move || {
                let result = analyze_partition_with_control(
                    &model,
                    |fraction| {
                        progress_thread.store(
                            (fraction.clamp(0.0, 1.0) * 1000.0) as u32,
                            Ordering::Relaxed,
                        );
                    },
                    Some(cancel_thread.as_ref()),
                );
                let _ = tx.send(result.map(|analysis| (doc_id, revision, analysis)));
            });
        if let Err(e) = spawned {
            self.show_error(
                toast_text!("track_analysis.failed"),
                toast_text!("toast.export_thread_start_failed", e = e),
            );
            return;
        }
        self.jobs.track_analysis.progress = progress;
        self.jobs.track_analysis.cancel = cancel;
        self.jobs.track_analysis.result = None;
        self.jobs.track_analysis.rx = Some(rx);
        ctx.request_repaint();
    }

    /// 图册演示：轨道分析后台进行中（含取消按钮）。
    pub(crate) fn open_track_analysis_running_demo(&mut self) {
        let (_tx, rx) = mpsc::channel();
        self.jobs.track_analysis.rx = Some(rx);
        self.jobs.track_analysis.progress = Arc::new(AtomicU32::new(470));
        self.jobs.track_analysis.cancel = Arc::new(AtomicBool::new(false));
        self.jobs.track_analysis.result = None;
    }

    /// 图册演示：轨道分析结果窗口（含五类建议与人工更正下拉）。
    pub(crate) fn open_track_analysis_result_demo(&mut self) {
        let make = |track_index: u16,
                    name: &str,
                    note_count: u64,
                    audible_note_count: u64,
                    density: f32,
                    control_event_count: u64,
                    suggestion: TrackCategory| TrackAnalysisMetrics {
            track_index,
            track_uuid: format!("demo-track-{track_index}"),
            name: name.to_string(),
            note_count,
            audible_note_count,
            min_gate_ticks: (note_count > 0).then_some(60),
            max_gate_ticks: (note_count > 0).then_some(480),
            average_gate_ticks: if note_count > 0 { 180.0 } else { 0.0 },
            min_velocity: (note_count > 0).then_some(80),
            max_velocity: (note_count > 0).then_some(120),
            average_velocity: if note_count > 0 { 100.0 } else { 0.0 },
            min_key: (note_count > 0).then_some(48),
            max_key: (note_count > 0).then_some(84),
            distinct_keys: if note_count > 0 { 24 } else { 0 },
            onset_start_tick: (note_count > 0).then_some(0),
            onset_end_tick: (note_count > 0).then_some(960),
            notes_per_beat: density,
            control_event_count,
            suggestion,
        };
        let analysis = PartitionTrackAnalysis {
            ppq: 480,
            model_note_count: 128_128,
            tracks: vec![
                make(1, "钢琴", 1_024, 1_024, 4.0, 12, TrackCategory::Music),
                make(2, "FX", 64, 64, 0.5, 480, TrackCategory::HeavyFx),
                make(
                    3,
                    "音符画",
                    126_976,
                    126_976,
                    64.0,
                    0,
                    TrackCategory::NoteArt,
                ),
                make(4, "混合", 64, 64, 8.0, 96, TrackCategory::Mixed),
                make(5, "空轨", 0, 0, 0.0, 0, TrackCategory::Unknown),
            ],
        };
        let track_count = analysis.tracks.len();
        self.jobs.track_analysis.rx = None;
        self.jobs.track_analysis.result = Some(AnalysisView {
            overrides: vec![None; track_count],
            analysis,
            doc_id: 0,
            project: TrackAnalysisProjectIdentity {
                key: "session:demo".to_string(),
                source: None,
                persistent: false,
            },
            persist: false,
        });
    }

    pub(crate) fn poll_track_analysis(&mut self, ctx: &egui::Context) {
        let Some(rx) = self.jobs.track_analysis.rx.take() else {
            return;
        };
        match rx.try_recv() {
            Ok(Ok((doc_id, revision, analysis))) => {
                let valid = self.docs.workspace().active_doc.and_then(|idx| {
                    self.docs
                        .workspace()
                        .documents
                        .get(idx)
                        .map(|doc| (doc.doc_id, doc.data.revision, doc.file_path.clone()))
                });
                let Some((current_doc_id, current_revision, file_path)) = valid else {
                    self.show_error(
                        toast_text!("track_analysis.failed"),
                        toast_text!("track_analysis.stale"),
                    );
                    return;
                };
                if (current_doc_id, current_revision) != (doc_id, revision) {
                    self.show_error(
                        toast_text!("track_analysis.failed"),
                        toast_text!("track_analysis.stale"),
                    );
                    return;
                }
                let identity =
                    TrackAnalysisProjectIdentity::for_document(doc_id, file_path.as_deref());
                let track_uuids: Vec<String> = analysis
                    .tracks
                    .iter()
                    .map(|item| item.track_uuid.clone())
                    .collect();
                let (overrides, settings_changed) = restore_track_analysis_overrides(
                    &mut self.jobs.track_analysis,
                    self.settings.audio_mut(),
                    doc_id,
                    &identity,
                    &track_uuids,
                );
                if settings_changed {
                    self.settings.audio_mut().save();
                }
                self.jobs.track_analysis.result = Some(AnalysisView {
                    analysis,
                    overrides,
                    doc_id,
                    project: identity,
                    persist: true,
                });
            }
            Ok(Err(TrackAnalysisError::Cancelled)) => {
                // 用户取消：静默关闭，不产生错误。
            }
            Err(TryRecvError::Empty) => {
                self.jobs.track_analysis.rx = Some(rx);
                ctx.request_repaint_after(std::time::Duration::from_millis(80));
            }
            Err(TryRecvError::Disconnected) => {
                self.show_error(
                    toast_text!("track_analysis.failed"),
                    toast_text!("toast.export_thread_exited"),
                );
            }
        }
    }

    pub(crate) fn show_track_analysis_ui(&mut self, ctx: &egui::Context) {
        if self.jobs.track_analysis.rx.is_some() {
            let fraction =
                self.jobs.track_analysis.progress.load(Ordering::Relaxed) as f32 / 1000.0;
            let cancel = Arc::clone(&self.jobs.track_analysis.cancel);
            let mut cancel_clicked = false;
            egui::Modal::new(egui::Id::unique("track_analysis_running")).show(ctx, |ui| {
                ui.set_width(380.0);
                ui.heading(t!("track_analysis.title"));
                ui.label(t!("track_analysis.running"));
                ui.add(
                    egui::ProgressBar::new(fraction)
                        .show_percentage()
                        .desired_width(340.0),
                );
                if ui.button(t!("common.cancel").as_ref()).clicked() {
                    cancel_clicked = true;
                }
            });
            if cancel_clicked {
                cancel.store(true, Ordering::Relaxed);
                self.jobs.track_analysis.rx = None;
            }
            return;
        }
        if self.jobs.track_analysis.result.is_none() {
            return;
        }
        let mut close = false;
        let mut pending_override: Option<(String, Option<TrackCategory>)> = None;
        let response =
            egui::Modal::new(egui::Id::unique("track_analysis_result")).show(ctx, |ui| {
                let Some(view) = self.jobs.track_analysis.result.as_mut() else {
                    return;
                };
                ui.set_width(820.0);
                ui.heading(t!("track_analysis.title"));
                ui.label(t!(
                    "track_analysis.summary",
                    tracks = view.analysis.tracks.len(),
                    notes = view.analysis.model_note_count,
                    ppq = view.analysis.ppq
                ));
                ui.separator();
                let tokens = crate::ui_kit::tokens::Tokens::active(ui.ctx());
                let row_h = crate::widgets::control::h(ui.ctx()) + tokens.px(4.0);
                egui::ScrollArea::vertical()
                    .max_height(360.0)
                    .auto_shrink([false, false])
                    .show_rows(ui, row_h, view.analysis.tracks.len(), |ui, rows| {
                        for i in rows {
                            let item = &view.analysis.tracks[i];
                            let name = format!("[{}] {}", item.track_index, item.name);
                            let suggestion = item.suggestion;
                            let track_uuid = item.track_uuid.clone();
                            let effective = view.overrides[i].unwrap_or(suggestion);
                            let mut selected =
                                CATEGORIES.iter().position(|c| *c == effective).unwrap_or(0);
                            let labels: Vec<String> = CATEGORIES
                                .iter()
                                .map(|c| t!(c.label_key()).to_string())
                                .collect();
                            let label_refs: Vec<&str> = labels.iter().map(String::as_str).collect();
                            let id = format!("track_analysis_cat_{}", item.track_index);
                            let min_gate = item
                                .min_gate_ticks
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "-".to_string());
                            let max_gate = item
                                .max_gate_ticks
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "-".to_string());
                            let min_vel = item
                                .min_velocity
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "-".to_string());
                            let max_vel = item
                                .max_velocity
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "-".to_string());
                            let min_key = item
                                .min_key
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "-".to_string());
                            let max_key = item
                                .max_key
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "-".to_string());
                            let meta = t!(
                                "track_analysis.row_meta",
                                notes = item.note_count,
                                density = format!("{:.1}", item.notes_per_beat),
                                min_gate = min_gate,
                                max_gate = max_gate,
                                min_vel = min_vel,
                                max_vel = max_vel,
                                min_key = min_key,
                                max_key = max_key,
                                control = item.control_event_count
                            )
                            .to_string();
                            ui.allocate_ui_with_layout(
                                egui::vec2(ui.available_width(), row_h),
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    ui.add_sized([180.0, row_h], egui::Label::new(name).truncate());
                                    let changed = crate::ui_kit::controls::combo_box(
                                        ui,
                                        &tokens,
                                        &mut selected,
                                        &label_refs,
                                        120.0,
                                        id.as_str(),
                                        true,
                                    );
                                    if changed {
                                        let chosen = CATEGORIES[selected];
                                        // 选回分析建议等于清除人工覆盖，后续仍跟随建议。
                                        let stored = (chosen != suggestion).then_some(chosen);
                                        view.overrides[i] = stored;
                                        if view.persist {
                                            pending_override = Some((track_uuid, stored));
                                        }
                                    }
                                    ui.add(egui::Label::new(meta).truncate());
                                },
                            );
                        }
                    });
                ui.separator();
                let close_label = t!("common.ok").to_string();
                if crate::ui_kit::controls::button_ex(
                    ui,
                    &tokens,
                    close_label.as_str(),
                    crate::ui_kit::controls::ButtonKind::Primary,
                    crate::ui_kit::controls::ButtonSize::Normal,
                    None,
                    true,
                )
                .clicked()
                {
                    close = true;
                }
            });
        if let Some((track_uuid, category)) = pending_override {
            let context = self
                .jobs
                .track_analysis
                .result
                .as_ref()
                .and_then(|view| view.persist.then(|| (view.doc_id, view.project.clone())));
            if let Some((doc_id, project)) = context {
                let settings_changed = store_track_analysis_override(
                    &mut self.jobs.track_analysis,
                    self.settings.audio_mut(),
                    doc_id,
                    &project,
                    &track_uuid,
                    category,
                );
                if settings_changed {
                    self.settings.audio_mut().save();
                }
            }
        }
        if close || response.should_close() {
            self.jobs.track_analysis.result = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_temp_dir(name: &str) -> std::path::PathBuf {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "yinhe-track-analysis-ui-{name}-{}-{unique}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn uuids(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn saved_project_override_restores_on_reopen_and_cleans_deleted_track_or_changed_source() {
        let dir = unique_temp_dir("saved");
        let path = dir.join("song.yin");
        let content = b"yin-bytes-v1";
        std::fs::write(&path, content).unwrap();
        let path_str = path.to_string_lossy().into_owned();
        let identity = TrackAnalysisProjectIdentity::for_document(41, Some(&path_str));
        let mut state = TrackAnalysisState::new();
        let mut audio = AudioSettings::default();

        let (overrides, changed) = restore_track_analysis_overrides(
            &mut state,
            &mut audio,
            41,
            &identity,
            &uuids(&["u-a", "u-b"]),
        );
        assert_eq!(overrides, vec![None, None]);
        assert!(!changed);

        assert!(store_track_analysis_override(
            &mut state,
            &mut audio,
            41,
            &identity,
            "u-b",
            Some(TrackCategory::HeavyFx),
        ));
        assert_eq!(audio.track_analysis_overrides.len(), 1);
        assert_eq!(
            std::fs::read(&path).unwrap(),
            content,
            "本地覆盖不得改写 .yin"
        );

        // 关闭再打开结果窗口：重新按当前工程身份与轨道 UUID 恢复人工更正。
        let (overrides, changed) = restore_track_analysis_overrides(
            &mut state,
            &mut audio,
            41,
            &identity,
            &uuids(&["u-a", "u-b"]),
        );
        assert_eq!(overrides, vec![None, Some(TrackCategory::HeavyFx)]);
        assert!(!changed);

        // 删轨后重开：b 对应覆盖清理并回退建议；a/b 之外的轨道不受影响。
        let (overrides, changed) = restore_track_analysis_overrides(
            &mut state,
            &mut audio,
            41,
            &identity,
            &uuids(&["u-a", "u-c"]),
        );
        assert_eq!(overrides, vec![None, None]);
        assert!(changed);
        assert!(audio.track_analysis_overrides.is_empty());

        // 重新记录后源文件被外部改写（字节数变化）：清理并回退。
        assert!(store_track_analysis_override(
            &mut state,
            &mut audio,
            41,
            &identity,
            "u-a",
            Some(TrackCategory::NoteArt),
        ));
        std::fs::write(&path, b"external-change-longer").unwrap();
        let changed_identity = TrackAnalysisProjectIdentity::for_document(41, Some(&path_str));
        let (overrides, changed) = restore_track_analysis_overrides(
            &mut state,
            &mut audio,
            41,
            &changed_identity,
            &uuids(&["u-a", "u-b"]),
        );
        assert_eq!(overrides, vec![None, None]);
        assert!(changed);
        assert!(audio.track_analysis_overrides.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unsaved_project_override_stays_in_session_memory_only() {
        let identity = TrackAnalysisProjectIdentity::for_document(77, None);
        assert!(!identity.persistent);
        let mut state = TrackAnalysisState::new();
        let mut audio = AudioSettings::default();
        assert!(!store_track_analysis_override(
            &mut state,
            &mut audio,
            77,
            &identity,
            "u-a",
            Some(TrackCategory::Mixed),
        ));
        assert!(audio.track_analysis_overrides.is_empty());
        let (overrides, changed) = restore_track_analysis_overrides(
            &mut state,
            &mut audio,
            77,
            &identity,
            &uuids(&["u-a"]),
        );
        assert_eq!(overrides, vec![Some(TrackCategory::Mixed)]);
        assert!(!changed);

        // 清除覆盖（选回建议）后会话内表也清空。
        assert!(!store_track_analysis_override(
            &mut state, &mut audio, 77, &identity, "u-a", None,
        ));
        assert!(!state.ephemeral_overrides.contains_key(&77));
        let (overrides, _) = restore_track_analysis_overrides(
            &mut state,
            &mut audio,
            77,
            &identity,
            &uuids(&["u-a"]),
        );
        assert_eq!(overrides, vec![None]);
    }
}
