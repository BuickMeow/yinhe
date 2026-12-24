//! MIRINAE 区域对象的选择、批量变换与混合对象编辑。
//!
//! 选择始终按 RegionId 记录；框选按区域起点（主轮廓首锚点）判断，不通过
//! 派生音符反向推断。批量操作先完整校验全部目标，再一次性应用、一次刷新
//! 区域派生视图并返回单个撤销动作。混合对象操作任何目标校验失败都不会
//! 留下只改一半的状态。

use std::collections::BTreeSet;
use std::sync::Arc;

use yinhe_core::TrackKind;
use yinhe_types::{MAX_KEY, MirinaeRegion, RegionId};

use crate::batch_ops;
use crate::history::{RegionDelta, UndoAction};

use super::Document;

/// 区域对象选区更新方式（对应单击/框选、Shift 加选、Shift 减选）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegionSelectMode {
    Replace,
    Add,
    Subtract,
}

/// 区域起点是否落在矩形内。
///
/// 矩形与音符选框语义一致：tick 为半开区间 `[start, end)`，key/track 为闭区间。
pub fn region_start_in_rect(
    region: &MirinaeRegion,
    tick_start: f64,
    tick_end: f64,
    key_lo: u8,
    key_hi: u8,
    track_lo: u16,
    track_hi: u16,
) -> bool {
    if region.track < track_lo || region.track > track_hi {
        return false;
    }
    let Some((tick, key)) = region.geometry.start_point() else {
        return false;
    };
    let (lo_key, hi_key) = (key_lo.min(key_hi), key_lo.max(key_hi));
    tick >= tick_start && tick < tick_end && key >= f64::from(lo_key) && key <= f64::from(hi_key)
}

/// 围绕某个目标点的平移量：整体夹在 `tick >= 0`、`key ∈ [0, MAX_KEY]`，
/// 保持几何形状不变（不逐点夹紧导致轮廓变形）。
fn clamped_translation(
    region: &MirinaeRegion,
    delta_ticks: i64,
    delta_keys: i32,
) -> Option<(f64, f64)> {
    let (min_tick, _max_tick, min_key, max_key) = region.geometry.rough_bounds()?;
    let mut dt = delta_ticks as f64;
    if min_tick + dt < 0.0 {
        dt = -min_tick;
    }
    let lo = -min_key;
    let hi = f64::from(MAX_KEY) - max_key;
    let mut dk = delta_keys as f64;
    if lo <= hi {
        dk = dk.clamp(lo, hi);
    } else {
        dk = 0.0;
    }
    Some((dt, dk))
}

fn translated_region(
    region: &MirinaeRegion,
    delta_ticks: i64,
    delta_keys: i32,
) -> Option<MirinaeRegion> {
    let (dt, dk) = clamped_translation(region, delta_ticks, delta_keys)?;
    let mut updated = region.clone();
    updated.geometry.translate(dt, dk);
    Some(updated)
}

fn combine_actions(actions: impl IntoIterator<Item = UndoAction>) -> Option<UndoAction> {
    let mut actions: Vec<UndoAction> = actions.into_iter().collect();
    match actions.len() {
        0 => None,
        1 => actions.pop(),
        _ => Some(UndoAction::Composite(actions)),
    }
}

impl Document {
    /// 选择指定区域（单击）：只允许真实存在且轨道可见、未锁定、可承载区域的轨。
    pub fn select_region_with_mode(
        &mut self,
        id: RegionId,
        mode: RegionSelectMode,
        track_visible: &[bool],
        track_locked: &[bool],
    ) -> bool {
        let Some(region) = self.data.model.region(id) else {
            return false;
        };
        let track = region.track as usize;
        let Some(track_data) = self.data.model.tracks.get(track) else {
            return false;
        };
        if track_data.kind != TrackKind::Midi
            || !track_visible.get(track).copied().unwrap_or(true)
            || track_locked.get(track).copied().unwrap_or(false)
        {
            return false;
        }
        let before = self.edit.selected.region_members().clone();
        match mode {
            RegionSelectMode::Replace => {
                self.edit.selected.set_region_members([id]);
            }
            RegionSelectMode::Add => {
                self.edit.selected.add_region_members([id]);
            }
            RegionSelectMode::Subtract => {
                self.edit.selected.remove_region_members([id]);
            }
        }
        self.edit.selected.region_members() != &before
    }

