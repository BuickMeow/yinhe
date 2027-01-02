//! F4 时间渐变精确任务：端点/弯曲独立参数、派生读数、真实曲线与重置。

use eframe::egui;
use rust_i18n::t;
use yinhe_editor_core::document::Document;
use yinhe_editor_core::edit_state::SelRectState;
use yinhe_editor_core::time_warp::{FULL_BEND, warp_front_back_percent, warp_note, warp_tick};
use yinhe_types::Note;

use super::{
    PrecisionBase, body_text, compare_hold, ghost_action_button, row_labeled_field, warning_text,
};
use crate::ui_kit::controls;
use crate::ui_kit::tokens::Tokens;

pub(crate) struct WarpTask {
    pub(crate) base: PrecisionBase,
    pub(crate) origin_t0: f64,
    pub(crate) origin_t1: f64,
    pub(crate) t0: f64,
    pub(crate) t1: f64,
    pub(crate) bend: f32,
    pub(crate) ignored_regions: usize,
    pub(crate) preview_dirty: bool,
    pub(crate) has_changes: bool,
    pub(crate) invalid_range: bool,
}

fn warp_bounds(
    selection: &yinhe_core::Selection,
    sel_rect: &SelRectState,
    originals: &[(Note, u8)],
) -> Option<(f64, f64)> {
    if let Some(&(t0, t1, _, _)) = sel_rect.rects.first() {
        return Some((t0, t1));
    }
    if let Some(&(t0, t1, _, _, _, _)) = selection.rects.first() {
        return Some((f64::from(t0), f64::from(t1)));
    }
    let min_start = originals.iter().map(|(n, _)| n.start_tick).min()?;
    let max_end = originals.iter().map(|(n, _)| n.end_tick).max()?;
    Some((f64::from(min_start), f64::from(max_end.max(min_start + 1))))
}

