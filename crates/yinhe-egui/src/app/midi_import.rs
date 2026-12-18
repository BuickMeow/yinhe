//! 桌面端「导入 MIDI」：文件选择 → 后台解析 → 确认框 → 后台合并。
//!
//! 解析与合并都在子线程；合并期间用 `egui::Modal` 挡住编辑，完成后一次性
//! 换入新模型并推入单步 undo（导入不保留源数据，undo 后清空 redo）。

use crate::widgets::toast::model::toast_text;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, TryRecvError};

use eframe::egui;
use rust_i18n::t;
use yinhe_core::YinModel;
use yinhe_editor_core::audio_settings::FileDialogKind;
use yinhe_editor_core::file_loading::MidiSelectionRequest;
use yinhe_editor_core::history::EditSnapshot;
use yinhe_editor_core::midi_import::{
    ImportChannelMode, MidiImportMerged, MidiImportOptions, merge_midi_into_model,
};

use crate::app::App;
use crate::ui_kit::layout::SlotRow;

/// 按钮文案宽度（与 egui Button 同字体），作为槽位内容测量值。
fn button_text_width(ui: &egui::Ui, text: &str) -> f32 {
    ui.painter()
        .layout_no_wrap(
            text.to_string(),
            egui::FontId::proportional(crate::theme::BODY_FONT),
            crate::theme::text_primary(),
        )
        .size()
        .x
        + crate::scaling::scaled_font(ui.ctx(), 20.0)
}

/// 轨道确认行：勾选框固定列 + 名称弹性列 + 元信息内容列。
fn draw_track_row(ui: &mut egui::Ui, checked: &mut bool, name: &str, meta: &str) {
    let gap = crate::scaling::scaled_font(ui.ctx(), 6.0);
    let row_h = crate::widgets::control::h(ui.ctx());
    // 勾选框宽度取 egui 实际交互尺寸，槽位与绘制共用，避免越界。
    let check_w =
        (ui.spacing().interact_size.x + crate::scaling::scaled_font(ui.ctx(), 20.0)).max(18.0);
    let meta_font = egui::FontId::proportional(crate::scaling::scaled_font(
        ui.ctx(),
        crate::theme::SMALL_FONT,
    ));
    let meta_color = crate::theme::text_secondary();
    let meta_w = ui
        .painter()
        .layout_no_wrap(meta.to_string(), meta_font.clone(), meta_color)
        .size()
        .x;
    SlotRow::new()
        .fixed(check_w)
        .fraction(1.0)
        .content()
        .gap(gap)
        .height(row_h)
        .show(ui, &[0.0, 0.0, meta_w], |cells| {
            cells.child_centered(0, |ui| {
                ui.checkbox(checked, "");
            });
            cells.child_centered(1, |ui| {
                ui.label(egui::RichText::new(name).strong());
            });
            cells.child_centered(2, |ui| {
                ui.add(
                    egui::Label::new(egui::RichText::new(meta).font(meta_font).color(meta_color))
                        .selectable(false),
                );
            });
        });
}

fn track_meta_text(
    port: u8,
    channel: u8,
    note_count: u64,
    audible_note_count: u64,
    has_automation: bool,
) -> String {
    format!(
        "CH {}{} · {} notes · >1 {}{}",
        (b'A' + port.min(15)) as char,
        channel + 1,
        note_count,
        audible_note_count,
        if has_automation { " · CC" } else { "" }
    )
}

struct OpenMidiPending {
    request: Box<MidiSelectionRequest>,
    include: Vec<bool>,
}

struct ScanJob {
    path: String,
    rx: mpsc::Receiver<Result<Box<yinhe_midi::MidiTrackCatalog>, String>>,
    progress: Arc<AtomicU32>,
    cancel: Arc<AtomicBool>,
}

struct PendingImport {
    path: String,
    catalog: Box<yinhe_midi::MidiTrackCatalog>,
    /// 按原始 MTrk 序号记录是否选中；只有 has_midi_message 的轨会参与转换。
    include: Vec<bool>,
    allocate_free: bool,
}

