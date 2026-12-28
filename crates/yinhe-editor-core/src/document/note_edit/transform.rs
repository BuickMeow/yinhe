//! 变换：移调、水平/垂直翻转、相对选框跨度的变速（等比缩放）。

use std::sync::Arc;

use crate::batch_ops;
use crate::document::Document;
use crate::history::{NoteDelta, UndoAction};

use super::FlipAxis;

/// 自由变换的时间映射：`v' = anchor + (v - anchor) * factor`，四舍五入并夹到 tick 范围。
///
/// 核心提交与 UI 预览共用，避免两边取整/边界规则漂移。
pub fn map_transform_tick(v: f64, time: Option<(f64, f64)>) -> f64 {
    match time {
        Some((anchor, factor)) => (anchor + (v - anchor) * factor)
            .round()
            .clamp(0.0, f64::from(u32::MAX)),
        None => v,
    }
}

/// 自由变换的音高映射：四舍五入并夹到 `0..=MAX_KEY`。
pub fn map_transform_key(key: u8, pitch: Option<(f32, f32)>) -> u8 {
    match pitch {
        Some((anchor, factor)) => (anchor + (f32::from(key) - anchor) * factor)
            .round()
            .clamp(0.0, yinhe_types::MAX_KEY as f32) as u8,
        None => key,
    }
}

/// 自由变换后的选框矩形：tick 按同一映射，且保证 `t1 > t0`；key 两端排序。
pub fn map_transform_rect(
    rect: (f64, f64, u8, u8),
    time: Option<(f64, f64)>,
    pitch: Option<(f32, f32)>,
) -> (f64, f64, u8, u8) {
    let (t0, t1, k0, k1) = rect;
    let nt0 = map_transform_tick(t0, time);
    let nt1 = map_transform_tick(t1, time)
        .max(nt0 + 1.0)
        .min(f64::from(u32::MAX));
    let a = map_transform_key(k0, pitch);
    let b = map_transform_key(k1, pitch);
    (nt0, nt1, a.min(b), a.max(b))
}

/// 选框整体变速的单个 tick 映射：`t0 + (v - t0) * factor`，四舍五入、不小于
/// `t0` 并夹到 u32 tick 上限。核心提交与 UI ghost/选框预览共用。
pub fn map_scaled_tick(t0: f64, factor: f64, v: f64) -> f64 {
    let s = (t0 + (v - t0) * factor).round().max(t0);
    s.clamp(0.0, f64::from(u32::MAX))
}

/// 选框整体变速后的 `(start, end)`：保持 `end >= start + 1`。
pub fn scale_selection_note_bounds(t0: f64, factor: f64, start: u32, end: u32) -> (u32, u32) {
    let new_start = map_scaled_tick(t0, factor, f64::from(start)) as u32;
    let min_end = f64::from(new_start.saturating_add(1));
    let new_end = map_scaled_tick(t0, factor, f64::from(end))
        .max(min_end)
        .min(f64::from(u32::MAX)) as u32;
    (new_start, new_end)
}

/// 选框整体变速后的一对 tick 边界（选框/选框矩形共用）。
pub fn scale_selection_tick_pair(t0: f64, factor: f64, a: f64, b: f64) -> (f64, f64) {
    let na = map_scaled_tick(t0, factor, a);
    let nb = map_scaled_tick(t0, factor, b)
        .max(na + 1.0)
        .min(f64::from(u32::MAX));
    (na, nb)
}

/// 选框整体变速后的选框矩形：tick 两端按同一比例缩放，key/track 不动。
pub fn scale_selection_rect(t0: f64, factor: f64, rect: (f64, f64, u8, u8)) -> (f64, f64, u8, u8) {
    let (nt0, nt1) = scale_selection_tick_pair(t0, factor, rect.0, rect.1);
    (nt0, nt1, rect.2, rect.3)
}