    /// 按区域起点框选候选区域；过滤隐藏/锁定轨与不可承载区域的对象。
    /// 返回选区是否发生变化。
    #[allow(clippy::too_many_arguments)]
    pub fn select_regions_in_rect(
        &mut self,
        tick_start: f64,
        tick_end: f64,
        key_lo: u8,
        key_hi: u8,
        track_lo: u16,
        track_hi: u16,
        mode: RegionSelectMode,
        track_visible: &[bool],
        track_locked: &[bool],
    ) -> bool {
        if tick_end <= tick_start {
            return false;
        }
        let candidates: Vec<RegionId> = self
            .data
            .model
            .regions
            .values()
            .filter(|region| {
                let track = region.track as usize;
                let Some(track_data) = self.data.model.tracks.get(track) else {
                    return false;
                };
                track_data.kind == TrackKind::Midi
                    && track_visible.get(track).copied().unwrap_or(true)
                    && !track_locked.get(track).copied().unwrap_or(false)
                    && region_start_in_rect(
                        region, tick_start, tick_end, key_lo, key_hi, track_lo, track_hi,
                    )
            })
            .map(|region| region.id)
            .collect();
        let before = self.edit.selected.region_members().clone();
        match mode {
            RegionSelectMode::Replace => {
                self.edit.selected.set_region_members(candidates);
            }
            RegionSelectMode::Add => self.edit.selected.add_region_members(candidates),
            RegionSelectMode::Subtract => {
                self.edit.selected.remove_region_members(candidates);
            }
        }
        self.edit.selected.region_members() != &before
    }

    fn validate_region_targets(&self, ids: &BTreeSet<RegionId>) -> Option<Vec<MirinaeRegion>> {
        let mut before = Vec::with_capacity(ids.len());
        for id in ids {
            let region = self.data.model.region(*id)?;
            if self
                .edit
                .track_locked
                .get(region.track as usize)
                .copied()
                .unwrap_or(false)
            {
                return None;
            }
            before.push(region.clone());
        }
        Some(before)
    }

    fn selected_notes_have_any_and_unlocked(&self) -> Option<bool> {
        let mut any = false;
        let mut locked = false;
        batch_ops::for_each_selected(&self.data.model, &self.edit.selected, |n, _| {
            any = true;
            if self
                .edit
                .track_locked
                .get(n.track as usize)
                .copied()
                .unwrap_or(false)
            {
                locked = true;
            }
        });
        if locked { None } else { Some(any) }
    }

    /// 一次性应用区域集合增量：一次 bump 区域版本、一次刷新派生视图。
    fn apply_region_objects_delta(
        &mut self,
        before: Vec<MirinaeRegion>,
        after: Vec<MirinaeRegion>,
    ) -> UndoAction {
        let model = Arc::make_mut(&mut self.data.model);
        for old in &before {
            if !after.iter().any(|new| new.id == old.id) {
                model.regions.remove(&old.id);
            }
        }
        for new in &after {
            model.regions.insert(new.id, new.clone());
        }
        model.sync_next_region_id();
        model.bump_region_revision();
        self.data.bump_revision();
        UndoAction::Regions(RegionDelta { before, after })
    }

    /// 批量删除区域：先校验所有目标存在且未锁定，再一次性删除并重建一次视图。
    pub fn delete_regions_batch(&mut self, ids: &BTreeSet<RegionId>) -> Option<UndoAction> {
        if ids.is_empty() {
            return None;
        }
        let before = self.validate_region_targets(ids)?;
        Some(self.apply_region_objects_delta(before, Vec::new()))
    }