struct ApplyJob {
    /// 发起导入的文档 id：完成时按 id 找回，工程已关闭则丢弃结果。
    doc_id: u64,
    rx: mpsc::Receiver<Result<(YinModel, Option<MidiImportMerged>), String>>,
    progress: Arc<AtomicU32>,
    cancel: Arc<AtomicBool>,
    before: EditSnapshot,
}

#[derive(Default)]
pub(crate) struct MidiImportState {
    scan: Option<ScanJob>,
    pending: Option<PendingImport>,
    apply: Option<ApplyJob>,
    open_pending: Option<OpenMidiPending>,
}

impl MidiImportState {
    pub(crate) fn has_open_midi_selection(&self) -> bool {
        self.open_pending.is_some()
    }
}

fn frac(progress: &AtomicU32) -> f32 {
    progress.load(Ordering::Relaxed) as f32 / 1000.0
}

impl App {
    /// 文件菜单入口：选文件后先只扫描原始轨目录与指挥数据，不构建全曲模型。
    pub(crate) fn import_midi_dialog(&mut self, _ctx: &egui::Context) {
        let Some(path) =
            crate::file_dialog::dialog(self.settings.audio_mut(), FileDialogKind::ImportMidi)
                .add_filter("MIDI", &["mid", "midi"])
                .pick_file()
        else {
            return;
        };
        if self.jobs.midi_import.scan.is_some() || self.jobs.midi_import.apply.is_some() {
            return;
        }
        let path_str = path.display().to_string();
        let encoding = self.settings.audio_mut().file_tasks.midi_import_encoding;
        let progress = Arc::new(AtomicU32::new(0));
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_for_thread = Arc::clone(&cancel);
        let (tx, rx) = mpsc::channel();
        let worker_path = path_str.clone();
        let p = Arc::clone(&progress);
        let spawn = std::thread::Builder::new()
            .name("yinhe-midi-import-scan".into())
            .stack_size(32 * 1024 * 1024)
            .spawn(move || {
                let result = yinhe_midi::scan_file_with_encoding_cancel(
                    &worker_path,
                    encoding,
                    cancel_for_thread.as_ref(),
                    |pr| {
                        p.store(
                            (pr.fraction.clamp(0.0, 1.0) * 1000.0) as u32,
                            Ordering::Relaxed,
                        );
                    },
                );
                let _ = tx.send(result.map(Box::new).map_err(|e| e.to_string()));
            });
        if spawn.is_err() {
            self.show_error(
                toast_text!("midi_import.failed"),
                toast_text!("midi_import.thread_failed"),
            );
            return;
        }
        self.jobs.midi_import.scan = Some(ScanJob {
            path: path_str,
            rx,
            progress,
            cancel,
        });
    }