impl Document {
    /// Transpose all selected notes by `semitones`. Returns an `UndoAction` if any notes were transposed.
    ///
    /// 几何平移类：默认操作式 undo（`MoveNotes`，O(1) 内存）；
    /// 若任何音符触发 key 边界 clamp（越界回不来），回退副本制 `Notes`。
    pub fn transpose_selected(&mut self, semitones: i8) -> Option<UndoAction> {
        if self.edit.selected.is_empty() {
            return None;
        }
        // 操作式 undo 需要操作**前**的选区矩形（offset_sel_keys 之前捕获）。
        let selection_before = self.edit.selected.clone();
        let (before, after, has_dest_overlap) = {
            let model = Arc::make_mut(&mut self.data.model);

            let moved_data = batch_ops::remove_selected(model, &self.edit.selected);
            if moved_data.is_empty() {
                return None;
            }

            // 检测目标位置是否已有非选中音符（操作集合已移除）：若目标选框内
            // 已有音符，操作式 undo 会误搬 B，需回退副本制。
            let dest_sel =
                selection_before.dest_overlap_selection(0, semitones as i32, 0, i32::MAX);
            let has_dest_overlap = batch_ops::compute_dest_overlap(model, &dest_sel, None);

            let mut new_by_key: std::collections::HashMap<u8, Vec<yinhe_types::Note>> =
                std::collections::HashMap::new();
            for (note, old_key) in &moved_data {
                let new_key = ((*old_key as i16) + (semitones as i16))
                    .clamp(0, yinhe_types::MAX_KEY as i16) as u8;
                let new_note = yinhe_types::Note {
                    id: note.id,
                    start_tick: note.start_tick,
                    end_tick: note.end_tick,
                    velocity: note.velocity,
                    track: note.track,
                };
                new_by_key.entry(new_key).or_default().push(new_note);
            }

            // Build after vec before moving new_by_key.
            let after = batch_ops::flatten_by_key(&new_by_key);

            batch_ops::insert_batch(model, new_by_key);

            // Offset selection rects to follow the transposed notes.
            self.edit.offset_sel_keys(semitones as i32);
            (moved_data, after, has_dest_overlap)
        };
        self.data.rebuild_model_dirty();
        // 操作式 undo 前提：无音符触发 key clamp（undo 反向移动回原 key，
        // 原 key ∈ [0,MAX_KEY]，不触发新 clamp，对称性成立），且目标无重叠。
        let clamp_free = before.iter().all(|(_, k)| {
            (*k as i16 + semitones as i16) >= 0
                && (*k as i16 + semitones as i16) <= yinhe_types::MAX_KEY as i16
        });
        if clamp_free && !has_dest_overlap {
            let undo_selection = batch_ops::make_undo_selection(&selection_before, &before);
            self.data
                .pending_gpu_note_deltas
                .push(NoteDelta { before, after });
            Some(UndoAction::MoveNotes {
                selection: undo_selection,
                delta_ticks: 0,
                delta_keys: semitones as i32,
            })
        } else {
            Some(UndoAction::Notes(NoteDelta { before, after }))
        }
    }

    /// 变速：把选框整体时间跨度（min ts .. max te）缩放为 `new_span` tick。
    ///
    /// 选中音符相对跨度起点等比缩放（可 undo），`selected` / `sel_rect` /
    /// `arr_sel_rect` 的 tick 范围同步缩放（key/track 不动）。
    /// 返回 `None` 表示无变化。
    pub fn rescale_selection_span(&mut self, new_span: u64) -> Option<UndoAction> {
        if self.edit.selected.is_empty() || new_span == 0 {
            return None;
        }
        let mut t0 = u64::MAX;
        let mut t1 = 0u64;
        for &(ts, te, _, _, _, _) in &self.edit.selected.rects {
            t0 = t0.min(ts as u64);
            t1 = t1.max(te as u64);
        }
        let span = t1 - t0;
        if span == 0 || new_span == span {
            return None; // 跨度相同：无操作
        }
        let factor = new_span as f64 / span as f64;
        let t0_f = t0 as f64;

        let model = Arc::make_mut(&mut self.data.model);
        let originals = batch_ops::remove_selected(model, &self.edit.selected);
        if originals.is_empty() {
            return None;
        }

        let mut new_by_key: std::collections::HashMap<u8, Vec<yinhe_types::Note>> =
            std::collections::HashMap::new();
        let mut changed = false;
        for (note, key) in &originals {
            let (new_start, new_end) =
                scale_selection_note_bounds(t0_f, factor, note.start_tick, note.end_tick);
            if new_start != note.start_tick || new_end != note.end_tick {
                changed = true;
            }
            new_by_key.entry(*key).or_default().push(yinhe_types::Note {
                start_tick: new_start,
                end_tick: new_end,
                ..*note
            });
        }
        if !changed {
            batch_ops::insert_batch(model, new_by_key);
            model.rebuild_dirty();
            return None; // remove 后原样插回，模型内容不变
        }

        let after = batch_ops::flatten_by_key(&new_by_key);
        batch_ops::insert_batch(model, new_by_key);
        model.rebuild_dirty();

        // 选框 rect 同步缩放（tick 范围，key/track 不动）
        self.edit.scale_sel_ticks(t0, factor);

        self.data.bump_revision();
        Some(UndoAction::Notes(NoteDelta {
            before: originals,
            after,
        }))
    }

