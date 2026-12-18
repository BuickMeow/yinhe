//! 当前分区按需轨道深度分析：后台单次遍历、可取消；结果只读并可人工更正类别。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, TryRecvError};

use eframe::egui;
use rust_i18n::t;
use yinhe_editor_core::track_analysis::{
    PartitionTrackAnalysis, TrackAnalysisError, TrackAnalysisMetrics, TrackCategory,
    analyze_partition_with_control,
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
}

pub(crate) struct TrackAnalysisState {
    rx: Option<mpsc::Receiver<AnalysisResult>>,
    progress: Arc<AtomicU32>,
    cancel: Arc<AtomicBool>,
    result: Option<AnalysisView>,
}

impl TrackAnalysisState {
    pub(crate) fn new() -> Self {
        Self {
            rx: None,
            progress: Arc::new(AtomicU32::new(0)),
            cancel: Arc::new(AtomicBool::new(false)),
            result: None,
        }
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
        self.jobs.track_analysis.rx = None;
        self.jobs.track_analysis.result = Some(AnalysisView {
            overrides: vec![None; analysis.tracks.len()],
            analysis,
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
                        .map(|doc| (doc.doc_id, doc.data.revision))
                });
                if valid != Some((doc_id, revision)) {
                    self.show_error(
                        toast_text!("track_analysis.failed"),
                        toast_text!("track_analysis.stale"),
                    );
                    return;
                }
                let overrides = vec![None; analysis.tracks.len()];
                self.jobs.track_analysis.result = Some(AnalysisView {
                    analysis,
                    overrides,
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
                            let effective = view.overrides[i].unwrap_or(item.suggestion);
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
                                        view.overrides[i] = Some(CATEGORIES[selected]);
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
        if close || response.should_close() {
            self.jobs.track_analysis.result = None;
        }
    }
}