    /// 每帧轮询解析/合并结果。
    pub(crate) fn poll_midi_import(&mut self, ctx: &egui::Context) {
        if let Some(job) = &self.jobs.midi_import.scan {
            let cancel = Arc::clone(&job.cancel);
            match job.rx.try_recv() {
                Ok(Ok(catalog)) => {
                    let include = catalog
                        .tracks
                        .iter()
                        .map(|track| track.has_midi_message)
                        .collect();
                    self.jobs.midi_import.pending = Some(PendingImport {
                        path: job.path.clone(),
                        catalog,
                        include,
                        allocate_free: false,
                    });
                    self.jobs.midi_import.scan = None;
                }
                Ok(Err(e)) => {
                    self.jobs.midi_import.scan = None;
                    if !cancel.load(Ordering::Relaxed) {
                        self.show_error(toast_text!("midi_import.failed"), e);
                    }
                }
                Err(TryRecvError::Disconnected) => {
                    self.jobs.midi_import.scan = None;
                    self.show_error(
                        toast_text!("midi_import.failed"),
                        toast_text!("midi_import.thread_failed"),
                    );
                }
                Err(TryRecvError::Empty) => {
                    ctx.request_repaint_after(std::time::Duration::from_millis(80));
                }
            }
        }

        if let Some(job) = self.jobs.midi_import.apply.take() {
            if job.cancel.load(Ordering::Relaxed) {
                return;
            }
            let mut keep = true;
            match job.rx.try_recv() {
                Ok(Ok((model, Some(merged)))) => {
                    let Some(doc_idx) = self.docs.workspace_mut().index_of_doc(job.doc_id) else {
                        // 导入期间工程被关闭：结果没有归属，不能装进别的页。
                        self.show_error(
                            toast_text!("midi_import.failed"),
                            toast_text!("midi_import.doc_closed"),
                        );
                        return;
                    };
                    let Some(outcome) = self
                        .docs
                        .workspace_mut()
                        .documents
                        .get_mut(doc_idx)
                        .map(|doc| doc.install_imported_model(model, merged, job.before.clone()))
                    else {
                        self.show_error(
                            toast_text!("midi_import.failed"),
                            toast_text!("midi_import.doc_closed"),
                        );
                        return;
                    };
                    if self.docs.workspace_mut().active_doc == Some(doc_idx) {
                        self.layout.show_arrange = true;
                        if let Some(doc) = self.docs.workspace_mut().documents.get_mut(doc_idx) {
                            let ppt = doc.edit.arrange_view.base.pixels_per_tick.max(0.001);
                            doc.edit.arrange_view.base.scroll_x =
                                (outcome.start_tick as f32 * ppt - 160.0).max(0.0);
                            let row_h = doc.edit.arrange_view.lane_height();
                            doc.edit.arrange_view.base.scroll_y =
                                (outcome.first_track as f32 * row_h - 120.0).max(0.0);
                            doc.edit.arrange_view.base.track_panel_scroll_y =
                                doc.edit.arrange_view.base.scroll_y;
                            doc.edit.arrange_view.base.dirty = true;
                        }
                        self.notify_audio_model_changed();
                    }
                    self.platform.notifications.success(
                        toast_text!("midi_import.done"),
                        toast_text!(
                            "midi_import.done_detail",
                            notes = outcome.note_count,
                            tracks = outcome.last_track - outcome.first_track + 1
                        ),
                    );
                }
                Ok(Ok((_, None))) => {
                    self.show_error(
                        toast_text!("midi_import.failed"),
                        toast_text!("midi_import.empty"),
                    );
                }
                Ok(Err(msg)) => {
                    self.show_error(toast_text!("midi_import.failed"), msg);
                }
                Err(TryRecvError::Disconnected) => {
                    self.show_error(
                        toast_text!("midi_import.failed"),
                        toast_text!("midi_import.thread_failed"),
                    );
                }
                Err(TryRecvError::Empty) => {
                    keep = true;
                    ctx.request_repaint_after(std::time::Duration::from_millis(80));
                }
            }
            if keep {
                self.jobs.midi_import.apply = Some(job);
            }
        }
    }

