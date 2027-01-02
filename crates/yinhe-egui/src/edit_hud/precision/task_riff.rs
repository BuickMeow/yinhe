//! F3 Riff 精确任务：双轴延伸量/新增次数、尾段、精确统计与共享预览。

use eframe::egui;
use rust_i18n::t;
use yinhe_editor_core::document::Document;
use yinhe_editor_core::edit_state::SelRectState;
use yinhe_editor_core::{RepeatExtentParams, RiffExtentStats, riff_ghost_notes_in_window};
use yinhe_types::{MirinaeRegion, RegionId};

use super::{PrecisionBase, body_text, compare_hold, row_labeled_field};
use crate::piano_view::drag::riff_extent_breakdown;
use crate::ui_kit::controls;
use crate::ui_kit::tokens::Tokens;

pub(crate) struct RiffTask {
    pub(crate) base: PrecisionBase,
    pub(crate) sel_start: i64,
    pub(crate) sel_end: i64,
    pub(crate) key_start: i64,
    pub(crate) key_end: i64,
    pub(crate) region_snapshot: Vec<MirinaeRegion>,
    pub(crate) allow_overlap: bool,
    pub(crate) extent_ticks: i64,
    pub(crate) extent_keys: i64,
    pub(crate) stats: Option<RiffExtentStats>,
    pub(crate) preview_dirty: bool,
    pub(crate) has_changes: bool,
}

fn riff_bounds(
    selection: &yinhe_core::Selection,
    sel_rect: &SelRectState,
    originals: &[(yinhe_types::Note, u8)],
    region_ids: &[RegionId],
    model: &yinhe_core::YinModel,
) -> Option<(f64, f64, u8, u8)> {
    if let Some(&(t0, t1, k0, k1)) = sel_rect.rects.first()
        && t1 > t0
    {
        return Some((t0, t1, k0.min(k1), k0.max(k1)));
    }
    if let Some(&(t0, t1, k0, k1, _, _)) = selection.rects.first()
        && t1 > t0
    {
        return Some((f64::from(t0), f64::from(t1), k0.min(k1), k0.max(k1)));
    }
    let mut min_t = f64::INFINITY;
    let mut max_t = f64::NEG_INFINITY;
    let mut min_k = u8::MAX;
    let mut max_k = 0u8;
    let mut found = false;
    for (note, key) in originals {
        min_t = min_t.min(f64::from(note.start_tick));
        max_t = max_t.max(f64::from(note.end_tick));
        min_k = min_k.min(*key);
        max_k = max_k.max(*key);
        found = true;
    }
    for id in region_ids {
        if let Some(region) = model.region(*id)
            && let Some((t0, t1, k0, k1)) = region.geometry.rough_bounds()
        {
            min_t = min_t.min(t0);
            max_t = max_t.max(t1);
            min_k = min_k.min(k0.clamp(0.0, f64::from(yinhe_types::MAX_KEY)) as u8);
            max_k = max_k.max(k1.clamp(0.0, f64::from(yinhe_types::MAX_KEY)) as u8);
            found = true;
        }
    }
    (found && max_t > min_t).then_some((min_t, max_t, min_k, max_k))
}

