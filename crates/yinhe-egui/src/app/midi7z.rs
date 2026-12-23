//! 桌面端「导出压缩 MIDI（.7z）」：后台生成 MIDI + LZMA2 压缩。
//!
//! 生成/压缩期间用模态进度挡住编辑；模型在开始时 `Arc` 快照，之后的编辑
//! 不影响本次导出。

use crate::widgets::toast::model::toast_text;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, TryRecvError};
use std::sync::{Arc, Mutex};

use eframe::egui;
use rust_i18n::t;
use yinhe_editor_core::audio_settings::FileDialogKind;
use yinhe_editor_core::midi_7z::{MidiArchiveFormat, export_midi_archive};
use yinhe_midi::MidiExportOptions;

use crate::app::App;

struct Job {
    path: PathBuf,
    rx: mpsc::Receiver<Result<(), String>>,
    progress: Arc<Mutex<f32>>,
    pause: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
}

/// 压缩包导出进度数据源：标题栏通知条渲染时 pull。
struct ArchiveToastSource {
    progress: Arc<Mutex<f32>>,
    pause: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
}

impl crate::widgets::toast::model::ProgressSource for ArchiveToastSource {
    fn title(&self) -> String {
        t!("toast.exporting_archive").to_string()
    }
    fn fraction(&self) -> f32 {
        self.progress
            .lock()
            .map(|p| p.clamp(0.0, 1.0))
            .unwrap_or(0.0)
    }
    fn cancel(&self) -> Option<Arc<AtomicBool>> {
        Some(self.cancel.clone())
    }
    fn pause(&self) -> Option<Arc<AtomicBool>> {
        Some(self.pause.clone())
    }
}

#[derive(Default)]
pub(crate) struct Midi7zState {
    /// 等待用户选择 7z / zip。
    pub choose: bool,
    pub format: MidiArchiveFormat,
    job: Option<Job>,
}

impl App {
    /// 文件菜单入口：先选 7z / zip，再选保存路径。
    pub(crate) fn export_midi_archive_dialog(&mut self) {
        if self.jobs.midi7z.job.is_some() || self.jobs.midi7z.choose {
            return;
        }
        if self.docs.workspace_mut().active_doc.is_none() {
            return;
        }
        self.jobs.midi7z.format = MidiArchiveFormat::SevenZ;
        self.jobs.midi7z.choose = true;
    }

    fn start_midi_archive_export(&mut self, format: MidiArchiveFormat) {
        let Some(idx) = self.docs.workspace_mut().active_doc else {
            return;
        };
        let Some(doc_id) = self.docs.workspace().documents.get(idx).map(|d| d.doc_id) else {
            return;
        };
        let default_name = {
            let name = &self.docs.workspace_mut().documents[idx].file_name;
            let stem = std::path::Path::new(name)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("export");
            format!("{stem}.{}", format.extension())
        };
        let filter_name = if format == MidiArchiveFormat::Zip {
            "ZIP"
        } else {
            "7z"
        };
        let dialog =
            crate::file_dialog::dialog(self.settings.audio_mut(), FileDialogKind::ExportArchive)
                .add_filter(filter_name, &[format.extension()])
                .set_file_name(&default_name);
        self.begin_file_dialog(
            move || crate::file_dialog::single(dialog.save_file()),
            move |app, answer| {
                let Some(path) = answer.into_single() else {
                    return;
                };
                app.start_midi_archive_export_to(format, doc_id, path);
            },
        );
    }

    fn start_midi_archive_export_to(
        &mut self,
        format: MidiArchiveFormat,
        doc_id: u64,
        path: PathBuf,
    ) {
        if self.jobs.midi7z.job.is_some() {
            return;
        }
        let Some(idx) = self.docs.workspace_mut().index_of_doc(doc_id) else {
            return;
        };
        let path = path.with_extension(format.extension());
        let model = Arc::clone(&self.docs.workspace_mut().documents[idx].data.model);
        let opts = MidiExportOptions {
            encoding: self.settings.audio_mut().file_tasks.midi_export_encoding,
            rpn_full: self.settings.audio_mut().file_tasks.midi_export_rpn_full,
            curve_interpolate: self
                .settings
                .audio_mut()
                .file_tasks
                .midi_export_curve_interpolate,
            curve_density: self
                .settings
                .audio_mut()
                .file_tasks
                .midi_export_curve_density,
            strip_empty_tracks: self
                .settings
                .audio_mut()
                .file_tasks
                .midi_export_strip_empty_tracks,
            dedup_overlaps: self
                .settings
                .audio_mut()
                .file_tasks
                .midi_export_dedup_overlaps,
            midi_only_automation: self.midi_only_automation(),
        };
        let progress = Arc::new(Mutex::new(0.0));
        let pause = Arc::new(AtomicBool::new(false));
        let cancel = Arc::new(AtomicBool::new(false));
        let p = Arc::clone(&progress);
        let pause_thread = Arc::clone(&pause);
        let cancel_thread = Arc::clone(&cancel);
        let (tx, rx) = mpsc::channel();
        let out = path.clone();
        let spawn = std::thread::Builder::new()
            .name("yinhe-midi-archive".into())
            .stack_size(8 * 1024 * 1024)
            .spawn(move || {
                let result = export_midi_archive(
                    &model,
                    &out,
                    format,
                    &opts,
                    &pause_thread,
                    &cancel_thread,
                    |f| {
                        if let Ok(mut p) = p.lock() {
                            *p = f;
                        }
                    },
                );
                let _ = tx.send(result);
            });
        if spawn.is_err() {
            self.show_error(
                toast_text!("midi7z.failed"),
                toast_text!("midi7z.thread_failed"),
            );
            return;
        }
        self.warn_midi_mix_automation_losses(idx);
        self.jobs.midi7z.job = Some(Job {
            path,
            rx,
            progress,
            pause,
            cancel,
        });
    }