    /// 解析中 / 确认框 / 合并中的模态 UI。
    pub(crate) fn show_midi_import_ui(&mut self, ctx: &egui::Context) {
        if let Some(job) = &self.jobs.midi_import.scan {
            let f = frac(&job.progress);
            let path = job.path.clone();
            let cancel = Arc::clone(&job.cancel);
            let mut cancel_clicked = false;
            egui::Modal::new(egui::Id::unique("midi_import_parsing")).show(ctx, |ui| {
                ui.set_width(360.0);
                ui.heading(t!("midi_import.scanning"));
                ui.label(&path);
                ui.add(
                    egui::ProgressBar::new(f)
                        .show_percentage()
                        .desired_width(320.0),
                );
                if ui.button(t!("common.cancel").as_ref()).clicked() {
                    cancel_clicked = true;
                }
            });
            if cancel_clicked {
                cancel.store(true, Ordering::Relaxed);
                self.jobs.midi_import.scan = None;
            }
            return;
        }

        if self.jobs.midi_import.apply.is_some() {
            let f = self
                .jobs
                .midi_import
                .apply
                .as_ref()
                .map(|j| frac(&j.progress))
                .unwrap_or(0.0);
            let cancel = self
                .jobs
                .midi_import
                .apply
                .as_ref()
                .map(|j| Arc::clone(&j.cancel));
            let mut cancel_clicked = false;
            egui::Modal::new(egui::Id::unique("midi_import_applying")).show(ctx, |ui| {
                ui.set_width(360.0);
                ui.heading(t!("midi_import.applying"));
                ui.add(
                    egui::ProgressBar::new(f)
                        .show_percentage()
                        .desired_width(320.0),
                );
                if ui.button(t!("common.cancel").as_ref()).clicked() {
                    cancel_clicked = true;
                }
            });
            if cancel_clicked {
                if let Some(flag) = cancel {
                    flag.store(true, Ordering::Relaxed);
                }
                self.jobs.midi_import.apply = None;
            }
            return;
        }

        let Some(pending) = self.jobs.midi_import.pending.as_mut() else {
            return;
        };
        let mut action = None;
        let response = egui::Modal::new(egui::Id::unique("midi_import_confirm")).show(ctx, |ui| {
            ui.set_width(560.0);
            ui.heading(t!("midi_import.title"));
            ui.label(&pending.path);
            let content_track_count = pending
                .catalog
                .tracks
                .iter()
                .filter(|track| track.has_midi_message)
                .count();
            ui.label(t!(
                "midi_import.summary",
                tracks = content_track_count,
                notes = pending.catalog.note_count,
                ppq = pending.catalog.ppq
            ));
            ui.label(t!("midi_import.position"));
            if pending.catalog.tempo_events > 0 || pending.catalog.time_sig_events > 0 {
                ui.label(t!(
                    "midi_import.global_events",
                    tempo = pending.catalog.tempo_events,
                    sig = pending.catalog.time_sig_events
                ));
            }
            ui.separator();
            ui.label(t!("midi_import.tracks"));
            egui::ScrollArea::vertical()
                .max_height(240.0)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for track in pending
                        .catalog
                        .tracks
                        .iter()
                        .filter(|track| track.has_midi_message)
                    {
                        let raw_index = track.raw_index;
                        let mut checked = pending.include.get(raw_index).copied().unwrap_or(false);
                        let name = if track.name.is_empty() {
                            format!("Track {}", raw_index + 1)
                        } else {
                            track.name.clone()
                        };
                        let meta = track_meta_text(
                            track.port,
                            track.channel,
                            track.note_count,
                            track.audible_note_count,
                            track.has_automation,
                        );
                        draw_track_row(ui, &mut checked, &name, &meta);
                        if let Some(slot) = pending.include.get_mut(raw_index) {
                            *slot = checked;
                        }
                    }
                });
            ui.separator();
            ui.radio_value(
                &mut pending.allocate_free,
                false,
                t!("midi_import.keep_channels"),
            );
            ui.radio_value(
                &mut pending.allocate_free,
                true,
                t!("midi_import.free_channels"),
            );
            ui.separator();
            let cancel_text = t!("common.cancel");
            let import_text = t!("midi_import.import");
            let any = pending.catalog.tracks.iter().any(|track| {
                track.has_midi_message
                    && pending
                        .include
                        .get(track.raw_index)
                        .copied()
                        .unwrap_or(false)
            });
            let gap = crate::scaling::scaled_font(ui.ctx(), 8.0);
            let row_h = crate::widgets::control::h(ui.ctx());
            let cancel_w = button_text_width(ui, cancel_text.as_ref());
            let import_w = button_text_width(ui, import_text.as_ref());
            crate::ui_kit::layout::SlotRow::new()
                .content()
                .content()
                .gap(gap)
                .height(row_h)
                .show(ui, &[cancel_w, import_w], |cells| {
                    cells.child_centered(0, |ui| {
                        if ui.button(cancel_text.as_ref()).clicked() {
                            action = Some(false);
                        }
                    });
                    cells.child_centered(1, |ui| {
                        if ui
                            .add_enabled(any, egui::Button::new(import_text.as_ref()))
                            .clicked()
                        {
                            action = Some(true);
                        }
                    });
                });
        });

        if response.should_close() {
            action = Some(false);
        }
        match action {
            Some(true) => self.start_midi_import_apply(),
            Some(false) => self.jobs.midi_import.pending = None,
            None => {}
        }
    }

    /// 接收 File->Open / 压缩包内 `.mid` 的轨目录预检结果，进入选轨确认。
    pub(crate) fn begin_open_midi_selection(&mut self, request: Box<MidiSelectionRequest>) {
        let include = request
            .catalog
            .tracks
            .iter()
            .map(|track| track.has_midi_message)
            .collect();
        self.jobs.midi_import.open_pending = Some(OpenMidiPending { request, include });
    }

    /// 直接打开 MIDI（或压缩包内 `.mid`）的选轨确认框：确认后只转换选中轨。
    pub(crate) fn show_open_midi_selection_ui(&mut self, ctx: &egui::Context) {
        if self.jobs.midi_import.open_pending.is_none() {
            return;
        }
        let mut action = None;
        let response = egui::Modal::new(egui::Id::unique("midi_open_confirm")).show(ctx, |ui| {
            let Some(pending) = self.jobs.midi_import.open_pending.as_mut() else {
                return;
            };
            ui.set_width(560.0);
            ui.heading(t!("midi_import.title"));
            ui.label(&pending.request.path);
            let content_track_count = pending
                .request
                .catalog
                .tracks
                .iter()
                .filter(|track| track.has_midi_message)
                .count();
            ui.label(t!(
                "midi_import.summary",
                tracks = content_track_count,
                notes = pending.request.catalog.note_count,
                ppq = pending.request.catalog.ppq
            ));
            if pending.request.catalog.tempo_events > 0
                || pending.request.catalog.time_sig_events > 0
            {
                ui.label(t!(
                    "midi_import.open_conductor",
                    tempo = pending.request.catalog.tempo_events,
                    sig = pending.request.catalog.time_sig_events
                ));
            }
            ui.separator();
            ui.label(t!("midi_import.tracks"));
            egui::ScrollArea::vertical()
                .max_height(240.0)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for track in pending
                        .request
                        .catalog
                        .tracks
                        .iter()
                        .filter(|track| track.has_midi_message)
                    {
                        let raw_index = track.raw_index;
                        let mut checked = pending.include.get(raw_index).copied().unwrap_or(false);
                        let name = if track.name.is_empty() {
                            format!("Track {}", raw_index + 1)
                        } else {
                            track.name.clone()
                        };
                        let meta = track_meta_text(
                            track.port,
                            track.channel,
                            track.note_count,
                            track.audible_note_count,
                            track.has_automation,
                        );
                        draw_track_row(ui, &mut checked, &name, &meta);
                        if let Some(slot) = pending.include.get_mut(raw_index) {
                            *slot = checked;
                        }
                    }
                });
            ui.separator();
            let cancel_text = t!("common.cancel");
            let open_text = t!("file.open");
            let any = pending.request.catalog.tracks.iter().any(|track| {
                track.has_midi_message
                    && pending
                        .include
                        .get(track.raw_index)
                        .copied()
                        .unwrap_or(false)
            });
            let gap = crate::scaling::scaled_font(ui.ctx(), 8.0);
            let row_h = crate::widgets::control::h(ui.ctx());
            let cancel_w = button_text_width(ui, cancel_text.as_ref());
            let open_w = button_text_width(ui, open_text.as_ref());
            crate::ui_kit::layout::SlotRow::new()
                .content()
                .content()
                .gap(gap)
                .height(row_h)
                .show(ui, &[cancel_w, open_w], |cells| {
                    cells.child_centered(0, |ui| {
                        if ui.button(cancel_text.as_ref()).clicked() {
                            action = Some(false);
                        }
                    });
                    cells.child_centered(1, |ui| {
                        if ui
                            .add_enabled(any, egui::Button::new(open_text.as_ref()))
                            .clicked()
                        {
                            action = Some(true);
                        }
                    });
                });
        });
        if response.should_close() {
            action = Some(false);
        }
        match action {
            Some(true) => self.confirm_open_midi_selection(),
            Some(false) => self.cancel_open_midi_selection(),
            None => {}
        }
    }

    fn confirm_open_midi_selection(&mut self) {
        let Some(pending) = self.jobs.midi_import.open_pending.take() else {
            return;
        };
        let request = *pending.request;
        let selected = pending.include;
        if !self.jobs.file_loader.start_midi_selection(
            request.path,
            request.archive_path,
            request.archive,
            request.encoding,
            &selected,
        ) {
            self.platform.notifications.finish_progress(
                crate::widgets::toast::LOADING_PROGRESS_ID,
                crate::widgets::toast::ProgressOutcome::Failed,
                toast_text!("toast.open_failed"),
                toast_text!("midi_import.failed"),
                None,
            );
        }
    }

    fn cancel_open_midi_selection(&mut self) {
        let Some(pending) = self.jobs.midi_import.open_pending.take() else {
            return;
        };
        self.platform.notifications.finish_progress(
            crate::widgets::toast::LOADING_PROGRESS_ID,
            crate::widgets::toast::ProgressOutcome::Aborted,
            toast_text!("toast.export_aborted"),
            pending.request.path,
            None,
        );
    }

    /// 图册演示：导入扫描进行中（含取消按钮）。
    pub(crate) fn open_midi_import_scan_demo(&mut self) {
        let (_tx, rx) = mpsc::channel();
        self.jobs.midi_import.scan = Some(ScanJob {
            path: "/demo/超大工程.mid".to_string(),
            rx,
            progress: Arc::new(AtomicU32::new(420)),
            cancel: Arc::new(AtomicBool::new(false)),
        });
    }

    /// 图册演示：File->Open / 归档 MIDI 的预检选轨确认框。
    pub(crate) fn open_midi_open_select_demo(&mut self) {
        use yinhe_midi::{MidiTrackCatalog, MidiTrackCatalogEntry};
        let catalog = MidiTrackCatalog {
            ppq: 480,
            tracks: vec![
                MidiTrackCatalogEntry {
                    raw_index: 0,
                    name: "Conductor".to_string(),
                    port: 0,
                    channel: 0,
                    has_midi_message: false,
                    note_count: 0,
                    audible_note_count: 0,
                    has_automation: false,
                },
                MidiTrackCatalogEntry {
                    raw_index: 1,
                    name: "钢琴".to_string(),
                    port: 0,
                    channel: 0,
                    has_midi_message: true,
                    note_count: 128_000,
                    audible_note_count: 120_000,
                    has_automation: true,
                },
                MidiTrackCatalogEntry {
                    raw_index: 2,
                    name: "音符画".to_string(),
                    port: 0,
                    channel: 1,
                    has_midi_message: true,
                    note_count: 60_000,
                    audible_note_count: 60_000,
                    has_automation: false,
                },
                MidiTrackCatalogEntry {
                    raw_index: 3,
                    name: "FX".to_string(),
                    port: 0,
                    channel: 2,
                    has_midi_message: true,
                    note_count: 64,
                    audible_note_count: 64,
                    has_automation: true,
                },
            ],
            note_count: 188_064,
            audible_note_count: 180_064,
            tempo_events: 2,
            time_sig_events: 1,
            key_sig_events: 0,
            marker_events: 1,
            lyric_events: 0,
            song_title: Some("Demo".to_string()),
            artists: vec!["Demo".to_string()],
        };
        self.begin_open_midi_selection(Box::new(MidiSelectionRequest {
            path: "/demo/作品.mid".to_string(),
            archive_path: None,
            archive: None,
            catalog: Box::new(catalog),
            encoding: yinhe_midi::MidiImportEncoding::Utf8,
        }));
    }

    fn start_midi_import_apply(&mut self) {
        let Some(pending) = self.jobs.midi_import.pending.take() else {
            return;
        };
        let Some(idx) = self.docs.workspace_mut().active_doc else {
            self.show_error(
                toast_text!("midi_import.failed"),
                toast_text!("midi_import.no_doc"),
            );
            return;
        };
        let before = self.docs.workspace_mut().documents[idx].capture_snapshot();
        let model = Arc::clone(&self.docs.workspace_mut().documents[idx].data.model);
        let encoding = self.settings.audio().file_tasks.midi_import_encoding;
        let selected = pending.include;
        let allocate_free = pending.allocate_free;
        let path = pending.path;
        let progress = Arc::new(AtomicU32::new(0));
        let cancel = Arc::new(AtomicBool::new(false));
        let p = Arc::clone(&progress);
        let cancel_thread = Arc::clone(&cancel);
        let (tx, rx) = mpsc::channel();
        let spawn = std::thread::Builder::new()
            .name("yinhe-midi-import-apply".into())
            .stack_size(64 * 1024 * 1024)
            .spawn(move || {
                let src = match yinhe_midi::parse_file_with_track_selection_cancel(
                    &path,
                    encoding,
                    &selected,
                    cancel_thread.as_ref(),
                    |pr| {
                        p.store(
                            (pr.fraction.clamp(0.0, 1.0) * 700.0) as u32,
                            Ordering::Relaxed,
                        );
                    },
                ) {
                    Ok(model) => model,
                    Err(e) => {
                        if !cancel_thread.load(Ordering::Relaxed)
                            && !matches!(e, yinhe_midi::MidiError::Cancelled)
                        {
                            let _ = tx.send(Err(e.to_string()));
                        }
                        return;
                    }
                };
                if cancel_thread.load(Ordering::Relaxed) {
                    return;
                }
                // Master 是模型自带的全局指挥轨，不属于源 MIDI 轨，不能再作为内容轨导入。
                let include: Vec<bool> = src
                    .tracks
                    .iter()
                    .map(|track| track.kind != yinhe_core::TrackKind::Master)
                    .collect();
                let opts = MidiImportOptions {
                    include,
                    channel_mode: if allocate_free {
                        ImportChannelMode::AllocateFree
                    } else {
                        ImportChannelMode::KeepSource
                    },
                };
                let mut new_model = (*model).clone();
                let merged = merge_midi_into_model(&mut new_model, src, &opts, |f| {
                    p.store(
                        (700.0 + f.clamp(0.0, 1.0) * 300.0) as u32,
                        Ordering::Relaxed,
                    );
                });
                if cancel_thread.load(Ordering::Relaxed) {
                    return;
                }
                let _ = tx.send(Ok((new_model, merged)));
            });
        if spawn.is_err() {
            self.show_error(
                toast_text!("midi_import.failed"),
                toast_text!("midi_import.thread_failed"),
            );
            return;
        }
        self.jobs.midi_import.apply = Some(ApplyJob {
            doc_id: self.docs.workspace_mut().documents[idx].doc_id,
            rx,
            progress,
            cancel,
            before,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::kittest::Queryable;

    #[test]
    fn track_row_checkbox_toggles_and_columns_stay_in_width() {
        let checked = std::rc::Rc::new(std::cell::Cell::new(false));
        let state = checked.clone();
        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(egui::vec2(480.0, 80.0))
            .build_ui(move |ui| {
                let mut value = state.get();
                draw_track_row(ui, &mut value, "钢琴", "CH A1 · 64 notes");
                state.set(value);
            });
        h.run();
        let cb = h.get_by_role(egui::Role::CheckBox);
        cb.click();
        h.run();
        assert!(checked.get(), "轨道勾选框应可点击并回写状态");
    }
}
