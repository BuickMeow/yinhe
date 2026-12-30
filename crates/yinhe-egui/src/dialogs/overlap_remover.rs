//! 音符去重（Overlap Remover，OR）弹窗：全曲后台分析 + 一次应用。
//!
//! 分析在后台线程对 `Arc<YinModel>` 只读快照进行（可取消），调节选项会
//! 取消旧任务并重新分析；确认时由调用方复核文档身份与数据版本，再以
//! 同一组选项执行 `Document::overlap_removal`。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;

use eframe::egui;
use rust_i18n::t;
use yinhe_core::{OrGrouping, OrMode, OrOptions, OrPriority, OrStats, YinModel};

use crate::ui_kit::controls;
use crate::ui_kit::tokens::Tokens;
use crate::ui_kit::typography::{self, TypeStyle};

pub(crate) enum OverlapRemoverAction {
    None,
    Apply {
        doc_id: u64,
        options: OrOptions,
        revision: u64,
    },
    Cancel,
}

struct AnalysisJob {
    rx: mpsc::Receiver<Option<OrStats>>,
    cancel: Arc<AtomicBool>,
    options: OrOptions,
    revision: u64,
}

pub(crate) struct OverlapRemoverDialogState {
    pub open: bool,
    owner: egui::ViewportId,
    doc_id: u64,
    grouping: OrGrouping,
    mode: OrMode,
    priority: OrPriority,
    job: Option<AnalysisJob>,
    stats: Option<(OrStats, OrOptions, u64)>,
}

impl Default for OverlapRemoverDialogState {
    fn default() -> Self {
        Self {
            open: false,
            owner: egui::ViewportId::ROOT,
            doc_id: 0,
            grouping: OrGrouping::SameTrack,
            mode: OrMode::ExactDuplicate,
            priority: OrPriority::OriginalOrder,
            job: None,
            stats: None,
        }
    }
}

impl OverlapRemoverDialogState {
    pub(crate) fn open(&mut self, owner: egui::ViewportId, doc_id: u64) {
        *self = Self {
            open: true,
            owner,
            doc_id,
            ..Self::default()
        };
    }

    pub(crate) fn owner(&self) -> egui::ViewportId {
        self.owner
    }

    pub(crate) fn doc_id(&self) -> u64 {
        self.doc_id
    }

    pub(crate) fn close(&mut self) {
        if let Some(job) = self.job.take() {
            job.cancel.store(true, Ordering::Relaxed);
        }
        self.open = false;
    }

    fn options(&self) -> OrOptions {
        OrOptions {
            grouping: self.grouping,
            mode: self.mode,
            priority: self.priority,
        }
    }