    /// 选框时间渐变：保持 `[t0, t1]` 两端固定，按指数曲线重排内部音符。
    ///
    /// `bend < 0`（上拉）前疏后密，`bend > 0`（下拉）前密后疏。
    /// 选框本身的时间范围不变；每个音符 start/end 都做同一映射，gate 至少 1 tick。
    pub fn warp_selected_time(&mut self, t0: f64, t1: f64, bend: f32) -> Option<UndoAction> {
        if self.edit.selected.is_empty()
            || t1 <= t0
            || !t0.is_finite()
            || !t1.is_finite()
            || !bend.is_finite()
            || bend.abs() < 1e-4
        {
            return None;
        }
        let model = Arc::make_mut(&mut self.data.model);
        let originals = batch_ops::remove_selected(model, &self.edit.selected);
        if originals.is_empty() {
            return None;
        }
        let mut new_by_key: std::collections::HashMap<u8, Vec<yinhe_types::Note>> =
            std::collections::HashMap::new();
        let mut changed = false;
        for (note, key) in &originals {
            let (new_start, new_end) =
                crate::time_warp::warp_note(t0, t1, bend, note.start_tick, note.end_tick);
            if new_start != note.start_tick || new_end != note.end_tick {
                changed = true;
            }
            new_by_key.entry(*key).or_default().push(yinhe_types::Note {
                start_tick: new_start,
                end_tick: new_end,
                ..*note
            });
        }
        if !changed {
            batch_ops::insert_batch(model, new_by_key);
            model.rebuild_dirty();
            return None;
        }
        let after = batch_ops::flatten_by_key(&new_by_key);
        batch_ops::insert_batch(model, new_by_key);
        model.rebuild_dirty();
        self.data.bump_revision();
        Some(UndoAction::Notes(NoteDelta {
            before: originals,
            after,
        }))
    }

