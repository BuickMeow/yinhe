//! F6 参数化切分任务：网格/等分、占空比、原始与结果数量、非法输入禁写。

use eframe::egui;
use rust_i18n::t;
use yinhe_editor_core::document::Document;
use yinhe_editor_core::edit_state::SelRectState;
use yinhe_editor_core::{SplitMode, SplitNotesParams, SplitParamError, split_note_pieces};

use super::{
    PrecisionBase, body_text, compare_hold, row_labeled_field, slider_u32_row, warning_text,
};
use crate::ui_kit::controls;
use crate::ui_kit::tokens::Tokens;

pub(crate) struct SplitTask {
    pub(crate) base: PrecisionBase,
    pub(crate) mode: SplitMode,
    pub(crate) interval: u32,
    pub(crate) parts: u32,
    pub(crate) duty_percent: u8,
    pub(crate) ignored_notes: usize,
    pub(crate) ignored_regions: usize,
    pub(crate) preview_dirty: bool,
    pub(crate) has_changes: bool,
    pub(crate) result_count: usize,
    pub(crate) error: Option<SplitParamError>,
}

fn split_error_key(error: SplitParamError) -> &'static str {
    match error {
        SplitParamError::NoGrid => "edit_hud.task.split.err.no_grid",
        SplitParamError::ZeroParts => "edit_hud.task.split.err.zero_parts",
        SplitParamError::PartsExceedLength => "edit_hud.task.split.err.parts_exceed_length",
        SplitParamError::InvalidDuty => "edit_hud.task.split.err.invalid_duty",
        SplitParamError::IdExhausted => "edit_hud.task.split.err.id_exhausted",
    }
}

impl SplitTask {
    pub(crate) fn start(
        doc: &Document,
        owner: egui::ViewportId,
        selection: &yinhe_core::Selection,
        sel_rect: SelRectState,
    ) -> Option<Self> {
        let editable = doc.editable_selected_notes_in(selection);
        if editable.is_empty() {
            return None;
        }
        let mut total_notes = 0usize;
        yinhe_editor_core::batch_ops::for_each_selected(&doc.data.model, selection, |_, _| {
            total_notes += 1
        });
        let ignored_notes = total_notes.saturating_sub(editable.len());
        let ignored_regions = selection.region_member_count();
        let ppq = doc.data.model.meta.ppq;
        let (sig_num, sig_den) = doc.data.model.tempo_map.time_sig_default;
        let interval = doc
            .edit
            .quantize_pianoroll
            .resolved_with_time_sig(
                doc.edit.pianoroll_view.base.pixels_per_tick as f32,
                ppq,
                sig_num,
                sig_den,
                true,
            )
            .tick_interval(ppq);
        let base = PrecisionBase::new(doc, owner, sel_rect, editable, &[], true)?;
        let mut task = Self {
            base,
            mode: SplitMode::Grid,
            interval,
            parts: 2,
            duty_percent: 100,
            ignored_notes,
            ignored_regions,
            preview_dirty: true,
            has_changes: false,
            result_count: 0,
            error: None,
        };
        task.refresh();
        Some(task)
    }

    pub(crate) fn params(&self) -> SplitNotesParams {
        SplitNotesParams {
            mode: self.mode,
            interval: self.interval,
            parts: self.parts,
            duty_percent: self.duty_percent,
        }
    }

    pub(crate) fn refresh(&mut self) {
        let params = self.params();
        self.error = None;
        self.result_count = 0;
        self.has_changes = false;
        if let Err(error) = params.validate() {
            self.error = Some(error);
            self.preview_dirty = false;
            return;
        }
        let mut total = 0usize;
        let mut changed = false;
        for (note, _) in &self.base.originals {
            match split_note_pieces(*note, &params) {
                Ok(pieces) => {
                    total = total.saturating_add(pieces.len());
                    if pieces.len() != 1 || pieces[0] != (note.start_tick, note.end_tick) {
                        changed = true;
                    }
                }
                Err(error) => {
                    self.error = Some(error);
                    self.result_count = 0;
                    self.has_changes = false;
                    self.preview_dirty = false;
                    return;
                }
            }
        }
        self.result_count = total;
        self.has_changes = changed;
        self.preview_dirty = false;
    }

    fn emit_originals(
        &self,
        key_lo: u8,
        key_hi: u8,
        tick_lo: u32,
        tick_hi: u32,
        out: &mut Vec<(u32, u32, u8, u16, u8)>,
    ) {
        self.base
            .for_each_in_window(key_lo, key_hi, tick_lo, tick_hi, 0, 0, |note, key| {
                if note.start_tick < tick_hi && note.end_tick > tick_lo {
                    out.push((
                        note.start_tick,
                        note.end_tick,
                        key,
                        note.track,
                        note.velocity,
                    ));
                }
            });
    }

    pub(crate) fn ghost_notes_in_window(
        &self,
        key_lo: u8,
        key_hi: u8,
        tick_lo: u32,
        tick_hi: u32,
    ) -> Vec<(u32, u32, u8, u16, u8)> {
        let mut out = Vec::new();
        if key_lo > key_hi || tick_lo >= tick_hi {
            return out;
        }
        let params = self.params();
        if self.preview_dirty || self.error.is_some() || params.validate().is_err() {
            // 非法输入或待计算：保留原件占位，不隐藏目标。
            self.emit_originals(key_lo, key_hi, tick_lo, tick_hi, &mut out);
            return out;
        }
        self.base
            .for_each_in_window(key_lo, key_hi, tick_lo, tick_hi, 0, 0, |note, key| {
                match split_note_pieces(note, &params) {
                    Ok(pieces) => {
                        for (start, end) in pieces {
                            if start < tick_hi && end > tick_lo {
                                out.push((start, end, key, note.track, note.velocity));
                            }
                        }
                    }
                    Err(_) => {
                        if note.start_tick < tick_hi && note.end_tick > tick_lo {
                            out.push((
                                note.start_tick,
                                note.end_tick,
                                key,
                                note.track,
                                note.velocity,
                            ));
                        }
                    }
                }
            });
        out
    }

