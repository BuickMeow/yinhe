//! 桌面端「导出 FL Studio 工程（.flp / 压缩 .zip）」后台任务。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, TryRecvError};
use std::sync::{Arc, Mutex};

use eframe::egui;
use rust_i18n::t;
use yinhe_core::{TrackKind, YinModel};
use yinhe_editor_core::audio_settings::FileDialogKind;
use yinhe_flp::{FlpExportProgress, FlpExportStats};
use yinhe_mixer::MixerParams;

use crate::app::App;
use crate::widgets::toast::ToastKind;
use crate::widgets::toast::model::{LocalizedText, ProgressSource, toast_text};

type FlpExportResult = Result<FlpExportStats, (String, bool)>;

pub(crate) struct FlpExportState {
    pub running: bool,
    live: Arc<Mutex<f32>>,
    rx: Option<mpsc::Receiver<FlpExportResult>>,
    pub path: String,
    pause: Arc<AtomicBool>,
}

impl FlpExportState {
    pub fn new() -> Self {
        Self {
            running: false,
            live: Arc::new(Mutex::new(0.0)),
            rx: None,
            path: String::new(),
            pause: Arc::new(AtomicBool::new(false)),
        }
    }
}

struct FlpToastSource {
    live: Arc<Mutex<f32>>,
    pause: Arc<AtomicBool>,
}

impl ProgressSource for FlpToastSource {
    fn title(&self) -> String {
        t!("toast.exporting_flp").to_string()
    }

    fn fraction(&self) -> f32 {
        self.live.lock().map(|f| f.clamp(0.0, 1.0)).unwrap_or(0.0)
    }

    fn cancel(&self) -> Option<Arc<AtomicBool>> {
        None
    }

    fn pause(&self) -> Option<Arc<AtomicBool>> {
        Some(self.pause.clone())
    }
}

impl App {
    pub(crate) fn export_flp_dialog(&mut self) {
        if self.jobs.flp_export.running {
            return;
        }
        let Some(idx) = self.docs.workspace_mut().active_doc else {
            return;
        };
        let Some(doc_id) = self.docs.workspace().documents.get(idx).map(|d| d.doc_id) else {
            return;
        };
        let default_name = self.docs.workspace_mut().documents[idx].file_name.clone();
        let dialog =
            crate::file_dialog::dialog(self.settings.audio_mut(), FileDialogKind::ExportFlp)
                .add_filter(t!("file_dialog.flp").as_ref(), &["flp"])
                .add_filter(t!("file_dialog.flp_zip").as_ref(), &["zip"])
                .set_file_name(&default_name);
        self.begin_file_dialog(
            move || crate::file_dialog::single(dialog.save_file()),
            move |app, answer| {
                let Some(path) = answer.into_single() else {
                    return;
                };
                app.start_flp_export(doc_id, path);
            },
        );
    }

    fn start_flp_export(&mut self, doc_id: u64, mut path: PathBuf) {
        if self.jobs.flp_export.running {
            return;
        }
        let Some(idx) = self.docs.workspace_mut().index_of_doc(doc_id) else {
            return;
        };
        let ext = path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(|ext| ext.to_ascii_lowercase());
        let zip = ext.as_deref() == Some("zip");
        if !matches!(ext.as_deref(), Some("flp") | Some("zip")) {
            path.set_extension(if zip { "zip" } else { "flp" });
        }

        let (model, lossy) = {
            let doc = &self.docs.workspace().documents[idx];
            (
                Arc::clone(&doc.data.model),
                flp_has_lossy_content(&doc.data.model, &doc.mixer),
            )
        };
        if lossy {
            self.platform.notifications.push(
                ToastKind::Warning,
                toast_text!("toast.flp_export_lossy_title"),
                toast_text!("toast.flp_export_lossy"),
            );
        }

        let live = Arc::new(Mutex::new(0.0f32));
        let pause = Arc::new(AtomicBool::new(false));
        let pause_thread = Arc::clone(&pause);
        let live_thread = Arc::clone(&live);
        let (tx, rx) = mpsc::channel();
        let out = path.clone();
        let spawned = std::thread::Builder::new()
            .name("yinhe-flp-export".into())
            .stack_size(8 * 1024 * 1024)
            .spawn(move || {
                let result = yinhe_memtrace::with_tag(yinhe_memtrace::AllocTag::Midi, || {
                    let mut progress = |p: FlpExportProgress| {
                        while pause_thread.load(Ordering::Relaxed) {
                            std::thread::sleep(std::time::Duration::from_millis(20));
                        }
                        if let Ok(mut current) = live_thread.lock() {
                            *current = p.fraction();
                        }
                    };
                    let result = if zip {
                        yinhe_flp::write_zip_to_file_with_progress(&model, &out, &mut progress)
                    } else {
                        yinhe_flp::write_to_file_with_progress(&model, &out, &mut progress)
                    };
                    result.map_err(|err| (err.to_string(), err.is_storage_full()))
                });
                let _ = tx.send(result);
            });
        if let Err(err) = spawned {
            self.show_error(
                toast_text!("toast.flp_export_failed"),
                toast_text!("toast.export_thread_start_failed", e = err),
            );
            return;
        }
        self.jobs.flp_export.live = live;
        self.jobs.flp_export.pause = pause;
        self.jobs.flp_export.path = path.to_string_lossy().into_owned();
        self.jobs.flp_export.rx = Some(rx);
        self.jobs.flp_export.running = true;
    }