    /// 翻转选中音符：水平（按 tick 镜像）或垂直（按 key 镜像）。
    ///
    /// 镜像范围 = 选框整体范围（min..max）；翻转后可见选框范围不变。
    /// 实际命中的音符 ID 锁定在显式成员位图中，附加扫描范围跟随翻后起点，
    /// 这样音符落到原选框外后仍可再次翻转；越界导致镜像无法无损还原时
    /// 整次操作在修改前拒绝。
    /// 返回 `None` 表示没有选中音符或越界被拒绝。
    pub fn flip_selected_notes(&mut self, axis: FlipAxis) -> Option<UndoAction> {
        if self.edit.selected.is_empty() {
            return None;
        }
        // 镜像范围只取可见选框（rects），不取成员附加扫描范围。
        let mut t0 = u64::MAX;
        let mut t1 = 0u64;
        let mut kl = u8::MAX;
        let mut kh = 0u8;
        for &(ts, te, kl_, kh_, _, _) in &self.edit.selected.rects {
            t0 = t0.min(ts as u64);
            t1 = t1.max(te as u64);
            kl = kl.min(kl_);
            kh = kh.max(kh_);
        }
        if t0 == u64::MAX {
            return None;
        }
        let selection_before = self.edit.selected.clone();
        let originals = batch_ops::collect_selected(self.data.model.as_ref(), &self.edit.selected);
        if originals.is_empty() {
            return None;
        }

        // 先校验并按目标位置生成副本；任何音符越界（水平镜像越过 tick 0
        // 或超出 u32，或垂直镜像超出 key 范围）都拒绝整次操作，模型、选区、
        // 历史保持原样，避免截断改变 gate 导致不可逆。
        let sum = t0 + t1;
        let mut transformed: Vec<(yinhe_types::Note, u8)> = Vec::with_capacity(originals.len());
        for (note, old_key) in &originals {
            match axis {
                FlipAxis::Horizontal => {
                    let start_exact = sum as i128 - i128::from(note.end_tick);
                    let end_exact = sum as i128 - i128::from(note.start_tick);
                    if start_exact < 0
                        || end_exact > i128::from(u32::MAX)
                        || end_exact <= start_exact
                    {
                        return None;
                    }
                    transformed.push((
                        yinhe_types::Note {
                            start_tick: start_exact as u32,
                            end_tick: end_exact as u32,
                            ..*note
                        },
                        *old_key,
                    ));
                }
                FlipAxis::Vertical => {
                    let key_exact = i32::from(kl) + i32::from(kh) - i32::from(*old_key);
                    if !(0..=i32::from(yinhe_types::MAX_KEY)).contains(&key_exact) {
                        return None;
                    }
                    transformed.push((*note, key_exact as u8));
                }
            }
        }

        let model = Arc::make_mut(&mut self.data.model);
        let removed = batch_ops::remove_selected(model, &self.edit.selected);
        if removed.is_empty() {
            return None;
        }
        let mut new_by_key: std::collections::HashMap<u8, Vec<yinhe_types::Note>> =
            std::collections::HashMap::new();
        for (note, new_key) in &transformed {
            new_by_key.entry(*new_key).or_default().push(*note);
        }
        let after = batch_ops::flatten_by_key(&new_by_key);
        // 检测选区内是否还有非选中音符（操作集合已移除）：若目标选框内已有
        // 音符，操作式 Flip 在撤销时会把这些 B 音符也一起翻转，造成误搬。
        let dest_sel = selection_before.dest_overlap_selection(0, 0, 0, i32::MAX);
        let has_dest_overlap = batch_ops::compute_dest_overlap(model, &dest_sel, None);
        batch_ops::insert_batch(model, new_by_key);
        model.rebuild_dirty();
        self.data.bump_revision();

        // 锁定本次实际命中的 ID；附加扫描范围整体替换为翻后成员位置
        // （仅成员态生效，不参与可见选框绘制/镜像轴计算）。
        let mut members = yinhe_types::NoteBitsetBuilder::new();
        let mut bbox: Option<(u32, u32, u8, u8, u16, u16)> = None;
        for (n, k) in &transformed {
            members.insert(n.id);
            let end_excl = n.start_tick.saturating_add(1);
            bbox = Some(match bbox {
                None => (n.start_tick, end_excl, *k, *k, n.track, n.track),
                Some((ts, te, kl_, kh_, tl_, th_)) => (
                    ts.min(n.start_tick),
                    te.max(end_excl),
                    kl_.min(*k),
                    kh_.max(*k),
                    tl_.min(n.track),
                    th_.max(n.track),
                ),
            });
        }
        self.edit.selected.set_members_bitset(members.build());
        self.edit.selected.set_member_scan_rect(bbox);

        // 操作式 undo 前提：水平镜像时所有音符都完整落在选框 [t0, t1] 内
        // （否则镜像仍可逆但触碰旧操作式边界，保守回退副本制），
        // 且目标选框内无重叠非选中音符（否则撤销会误搬 B）。
        let flip_safe = axis == FlipAxis::Vertical
            || originals
                .iter()
                .all(|(n, _)| (n.end_tick as u64) <= t1 && (n.start_tick as u64) >= t0);
        if flip_safe && !has_dest_overlap {
            let mut undo_selection = batch_ops::make_undo_selection(&selection_before, &originals);
            // 翻转后的起点/键可能落到原多选框之间的空隙或其它键：补充一个
            // 覆盖翻转前后全部成员实际位置的包围矩形，历史回放不依赖原拓扑。
            let mut undo_bbox: Option<(u32, u32, u8, u8, u16, u16)> = None;
            for (n, k) in originals.iter().chain(after.iter()) {
                let end_excl = n.start_tick.saturating_add(1);
                undo_bbox = Some(match undo_bbox {
                    None => (n.start_tick, end_excl, *k, *k, n.track, n.track),
                    Some((ts, te, kl_, kh_, tl_, th_)) => (
                        ts.min(n.start_tick),
                        te.max(end_excl),
                        kl_.min(*k),
                        kh_.max(*k),
                        tl_.min(n.track),
                        th_.max(n.track),
                    ),
                });
            }
            if let Some(rect) = undo_bbox {
                undo_selection.rects.push(rect);
            }
            self.data.pending_gpu_note_deltas.push(NoteDelta {
                before: originals,
                after,
            });
            Some(UndoAction::FlipNotes {
                selection: undo_selection,
                bounds: (t0, t1, kl, kh),
                axis,
            })
        } else {
            Some(UndoAction::Notes(NoteDelta {
                before: originals,
                after,
            }))
        }
    }

