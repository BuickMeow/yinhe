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

/// 列出起点落在矩形内、轨道可见未锁定的区域（纯查询，供 PR/AR 框选共用）。
#[allow(clippy::too_many_arguments)]
pub fn regions_in_start_rect(
    model: &yinhe_core::YinModel,
    tick_start: f64,
    tick_end: f64,
    key_lo: u8,
    key_hi: u8,
    track_lo: u16,
    track_hi: u16,
    track_visible: &[bool],
    track_locked: &[bool],
) -> Vec<RegionId> {
    if tick_end <= tick_start {
        return Vec::new();
    }
    model
        .regions
        .values()
        .filter(|region| {
            let track = region.track as usize;
            let Some(track_data) = model.tracks.get(track) else {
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
        .collect()
}

/// 预览与提交共用的选中对象实际位移：按普通音符+区域的共同边界夹紧，
/// 保持相对位置；目标缺失或锁定返回 (0, 0)。
pub fn clamp_selected_translation(
    model: &yinhe_core::YinModel,
    selection: &yinhe_core::Selection,
    track_locked: &[bool],
    delta_ticks: i64,
    delta_keys: i32,
) -> (i64, i32) {
    let mut bounds = ObjectBounds::empty();
    for id in selection.region_members() {
        let Some(region) = model.region(*id) else {
            return (0, 0);
        };
        if track_locked
            .get(region.track as usize)
            .copied()
            .unwrap_or(false)
        {
            return (0, 0);
        }
        if !bounds.points_region(region) {
            return (0, 0);
        }
    }
    if selection.is_empty() && !selection.has_region_members() {
        return (0, 0);
    }
    batch_ops::for_each_selected(model, selection, |n, key| {
        bounds.include(
            f64::from(n.start_tick),
            f64::from(n.end_tick),
            f64::from(key),
            f64::from(key),
        );
    });
    common_translation(&bounds, delta_ticks, delta_keys)
}

/// 所有选中对象的整体边界（tick 用 f64 兼容区域几何，key 用 f64）。
#[derive(Clone, Copy, Debug)]
struct ObjectBounds {
    min_tick: f64,
    max_tick: f64,
    min_key: f64,
    max_key: f64,
}

impl ObjectBounds {
    fn empty() -> Self {
        Self {
            min_tick: f64::INFINITY,
            max_tick: f64::NEG_INFINITY,
            min_key: f64::INFINITY,
            max_key: f64::NEG_INFINITY,
        }
    }

    fn is_empty(&self) -> bool {
        !self.min_tick.is_finite()
    }

    fn include(&mut self, min_t: f64, max_t: f64, min_k: f64, max_k: f64) {
        self.min_tick = self.min_tick.min(min_t);
        self.max_tick = self.max_tick.max(max_t);
        self.min_key = self.min_key.min(min_k);
        self.max_key = self.max_key.max(max_k);
    }

    fn points_region(&mut self, region: &MirinaeRegion) -> bool {
        let Some((min_t, max_t, min_k, max_k)) = region.geometry.rough_bounds() else {
            return false;
        };
        self.include(min_t, max_t, min_k, max_k);
        true
    }
}

/// 根据所有目标共同边界计算实际整数位移：所有对象（含普通音符与选框）
/// 必须应用相同位移，保持彼此相对位置；tick 上界 u32::MAX、key 0..=MAX_KEY。
fn common_translation(bounds: &ObjectBounds, delta_ticks: i64, delta_keys: i32) -> (i64, i32) {
    if bounds.is_empty() {
        return (0, 0);
    }
    let dt_low = (-bounds.min_tick).ceil() as i64;
    let dt_high = (f64::from(u32::MAX) - bounds.max_tick).floor() as i64;
    let dt = if dt_low <= dt_high {
        delta_ticks.clamp(dt_low, dt_high)
    } else {
        0
    };
    let dk_low = (-bounds.min_key).ceil() as i32;
    let dk_high = (f64::from(MAX_KEY) - bounds.max_key).floor() as i32;
    let dk = if dk_low <= dk_high {
        delta_keys.clamp(dk_low, dk_high)
    } else {
        0
    };
    (dt, dk)
}

fn translated_region_by(
    region: &MirinaeRegion,
    delta_ticks: i64,
    delta_keys: i32,
) -> MirinaeRegion {
    let mut updated = region.clone();
    updated.translate(delta_ticks as f64, delta_keys as f64);
    updated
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
        let candidates: Vec<RegionId> = regions_in_start_rect(
            &self.data.model,
            tick_start,
            tick_end,
            key_lo,
            key_hi,
            track_lo,
            track_hi,
            track_visible,
            track_locked,
        );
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

    pub(crate) fn validate_region_targets(
        &self,
        ids: &BTreeSet<RegionId>,
    ) -> Option<Vec<MirinaeRegion>> {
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

    /// 扫描选中笔记：返回是否有点选、是否遇到锁定轨、以及整体边界。
    fn selected_notes_info(&self) -> Result<(bool, Option<ObjectBounds>), ()> {
        let mut any = false;
        let mut locked = false;
        let mut bounds = ObjectBounds::empty();
        batch_ops::for_each_selected(&self.data.model, &self.edit.selected, |n, key| {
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
            bounds.include(
                f64::from(n.start_tick),
                f64::from(n.end_tick),
                f64::from(key),
                f64::from(key),
            );
        });
        if locked {
            Err(())
        } else {
            Ok((any, (!bounds.is_empty()).then_some(bounds)))
        }
    }

    fn selected_notes_have_any_and_unlocked(&self) -> Option<bool> {
        self.selected_notes_info().ok().map(|(any, _)| any)
    }

    /// 一次性应用区域集合增量：一次 bump 区域版本、一次刷新派生视图。
    pub(crate) fn apply_region_objects_delta(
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

    /// 计算区域集合的共同边界。
    fn region_bounds(regions: &[MirinaeRegion]) -> Option<ObjectBounds> {
        let mut bounds = ObjectBounds::empty();
        for region in regions {
            if !bounds.points_region(region) {
                return None;
            }
        }
        (!bounds.is_empty()).then_some(bounds)
    }

    /// 批量整体平移区域（一次刷新、一次撤销）。所有区域按共同边界应用同一
    /// 实际位移保持相对位置；实际位移为 0 时返回 None（不写历史/不刷新）。
    pub fn translate_regions_batch(
        &mut self,
        ids: &BTreeSet<RegionId>,
        delta_ticks: i64,
        delta_keys: i32,
    ) -> Option<UndoAction> {
        self.translate_regions_batch_actual(ids, delta_ticks, delta_keys)
            .map(|(action, _, _)| action)
    }

    fn translate_regions_batch_actual(
        &mut self,
        ids: &BTreeSet<RegionId>,
        delta_ticks: i64,
        delta_keys: i32,
    ) -> Option<(UndoAction, i64, i32)> {
        if ids.is_empty() || (delta_ticks == 0 && delta_keys == 0) {
            return None;
        }
        let before = self.validate_region_targets(ids)?;
        let bounds = Self::region_bounds(&before)?;
        let (dt, dk) = common_translation(&bounds, delta_ticks, delta_keys);
        if dt == 0 && dk == 0 {
            return None;
        }
        let after: Vec<MirinaeRegion> = before
            .iter()
            .map(|region| translated_region_by(region, dt, dk))
            .collect();
        Some((self.apply_region_objects_delta(before, after), dt, dk))
    }

    /// 批量复制区域到共同实际偏移位置；新 RegionId 连续分配，选区跟随新副本。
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
        let bounds = Self::region_bounds(&before)?;
        let (dt, dk) = common_translation(&bounds, delta_ticks, delta_keys);
        let mut copies = Vec::with_capacity(before.len());
        for region in &before {
            copies.push(translated_region_by(region, dt, dk));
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

    /// 按当前显式区域选区批量平移；选框使用实际位移跟随。
    pub fn translate_selected_regions(
        &mut self,
        delta_ticks: i64,
        delta_keys: i32,
    ) -> Option<UndoAction> {
        let ids = self.edit.selected.region_members().clone();
        let (action, dt, dk) =
            self.translate_regions_batch_actual(&ids, delta_ticks, delta_keys)?;
        self.edit.selected.offset(dt, dk);
        self.edit.sel_rect.offset_by(dt, dk);
        Some(action)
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

    /// 整体移动选中对象（普通音符 + MIRINAE 区域）。所有对象按共同边界应用
    /// 同一实际位移；实际位移为 0 时返回 None（不写历史/不刷新）。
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
        let before_regions = self.validate_region_targets(&region_ids)?;
        let region_bounds = Self::region_bounds(&before_regions)?;
        let (has_notes, note_bounds) = self.selected_notes_info().ok()?;
        let mut bounds = region_bounds;
        if let Some(nb) = note_bounds {
            bounds.include(nb.min_tick, nb.max_tick, nb.min_key, nb.max_key);
        }
        let (dt, dk) = common_translation(&bounds, delta_ticks, delta_keys);
        if dt == 0 && dk == 0 {
            return None;
        }
        let model_before = self.data.model.clone();
        let selected_before = self.edit.selected.clone();
        let sel_rect_before = self.edit.sel_rect.clone();
        let note_action = if has_notes {
            self.move_selected_notes(dt, dk)
        } else {
            None
        };
        if has_notes && note_action.is_none() {
            self.restore_mixed_rollback(model_before, selected_before, sel_rect_before);
            return None;
        }
        let region_action = self
            .translate_regions_batch_actual(&region_ids, dt, dk)
            .map(|(action, _, _)| action);
        let Some(region_action) = region_action else {
            self.restore_mixed_rollback(model_before, selected_before, sel_rect_before);
            return None;
        };
        if note_action.is_none() {
            self.edit.selected.offset(dt, dk);
            self.edit.sel_rect.offset_by(dt, dk);
        }
        combine_actions(
            note_action
                .into_iter()
                .chain(std::iter::once(region_action)),
        )
    }

    /// 复制选中对象到共同实际偏移位置（Ctrl 拖动复制核心），选区跟随副本。
    pub fn duplicate_selected_objects(
        &mut self,
        delta_ticks: i64,
        delta_keys: i32,
    ) -> Option<UndoAction> {
        let region_ids = self.edit.selected.region_members().clone();
        if region_ids.is_empty() {
            return self.duplicate_selected_to(delta_ticks, delta_keys);
        }
        let before_regions = self.validate_region_targets(&region_ids)?;
        let region_bounds = Self::region_bounds(&before_regions)?;
        let (has_notes, note_bounds) = self.selected_notes_info().ok()?;
        let mut bounds = region_bounds;
        if let Some(nb) = note_bounds {
            bounds.include(nb.min_tick, nb.max_tick, nb.min_key, nb.max_key);
        }
        let (dt, dk) = common_translation(&bounds, delta_ticks, delta_keys);
        let model_before = self.data.model.clone();
        let selected_before = self.edit.selected.clone();
        let sel_rect_before = self.edit.sel_rect.clone();
        let note_action = if has_notes {
            self.duplicate_selected_to(dt, dk)
        } else {
            None
        };
        if has_notes && note_action.is_none() {
            self.restore_mixed_rollback(model_before, selected_before, sel_rect_before);
            return None;
        }
        let region_action = self.duplicate_regions_batch(&region_ids, dt, dk);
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

    /// 复制全部选中对象并按共同跨度自动偏移（Cmd+D），选区跟随副本。
    pub fn duplicate_selected_objects_auto(&mut self) -> Option<UndoAction> {
        if !self.edit.selected.has_region_members() {
            return self.duplicate_selected();
        }
        let mut bounds = ObjectBounds::empty();
        for id in self.edit.selected.region_members() {
            let region = self.data.model.region(*id)?;
            if !bounds.points_region(region) {
                return None;
            }
        }
        let mut locked = false;
        batch_ops::for_each_selected(&self.data.model, &self.edit.selected, |n, key| {
            if self
                .edit
                .track_locked
                .get(n.track as usize)
                .copied()
                .unwrap_or(false)
            {
                locked = true;
            }
            bounds.include(
                f64::from(n.start_tick),
                f64::from(n.end_tick),
                f64::from(key),
                f64::from(key),
            );
        });
        if locked || bounds.is_empty() {
            return None;
        }
        let span = ((bounds.max_tick - bounds.min_tick).ceil() as i64).max(1);
        self.duplicate_selected_objects(span, 0)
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

    #[test]
    fn batch_move_uses_common_bounds_and_noop_skips_history_and_refresh() {
        let mut doc = Document::empty();
        let geom_a = Region::swept_line((10.0, 60.0), (20.0, 61.0), 10.0);
        let geom_b = Region::swept_line((100.0, 60.0), (110.0, 61.0), 10.0);
        let (a, _) = doc.create_region(1, geom_a, Vec::new(), 100).unwrap();
        let (b, _) = doc.create_region(1, geom_b, Vec::new(), 100).unwrap();
        let ids: BTreeSet<RegionId> = [a, b].into_iter().collect();
        doc.edit.selected.set_region_members(ids.iter().copied());

        let action = doc.translate_regions_batch(&ids, -20, 0).expect("共同位移");
        assert_eq!(
            doc.data.model.region(a).unwrap().geometry.start_point(),
            Some((0.0, 60.0))
        );
        assert_eq!(
            doc.data.model.region(b).unwrap().geometry.start_point(),
            Some((90.0, 60.0))
        );
        assert_eq!(
            doc.data
                .model
                .region(b)
                .unwrap()
                .geometry
                .start_point()
                .unwrap()
                .0
                - 0.0,
            90.0
        );
        assert!(matches!(action, UndoAction::Regions(_)));

        // 已在边界：再向左/向上/向下越界移动 → 实际位移 0，不写历史、不推进版本。
        let region_rev = doc.data.model.region_revision;
        let data_rev = doc.data.revision;
        doc.edit.selected.set_region_members([a]);
        assert!(
            doc.translate_regions_batch(&[a].into_iter().collect(), -100, 0)
                .is_none()
        );
        assert_eq!(doc.data.model.region_revision, region_rev);
        assert_eq!(doc.data.revision, data_rev);
        assert_eq!(
            doc.data.model.region(a).unwrap().geometry.start_point(),
            Some((0.0, 60.0))
        );

        // 上界：所有区域共享夹紧，相对位置不变。
        let near_max = f64::from(u32::MAX) - 20.0;
        let geom_c = Region::swept_line((near_max, 60.0), (near_max + 10.0, 61.0), 5.0);
        let (c, _) = doc.create_region(1, geom_c, Vec::new(), 100).unwrap();
        let ids_cb: BTreeSet<RegionId> = [c, b].into_iter().collect();
        doc.translate_regions_batch(&ids_cb, 100, 0)
            .expect("上界夹紧");
        let c0 = doc
            .data
            .model
            .region(c)
            .unwrap()
            .geometry
            .start_point()
            .unwrap()
            .0;
        let b0 = doc
            .data
            .model
            .region(b)
            .unwrap()
            .geometry
            .start_point()
            .unwrap()
            .0;
        assert_eq!(c0, near_max + 5.0, "被夹到共同上界");
        assert_eq!(b0, 95.0, "另一区域应用同一实际位移 +5（90 → 95）");

        // 混合对象：音符与区域共用实际位移（非各自夹紧）。
        let mut doc = Document::empty();
        let (a, _) = doc
            .create_region(
                1,
                Region::swept_line((10.0, 60.0), (20.0, 61.0), 10.0),
                Vec::new(),
                100,
            )
            .unwrap();
        doc.add_note(
            1,
            NoteEvent {
                start_tick: 100,
                end_tick: 200,
                key: 64,
                velocity: 100,
                id: 0,
            },
        );
        let note_id = doc.data.model.notes[64].iter().next().unwrap().id;
        doc.edit.selected.add_rect_track(100, 101, 64, 64, 1, 1);
        doc.edit.selected.set_members([note_id]);
        doc.edit.selected.set_region_members([a]);
        doc.move_selected_objects(-50, 0).expect("混合共同位移");
        assert_eq!(
            doc.data.model.region(a).unwrap().geometry.start_point(),
            Some((0.0, 60.0)),
            "区域被共同最小边界夹紧到 0"
        );
        let note = doc.data.model.notes[64].iter().next().unwrap();
        assert_eq!(
            note.start_tick, 90,
            "普通音符应用相同实际位移 -10，而不是 -50"
        );
        assert_eq!(note.end_tick, 190);
    }

    #[test]
    fn regions_in_start_rect_helper_and_translation_clamp_share_bounds() {
        let (mut doc, a, b, c, d) = doc_with_regions();
        let visible = vec![true, true, true, false];
        let locked = vec![false, false, true, false];
        let ids = regions_in_start_rect(
            &doc.data.model,
            50.0,
            600.0,
            60,
            70,
            1,
            3,
            &visible,
            &locked,
        );
        assert_eq!(ids, vec![a, b], "隐藏/锁定轨过滤且保持 RegionId 顺序");

        // 混合选区按区域 + 音符共同边界夹紧，保持相对位置。
        let mut region_a = doc.region(a).unwrap().clone();
        region_a.geometry.translate(-40.0, 0.0);
        doc.replace_region(region_a).unwrap();
        add_test_note(&mut doc, 1, 10, 20, 64);
        let note_id = doc.data.model.notes[64].iter().next().unwrap().id;
        doc.edit.selected.clear();
        doc.edit.selected.add_rect_track(10, 21, 64, 64, 1, 1);
        doc.edit.selected.set_members([note_id]);
        doc.edit.selected.set_region_members([a]);
        // 区域起点 60，平移 -40 后 min_tick=60；音符起点 10；共同左界 10。
        let (dt, dk) = clamp_selected_translation(
            &doc.data.model,
            &doc.edit.selected,
            &doc.edit.track_locked,
            -100,
            4,
        );
        assert_eq!(dt, -10, "不能把最左对象推出 tick 0");
        assert_eq!(dk, 4, "两对象均未触及音高边界");
        let _ = (b, c, d);
    }

    fn add_test_note(doc: &mut Document, track: u16, start: u32, end: u32, key: u8) -> u32 {
        let action = doc
            .add_note(
                track,
                NoteEvent {
                    start_tick: start,
                    end_tick: end,
                    key,
                    velocity: 100,
                    id: 0,
                },
            )
            .expect("add note");
        doc.push_undo(action, "add", doc.capture_snapshot());
        doc.data.model.notes[key as usize]
            .iter()
            .find(|n| n.start_tick == start && n.end_tick == end)
            .unwrap()
            .id
    }

    #[test]
    fn duplicate_selected_objects_auto_offsets_mixed_selection_by_combined_span() {
        let (mut doc, a, _b, _c, _d) = doc_with_regions();
        doc.history = UndoStack::new();
        add_test_note(&mut doc, 1, 120, 200, 64);
        let note_id = doc.data.model.notes[64].iter().next().unwrap().id;
        doc.edit.selected.clear();
        doc.edit.selected.add_rect_track(120, 200, 64, 64, 1, 1);
        doc.edit.selected.set_members([note_id]);
        doc.edit.selected.set_region_members([a]);
        // 区域 a 的范围 tick 100..420 (起点 100 + gate 120，双音高终点300+120=420)，音符 120..200
        let action = doc.duplicate_selected_objects_auto().expect("自动复制");
        assert!(matches!(action, UndoAction::Composite(_)));
        let note_copies: Vec<_> = doc.data.model.notes[64]
            .iter()
            .filter(|n| n.id != note_id)
            .collect();
        assert_eq!(note_copies.len(), 1);
        assert_eq!(note_copies[0].start_tick, 120 + 320);
        assert!(doc.data.model.region(a).is_some(), "原区域保留");
        let region_ids: Vec<RegionId> =
            doc.edit.selected.region_members().iter().copied().collect();
        assert_eq!(region_ids.len(), 1);
        assert_ne!(region_ids[0], a);
        let copy = doc.region(region_ids[0]).unwrap();
        assert_eq!(copy.geometry.start_point().unwrap().0, 100.0 + 320.0);
        assert!(doc.edit.selected.members_contains(note_copies[0].id));
    }
}