    pub(crate) fn show_body(&mut self, ui: &mut egui::Ui, tokens: &Tokens) -> bool {
        let mut changed = false;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = tokens.px(4.0);
            compare_hold(ui, tokens, &mut self.base);
        });
        let note_count = self.base.originals.len();
        let scope = if self.ignored_notes > 0 || self.ignored_regions > 0 {
            t!(
                "edit_hud.task.scope_filtered",
                notes = note_count,
                notes_ignored = self.ignored_notes,
                regions = self.ignored_regions
            )
            .to_string()
        } else {
            t!("edit_hud.task.scope_notes", notes = note_count).to_string()
        };
        body_text(ui, tokens, &scope);

        let grid_label = t!("edit_hud.task.split.mode_grid");
        let equal_label = t!("edit_hud.task.split.mode_equal");
        let options = [grid_label.to_string(), equal_label.to_string()];
        let refs: Vec<&str> = options.iter().map(|s| s.as_str()).collect();
        let mut index = usize::from(self.mode == SplitMode::Equal);
        let mode_row_start = ui.cursor().min;
        let mode_changed =
            controls::segmented_control(ui, tokens, &refs, &mut index, "split_task_mode", true);
        let mode_row_end = egui::pos2(
            ui.max_rect().right(),
            ui.cursor().min.y.max(mode_row_start.y + 1.0),
        );
        crate::panel_catalog::publish_field_rect(
            ui.ctx(),
            crate::panel_catalog::FieldId::SplitMode,
            egui::Rect::from_min_max(mode_row_start, mode_row_end),
        );
        if mode_changed {
            let next = if index == 1 {
                SplitMode::Equal
            } else {
                SplitMode::Grid
            };
            if next != self.mode {
                self.mode = next;
                self.preview_dirty = true;
                changed = true;
            }
        }

        match self.mode {
            SplitMode::Grid => {
                let label = t!("edit_hud.task.split.grid");
                let mut interval = i64::from(self.interval);
                row_labeled_field(
                    ui,
                    tokens,
                    crate::panel_catalog::FieldId::SplitGrid,
                    label.as_ref(),
                    |ui, tokens| {
                        if controls::number_field_i64(
                            ui,
                            tokens,
                            &mut interval,
                            0..=i64::from(u32::MAX),
                            1,
                            tokens.px(96.0),
                            label.as_ref(),
                            true,
                        )
                        .changed()
                        {
                            changed = true;
                        }
                    },
                );
                if interval.clamp(0, i64::from(u32::MAX)) as u32 != self.interval {
                    self.interval = interval.clamp(0, i64::from(u32::MAX)) as u32;
                    self.preview_dirty = true;
                }
            }
            SplitMode::Equal => {
                let label = t!("edit_hud.task.split.parts");
                let mut parts = i64::from(self.parts);
                row_labeled_field(
                    ui,
                    tokens,
                    crate::panel_catalog::FieldId::SplitParts,
                    label.as_ref(),
                    |ui, tokens| {
                        if controls::number_field_i64(
                            ui,
                            tokens,
                            &mut parts,
                            0..=i64::from(u32::MAX),
                            1,
                            tokens.px(96.0),
                            label.as_ref(),
                            true,
                        )
                        .changed()
                        {
                            changed = true;
                        }
                    },
                );
                if parts.clamp(0, i64::from(u32::MAX)) as u32 != self.parts {
                    self.parts = parts.clamp(0, i64::from(u32::MAX)) as u32;
                    self.preview_dirty = true;
                }
            }
        }

        let duty_label = t!("edit_hud.task.split.duty");
        let mut duty = u32::from(self.duty_percent);
        let duty_row_start = ui.cursor().min;
        let duty_changed = slider_u32_row(
            ui,
            tokens,
            duty_label.as_ref(),
            &mut duty,
            0..=100,
            "split_task_duty",
            "%",
        );
        let duty_row_end = egui::pos2(
            ui.max_rect().right(),
            ui.cursor().min.y.max(duty_row_start.y + 1.0),
        );
        crate::panel_catalog::publish_field_rect(
            ui.ctx(),
            crate::panel_catalog::FieldId::SplitDuty,
            egui::Rect::from_min_max(duty_row_start, duty_row_end),
        );
        if duty_changed {
            let next = duty.min(100) as u8;
            if next != self.duty_percent {
                self.duty_percent = next;
                self.preview_dirty = true;
                changed = true;
            }
        }

        body_text(
            ui,
            tokens,
            t!("edit_hud.task.split.original_count", count = note_count).as_ref(),
        );
        if self.preview_dirty {
            body_text(ui, tokens, t!("edit_hud.task.pending").as_ref());
        } else if let Some(error) = self.error {
            warning_text(ui, tokens, t!(split_error_key(error)).as_ref());
        } else {
            body_text(
                ui,
                tokens,
                t!(
                    "edit_hud.task.split.result_count",
                    count = self.result_count
                )
                .as_ref(),
            );
        }
        changed
    }
}
