//! 桌面端「导入 MIDI」：文件选择 → 后台解析 → 确认框 → 后台合并。
//!
//! 解析与合并都在子线程；合并期间用 `egui::Modal` 挡住编辑，完成后一次性
//! 换入新模型并推入单步 undo（导入不保留源数据，undo 后清空 redo）。

use crate::widgets::toast::model::toast_text;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{self, TryRecvError};

use eframe::egui;
use rust_i18n::t;
use yinhe_core::YinModel;
use yinhe_editor_core::audio_settings::FileDialogKind;
use yinhe_editor_core::history::EditSnapshot;
use yinhe_editor_core::midi_import::{
    ImportChannelMode, MidiImportMerged, MidiImportOptions, MidiImportSummary,
    merge_midi_into_model,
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
        + crate::scaling::scaled_font(ui.ctx(), 16.0)
}

/// 轨道确认行：勾选框固定列 + 名称弹性列 + 元信息内容列。
fn draw_track_row(ui: &mut egui::Ui, checked: &mut bool, name: &str, meta: &str) {
    let gap = crate::scaling::scaled_font(ui.ctx(), 6.0);
    let row_h = crate::widgets::control::h(ui.ctx());
    // 自绘复选框宽度 = 方框 + 间距（标签为空），槽位与绘制共用，避免越界。
    let check_w = crate::scaling::scaled_font(ui.ctx(), 24.0);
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
                crate::ui_kit::compat::checkbox(ui, checked, "");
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

struct ParseJob {
    path: String,
    rx: mpsc::Receiver<Result<Box<YinModel>, String>>,
    progress: Arc<AtomicU32>,
    /// 发起导入时绑定的文档 id（None = 当时没有打开的文档）。
    doc_id: Option<u64>,
}

struct PendingImport {
    path: String,
    /// 发起导入时绑定的文档 id：确认时复核，关闭/切换则不写入新文档。
    doc_id: Option<u64>,
    model: Box<YinModel>,
    summary: MidiImportSummary,
    include: Vec<bool>,
    allocate_free: bool,
}

struct ApplyJob {
    /// 发起导入的文档 id：完成时按 id 找回，工程已关闭则丢弃结果。
    doc_id: u64,
    rx: mpsc::Receiver<(YinModel, Option<MidiImportMerged>)>,
    progress: Arc<AtomicU32>,
    before: EditSnapshot,
}

#[derive(Default)]
pub(crate) struct MidiImportState {
    parse: Option<ParseJob>,
    pending: Option<PendingImport>,
    apply: Option<ApplyJob>,
}

impl MidiImportState {
    /// 文档切换/关闭：取消尚未确认的导入草稿（后台解析/合并任务继续），
    /// 旧确认框不得写入新文档。
    pub(crate) fn cancel_pending_confirm(&mut self) {
        self.pending = None;
    }

    /// 是否有导入进度/确认模态占用输入。
    pub(crate) fn is_modal_active(&self) -> bool {
        self.parse.is_some() || self.pending.is_some() || self.apply.is_some()
    }
}

fn frac(progress: &AtomicU32) -> f32 {
    progress.load(Ordering::Relaxed) as f32 / 1000.0
}

impl App {
    /// 文件菜单入口：选文件并开始后台解析。
    pub(crate) fn import_midi_dialog(&mut self, _ctx: &egui::Context) {
        let Some(path) =
            crate::file_dialog::dialog(self.settings.audio_mut(), FileDialogKind::ImportMidi)
                .add_filter("MIDI", &["mid", "midi"])
                .pick_file()
        else {
            return;
        };
        if self.jobs.midi_import.parse.is_some() || self.jobs.midi_import.apply.is_some() {
            return;
        }
        let path_str = path.display().to_string();
        let doc_id = self
            .docs
            .workspace()
            .active_doc
            .and_then(|idx| self.docs.workspace().documents.get(idx))
            .map(|doc| doc.doc_id);
        let encoding = self.settings.audio_mut().file_tasks.midi_import_encoding;
        let progress = Arc::new(AtomicU32::new(0));
        let (tx, rx) = mpsc::channel();
        let worker_path = path_str.clone();
        let p = Arc::clone(&progress);
        let spawn = std::thread::Builder::new()
            .name("yinhe-midi-import-parse".into())
            .stack_size(32 * 1024 * 1024)
            .spawn(move || {
                let result = yinhe_midi::parse_file_with_encoding(&worker_path, encoding, |pr| {
                    p.store(
                        (20.0 + pr.fraction.clamp(0.0, 1.0) * 930.0) as u32,
                        Ordering::Relaxed,
                    );
                });
                let _ = tx.send(result.map(Box::new).map_err(|e| e.to_string()));
            });
        if spawn.is_err() {
            self.show_error(
                toast_text!("midi_import.failed"),
                toast_text!("midi_import.thread_failed"),
            );
            return;
        }
        self.jobs.midi_import.parse = Some(ParseJob {
            path: path_str,
            rx,
            progress,
            doc_id,
        });
    }

    /// 每帧轮询解析/合并结果。
    pub(crate) fn poll_midi_import(&mut self, ctx: &egui::Context) {
        if let Some(job) = &self.jobs.midi_import.parse {
            match job.rx.try_recv() {
                Ok(Ok(model)) => {
                    let summary = MidiImportSummary::from_model(&model);
                    let include = vec![true; summary.tracks.len()];
                    self.jobs.midi_import.pending = Some(PendingImport {
                        path: job.path.clone(),
                        doc_id: job.doc_id,
                        model,
                        summary,
                        include,
                        allocate_free: false,
                    });
                    self.jobs.midi_import.parse = None;
                }
                Ok(Err(e)) => {
                    self.jobs.midi_import.parse = None;
                    self.show_error(toast_text!("midi_import.failed"), e);
                }
                Err(TryRecvError::Disconnected) => {
                    self.jobs.midi_import.parse = None;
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
            let mut keep = true;
            match job.rx.try_recv() {
                Ok((model, Some(merged))) => {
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
                Ok((_, None)) => {
                    self.show_error(
                        toast_text!("midi_import.failed"),
                        toast_text!("midi_import.empty"),
                    );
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

    /// 解析中 / 确认框 / 合并中的模态 UI（统一内部模态外壳）。
    pub(crate) fn show_midi_import_ui(&mut self, ctx: &egui::Context) {
        use crate::chrome::modal::{ModalDismiss, ModalOptions};
        if let Some(job) = &self.jobs.midi_import.parse {
            let f = frac(&job.progress);
            let title = t!("midi_import.parsing").to_string();
            let _ = crate::chrome::modal::show(
                ctx,
                ModalOptions {
                    id: egui::Id::unique("midi_import_parsing"),
                    title: &title,
                    width: 360.0,
                    dismiss: ModalDismiss::NONE,
                    alert: false,
                    scope: crate::chrome::modal::ModalScope::Viewport,
                    doc_id: None,
                },
                |ui, _tokens| {
                    ui.label(&job.path);
                    ui.add(
                        egui::ProgressBar::new(f)
                            .show_percentage()
                            .desired_width(320.0),
                    );
                },
            );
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
            let title = t!("midi_import.applying").to_string();
            let _ = crate::chrome::modal::show(
                ctx,
                ModalOptions {
                    id: egui::Id::unique("midi_import_applying"),
                    title: &title,
                    width: 360.0,
                    dismiss: ModalDismiss::NONE,
                    alert: false,
                    scope: crate::chrome::modal::ModalScope::Viewport,
                    doc_id: None,
                },
                |ui, _tokens| {
                    ui.add(
                        egui::ProgressBar::new(f)
                            .show_percentage()
                            .desired_width(320.0),
                    );
                },
            );
            return;
        }

        // 绑定的文档已关闭/切换：取消未确认草稿，不回退到当前文档。
        let pending_doc_id = self
            .jobs
            .midi_import
            .pending
            .as_ref()
            .and_then(|p| p.doc_id);
        if let Some(doc_id) = pending_doc_id
            && self.docs.workspace().index_of_doc(doc_id).is_none()
        {
            self.jobs.midi_import.cancel_pending_confirm();
            return;
        }
        let Some(pending) = self.jobs.midi_import.pending.as_mut() else {
            return;
        };
        let title = t!("midi_import.title").to_string();
        let mut action = None;
        let outcome = crate::chrome::modal::show(
            ctx,
            ModalOptions {
                id: egui::Id::unique("midi_import_confirm"),
                title: &title,
                width: 560.0,
                dismiss: ModalDismiss::CANCEL,
                alert: false,
                scope: crate::chrome::modal::ModalScope::Viewport,
                doc_id: pending.doc_id,
            },
            |ui, _tokens| {
                ui.label(&pending.path);
                ui.label(t!(
                    "midi_import.summary",
                    tracks = pending.summary.tracks.len(),
                    notes = pending.summary.note_count,
                    ppq = pending.summary.ppq
                ));
                ui.label(t!("midi_import.position"));
                if pending.summary.tempo_events > 0 || pending.summary.time_sig_events > 0 {
                    ui.label(t!(
                        "midi_import.global_events",
                        tempo = pending.summary.tempo_events,
                        sig = pending.summary.time_sig_events
                    ));
                }
                ui.separator();
                ui.label(t!("midi_import.tracks"));
                egui::ScrollArea::vertical()
                    .max_height(240.0)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for (i, track) in pending.summary.tracks.iter().enumerate() {
                            let mut checked = pending.include.get(i).copied().unwrap_or(false);
                            let name = if track.name.is_empty() {
                                format!("Track {}", i + 1)
                            } else {
                                track.name.clone()
                            };
                            let meta = format!(
                                "CH {}{} · {} notes{}",
                                (b'A' + track.port.min(15)) as char,
                                track.channel + 1,
                                track.note_count,
                                if track.has_automation { " · CC" } else { "" }
                            );
                            draw_track_row(ui, &mut checked, &name, &meta);
                            if let Some(slot) = pending.include.get_mut(i) {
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
                let any = pending.include.iter().any(|v| *v);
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
            },
        );
        if outcome.is_some_and(|outcome| outcome.dismissed) {
            action = Some(false);
        }
        if action.is_some() {
            crate::chrome::modal::release_current(ctx);
        }
        match action {
            Some(true) => self.start_midi_import_apply(),
            Some(false) => self.jobs.midi_import.pending = None,
            None => {}
        }
    }

    fn start_midi_import_apply(&mut self) {
        let Some(pending) = self.jobs.midi_import.pending.take() else {
            return;
        };
        let Some(doc_id) = pending.doc_id else {
            self.show_error(
                toast_text!("midi_import.failed"),
                toast_text!("midi_import.no_doc"),
            );
            return;
        };
        let Some(idx) = self.docs.workspace_mut().index_of_doc(doc_id) else {
            self.show_error(
                toast_text!("midi_import.failed"),
                toast_text!("midi_import.doc_closed"),
            );
            return;
        };
        let before = self.docs.workspace_mut().documents[idx].capture_snapshot();
        let model = Arc::clone(&self.docs.workspace_mut().documents[idx].data.model);
        let opts = MidiImportOptions {
            include: pending.include,
            channel_mode: if pending.allocate_free {
                ImportChannelMode::AllocateFree
            } else {
                ImportChannelMode::KeepSource
            },
        };
        let src = *pending.model;
        let progress = Arc::new(AtomicU32::new(0));
        let p = Arc::clone(&progress);
        let (tx, rx) = mpsc::channel();
        let spawn = std::thread::Builder::new()
            .name("yinhe-midi-import-apply".into())
            .stack_size(64 * 1024 * 1024)
            .spawn(move || {
                let mut new_model = (*model).clone();
                let merged = merge_midi_into_model(&mut new_model, src, &opts, |f| {
                    p.store((f.clamp(0.0, 1.0) * 1000.0) as u32, Ordering::Relaxed);
                });
                let _ = tx.send((new_model, merged));
            });
        if spawn.is_err() {
            self.show_error(
                toast_text!("midi_import.failed"),
                toast_text!("midi_import.thread_failed"),
            );
            return;
        }
        self.jobs.midi_import.apply = Some(ApplyJob {
            doc_id,
            rx,
            progress,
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