    pub(crate) fn poll_midi7z(&mut self, ctx: &egui::Context) {
        let Some(job) = self.jobs.midi7z.job.take() else {
            return;
        };
        let id = crate::widgets::toast::ARCHIVE_PROGRESS_ID;
        if !self.platform.notifications.is_dismissed(id) {
            self.platform.notifications.ensure_progress(
                id,
                crate::widgets::toast::ToastKind::Info,
                Arc::new(ArchiveToastSource {
                    progress: Arc::clone(&job.progress),
                    pause: Arc::clone(&job.pause),
                    cancel: Arc::clone(&job.cancel),
                }),
            );
        }

        let fname = job
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_string();
        let mut keep = false;
        match job.rx.try_recv() {
            Ok(Ok(())) => {
                let done = self.platform.notifications.finish_progress(
                    id,
                    crate::widgets::toast::ProgressOutcome::Completed,
                    toast_text!("midi7z.done"),
                    fname,
                    None,
                );
                if done != 0 {
                    self.platform.notifications.set_action_with_icon(
                        done,
                        toast_text!("dialog.export.open_folder"),
                        crate::widgets::toast::model::ToastActionKind::RevealInFolder(
                            job.path.clone(),
                        ),
                        Some(egui_material_icons::icons::ICON_FOLDER_OPEN),
                    );
                }
            }
            Ok(Err(e)) => {
                if job.cancel.load(Ordering::Relaxed) {
                    self.platform.notifications.finish_progress(
                        id,
                        crate::widgets::toast::ProgressOutcome::Aborted,
                        toast_text!("toast.export_aborted"),
                        fname,
                        None,
                    );
                } else {
                    self.platform.notifications.finish_progress(
                        id,
                        crate::widgets::toast::ProgressOutcome::Failed,
                        toast_text!("midi7z.failed"),
                        e,
                        None,
                    );
                }
            }
            Err(TryRecvError::Disconnected) => {
                self.platform.notifications.finish_progress(
                    id,
                    crate::widgets::toast::ProgressOutcome::Failed,
                    toast_text!("midi7z.failed"),
                    toast_text!("midi7z.thread_failed"),
                    None,
                );
            }
            Err(TryRecvError::Empty) => {
                keep = true;
                ctx.request_repaint_after(std::time::Duration::from_millis(80));
            }
        }
        if keep {
            self.jobs.midi7z.job = Some(job);
        }
    }