impl RiffTask {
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
        let region_ids: Vec<RegionId> = selection.region_members().iter().copied().collect();
        let (t0, t1, k0, k1) = riff_bounds(
            selection,
            &sel_rect,
            &originals,
            &region_ids,
            &doc.data.model,
        )?;
        let sel_start = t0.round() as i64;
        let sel_end = t1.round() as i64;
        let key_start = i64::from(k0);
        let key_end = i64::from(k1) + 1;
        if sel_end <= sel_start || key_end <= key_start {
            return None;
        }
        let region_snapshot: Vec<MirinaeRegion> = region_ids
            .iter()
            .filter_map(|id| doc.data.model.region(*id).cloned())
            .collect();
        let base = PrecisionBase::new(doc, owner, sel_rect, originals, &region_ids, false)?;
        let mut task = Self {
            base,
            sel_start,
            sel_end,
            key_start,
            key_end,
            region_snapshot,
            allow_overlap: doc.edit.allow_overlapping_notes,
            extent_ticks: 0,
            extent_keys: 0,
            stats: None,
            preview_dirty: true,
            has_changes: false,
        };
        task.refresh(doc);
        Some(task)
    }

    pub(crate) fn target_count(&self) -> usize {
        self.base.originals.len() + self.region_snapshot.len()
    }

    pub(crate) fn period_ticks(&self) -> i64 {
        (self.sel_end - self.sel_start).max(1)
    }

    pub(crate) fn period_keys(&self) -> i64 {
        (self.key_end - self.key_start).max(1)
    }

    pub(crate) fn params(&self) -> RepeatExtentParams {
        RepeatExtentParams {
            sel_start: self.sel_start,
            sel_end: self.sel_end,
            extent_ticks: self.extent_ticks,
            key_start: self.key_start,
            key_end: self.key_end,
            extent_keys: self.extent_keys,
        }
    }

    /// 预览/统计/提交共用同一参数；统计不物化音符副本。
    pub(crate) fn refresh(&mut self, doc: &Document) {
        let params = self.params();
        let stats = doc.repeat_keys_extent_stats(&self.base.selection, params, self.allow_overlap);
        self.has_changes = stats.added_notes > 0 || stats.added_regions > 0;
        self.stats = Some(stats);
        self.preview_dirty = false;
    }

    pub(crate) fn verify_targets(&self, doc: &Document) -> bool {
        self.base.verify_note_targets(doc)
            && self.region_snapshot.iter().all(|original| {
                doc.data
                    .model
                    .region(original.id)
                    .is_some_and(|region| region == original)
            })
    }

    pub(crate) fn ghost_notes_in_window(
        &self,
        key_lo: u8,
        key_hi: u8,
        tick_lo: u32,
        tick_hi: u32,
        model: Option<&yinhe_core::YinModel>,
    ) -> Vec<(u32, u32, u8, u16, u8)> {
        let Some(model) = model else {
            return Vec::new();
        };
        riff_ghost_notes_in_window(
            model,
            self.allow_overlap,
            &self.base.originals,
            self.base.max_len,
            self.params(),
            key_lo,
            key_hi,
            tick_lo,
            tick_hi,
        )
    }

    pub(crate) fn show_body(&mut self, ui: &mut egui::Ui, tokens: &Tokens) -> bool {
        let mut changed = false;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = tokens.px(4.0);
            compare_hold(ui, tokens, &mut self.base);
        });
        let region_count = self.region_snapshot.len();
        let note_count = self.base.originals.len();
        let scope = if region_count > 0 {
            t!(
                "edit_hud.task.scope_mixed",
                notes = note_count,
                regions = region_count
            )
            .to_string()
        } else {
            t!("edit_hud.task.scope_notes", notes = note_count).to_string()
        };
        body_text(ui, tokens, &scope);

        let period_x = self.period_ticks();
        let period_y = self.period_keys();
        body_text(
            ui,
            tokens,
            t!("edit_hud.task.riff.step", ticks = period_x, keys = period_y).as_ref(),
        );

        // 横向延伸与新增次数：延伸量是唯一事实源，次数/余量由周期换算显示。
        let mut extent_x = self.extent_ticks;
        let label_x = t!("edit_hud.task.riff.extend_x");
        row_labeled_field(
            ui,
            tokens,
            crate::panel_catalog::FieldId::RiffExtentX,
            label_x.as_ref(),
            |ui, tokens| {
                let resp = controls::number_field_i64(
                    ui,
                    tokens,
                    &mut extent_x,
                    -i64::from(u32::MAX)..=i64::from(u32::MAX),
                    period_x,
                    tokens.px(96.0),
                    label_x.as_ref(),
                    true,
                );
                if resp.changed() {
                    changed = true;
                }
            },
        );
        if extent_x != self.extent_ticks {
            self.extent_ticks = extent_x;
            self.preview_dirty = true;
        }
        let (full_x, tail_x) = riff_extent_breakdown(self.extent_ticks, period_x);
        let mut repeats_x = i64::try_from(full_x).unwrap_or(i64::MAX);
        let max_repeats_x = (i64::from(u32::MAX) / period_x).max(0);
        let repeat_label = t!("edit_hud.task.riff.repeat_x");
        row_labeled_field(
            ui,
            tokens,
            crate::panel_catalog::FieldId::RiffRepeatX,
            repeat_label.as_ref(),
            |ui, tokens| {
                let resp = controls::number_field_i64(
                    ui,
                    tokens,
                    &mut repeats_x,
                    0..=max_repeats_x,
                    1,
                    tokens.px(80.0),
                    repeat_label.as_ref(),
                    true,
                );
                if resp.changed() {
                    let sign = if self.extent_ticks < 0 { -1 } else { 1 };
                    let abs_new = (repeats_x as u128 * period_x as u128 + tail_x as u128)
                        .min(u128::from(u32::MAX)) as i64;
                    self.extent_ticks = sign * abs_new;
                    self.preview_dirty = true;
                    changed = true;
                }
            },
        );
        body_text(
            ui,
            tokens,
            t!("edit_hud.task.riff.remainder_x", tail = tail_x).as_ref(),
        );

        let mut extent_y = self.extent_keys;
        let label_y = t!("edit_hud.task.riff.extend_y");
        row_labeled_field(
            ui,
            tokens,
            crate::panel_catalog::FieldId::RiffExtentY,
            label_y.as_ref(),
            |ui, tokens| {
                let resp = controls::number_field_i64(
                    ui,
                    tokens,
                    &mut extent_y,
                    -i64::from(yinhe_types::MAX_KEY)..=i64::from(yinhe_types::MAX_KEY),
                    period_y,
                    tokens.px(96.0),
                    label_y.as_ref(),
                    true,
                );
                if resp.changed() {
                    changed = true;
                }
            },
        );
        if extent_y != self.extent_keys {
            self.extent_keys = extent_y;
            self.preview_dirty = true;
        }
        let (full_y, tail_y) = riff_extent_breakdown(self.extent_keys, period_y);
        let mut repeats_y = i64::try_from(full_y).unwrap_or(i64::MAX);
        let max_repeats_y = (i64::from(yinhe_types::MAX_KEY) / period_y).max(0);
        let repeat_label_y = t!("edit_hud.task.riff.repeat_y");
        row_labeled_field(
            ui,
            tokens,
            crate::panel_catalog::FieldId::RiffRepeatY,
            repeat_label_y.as_ref(),
            |ui, tokens| {
                let resp = controls::number_field_i64(
                    ui,
                    tokens,
                    &mut repeats_y,
                    0..=max_repeats_y,
                    1,
                    tokens.px(80.0),
                    repeat_label_y.as_ref(),
                    true,
                );
                if resp.changed() {
                    let sign = if self.extent_keys < 0 { -1 } else { 1 };
                    let abs_new = (repeats_y as u128 * period_y as u128 + tail_y as u128)
                        .min(u128::from(yinhe_types::MAX_KEY))
                        as i64;
                    self.extent_keys = sign * abs_new;
                    self.preview_dirty = true;
                    changed = true;
                }
            },
        );
        body_text(
            ui,
            tokens,
            t!("edit_hud.task.riff.remainder_y", tail = tail_y).as_ref(),
        );

        if self.preview_dirty || self.stats.is_none() {
            body_text(ui, tokens, t!("edit_hud.task.pending").as_ref());
        } else if let Some(stats) = self.stats {
            let orig_notes = self.base.originals.len() as u64;
            let orig_regions = self.region_snapshot.len() as u64;
            body_text(
                ui,
                tokens,
                t!(
                    "edit_hud.task.riff.counts_notes",
                    added = stats.added_notes,
                    total = orig_notes.saturating_add(stats.added_notes),
                    orig = orig_notes
                )
                .as_ref(),
            );
            body_text(
                ui,
                tokens,
                t!(
                    "edit_hud.task.riff.counts_regions",
                    added = stats.added_regions,
                    total = orig_regions.saturating_add(stats.added_regions),
                    orig = orig_regions,
                    generated = stats.added_region_generated
                )
                .as_ref(),
            );
        }
        changed
    }
}