    /// 自由变换：按锚点与比例同时变换选中音符的时间与音高。
    ///
    /// `time = (anchor_tick, factor)`：`v' = anchor + (v - anchor) * factor`，
    /// `pitch = (anchor_key, factor)`：`k' = round(anchor + (k - anchor) * factor)`，
    /// 结果钳到 `[0, MAX_KEY]`；允许不同音符缩放到同一音高，不做去重。
    /// 始终从当前原始数据一次计算，避免多次变换累计取整误差。
    pub fn transform_selected_notes(
        &mut self,
        time: Option<(f64, f64)>,
        pitch: Option<(f32, f32)>,
    ) -> Option<UndoAction> {
        let time = time.filter(|(anchor, factor)| {
            anchor.is_finite() && factor.is_finite() && (*factor - 1.0).abs() > 1e-9
        });
        let pitch = pitch.filter(|(anchor, factor)| {
            anchor.is_finite() && factor.is_finite() && (*factor - 1.0).abs() > 1e-6
        });
        if time.is_none() && pitch.is_none() {
            return None;
        }
        if self.edit.selected.is_empty() {
            return None;
        }
        let map_tick = |v: u32| -> u32 { map_transform_tick(f64::from(v), time) as u32 };
        let map_key = |k: u8| -> u8 { map_transform_key(k, pitch) };
        let model = Arc::make_mut(&mut self.data.model);
        let originals = batch_ops::remove_selected(model, &self.edit.selected);
        if originals.is_empty() {
            return None;
        }
        let mut new_by_key: std::collections::HashMap<u8, Vec<yinhe_types::Note>> =
            std::collections::HashMap::new();
        let mut changed = false;
        for (note, old_key) in &originals {
            let new_start = map_tick(note.start_tick);
            let new_end = map_tick(note.end_tick).max(new_start.saturating_add(1));
            let new_key = map_key(*old_key);
            if new_start != note.start_tick || new_end != note.end_tick || new_key != *old_key {
                changed = true;
            }
            new_by_key
                .entry(new_key)
                .or_default()
                .push(yinhe_types::Note {
                    start_tick: new_start,
                    end_tick: new_end,
                    ..*note
                });
        }
        if !changed {
            batch_ops::insert_batch(model, new_by_key);
            model.rebuild_dirty();
            return None;
        }
        let after = batch_ops::flatten_by_key(&new_by_key);
        batch_ops::insert_batch(model, new_by_key);
        model.rebuild_dirty();
        self.edit.transform_sel_bounds(time, pitch);
        self.data.bump_revision();
        Some(UndoAction::Notes(NoteDelta {
            before: originals,
            after,
        }))
    }

    /// 变速：把选中音符的整体时间跨度按 `num/den` 缩放
    /// （`new_span = 当前跨度 × num / den`）。等价于
    /// [`Self::rescale_selection_span`]，供「快速变速」按钮复用。
    pub fn scale_selected_span(&mut self, num: u64, den: u64) -> Option<UndoAction> {
        if self.edit.selected.is_empty() || den == 0 {
            return None;
        }
        let (mut t0, mut t1) = (u64::MAX, 0u64);
        for &(ts, te, _, _, _, _) in &self.edit.selected.rects {
            t0 = t0.min(ts as u64);
            t1 = t1.max(te as u64);
        }
        if t1 <= t0 {
            return None;
        }
        let new_span = ((t1 - t0).saturating_mul(num) / den).max(1);
        self.rescale_selection_span(new_span)
    }
}