    pub(crate) fn show_midi7z_ui(&mut self, ctx: &egui::Context) {
        use std::cell::Cell;
        use std::rc::Rc;

        if self.jobs.midi7z.choose {
            let viewport_id = egui::ViewportId::from_hash_of("midi7z_choose");
            crate::chrome::dialog::raise_on_open(ctx, viewport_id);
            let title = t!("midi7z.choose_title").to_string();
            let format = Rc::new(Cell::new(self.jobs.midi7z.format));
            let chosen = Rc::new(Cell::new(None::<MidiArchiveFormat>));
            let cancelled = Rc::new(Cell::new(false));
            let open = Rc::new(Cell::new(true));
            let ctx_clone = ctx.clone();
            let format_cb = Rc::clone(&format);
            let chosen_cb = Rc::clone(&chosen);
            let cancelled_cb = Rc::clone(&cancelled);
            let open_cb = Rc::clone(&open);
            let title_cb = title.clone();
            let size = midi7z_choose_size(ctx);
            ctx_clone.show_viewport_immediate(
                viewport_id,
                crate::chrome::dialog::centered_viewport_builder(&ctx_clone, &title, size, false),
                move |vctx, _class| {
                    let mut close = vctx.input(|i| i.viewport().close_requested());
                    egui::CentralPanel::default()
                        .frame(egui::Frame {
                            fill: crate::theme::app_bg(),
                            ..Default::default()
                        })
                        .show(vctx, |ui| {
                            crate::chrome::dialog::title_bar(ui, &title_cb, &mut close, false);
                            crate::chrome::dialog::body_frame().show(ui, |ui| {
                                let btn_zone_h =
                                    crate::chrome::dialog_buttons::btn_zone_h(ui.ctx());
                                crate::chrome::dialog::content_with_bottom_buttons(
                                    ui,
                                    btn_zone_h,
                                    |ui| {
                                        ui.add_space(4.0);
                                        let ctx = ui.ctx().clone();
                                        ui.label(
                                            egui::RichText::new(t!("midi7z.choose_hint"))
                                                .size(crate::scaling::scaled_font(
                                                    &ctx,
                                                    crate::theme::BODY_FONT,
                                                ))
                                                .color(crate::theme::text_secondary()),
                                        );
                                        ui.add_space(crate::theme::GAP);
                                        let mut f = format_cb.get();
                                        crate::widgets::rows::list_card(ui, |ui| {
                                            if format_option_row(
                                                ui,
                                                f == MidiArchiveFormat::SevenZ,
                                                t!("midi7z.format_7z").as_ref(),
                                            ) {
                                                f = MidiArchiveFormat::SevenZ;
                                            }
                                            if format_option_row(
                                                ui,
                                                f == MidiArchiveFormat::Zip,
                                                t!("midi7z.format_zip").as_ref(),
                                            ) {
                                                f = MidiArchiveFormat::Zip;
                                            }
                                        });
                                        format_cb.set(f);
                                    },
                                    |ui| {
                                        use crate::chrome::dialog_buttons::{
                                            DialogButton, dialog_button_row,
                                        };
                                        let cancel = t!("common.cancel");
                                        let export = t!("midi7z.export");
                                        if let Some(idx) = dialog_button_row(
                                            ui,
                                            &[
                                                DialogButton::ghost(cancel.as_ref()),
                                                DialogButton::primary(export.as_ref()),
                                            ],
                                        ) {
                                            if idx == 1 {
                                                chosen_cb.set(Some(format_cb.get()));
                                            } else {
                                                cancelled_cb.set(true);
                                            }
                                            close = true;
                                        }
                                    },
                                );
                            });
                        });
                    if close {
                        vctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                        open_cb.set(false);
                    }
                },
            );
            if !open.get() {
                cancelled.set(true);
            }
            self.jobs.midi7z.format = format.get();
            if let Some(f) = chosen.get() {
                self.jobs.midi7z.choose = false;
                self.start_midi_archive_export(f);
            } else if cancelled.get() {
                self.jobs.midi7z.choose = false;
            }
        }
    }
}

/// 格式选项行：整行可点，圆点 + 文本，选中行使用柔色强调底。
fn format_option_row(ui: &mut egui::Ui, selected: bool, label: &str) -> bool {
    let ctx = ui.ctx().clone();
    let scale = |v: f32| crate::scaling::scaled_font(&ctx, v);
    let row_h = scale(36.0);
    let (rect, resp) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), row_h),
        egui::Sense::click(),
    );
    let radius = scale(8.0);
    if selected {
        let tint =
            yinhe_theme::egui_colors::mix(crate::theme::control_bg(), crate::theme::accent(), 0.16);
        ui.painter().rect_filled(rect, radius, tint);
    } else if resp.hovered() {
        ui.painter().rect_filled(
            rect,
            radius,
            crate::theme::hover_color(crate::theme::control_bg()),
        );
    }
    let dot_r = crate::widgets::radio::radius(&ctx);
    let dot_center = egui::pos2(rect.min.x + scale(16.0) + dot_r, rect.center().y);
    crate::widgets::radio::paint_radio(ui.painter(), dot_center, dot_r, selected, resp.hovered());
    ui.painter().text(
        egui::pos2(dot_center.x + dot_r + scale(8.0), rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::proportional(scale(crate::theme::BODY_FONT)),
        crate::theme::text_primary(),
    );
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::RadioButton, ui.is_enabled(), selected, label)
    });
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}

/// 压缩 MIDI 选择窗口按提示段落与两个格式行定高，底部只留确认区。
fn midi7z_choose_size(ctx: &egui::Context) -> [f32; 2] {
    let hint = t!("midi7z.choose_hint");
    let mut size = crate::chrome::dialog::content_size(ctx, 420., &[hint.as_ref()], 2);
    // 两个选项放进卡片（36 行高 + 6 内边距），比普通 32 行略高。
    size[1] += crate::scaling::scaled_font(ctx, 16.0);
    size
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choose_dialog_height_is_tight() {
        egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_size(egui::vec2(480., 320.))
            .build_ui(|ui| {
                let size = midi7z_choose_size(ui.ctx());
                assert!(size[1] < 230., "压缩 MIDI 窗口应收紧，实际 {}", size[1]);
                assert!(size[1] > 140., "窗口需容纳提示、选项与底栏");
            })
            .run();
    }
}