/// 从 0..=u32::MAX 中找第一个满足单调谓词的 tick；不存在返回 u32::MAX+1。
fn first_tick_with(mut pred: impl FnMut(u32) -> bool) -> u64 {
    let mut lo = 0u64;
    let mut hi = u64::from(u32::MAX) + 1;
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if pred(mid as u32) {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    lo
}

impl WarpTask {
    pub(crate) fn start(
        doc: &Document,
        owner: egui::ViewportId,
        selection: &yinhe_core::Selection,
        sel_rect: SelRectState,
    ) -> Option<Self> {
        let mut originals = Vec::new();
        yinhe_editor_core::batch_ops::for_each_selected(&doc.data.model, selection, |note, key| {
            originals.push((*note, key))
        });
        if originals.is_empty() {
            return None;
        }
        let (t0, t1) = warp_bounds(selection, &sel_rect, &originals)?;
        let base = PrecisionBase::new(doc, owner, sel_rect, originals, &[], true)?;
        let mut task = Self {
            base,
            origin_t0: t0,
            origin_t1: t1,
            t0,
            t1,
            bend: 0.0,
            ignored_regions: selection.region_member_count(),
            preview_dirty: true,
            has_changes: false,
            invalid_range: false,
        };
        task.refresh();
        Some(task)
    }

    pub(crate) fn reset(&mut self) {
        self.t0 = self.origin_t0;
        self.t1 = self.origin_t1;
        self.bend = 0.0;
        self.preview_dirty = true;
    }

    pub(crate) fn refresh(&mut self) {
        self.invalid_range = !(self.t0.is_finite() && self.t1.is_finite() && self.t1 > self.t0);
        self.has_changes = if self.invalid_range || !self.bend.is_finite() || self.bend.abs() < 1e-4
        {
            false
        } else {
            self.base.originals.iter().any(|(note, _)| {
                let (start, end) =
                    warp_note(self.t0, self.t1, self.bend, note.start_tick, note.end_tick);
                start != note.start_tick || end != note.end_tick
            })
        };
        self.preview_dirty = false;
    }

    fn collect_originals_in_window(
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
        // 中性/非法区间显示原件占位（原件被隐藏，避免预览闪烁消失）。
        if self.invalid_range
            || !self.bend.is_finite()
            || self.bend.abs() < 1e-4
            || !self.t0.is_finite()
            || !self.t1.is_finite()
        {
            self.collect_originals_in_window(key_lo, key_hi, tick_lo, tick_hi, &mut out);
            return out;
        }
        let t0u = self.t0.round().clamp(0.0, f64::from(u32::MAX)) as u32;
        let t1u = self
            .t1
            .round()
            .max(f64::from(t0u).max(0.0) + 1.0)
            .clamp(0.0, f64::from(u32::MAX)) as u32;
        if tick_hi <= t0u || tick_lo >= t1u {
            return out;
        }
        let max_start = t1u.saturating_sub(1);
        let mapped_start = |tick: u32| -> u32 {
            warp_tick(self.t0, self.t1, self.bend, tick).clamp(t0u, max_start)
        };
        let lower_mapped = i128::from(tick_lo) - i128::from(self.base.max_len);
        if lower_mapped >= i128::from(max_start) {
            return out;
        }
        let src_lo = if lower_mapped < i128::from(t0u) {
            0u64
        } else {
            first_tick_with(|tick| i128::from(mapped_start(tick)) > lower_mapped)
        };
        let src_hi = if tick_hi > max_start {
            u64::from(u32::MAX) + 1
        } else {
            first_tick_with(|tick| mapped_start(tick) >= tick_hi)
        };
        if src_lo >= src_hi {
            return out;
        }
        self.base.for_each_in_tick_range(
            key_lo,
            key_hi,
            i128::from(src_lo),
            i128::from(src_hi),
            |note, key| {
                let (start, end) =
                    warp_note(self.t0, self.t1, self.bend, note.start_tick, note.end_tick);
                if start < tick_hi && end > tick_lo {
                    out.push((start, end, key, note.track, note.velocity));
                }
            },
        );
        out
    }

    pub(crate) fn show_body(&mut self, ui: &mut egui::Ui, tokens: &Tokens) -> bool {
        let mut changed = false;
        let reset_label = t!("edit_hud.task.reset");
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = tokens.px(4.0);
            compare_hold(ui, tokens, &mut self.base);
            if ghost_action_button(ui, tokens, reset_label.as_ref()) {
                self.reset();
                changed = true;
            }
        });

        let note_count = self.base.originals.len();
        let scope = if self.ignored_regions > 0 {
            t!(
                "edit_hud.task.scope_filtered",
                notes = note_count,
                notes_ignored = 0,
                regions = self.ignored_regions
            )
            .to_string()
        } else {
            t!("edit_hud.task.scope_notes", notes = note_count).to_string()
        };
        body_text(ui, tokens, &scope);

        let start_label = t!("edit_hud.task.warp.start_tick");
        let mut start_val = self.t0.round().clamp(0.0, f64::from(u32::MAX)) as i64;
        row_labeled_field(
            ui,
            tokens,
            crate::panel_catalog::FieldId::WarpStart,
            start_label.as_ref(),
            |ui, tokens| {
                if controls::number_field_i64(
                    ui,
                    tokens,
                    &mut start_val,
                    0..=i64::from(u32::MAX),
                    1,
                    tokens.px(96.0),
                    start_label.as_ref(),
                    true,
                )
                .changed()
                {
                    changed = true;
                }
            },
        );
        if (start_val as f64 - self.t0).abs() > f64::EPSILON {
            self.t0 = start_val as f64;
            self.preview_dirty = true;
        }
        let end_label = t!("edit_hud.task.warp.end_tick");
        let mut end_val = self.t1.round().clamp(0.0, f64::from(u32::MAX)) as i64;
        row_labeled_field(
            ui,
            tokens,
            crate::panel_catalog::FieldId::WarpEnd,
            end_label.as_ref(),
            |ui, tokens| {
                if controls::number_field_i64(
                    ui,
                    tokens,
                    &mut end_val,
                    0..=i64::from(u32::MAX),
                    1,
                    tokens.px(96.0),
                    end_label.as_ref(),
                    true,
                )
                .changed()
                {
                    changed = true;
                }
            },
        );
        if (end_val as f64 - self.t1).abs() > f64::EPSILON {
            self.t1 = end_val as f64;
            self.preview_dirty = true;
        }

        let mut bend = self.bend;
        let bend_label = t!("edit_hud.task.warp.bend");
        row_labeled_field(
            ui,
            tokens,
            crate::panel_catalog::FieldId::WarpBend,
            bend_label.as_ref(),
            |ui, tokens| {
                let slider_w =
                    ((ui.available_width() - tokens.px(78.0)) / tokens.factor).clamp(40.0, 110.0);
                if controls::slider(
                    ui,
                    tokens,
                    &mut bend,
                    -FULL_BEND..=FULL_BEND,
                    slider_w,
                    bend_label.as_ref(),
                    true,
                    Some(0.0),
                )
                .changed()
                {
                    changed = true;
                }
                if controls::number_field_f32(
                    ui,
                    tokens,
                    &mut bend,
                    -FULL_BEND..=FULL_BEND,
                    0.5,
                    2,
                    tokens.px(96.0),
                    bend_label.as_ref(),
                    true,
                )
                .changed()
                {
                    changed = true;
                }
            },
        );
        if (bend - self.bend).abs() > f32::EPSILON {
            self.bend = bend.clamp(-FULL_BEND, FULL_BEND);
            self.preview_dirty = true;
        }

        let (front, back) = warp_front_back_percent(self.bend);
        body_text(
            ui,
            tokens,
            t!("edit_hud.task.warp.derived", front = front, back = back).as_ref(),
        );
        if self.invalid_range {
            warning_text(ui, tokens, t!("edit_hud.task.warp.invalid_range").as_ref());
        }
        let chart_w = ui.available_width().max(tokens.px(80.0));
        let (rect, _) =
            ui.allocate_exact_size(egui::vec2(chart_w, tokens.px(108.0)), egui::Sense::hover());
        crate::widgets::warp_curve::paint_warp_curve(ui, tokens, rect, self.bend);
        changed
    }
}