    fn poll_job(&mut self, ctx: &egui::Context) {
        let Some(job) = &self.job else {
            return;
        };
        match job.rx.try_recv() {
            Ok(Some(stats)) => {
                let options = job.options;
                let revision = job.revision;
                self.stats = Some((stats, options, revision));
                self.job = None;
            }
            Ok(None) => {
                self.job = None;
            }
            Err(mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(60));
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.job = None;
            }
        }
    }

    fn ensure_analysis(&mut self, model: &Arc<YinModel>, revision: u64) {
        let options = self.options();
        if let Some(job) = &self.job {
            if job.options == options && job.revision == revision {
                return;
            }
            job.cancel.store(true, Ordering::Relaxed);
            self.job = None;
        }
        if let Some((_, stats_opts, stats_rev)) = &self.stats
            && *stats_opts == options
            && *stats_rev == revision
        {
            return;
        }
        self.stats = None;
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_for_thread = cancel.clone();
        let model_for_thread = model.clone();
        let _ = std::thread::Builder::new()
            .name("yinhe-or-analyze".to_string())
            .spawn(move || {
                let result = yinhe_editor_core::analyze_overlap_removal_on_model_cancellable(
                    &model_for_thread,
                    options,
                    &cancel_for_thread,
                );
                let _ = tx.send(result);
            });
        self.job = Some(AnalysisJob {
            rx,
            cancel,
            options,
            revision,
        });
    }

    fn current_stats(&self, options: OrOptions, revision: u64) -> Option<OrStats> {
        self.stats
            .as_ref()
            .filter(|(_, opts, rev)| *opts == options && *rev == revision)
            .map(|(stats, _, _)| *stats)
    }

    pub(crate) fn show_modal(
        &mut self,
        ctx: &egui::Context,
        model: &Arc<YinModel>,
        revision: u64,
    ) -> OverlapRemoverAction {
        if !self.open || self.owner != ctx.viewport_id() {
            return OverlapRemoverAction::None;
        }
        self.poll_job(ctx);
        self.ensure_analysis(model, revision);

        let title = t!("dialog.overlap_remover.title").to_string();
        let analyze_label = t!("dialog.overlap_remover.analyze").to_string();
        let cancel_label = t!("common.cancel").to_string();
        let apply_label = t!("dialog.overlap_remover.apply").to_string();

        let options_before = self.options();
        let stats_before = self.current_stats(options_before, revision);
        let can_apply = stats_before.is_some_and(|s| s.removed + s.modified + s.added > 0);
        let doc_id = self.doc_id;

        let outcome = crate::chrome::modal::show_with_footer(
            ctx,
            crate::chrome::modal::ModalOptions {
                id: egui::Id::unique("overlap_remover_modal"),
                title: &title,
                width: 520.0,
                dismiss: crate::chrome::modal::ModalDismiss::CANCEL,
                alert: false,
                scope: crate::view_interaction::modal_input::ModalScope::Viewport,
                doc_id: Some(doc_id),
                draggable: false,
            },
            |ui, tokens| {
                ui.set_width(ui.available_width().max(1.0));
                ui.spacing_mut().item_spacing.y = tokens.px(8.0);
                self.body(ui, tokens, revision);
            },
            crate::chrome::modal::ModalFooter::new(vec![
                crate::chrome::modal::ModalButton::ghost(analyze_label),
                crate::chrome::modal::ModalButton::ghost(cancel_label),
                crate::chrome::modal::ModalButton::primary(apply_label).enabled(can_apply),
            ]),
        );
        self.ensure_analysis(model, revision);
        let Some(outcome) = outcome else {
            return OverlapRemoverAction::None;
        };
        let options_now = self.options();
        let stats_now = self.current_stats(options_now, revision);
        match outcome.footer_clicked {
            Some(0) => {
                // 重新分析：丢弃缓存并强制重启。
                if let Some(job) = self.job.take() {
                    job.cancel.store(true, Ordering::Relaxed);
                }
                self.stats = None;
                self.ensure_analysis(model, revision);
                OverlapRemoverAction::None
            }
            Some(1) => {
                self.close();
                crate::chrome::modal::release_current(ctx);
                OverlapRemoverAction::Cancel
            }
            Some(2) => {
                let Some(stats) = stats_now else {
                    return OverlapRemoverAction::None;
                };
                if stats.removed + stats.modified + stats.added == 0 {
                    return OverlapRemoverAction::None;
                }
                self.close();
                crate::chrome::modal::release_current(ctx);
                OverlapRemoverAction::Apply {
                    doc_id,
                    options: options_now,
                    revision,
                }
            }
            _ if outcome.dismissed => {
                self.close();
                crate::chrome::modal::release_current(ctx);
                OverlapRemoverAction::Cancel
            }
            _ => OverlapRemoverAction::None,
        }
    }

    fn body(&mut self, ui: &mut egui::Ui, tokens: &Tokens, revision: u64) {
        let options = self.options();

        // 处理范围：全曲（固定）。
        self.row_value(
            ui,
            tokens,
            t!("dialog.overlap_remover.scope").as_ref(),
            t!("dialog.overlap_remover.scope_all").as_ref(),
        );

        // 分组方式。
        let grouping_labels = [
            t!("dialog.overlap_remover.grouping.same_track"),
            t!("dialog.overlap_remover.grouping.port_channel"),
            t!("dialog.overlap_remover.grouping.all_tracks"),
        ];
        let grouping_refs: Vec<&str> = grouping_labels.iter().map(|s| s.as_ref()).collect();
        let mut grouping_idx = match self.grouping {
            OrGrouping::SameTrack => 0,
            OrGrouping::PortChannel => 1,
            OrGrouping::AllTracks => 2,
        };
        self.row_combo(
            ui,
            tokens,
            t!("dialog.overlap_remover.grouping").as_ref(),
            &mut grouping_idx,
            &grouping_refs,
            "or_grouping",
        );
        self.grouping = match grouping_idx {
            0 => OrGrouping::SameTrack,
            1 => OrGrouping::PortChannel,
            _ => OrGrouping::AllTracks,
        };

        // 去重方式。
        let mode_labels = [
            t!("dialog.overlap_remover.mode.exact"),
            t!("dialog.overlap_remover.mode.covered"),
            t!("dialog.overlap_remover.mode.trim"),
            t!("dialog.overlap_remover.mode.merge"),
        ];
        let mode_refs: Vec<&str> = mode_labels.iter().map(|s| s.as_ref()).collect();
        let mut mode_idx = match self.mode {
            OrMode::ExactDuplicate => 0,
            OrMode::RemoveCovered => 1,
            OrMode::TrimToNext => 2,
            OrMode::MergeOverlaps => 3,
        };
        self.row_combo(
            ui,
            tokens,
            t!("dialog.overlap_remover.mode").as_ref(),
            &mut mode_idx,
            &mode_refs,
            "or_mode",
        );
        self.mode = match mode_idx {
            0 => OrMode::ExactDuplicate,
            1 => OrMode::RemoveCovered,
            2 => OrMode::TrimToNext,
            _ => OrMode::MergeOverlaps,
        };

        // 保留优先级。
        let priority_labels = [
            t!("dialog.overlap_remover.priority.original"),
            t!("dialog.overlap_remover.priority.max_velocity"),
            t!("dialog.overlap_remover.priority.longest"),
            t!("dialog.overlap_remover.priority.earliest"),
            t!("dialog.overlap_remover.priority.latest"),
        ];
        let priority_refs: Vec<&str> = priority_labels.iter().map(|s| s.as_ref()).collect();
        let mut priority_idx = match self.priority {
            OrPriority::OriginalOrder => 0,
            OrPriority::MaxVelocity => 1,
            OrPriority::Longest => 2,
            OrPriority::EarliestStart => 3,
            OrPriority::LatestStart => 4,
        };
        self.row_combo(
            ui,
            tokens,
            t!("dialog.overlap_remover.priority").as_ref(),
            &mut priority_idx,
            &priority_refs,
            "or_priority",
        );
        self.priority = match priority_idx {
            0 => OrPriority::OriginalOrder,
            1 => OrPriority::MaxVelocity,
            2 => OrPriority::Longest,
            3 => OrPriority::EarliestStart,
            _ => OrPriority::LatestStart,
        };

        ui.add_space(tokens.px(4.0));
        let options_after = self.options();
        let stats = if options_after == options {
            self.current_stats(options_after, revision)
        } else {
            None
        };
        if let Some(stats) = stats {
            self.row_value(
                ui,
                tokens,
                t!("dialog.overlap_remover.original").as_ref(),
                &stats.original.to_string(),
            );
            self.row_value(
                ui,
                tokens,
                t!("dialog.overlap_remover.removed").as_ref(),
                &stats.removed.to_string(),
            );
            self.row_value(
                ui,
                tokens,
                t!("dialog.overlap_remover.modified").as_ref(),
                &stats.modified.to_string(),
            );
            if stats.added > 0 {
                self.row_value(
                    ui,
                    tokens,
                    t!("dialog.overlap_remover.added").as_ref(),
                    &stats.added.to_string(),
                );
            }
            self.row_value(
                ui,
                tokens,
                t!("dialog.overlap_remover.after").as_ref(),
                &stats.after.to_string(),
            );
            let reduction = if stats.original > 0 {
                (stats.original as f64 - stats.after as f64) / stats.original as f64 * 100.0
            } else {
                0.0
            };
            self.row_value(
                ui,
                tokens,
                t!("dialog.overlap_remover.reduction").as_ref(),
                &format!("{reduction:.2}%"),
            );
        } else {
            self.row_value(
                ui,
                tokens,
                t!("dialog.overlap_remover.stats").as_ref(),
                t!("dialog.overlap_remover.analyzing").as_ref(),
            );
        }
    }

    fn row_combo(
        &mut self,
        ui: &mut egui::Ui,
        tokens: &Tokens,
        label: &str,
        index: &mut usize,
        options: &[&str],
        salt: &str,
    ) {
        let _ = self;
        let row_h = tokens.px(32.0);
        ui.allocate_ui_with_layout(
            egui::vec2(ui.available_width().max(1.0), row_h),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = tokens.px(8.0);
                ui.allocate_ui_with_layout(
                    egui::vec2(tokens.px(140.0), row_h),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        let _ = typography::text(ui, tokens, TypeStyle::Body, label);
                    },
                );
                controls::combo_box(ui, tokens, index, options, 260.0, salt, true);
            },
        );
    }

    fn row_value(&self, ui: &mut egui::Ui, tokens: &Tokens, label: &str, value: &str) {
        let row_h = tokens.px(28.0);
        ui.allocate_ui_with_layout(
            egui::vec2(ui.available_width().max(1.0), row_h),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = tokens.px(8.0);
                ui.allocate_ui_with_layout(
                    egui::vec2(tokens.px(140.0), row_h),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        let _ = typography::text_colored(
                            ui,
                            tokens,
                            TypeStyle::Caption,
                            tokens.palette.text_2,
                            label,
                        );
                    },
                );
                let _ = typography::text(ui, tokens, TypeStyle::Body, value);
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_design() {
        let state = OverlapRemoverDialogState::default();
        let opts = state.options();
        assert_eq!(opts.grouping, OrGrouping::SameTrack);
        assert_eq!(opts.mode, OrMode::ExactDuplicate);
        assert_eq!(opts.priority, OrPriority::OriginalOrder);
    }

    #[test]
    fn close_cancels_background_job() {
        let mut state = OverlapRemoverDialogState::default();
        state.open(egui::ViewportId::ROOT, 1);
        let cancel = Arc::new(AtomicBool::new(false));
        let (_tx, rx) = mpsc::channel();
        state.job = Some(AnalysisJob {
            rx,
            cancel: cancel.clone(),
            options: state.options(),
            revision: 0,
        });
        state.close();
        assert!(cancel.load(Ordering::Relaxed), "关闭弹窗应取消分析任务");
        assert!(!state.open);
    }
}