    /// 批量整体平移区域（一次刷新、一次撤销）。坐标按整体边界夹紧，保持形状。
    pub fn translate_regions_batch(
        &mut self,
        ids: &BTreeSet<RegionId>,
        delta_ticks: i64,
        delta_keys: i32,
    ) -> Option<UndoAction> {
        if ids.is_empty() || (delta_ticks == 0 && delta_keys == 0) {
            return None;
        }
        let before = self.validate_region_targets(ids)?;
        let mut after = Vec::with_capacity(before.len());
        for region in &before {
            after.push(translated_region(region, delta_ticks, delta_keys)?);
        }
        Some(self.apply_region_objects_delta(before, after))
    }

    /// 批量复制区域到偏移位置；新 RegionId 连续分配，选区跟随新副本。
    pub fn duplicate_regions_batch(
        &mut self,
        ids: &BTreeSet<RegionId>,
        delta_ticks: i64,
        delta_keys: i32,
    ) -> Option<(Vec<RegionId>, UndoAction)> {
        if ids.is_empty() {
            return None;
        }
        let before = self.validate_region_targets(ids)?;
        let mut copies = Vec::with_capacity(before.len());
        for region in &before {
            copies.push(translated_region(region, delta_ticks, delta_keys)?);
        }
        let model = Arc::make_mut(&mut self.data.model);
        let saved_next = model.next_region_id;
        let mut new_ids = Vec::with_capacity(copies.len());
        for copy in &mut copies {
            let Some(id) = model.alloc_region_id() else {
                model.next_region_id = saved_next;
                return None;
            };
            copy.id = id;
            new_ids.push(id);
        }
        let action = self.apply_region_objects_delta(Vec::new(), copies);
        self.edit
            .selected
            .set_region_members(new_ids.iter().copied());
        Some((new_ids, action))
    }

    /// 按当前显式区域选区批量删除（仅区域对象）。
    pub fn delete_selected_regions(&mut self) -> Option<UndoAction> {
        let ids = self.edit.selected.region_members().clone();
        let action = self.delete_regions_batch(&ids)?;
        self.edit.selected.clear_region_selection();
        Some(action)
    }

    /// 按当前显式区域选区批量平移（仅区域对象）。
    pub fn translate_selected_regions(
        &mut self,
        delta_ticks: i64,
        delta_keys: i32,
    ) -> Option<UndoAction> {
        let ids = self.edit.selected.region_members().clone();
        self.translate_regions_batch(&ids, delta_ticks, delta_keys)
    }

    /// 删除选中对象（普通音符 + MIRINAE 区域），一次撤销、任一类失败不改半份。
    pub fn delete_selected_objects(&mut self) -> Option<UndoAction> {
        let region_ids = self.edit.selected.region_members().clone();
        if region_ids.is_empty() {
            return self.delete_selected();
        }
        self.validate_region_targets(&region_ids)?;
        let has_notes = self.selected_notes_have_any_and_unlocked()?;
        let model_before = self.data.model.clone();
        let selected_before = self.edit.selected.clone();
        let sel_rect_before = self.edit.sel_rect.clone();
        let note_action = if has_notes {
            self.delete_selected()
        } else {
            None
        };
        let region_action = self.delete_regions_batch(&region_ids);
        let Some(region_action) = region_action else {
            self.restore_mixed_rollback(model_before, selected_before, sel_rect_before);
            return None;
        };
        if has_notes && note_action.is_none() {
            self.restore_mixed_rollback(model_before, selected_before, sel_rect_before);
            return None;
        }
        self.edit.selected.clear();
        combine_actions(
            note_action
                .into_iter()
                .chain(std::iter::once(region_action)),
        )
    }

