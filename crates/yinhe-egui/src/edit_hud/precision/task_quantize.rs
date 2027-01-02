//! F5 选中普通音符量化任务：起点/长度独立勾选、默认当前量化档、强度 0～100。

use eframe::egui;
use rust_i18n::t;
use yinhe_editor_core::document::Document;
use yinhe_editor_core::edit_state::SelRectState;
use yinhe_editor_core::{QuantizeGridContext, QuantizeNotesParams, quantize_note_with_context};

use super::{PrecisionBase, body_text, compare_hold, slider_u32_row, warning_text};
use crate::ui_kit::controls;
use crate::ui_kit::tokens::Tokens;

pub(crate) struct QuantizeTask {
    pub(crate) base: PrecisionBase,
    pub(crate) interval: u32,
    pub(crate) quantize_start: bool,
    pub(crate) quantize_length: bool,
    pub(crate) strength: u8,
    pub(crate) grid: QuantizeGridContext,
    pub(crate) ignored_notes: usize,
    pub(crate) ignored_regions: usize,
    pub(crate) preview_dirty: bool,
    pub(crate) has_changes: bool,
}

impl QuantizeTask {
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
        let grid = QuantizeGridContext::from_model(&doc.data.model);
        let base = PrecisionBase::new(doc, owner, sel_rect, editable, &[], true)?;
        let mut task = Self {
            base,
            interval,
            quantize_start: true,
            quantize_length: false,
            strength: 100,
            grid,
            ignored_notes,
            ignored_regions,
            preview_dirty: true,
            has_changes: false,
        };
        task.refresh();
        Some(task)
    }

    pub(crate) fn params(&self) -> QuantizeNotesParams {
        QuantizeNotesParams {
            interval: self.interval,
            quantize_start: self.quantize_start,
            quantize_length: self.quantize_length,
            strength: self.strength,
        }
    }

    pub(crate) fn refresh(&mut self) {
        let params = self.params();
        self.has_changes = !params.is_noop()
            && self.base.originals.iter().any(|(note, _)| {
                let after = quantize_note_with_context(*note, &params, &self.grid);
                after.start_tick != note.start_tick || after.end_tick != note.end_tick
            });
        self.preview_dirty = false;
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
        if self.preview_dirty || params.is_noop() {
            // 无变化/待计算时保留原件占位，避免隐藏原件后音符消失。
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
            return out;
        }
        let pad = self.interval;
        self.base
            .for_each_in_window(key_lo, key_hi, tick_lo, tick_hi, pad, pad, |note, key| {
                let after = quantize_note_with_context(note, &params, &self.grid);
                if after.start_tick < tick_hi && after.end_tick > tick_lo {
                    out.push((
                        after.start_tick,
                        after.end_tick,
                        key,
                        after.track,
                        after.velocity,
                    ));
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

        if self.interval == 0 {
            warning_text(
                ui,
                tokens,
                t!("edit_hud.task.quantize.grid_unavailable").as_ref(),
            );
        } else {
            let grid_row_start = ui.cursor().min;
            body_text(
                ui,
                tokens,
                t!("edit_hud.task.quantize.grid", ticks = self.interval).as_ref(),
            );
            let grid_row_end = egui::pos2(
                ui.max_rect().right(),
                ui.cursor().min.y.max(grid_row_start.y + 1.0),
            );
            crate::panel_catalog::publish_field_rect(
                ui.ctx(),
                crate::panel_catalog::FieldId::QuantizeGrid,
                egui::Rect::from_min_max(grid_row_start, grid_row_end),
            );
        }

        let start_label = t!("edit_hud.task.quantize.start");
        let length_label = t!("edit_hud.task.quantize.length");
        let mut quantize_start = self.quantize_start;
        let mut quantize_length = self.quantize_length;
        let options_row_start = ui.cursor().min;
        let options_row = ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = tokens.px(12.0);
            if controls::checkbox(ui, tokens, &mut quantize_start, start_label.as_ref(), true)
                .changed()
            {
                changed = true;
            }
            if controls::checkbox(
                ui,
                tokens,
                &mut quantize_length,
                length_label.as_ref(),
                true,
            )
            .changed()
            {
                changed = true;
            }
        });
        let options_row_end = egui::pos2(
            ui.max_rect().right(),
            options_row
                .response
                .rect
                .max
                .y
                .max(options_row_start.y + 1.0),
        );
        crate::panel_catalog::publish_field_rect(
            ui.ctx(),
            crate::panel_catalog::FieldId::QuantizeStart,
            egui::Rect::from_min_max(options_row_start, options_row_end),
        );
        crate::panel_catalog::publish_field_rect(
            ui.ctx(),
            crate::panel_catalog::FieldId::QuantizeLength,
            egui::Rect::from_min_max(options_row_start, options_row_end),
        );
        if quantize_start != self.quantize_start {
            self.quantize_start = quantize_start;
            self.preview_dirty = true;
        }
        if quantize_length != self.quantize_length {
            self.quantize_length = quantize_length;
            self.preview_dirty = true;
        }

        let strength_label = t!("edit_hud.task.quantize.strength");
        let mut strength = u32::from(self.strength);
        let strength_row_start = ui.cursor().min;
        let strength_changed = slider_u32_row(
            ui,
            tokens,
            strength_label.as_ref(),
            &mut strength,
            0..=100,
            "quantize_strength",
            "%",
        );
        let strength_row_end = egui::pos2(
            ui.max_rect().right(),
            ui.cursor().min.y.max(strength_row_start.y + 1.0),
        );
        crate::panel_catalog::publish_field_rect(
            ui.ctx(),
            crate::panel_catalog::FieldId::QuantizeStrength,
            egui::Rect::from_min_max(strength_row_start, strength_row_end),
        );
        if strength_changed {
            let next = strength.min(100) as u8;
            if next != self.strength {
                self.strength = next;
                self.preview_dirty = true;
                changed = true;
            }
        }
        changed
    }
}