    pub(crate) fn poll_flp_export(&mut self, ctx: &egui::Context) {
        if !self.jobs.flp_export.running {
            return;
        }
        let id = crate::widgets::toast::FLP_EXPORT_PROGRESS_ID;
        if !self.platform.notifications.is_dismissed(id) {
            self.platform.notifications.ensure_progress(
                id,
                ToastKind::Info,
                Arc::new(FlpToastSource {
                    live: Arc::clone(&self.jobs.flp_export.live),
                    pause: Arc::clone(&self.jobs.flp_export.pause),
                }),
            );
        }
        let received = match self
            .jobs
            .flp_export
            .rx
            .as_ref()
            .map(std::sync::mpsc::Receiver::try_recv)
        {
            Some(Ok(result)) => result,
            Some(Err(TryRecvError::Empty)) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(80));
                return;
            }
            Some(Err(TryRecvError::Disconnected)) => {
                Err((t!("toast.export_thread_exited").to_string(), false))
            }
            None => return,
        };
        self.jobs.flp_export.running = false;
        self.jobs.flp_export.rx = None;
        let path = std::mem::take(&mut self.jobs.flp_export.path);
        let fname = Path::new(&path)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(&path)
            .to_string();
        match received {
            Ok(_) => {
                let id = self.platform.notifications.finish_progress(
                    id,
                    crate::widgets::toast::ProgressOutcome::Completed,
                    toast_text!("toast.flp_export_done"),
                    fname,
                    None,
                );
                if !path.is_empty() {
                    self.platform.notifications.set_action_with_icon(
                        id,
                        toast_text!("dialog.export.open_folder"),
                        crate::widgets::toast::model::ToastActionKind::RevealInFolder(
                            PathBuf::from(path),
                        ),
                        Some(egui_material_icons::icons::ICON_FOLDER_OPEN),
                    );
                }
            }
            Err((message, storage_full)) => {
                tracing::error!("Failed to export FLP: {message}");
                let (title, message) = if storage_full {
                    (
                        toast_text!("toast.disk_full_title"),
                        toast_text!("toast.disk_full_export"),
                    )
                } else {
                    (
                        toast_text!("toast.flp_export_failed"),
                        LocalizedText::plain(message),
                    )
                };
                self.platform.notifications.finish_progress(
                    id,
                    crate::widgets::toast::ProgressOutcome::Failed,
                    title,
                    message,
                    None,
                );
            }
        }
    }
}

/// 是否包含当前 FLP 版本未导出的内容（仅用于提示，不阻止导出）。
fn flp_has_lossy_content(model: &YinModel, mixer: &MixerParams) -> bool {
    !model.audio_sources.is_empty()
        || !model.conductor.tempo.events.is_empty()
        || !model.conductor.time_sig.is_empty()
        || model.tracks.iter().any(|track| {
            track.kind == TrackKind::Audio
                || !track.audio_clips.is_empty()
                || !track.automation_lanes.is_empty()
                || !track.program_change.is_empty()
                || !track.lyrics.is_empty()
                || !track.chord.is_empty()
        })
        || mixer.automation_lane_count() > 0
        || model.synth_params.iter().any(|params| !params.is_default())
        || model.bucket_note_count[132..]
            .iter()
            .any(|count| *count > 0)
}