    /// 整体移动选中对象（普通音符 + MIRINAE 区域）。音符与区域共用同一 delta。
    pub fn move_selected_objects(
        &mut self,
        delta_ticks: i64,
        delta_keys: i32,
    ) -> Option<UndoAction> {
        let region_ids = self.edit.selected.region_members().clone();
        if region_ids.is_empty() {
            return self.move_selected_notes(delta_ticks, delta_keys);
        }
        if delta_ticks == 0 && delta_keys == 0 {
            return None;
        }
        self.validate_region_targets(&region_ids)?;
        let has_notes = self.selected_notes_have_any_and_unlocked()?;
        let model_before = self.data.model.clone();
        let selected_before = self.edit.selected.clone();
        let sel_rect_before = self.edit.sel_rect.clone();
        let note_action = if has_notes {
            self.move_selected_notes(delta_ticks, delta_keys)
        } else {
            None
        };
        if has_notes && note_action.is_none() {
            self.restore_mixed_rollback(model_before, selected_before, sel_rect_before);
            return None;
        }
        let region_action = self.translate_regions_batch(&region_ids, delta_ticks, delta_keys);
        let Some(region_action) = region_action else {
            self.restore_mixed_rollback(model_before, selected_before, sel_rect_before);
            return None;
        };
        if note_action.is_none() {
            self.edit.selected.offset(delta_ticks, delta_keys);
        }
        combine_actions(
            note_action
                .into_iter()
                .chain(std::iter::once(region_action)),
        )
    }

    /// 复制选中对象到偏移位置（Ctrl 拖动复制 / 复制粘贴核心），选区跟随副本。
    pub fn duplicate_selected_objects(
        &mut self,
        delta_ticks: i64,
        delta_keys: i32,
    ) -> Option<UndoAction> {
        let region_ids = self.edit.selected.region_members().clone();
        if region_ids.is_empty() {
            return self.duplicate_selected_to(delta_ticks, delta_keys);
        }
        self.validate_region_targets(&region_ids)?;
        let has_notes = self.selected_notes_have_any_and_unlocked()?;
        let model_before = self.data.model.clone();
        let selected_before = self.edit.selected.clone();
        let sel_rect_before = self.edit.sel_rect.clone();
        let note_action = if has_notes {
            self.duplicate_selected_to(delta_ticks, delta_keys)
        } else {
            None
        };
        if has_notes && note_action.is_none() {
            self.restore_mixed_rollback(model_before, selected_before, sel_rect_before);
            return None;
        }
        let region_action = self.duplicate_regions_batch(&region_ids, delta_ticks, delta_keys);
        let Some((_new_ids, region_action)) = region_action else {
            self.restore_mixed_rollback(model_before, selected_before, sel_rect_before);
            return None;
        };
        combine_actions(
            note_action
                .into_iter()
                .chain(std::iter::once(region_action)),
        )
    }

    fn restore_mixed_rollback(
        &mut self,
        model: Arc<yinhe_core::YinModel>,
        selected: yinhe_core::Selection,
        sel_rect: crate::edit_state::SelRectState,
    ) {
        self.data.model = model;
        self.edit.selected = selected;
        self.edit.sel_rect = sel_rect;
        self.data.bump_revision();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::UndoStack;
    use yinhe_core::NoteEvent;
    use yinhe_types::Region;

    fn doc_with_regions() -> (Document, RegionId, RegionId, RegionId, RegionId) {
        let mut doc = Document::empty();
        let geom_a = Region::swept_line((100.0, 60.0), (300.0, 62.0), 120.0);
        let geom_b = Region::swept_line((500.0, 64.0), (700.0, 66.0), 120.0);
        let geom_c = Region::swept_line((150.0, 60.0), (350.0, 62.0), 120.0);
        let geom_d = Region::swept_line((160.0, 60.0), (360.0, 62.0), 120.0);
        let (a, _) = doc.create_region(1, geom_a, Vec::new(), 100).unwrap();
        let (b, _) = doc.create_region(1, geom_b, Vec::new(), 100).unwrap();
        let (c, _) = doc.create_region(2, geom_c, Vec::new(), 100).unwrap();
        let (d, _) = doc.create_region(3, geom_d, Vec::new(), 100).unwrap();
        assert_eq!(doc.data.model.tracks[1].kind, TrackKind::Midi);
        (doc, a, b, c, d)
    }

    #[test]
    fn region_box_selection_uses_start_point_and_filters_tracks() {
        let (mut doc, a, b, c, d) = doc_with_regions();
        let visible = vec![true, true, true, false];
        let locked = vec![false, false, true, false];
        assert!(doc.select_regions_in_rect(
            50.0,
            350.0,
            60,
            70,
            1,
            3,
            RegionSelectMode::Replace,
            &visible,
            &locked,
        ));
        let ids: Vec<RegionId> = doc.edit.selected.region_members().iter().copied().collect();
        assert_eq!(ids, vec![a], "只选可见未锁定轨且起点在框内的区域");
        assert!(!doc.edit.selected.region_members_contains(c));
        assert!(!doc.edit.selected.region_members_contains(d));

        // Shift 加选：扩大框到 600 选中更远区域，再加选只增不减。
        assert!(doc.select_regions_in_rect(
            50.0,
            600.0,
            60,
            70,
            1,
            1,
            RegionSelectMode::Add,
            &visible,
            &locked,
        ));
        assert!(doc.edit.selected.region_members_contains(a));
        assert!(doc.edit.selected.region_members_contains(b));

        // Shift 减选只去掉框内起点命中的区域。
        assert!(doc.select_regions_in_rect(
            50.0,
            350.0,
            60,
            70,
            1,
            1,
            RegionSelectMode::Subtract,
            &visible,
            &locked,
        ));
        assert!(!doc.edit.selected.region_members_contains(a));
        assert!(doc.edit.selected.region_members_contains(b));

        // 单击选择/加选/减选均按 RegionId，锁定轨拒绝。
        assert!(!doc.select_region_with_mode(c, RegionSelectMode::Add, &visible, &locked));
        assert!(doc.select_region_with_mode(a, RegionSelectMode::Replace, &visible, &locked));
        assert_eq!(
            doc.edit
                .selected
                .region_members()
                .iter()
                .copied()
                .collect::<Vec<_>>(),
            vec![a]
        );
        assert!(doc.select_region_with_mode(a, RegionSelectMode::Subtract, &visible, &locked));
        assert!(doc.edit.selected.region_members().is_empty());
    }

    #[test]
    fn region_box_selection_never_infers_membership_from_generated_notes() {
        let mut doc = Document::empty();
        let geometry = Region::swept_line((0.0, 60.0), (800.0, 62.0), 480.0);
        assert!(
            geometry
                .note_slots(doc.data.model.meta.ppq)
                .iter()
                .any(|&(_, s, e)| e > 100 && s < 400),
            "区域应在框内有派生音符"
        );
        let (id, _) = doc.create_region(1, geometry, Vec::new(), 100).unwrap();
        let visible = vec![true; 16];
        let locked = vec![false; 16];
        // 框只覆盖派生音符，不覆盖区域起点 (0, 60)。
        assert!(!doc.select_regions_in_rect(
            100.0,
            400.0,
            60,
            62,
            1,
            1,
            RegionSelectMode::Replace,
            &visible,
            &locked,
        ));
        assert!(doc.edit.selected.region_members().is_empty());
        assert!(!doc.edit.selected.region_members_contains(id));
        // 覆盖起点才选中。
        assert!(doc.select_regions_in_rect(
            0.0,
            50.0,
            60,
            60,
            1,
            1,
            RegionSelectMode::Replace,
            &visible,
            &locked,
        ));
        assert!(doc.edit.selected.region_members_contains(id));
    }

    fn select_note_and_region(doc: &mut Document, region: RegionId) -> u32 {
        let note_id = doc.data.model.notes[64].iter().next().expect("测试音符").id;
        doc.edit.selected.clear();
        doc.edit.selected.add_rect_track(100, 101, 64, 64, 1, 1);
        doc.edit.selected.set_members([note_id]);
        doc.edit.selected.set_region_members([region]);
        note_id
    }

    #[test]
    fn mixed_delete_move_duplicate_are_atomic_and_single_undo() {
        let (mut doc, a, _b, _c, _d) = doc_with_regions();
        let add = doc
            .add_note(
                1,
                NoteEvent {
                    start_tick: 100,
                    end_tick: 200,
                    key: 64,
                    velocity: 100,
                    id: 0,
                },
            )
            .expect("add note");
        doc.push_undo(add, "add", doc.capture_snapshot());
        let mut doc = Document {
            history: UndoStack::new(),
            ..doc
        };
        let note_id = select_note_and_region(&mut doc, a);
        let before = doc.capture_snapshot();
        let action = doc.delete_selected_objects().expect("混合删除");
        assert!(
            matches!(action, UndoAction::Composite(_)),
            "一次撤销包含两类对象"
        );
        assert!(doc.data.model.notes[64].iter().all(|n| n.id != note_id));
        assert!(doc.data.model.region(a).is_none());
        assert!(doc.data.model.region(_b).is_some(), "旁观区域不受影响");
        doc.push_undo(action, "mixed-delete", before);
        assert!(doc.undo());
        assert!(doc.data.model.notes[64].iter().any(|n| n.id == note_id));
        assert!(doc.data.model.region(a).is_some(), "撤销恢复区域");
        assert!(doc.redo());
        assert!(doc.data.model.region(a).is_none());

        // 重建一个干净文档测试混合移动/复制。
        let (mut doc, a, _b, _c, _d) = doc_with_regions();
        let add = doc
            .add_note(
                1,
                NoteEvent {
                    start_tick: 100,
                    end_tick: 200,
                    key: 64,
                    velocity: 100,
                    id: 0,
                },
            )
            .unwrap();
        let hist_before = doc.capture_snapshot();
        doc.push_undo(add, "add", hist_before);
        let _ = select_note_and_region(&mut doc, a);
        let before = doc.capture_snapshot();
        let moved = doc.move_selected_objects(480, 1).expect("混合移动");
        let note = doc.data.model.notes[65]
            .iter()
            .find(|n| n.start_tick == 580)
            .expect("普通音符移动");
        assert_eq!(note.end_tick, 680);
        let region_start = doc
            .data
            .model
            .region(a)
            .and_then(|r| r.geometry.start_point())
            .unwrap();
        assert_eq!(region_start, (580.0, 61.0), "区域与音符共用同一 delta");
        doc.push_undo(moved, "mixed-move", before);
        assert!(doc.undo());
        assert!(doc.data.model.notes[64].iter().any(|n| n.start_tick == 100));
        assert_eq!(
            doc.data.model.region(a).unwrap().geometry.start_point(),
            Some((100.0, 60.0))
        );
        assert!(doc.redo());

        // 混合复制：选区跟随新副本（新音符 id + 新 RegionId）。
        let (mut doc, a, _b, _c, _d) = doc_with_regions();
        let add = doc
            .add_note(
                1,
                NoteEvent {
                    start_tick: 100,
                    end_tick: 200,
                    key: 64,
                    velocity: 100,
                    id: 0,
                },
            )
            .unwrap();
        doc.push_undo(add, "add", doc.capture_snapshot());
        let _ = select_note_and_region(&mut doc, a);
        let before = doc.capture_snapshot();
        let dup = doc.duplicate_selected_objects(480, 0).expect("混合复制");
        assert_eq!(
            doc.data.model.region(a).unwrap().geometry.start_point(),
            Some((100.0, 60.0))
        );
        let copied_region_id = doc
            .data
            .model
            .regions
            .values()
            .find(|r| r.id != a && r.geometry.start_point() == Some((580.0, 60.0)))
            .expect("区域副本")
            .id;
        assert!(doc.edit.selected.region_members_contains(copied_region_id));
        let copied_note_id = doc.data.model.notes[64]
            .iter()
            .find(|n| n.start_tick == 580)
            .expect("音符副本")
            .id;
        assert!(doc.edit.selected.members_contains(copied_note_id));
        doc.push_undo(dup, "mixed-dup", before);
        assert!(doc.undo());
        assert!(doc.data.model.region(copied_region_id).is_none());
        assert!(doc.data.model.notes[64].iter().all(|n| n.start_tick != 580));
    }

    #[test]
    fn mixed_edit_rejects_locked_or_missing_target_without_partial_mutation() {
        let (mut doc, a, b, c, _d) = doc_with_regions();
        let add = doc
            .add_note(
                1,
                NoteEvent {
                    start_tick: 100,
                    end_tick: 200,
                    key: 64,
                    velocity: 100,
                    id: 0,
                },
            )
            .unwrap();
        doc.push_undo(add, "add", doc.capture_snapshot());
        doc.edit.track_locked[2] = true; // 区域 c 所在轨锁定
        let note_id = doc.data.model.notes[64].iter().next().unwrap().id;
        doc.edit.selected.clear();
        doc.edit.selected.add_rect_track(100, 101, 64, 64, 1, 1);
        doc.edit.selected.set_members([note_id]);
        doc.edit.selected.set_region_members([a, c]);

        let note_before = *doc.data.model.notes[64].iter().next().unwrap();
        let region_a_before = doc.data.model.region(a).unwrap().clone();
        let region_c_before = doc.data.model.region(c).unwrap().clone();
        assert!(doc.delete_selected_objects().is_none());
        assert!(doc.move_selected_objects(480, 0).is_none());
        assert!(doc.duplicate_selected_objects(480, 0).is_none());
        assert_eq!(
            *doc.data.model.notes[64].iter().next().unwrap(),
            note_before
        );
        assert_eq!(doc.data.model.region(a).unwrap(), &region_a_before);
        assert_eq!(doc.data.model.region(c).unwrap(), &region_c_before);

        // 目标区域缺失同样整批失败。
        doc.edit.track_locked[2] = false;
        doc.edit.selected.set_region_members([a, b]);
        let _ = doc.remove_region(b);
        assert!(doc.delete_selected_objects().is_none());
        assert!(doc.data.model.region(a).is_some());
        assert!(doc.data.model.notes[64].iter().any(|n| n.id == note_id));
    }

    #[test]
    fn batch_translate_thousand_regions_refreshes_once_and_undoes_once() {
        let mut doc = Document::empty();
        let mut ids = BTreeSet::new();
        for i in 0..1000u32 {
            let tick = f64::from(i) * 10.0;
            let geom = Region::swept_line((tick, 60.0), (tick + 20.0, 62.0), 60.0);
            let id = RegionId(100 + i);
            let mut region = MirinaeRegion::new(id, 1, geom, 100);
            region.links = Vec::new();
            assert!(Arc::make_mut(&mut doc.data.model).insert_region(region));
            ids.insert(id);
        }
        doc.edit.selected.set_region_members(ids.iter().copied());
        let before = doc.capture_snapshot();
        let region_rev = doc.data.model.region_revision;
        let data_rev = doc.data.revision;
        let action = doc.translate_regions_batch(&ids, 16, 0).expect("批量移动");
        assert_eq!(doc.data.model.region_revision, region_rev + 1);
        assert_eq!(doc.data.revision, data_rev + 1, "一次刷新派生视图");
        for &id in &ids {
            let r = doc.data.model.region(id).unwrap();
            assert!(r.geometry.start_point().unwrap().0 >= 16.0);
        }
        assert!(matches!(action, UndoAction::Regions(_)));
        doc.push_undo(action, "batch-move", before);
        assert!(doc.undo());
        for &id in &ids {
            let r = doc.data.model.region(id).unwrap();
            assert!(r.geometry.start_point().unwrap().0 < 10_000.0);
        }
        assert!(doc.redo());
        assert_eq!(
            doc.data.model.region_revision,
            region_rev + 3,
            "移动 + undo + redo 各刷新一次"
        );
    }
}
