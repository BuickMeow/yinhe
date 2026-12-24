//! Single-note editing: pencil-tool drag + velocity edits.
//!
//! 与 `note_edit.rs` 的批量操作对称的单音符编辑入口。
//! - `pencil_drag_note`：铅笔工具的单音符 move/resize
//! - `set_note_velocity` / `set_notes_velocity`：单音符/批量力度修改

use std::sync::Arc;

use yinhe_types::{PencilNoteDrag, VelocityEdit};

use crate::batch_ops;
use crate::history::{NoteDelta, UndoAction};

use super::Document;

/// AM 预览和松手时共用同一套音符资格判断。只借用已有选区，避免物化音符。
#[derive(Clone, Copy)]
pub struct VelocitySelection<'a> {
    pub pr_sel_rect: &'a crate::SelRectState,
    pub pr_track_selected: &'a std::collections::HashSet<u16>,
    pub selected: &'a yinhe_core::Selection,
}

impl VelocitySelection<'_> {
    /// 当前是否存在任何选择状态（含显式空成员集 / 旧式 PR 选框）。
    ///
    /// `Selection::is_empty` 只看矩形；成员态（哪怕显式空集）也必须视为
    /// 已存在选区，否则力度编辑会绕过成员约束。
    pub fn is_active(&self) -> bool {
        !self.selected.is_empty()
            || self.selected.has_explicit_members()
            || !self.pr_sel_rect.is_empty()
    }

    pub fn accepts(&self, note: &yinhe_types::Note, key: u8) -> bool {
        if !self.selected.key_editable(key) {
            return false;
        }
        if self.is_active() {
            // 成员态优先查位图（显式空集 → 全部拒绝）；矩形态查矩形。
            if (!self.selected.is_empty() || self.selected.has_explicit_members())
                && !self.selected.accepts_note(note, key)
            {
                return false;
            }
            if !self.pr_sel_rect.is_empty() {
                if !self.pr_track_selected.is_empty()
                    && !self.pr_track_selected.contains(&note.track)
                {
                    return false;
                }
                if !self.pr_sel_rect.contains(note.start_tick, key) {
                    return false;
                }
            }
        }
        true
    }
}

/// 线段扫过的一个力度目标（按音符 id 精确身份）。
#[derive(Clone, Copy, Debug)]
pub struct VelocityTarget {
    pub id: u32,
    pub key: u8,
    pub start_tick: u32,
    /// `end_tick - start_tick`，供预览画 gate 横线。
    pub length: u32,
    pub velocity: u8,
}

/// 线段 `(t0,v0) → (t1,v1)` 扫过的力度目标。
///
/// 桌面 automation 面板与移动端力度笔划共用这一份实现：
/// - 只认 `track`；
/// - 资格由 [`VelocitySelection`] 判定（成员/矩形/筛选/锁轨前的轨道范围）；
/// - 键用 note id，同键同起点的重叠音符不会被合并成一条；
/// - 每帧都从原值计算插值，clamp 到 1..=127。
///
/// 复杂度 O(命中数)：按 start_tick 二分定位窗口，与 1 亿音符场景兼容。
pub fn collect_velocity_targets(
    midi: &dyn yinhe_types::NoteSource,
    track: u16,
    seg: ((f64, f32), (f64, f32)),
    hit_ticks: f64,
    selection: VelocitySelection<'_>,
) -> Vec<VelocityTarget> {
    let ((t0, v0), (t1, v1)) = seg;
    let lo = (t0.min(t1) - hit_ticks).max(0.0);
    let hi = t0.max(t1) + hit_ticks;
    let lo_u = lo.floor() as u32;
    let hi_u = hi.ceil() as u32;
    let mut out = Vec::new();
    for key in 0..=yinhe_types::MAX_KEY {
        for note in midi.key_notes(key).range(lo_u, hi_u.saturating_add(1)) {
            if note.track != track || !selection.accepts(note, key) {
                continue;
            }
            let t = if (t1 - t0).abs() < f64::EPSILON {
                0.0
            } else {
                ((note.start_tick as f64 - t0) / (t1 - t0)) as f32
            };
            let velocity = (v0 + (v1 - v0) * t).round().clamp(1.0, 127.0) as u8;
            out.push(VelocityTarget {
                id: note.id,
                key,
                start_tick: note.start_tick,
                length: note.end_tick - note.start_tick,
                velocity,
            });
        }
    }
    out
}

/// 按精确 id 优先、旧三元组回退定位待拖拽音符。
fn find_drag_note(
    model: &yinhe_core::YinModel,
    track: u16,
    start_tick: u32,
    key: u8,
    id: u32,
) -> Option<&yinhe_types::Note> {
    model.notes[key as usize]
        .range(start_tick, start_tick.saturating_add(1))
        .find(|n| n.track == track && n.start_tick == start_tick && (id == 0 || n.id == id))
}

impl Document {
    /// Apply a pencil-tool drag operation (move or resize a single note).
    ///
    /// Returns an `UndoAction` if the note was modified. The caller is
    /// responsible for pushing it to the history stack, marking the view
    /// dirty, and sending `AudioCommand::ReloadNotes`.
    pub fn pencil_drag_note(&mut self, drag: &PencilNoteDrag) -> Option<UndoAction> {
        match drag {
            PencilNoteDrag::Move {
                id,
                track,
                start_tick,
                key,
                delta_ticks,
                delta_keys,
            } => {
                let model = &self.data.model;
                let orig_note = *find_drag_note(model, *track, *start_tick, *key, *id)?;
                let new_key =
                    ((*key as i32) + delta_keys).clamp(0, yinhe_types::MAX_KEY as i32) as u8;
                let new_tick =
                    super::note_edit::translate_note_tick(orig_note.start_tick, *delta_ticks);

                if *delta_ticks != 0 || *delta_keys != 0 {
                    // 「允许新重叠音符」关闭：目标与已有音符重叠 → 拒绝移动（模型不动，无 undo）
                    if !self.edit.allow_overlapping_notes {
                        let length = orig_note.end_tick - orig_note.start_tick;
                        if batch_ops::has_overlapping_note_excluding(
                            model,
                            *track,
                            new_key,
                            new_tick,
                            new_tick.saturating_add(length),
                            orig_note.id,
                        ) {
                            return None;
                        }
                    }
                    let model = Arc::make_mut(&mut self.data.model);
                    let Some((before, moved)) = model.move_note_at(
                        *key,
                        orig_note.start_tick,
                        orig_note.track,
                        orig_note.id,
                        new_key,
                        new_tick,
                    ) else {
                        return None; // 刚定位到，理论不可达（防御，不 panic）
                    };
                    self.edit.selected.follow_member_note(&moved, new_key);
                    self.data.bump_revision();
                    return Some(UndoAction::Notes(NoteDelta {
                        before: vec![(before, *key)],
                        after: vec![(moved, new_key)],
                    }));
                }
                None
            }
            PencilNoteDrag::ResizeRight {
                id,
                track,
                start_tick,
                key,
                new_end_tick,
            } => {
                let model = &self.data.model;
                let note = find_drag_note(model, *track, *start_tick, *key, *id)?;
                if *new_end_tick != note.end_tick {
                    let before = *note;
                    // 「允许新重叠音符」关闭：拉伸后与已有音符重叠 → 拒绝（模型不动）
                    if !self.edit.allow_overlapping_notes {
                        let new_end = (*new_end_tick).max(before.start_tick.saturating_add(1));
                        if batch_ops::has_overlapping_note_excluding(
                            model,
                            *track,
                            *key,
                            before.start_tick,
                            new_end,
                            before.id,
                        ) {
                            return None;
                        }
                    }
                    let model = Arc::make_mut(&mut self.data.model);
                    let (_, after) = model.update_note_at(
                        *key,
                        before.start_tick,
                        before.track,
                        before.id,
                        |n| n.end_tick = (*new_end_tick).max(n.start_tick.saturating_add(1)),
                    )?;
                    self.edit.selected.follow_member_note(&after, *key);
                    self.data.bump_revision();
                    let gate = after.end_tick - after.start_tick;
                    self.edit
                        .remember_gate(before.track, before.start_tick, gate);
                    return Some(UndoAction::Notes(NoteDelta {
                        before: vec![(before, *key)],
                        after: vec![(after, *key)],
                    }));
                }
                None
            }
            PencilNoteDrag::ResizeLeft {
                id,
                track,
                start_tick,
                key,
                new_start_tick,
            } => {
                let model = &self.data.model;
                let note = find_drag_note(model, *track, *start_tick, *key, *id)?;
                if *new_start_tick != note.start_tick {
                    let before = *note;
                    // 「允许新重叠音符」关闭：拉伸后与已有音符重叠 → 拒绝（模型不动）
                    if !self.edit.allow_overlapping_notes {
                        let new_start = (*new_start_tick).min(before.end_tick.saturating_sub(1));
                        if batch_ops::has_overlapping_note_excluding(
                            model,
                            *track,
                            *key,
                            new_start,
                            before.end_tick,
                            before.id,
                        ) {
                            return None;
                        }
                    }
                    let model = Arc::make_mut(&mut self.data.model);
                    // start_tick 是排序键：update_note_at 内部只搬移该音符。
                    let (_, after) = model.update_note_at(
                        *key,
                        before.start_tick,
                        before.track,
                        before.id,
                        |n| n.start_tick = (*new_start_tick).min(n.end_tick.saturating_sub(1)),
                    )?;
                    self.edit.selected.follow_member_note(&after, *key);
                    self.data.bump_revision();
                    let gate = after.end_tick - after.start_tick;
                    // 左拉伸后 start_tick 变早，用原 start_tick 做“最晚时间”比较，避免越拉越早导致不记忆
                    self.edit
                        .remember_gate(before.track, before.start_tick, gate);
                    self.edit.remember_gate(after.track, after.start_tick, gate);
                    return Some(UndoAction::Notes(NoteDelta {
                        before: vec![(before, *key)],
                        after: vec![(after, *key)],
                    }));
                }
                None
            }
        }
    }

    /// 修改单个音符的 velocity（按 (track, start_tick, key) 寻址）。
    ///
    /// 与 [`pencil_drag_note`] 对称的单音符编辑入口，供事件浏览器右键编辑、
    /// 铅笔工具的力度修改等场景共用。仅修改 `velocity`，不动 tick / key / track。
    pub fn set_note_velocity(
        &mut self,
        track_idx: u16,
        start_tick: u32,
        key: u8,
        new_velocity: u8,
    ) -> Option<UndoAction> {
        self.set_notes_velocity(&[VelocityEdit {
            track: track_idx,
            start_tick,
            key,
            velocity: new_velocity,
        }])
    }

    /// 批量修改多个音符的 velocity（一笔 velocity 笔划 = 一个 undo entry）。
    ///
    /// 与 [`set_note_velocity`] 同一实现：未命中的 (track, start_tick, key)
    /// 和 velocity 未变化的条目会被跳过；全部被跳过时返回 `None`。
    pub fn set_notes_velocity(&mut self, edits: &[VelocityEdit]) -> Option<UndoAction> {
        self.apply_velocity_edits(edits.iter().map(|e| (*e, None)))
    }

    /// 按精确 id 修改单个音符 velocity。事件列表等有稳定身份入口使用，
    /// 避免同轨同起点同音高的重叠音符按三元组命中到另一颗。
    pub fn set_note_velocity_by_id(
        &mut self,
        key: u8,
        start_tick: u32,
        track: u16,
        note_id: u32,
        new_velocity: u8,
    ) -> Option<UndoAction> {
        let orig = *self.data.model.notes[key as usize]
            .range(start_tick, start_tick.saturating_add(1))
            .find(|n| n.track == track && n.id == note_id)?;
        if orig.velocity == new_velocity {
            return None;
        }
        let model = Arc::make_mut(&mut self.data.model);
        let (old, updated) = model.update_note_at(key, start_tick, track, note_id, |n| {
            n.velocity = new_velocity
        })?;
        self.data.bump_revision();
        self.edit
            .remember_velocity(updated.track, updated.start_tick, updated.velocity);
        Some(UndoAction::Notes(NoteDelta {
            before: vec![(old, key)],
            after: vec![(updated, key)],
        }))
    }

    /// 桌面 AM 松手时重新校验音符身份、锁轨和当前选区，过期目标不得改写同位置的其他音符。
    pub fn set_notes_velocity_by_id(
        &mut self,
        edits: &[(VelocityEdit, u32)],
    ) -> Option<UndoAction> {
        self.apply_velocity_edits(edits.iter().map(|&(e, id)| (e, Some(id))))
    }

    fn apply_velocity_edits(
        &mut self,
        edits: impl Iterator<Item = (VelocityEdit, Option<u32>)>,
    ) -> Option<UndoAction> {
        let selection = VelocitySelection {
            pr_sel_rect: &self.edit.sel_rect,
            pr_track_selected: &self.edit.track_selected,
            selected: &self.edit.selected,
        };
        // 只定位一次。事件浏览器等按位置编辑的入口沿用原来的首条匹配语义。
        let mut targets = Vec::new();
        for (edit, id) in edits {
            let Some(note) = self.data.model.notes[edit.key as usize]
                .range(edit.start_tick, edit.start_tick.saturating_add(1))
                .find(|n| n.track == edit.track && id.is_none_or(|id| id == n.id))
            else {
                continue;
            };
            if note.velocity == edit.velocity {
                continue;
            }
            if id.is_some()
                && (note.id == 0
                    || self
                        .edit
                        .track_locked
                        .get(edit.track as usize)
                        .copied()
                        .unwrap_or(false)
                    || !selection.accepts(note, edit.key))
            {
                continue;
            }
            targets.push((edit, note.id));
        }
        if targets.is_empty() {
            return None;
        }
        let model = Arc::make_mut(&mut self.data.model);
        let mut before = Vec::with_capacity(targets.len());
        let mut after = Vec::with_capacity(targets.len());
        for (
            VelocityEdit {
                key,
                start_tick,
                track,
                velocity,
            },
            id,
        ) in targets
        {
            // 收集阶段与修改阶段之间无并发修改，目标必然存在（防御跳过，不 panic）。
            let Some((old, updated)) =
                model.update_note_at(key, start_tick, track, id, |n| n.velocity = velocity)
            else {
                continue;
            };
            before.push((old, key));
            after.push((updated, key));
        }
        if before.is_empty() {
            return None;
        }
        self.data.bump_revision();
        // 记录"最近修改力度"：新音符默认力度跟随最近一次修改（同轨取时间最晚的音符）。
        for (note, _) in &after {
            self.edit
                .remember_velocity(note.track, note.start_tick, note.velocity);
        }
        Some(UndoAction::Notes(NoteDelta { before, after }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::Document;
    use yinhe_core::{ConductorData, NoteEvent, TrackData, YinModel};
    use yinhe_types::{
        AutomationEvent, AutomationLane, AutomationTarget, SegmentShape, TimeSigEvent,
    };

    fn make_doc_with_note() -> Document {
        let model = YinModel {
            conductor: Arc::new(ConductorData {
                tempo: AutomationLane {
                    target: AutomationTarget::Tempo,
                    track: 0,
                    events: vec![AutomationEvent {
                        id: 0,
                        tick: 0,
                        value: 120.0,
                        shape: SegmentShape::Step,
                    }],
                },
                time_sig: vec![TimeSigEvent {
                    tick: 0,
                    numerator: 4,
                    denominator: 2,
                }],
                key_sig: Vec::new(),
                markers: Vec::new(),
                lyrics: Vec::new(),
                chord: Vec::new(),
            }),
            tracks: vec![Arc::new({
                let mut t = TrackData::new(0, 0);
                t.name = "t".to_string();
                t
            })],
            ..Default::default()
        };
        let mut doc = Document {
            data: crate::project_data::ProjectData::new(
                Arc::new(model),
                Default::default(),
                Default::default(),
            ),
            edit: crate::edit_state::EditState {
                track_visible: vec![true],
                track_pianoroll_visible: vec![true],
                ..Default::default()
            },
            history: crate::history::UndoStack::new(),
            file_name: "test".into(),
            file_path: None,
            mixer: Default::default(),
            mixer_dirty: false,
            mixer_revision: 0,
            doc_id: 0,
            density: Default::default(),
            density_pr: Default::default(),
        };
        // 加一个音符 (tick 100~200, key 60)
        doc.add_note(
            0,
            NoteEvent {
                id: 0,
                start_tick: 100,
                end_tick: 200,
                key: 60,
                velocity: 100,
            },
        );
        // 选中它
        doc.edit.selected.add_rect_track(100, 201, 60, 60, 0, 0);
        doc
    }

    #[test]
    fn pencil_resize_left_keeps_bucket_sorted() {
        let mut doc = make_doc_with_note(); // tick 100~200 key 60
        doc.add_note(
            0,
            NoteEvent {
                id: 0,
                start_tick: 300,
                end_tick: 400,
                key: 60,
                velocity: 100,
            },
        );
        doc.add_note(
            0,
            NoteEvent {
                id: 0,
                start_tick: 500,
                end_tick: 600,
                key: 60,
                velocity: 100,
            },
        );
        // 桶: [100, 300, 500]

        // 左边缘拖到最前（50）→ 被拖音符必须移到桶头，否则桶失序。
        let action = doc
            .pencil_drag_note(&PencilNoteDrag::ResizeLeft {
                id: 0,
                track: 0,
                start_tick: 300,
                key: 60,
                new_start_tick: 50,
            })
            .expect("应产生 UndoAction");
        let bucket = &doc.data.model.notes[60];
        assert!(bucket.is_sorted(), "桶失序");
        assert_eq!(
            bucket.iter().map(|n| n.start_tick).collect::<Vec<_>>(),
            vec![50, 100, 500],
            "左边缘拖到最前时音符应重新定位"
        );
        assert_eq!(
            bucket[0].end_tick, 400,
            "start_tick 改变时 end_tick 保持原值（长度改变）"
        );
        let UndoAction::Notes(delta) = action else {
            panic!("应产生 Notes undo");
        };
        assert_eq!(delta.after[0].0.start_tick, 50);

        // 左边缘拖到中间（450）→ 插到 500 之前。
        doc.pencil_drag_note(&PencilNoteDrag::ResizeLeft {
            id: 0,
            track: 0,
            start_tick: 500,
            key: 60,
            new_start_tick: 450,
        })
        .expect("应产生 UndoAction");
        let bucket = &doc.data.model.notes[60];
        assert!(bucket.is_sorted(), "桶失序");
        assert_eq!(
            bucket.iter().map(|n| n.start_tick).collect::<Vec<_>>(),
            vec![50, 100, 450],
            "左边缘拖到中间时音符应重新定位"
        );

        // 左边缘超过 end_tick-1 → clamp 到 end_tick-1，桶仍有序。
        doc.pencil_drag_note(&PencilNoteDrag::ResizeLeft {
            id: 0,
            track: 0,
            start_tick: 100,
            key: 60,
            new_start_tick: 999,
        })
        .expect("应产生 UndoAction");
        let bucket = &doc.data.model.notes[60];
        assert!(bucket.is_sorted(), "桶失序");
        assert_eq!(bucket[0].start_tick, 50);
        assert_eq!(bucket[1].start_tick, 199, "clamp 到 end_tick-1 (200-1)");
        assert_eq!(bucket[2].start_tick, 450);
    }

    #[test]
    fn set_note_velocity_updates_velocity_and_returns_undo() {
        let mut doc = make_doc_with_note();
        // 初始 velocity = 100
        assert_eq!(doc.data.model.notes[60][0].velocity, 100);

        let action = doc
            .set_note_velocity(0, 100, 60, 80)
            .expect("应产生 UndoAction");
        assert_eq!(
            doc.data.model.notes[60][0].velocity, 80,
            "velocity 应已更新为 80"
        );

        // UndoAction 应记录 before/after
        match action {
            UndoAction::Notes(delta) => {
                assert_eq!(delta.before.len(), 1);
                assert_eq!(delta.before[0].0.velocity, 100, "before 应记录原 velocity");
                assert_eq!(delta.after.len(), 1);
                assert_eq!(delta.after[0].0.velocity, 80, "after 应记录新 velocity");
            }
            _ => panic!("期望 UndoAction::Notes"),
        }
    }

    #[test]
    fn set_note_velocity_unchanged_returns_none() {
        let mut doc = make_doc_with_note();
        // 当前 velocity = 100, 改成 100 应返回 None
        assert!(doc.set_note_velocity(0, 100, 60, 100).is_none());
    }

    #[test]
    fn set_note_velocity_by_id_targets_duplicate_position_exactly() {
        let mut doc = make_doc_with_note();
        doc.add_note(
            0,
            NoteEvent {
                id: 0,
                start_tick: 100,
                end_tick: 150,
                key: 60,
                velocity: 70,
            },
        )
        .expect("允许重叠，应添加成功");
        let target_id = doc.data.model.notes[60]
            .iter()
            .find(|n| n.velocity == 100)
            .unwrap()
            .id;
        let other_id = doc.data.model.notes[60]
            .iter()
            .find(|n| n.velocity == 70)
            .unwrap()
            .id;
        assert!(
            doc.set_note_velocity_by_id(60, 100, 0, u32::MAX, 55)
                .is_none(),
            "不存在的 id 不得回退到同位置首条"
        );
        let action = doc
            .set_note_velocity_by_id(60, 100, 0, target_id, 55)
            .expect("按 id 修改应成功");
        let by_id = |id| {
            doc.data.model.notes[60]
                .iter()
                .find(|n| n.id == id)
                .unwrap()
                .velocity
        };
        assert_eq!(by_id(target_id), 55);
        assert_eq!(by_id(other_id), 70);
        let UndoAction::Notes(delta) = action else {
            panic!("期望 Notes undo");
        };
        assert_eq!(delta.before[0].0.id, target_id);
        assert_eq!(delta.after[0].0.id, target_id);
    }

    #[test]
    fn set_note_velocity_missing_note_returns_none() {
        let mut doc = make_doc_with_note();
        // 不存在的 start_tick
        assert!(doc.set_note_velocity(0, 9999, 60, 80).is_none());
        // 不存在的 track
        assert!(doc.set_note_velocity(99, 100, 60, 80).is_none());
        // 不存在的 key
        assert!(doc.set_note_velocity(0, 100, 99, 80).is_none());
    }

    #[test]
    fn explicit_empty_velocity_selection_rejects_all_notes() {
        use yinhe_types::NoteSource;
        let doc = make_doc_with_note();
        let note = doc
            .data
            .model
            .key_notes(60)
            .iter()
            .next()
            .copied()
            .expect("测试音符");
        let mut selected = yinhe_core::Selection::default();
        selected.set_members([]);
        let sel_rect = crate::edit_state::SelRectState::default();
        let tracks = std::collections::HashSet::new();
        assert!(
            !VelocitySelection {
                pr_sel_rect: &sel_rect,
                pr_track_selected: &tracks,
                selected: &selected,
            }
            .accepts(&note, 60),
            "显式空成员集必须拒绝任何力度目标"
        );
    }

    #[test]
    fn set_notes_velocity_batch_single_undo_entry() {
        let mut doc = make_doc_with_note();
        doc.add_note(
            0,
            NoteEvent {
                id: 0,
                start_tick: 300,
                end_tick: 400,
                key: 64,
                velocity: 90,
            },
        );
        let edits = [
            VelocityEdit {
                track: 0,
                start_tick: 100,
                key: 60,
                velocity: 80,
            },
            VelocityEdit {
                track: 0,
                start_tick: 300,
                key: 64,
                velocity: 70,
            },
        ];
        let action = doc.set_notes_velocity(&edits).expect("应产生 UndoAction");
        assert_eq!(doc.data.model.notes[60][0].velocity, 80);
        assert_eq!(doc.data.model.notes[64][0].velocity, 70);
        match action {
            UndoAction::Notes(delta) => {
                assert_eq!(delta.before.len(), 2, "一笔批量修改合并为一个 undo entry");
                assert_eq!(delta.after.len(), 2);
            }
            _ => panic!("期望 UndoAction::Notes"),
        }
    }

    #[test]
    fn set_notes_velocity_by_id_targets_duplicate_position_exactly() {
        let mut doc = make_doc_with_note();
        doc.add_note(
            0,
            NoteEvent {
                id: 0,
                start_tick: 100,
                end_tick: 250,
                key: 60,
                velocity: 70,
            },
        );
        let notes = &doc.data.model.notes[60];
        assert_eq!(notes.len(), 2);
        let target_id = notes.iter().find(|n| n.velocity == 70).unwrap().id;
        let other_id = notes.iter().find(|n| n.velocity == 100).unwrap().id;
        let edit = VelocityEdit {
            track: 0,
            start_tick: 100,
            key: 60,
            velocity: 80,
        };
        doc.edit.selected.set_members([target_id]);
        let before = doc.capture_snapshot();
        doc.edit.track_locked = vec![true];
        assert!(doc.set_notes_velocity_by_id(&[(edit, target_id)]).is_none());
        doc.edit.track_locked[0] = false;
        assert!(doc.set_notes_velocity_by_id(&[(edit, other_id)]).is_none());
        assert!(doc.set_notes_velocity_by_id(&[(edit, u32::MAX)]).is_none());
        let action = doc
            .set_notes_velocity_by_id(&[(edit, target_id)])
            .expect("目标音符应产生 undo");
        let updated = doc.data.model.notes[60]
            .iter()
            .find(|n| n.id == target_id)
            .unwrap();
        let unchanged = doc.data.model.notes[60]
            .iter()
            .find(|n| n.id == other_id)
            .unwrap();
        assert_eq!(updated.velocity, 80);
        assert_eq!(unchanged.velocity, 100);
        match &action {
            UndoAction::Notes(delta) => {
                assert_eq!(delta.before.len(), 1);
                assert_eq!(delta.before[0].0.id, target_id);
                assert_eq!(delta.after[0].0.id, target_id);
            }
            _ => panic!("期望 UndoAction::Notes"),
        }
        doc.push_undo(action, "力度", before);
        let velocities = |doc: &Document| {
            let mut values: Vec<_> = doc.data.model.notes[60]
                .iter()
                .map(|n| (n.id, n.velocity))
                .collect();
            values.sort_unstable();
            values
        };
        let after = velocities(&doc);
        assert!(doc.undo());
        let restored = velocities(&doc);
        assert_eq!(restored.len(), 2);
        assert!(restored.contains(&(target_id, 70)));
        assert!(restored.contains(&(other_id, 100)));
        assert!(doc.redo());
        assert_eq!(velocities(&doc), after);
    }

    /// A07：框选 a、b 后整组相对位移，一次撤销恢复 40/120，重做回到 60/127。
    #[test]
    fn set_notes_velocity_by_id_multi_group_single_undo() {
        let mut doc = make_doc_with_note();
        doc.add_note(
            0,
            NoteEvent {
                id: 0,
                start_tick: 300,
                end_tick: 400,
                key: 64,
                velocity: 120,
            },
        );
        doc.set_note_velocity(0, 100, 60, 40)
            .expect("初始力度改成 40");
        let a_id = doc.data.model.notes[60][0].id;
        let b_id = doc.data.model.notes[64][0].id;
        doc.edit.selected.set_members([a_id, b_id]);

        let velocities = |doc: &Document| {
            (
                doc.data.model.notes[60][0].velocity,
                doc.data.model.notes[64][0].velocity,
            )
        };
        assert_eq!(velocities(&doc), (40, 120));

        let plus20 = [
            VelocityEdit {
                track: 0,
                start_tick: 100,
                key: 60,
                velocity: 60,
            },
            VelocityEdit {
                track: 0,
                start_tick: 300,
                key: 64,
                velocity: 127,
            },
        ];
        let before = doc.capture_snapshot();
        let action = doc
            .set_notes_velocity_by_id(&[(plus20[0], a_id), (plus20[1], b_id)])
            .expect("整组应产生一个 undo");
        match &action {
            UndoAction::Notes(delta) => {
                assert_eq!(delta.before.len(), 2, "整组只占一条历史");
                assert_eq!(delta.after.len(), 2);
            }
            _ => panic!("期望 UndoAction::Notes"),
        }
        assert_eq!(velocities(&doc), (60, 127));
        doc.push_undo(action, "力度", before);
        assert!(doc.undo());
        assert_eq!(velocities(&doc), (40, 120), "撤销一次恢复整组");
        assert!(doc.redo());
        assert_eq!(velocities(&doc), (60, 127), "重做回到整组新值");
    }

    /// 笔划目标按 note id 认身份：同键同起点的两条音不会合并，且只命中被选中的那条。
    #[test]
    fn collect_velocity_targets_keeps_duplicate_position_identity() {
        let mut doc = make_doc_with_note();
        doc.add_note(
            0,
            NoteEvent {
                id: 0,
                start_tick: 100,
                end_tick: 250,
                key: 60,
                velocity: 70,
            },
        );
        let notes = &doc.data.model.notes[60];
        let target_id = notes.iter().find(|n| n.velocity == 70).unwrap().id;
        let other_id = notes.iter().find(|n| n.velocity == 100).unwrap().id;
        doc.edit.selected.set_members([target_id]);
        let selection = VelocitySelection {
            pr_sel_rect: &doc.edit.sel_rect,
            pr_track_selected: &doc.edit.track_selected,
            selected: &doc.edit.selected,
        };
        let targets = collect_velocity_targets(
            doc.data.model.as_ref(),
            0,
            ((90.0, 80.0), (110.0, 80.0)),
            5.0,
            selection,
        );
        assert_eq!(targets.len(), 1, "只改被选中的成员");
        assert_eq!(targets[0].id, target_id);
        assert_ne!(targets[0].id, other_id);
        assert_eq!(targets[0].velocity, 80);
    }

    #[test]
    fn set_notes_velocity_skips_missing_and_unchanged() {
        let mut doc = make_doc_with_note();
        // 全部无效：未命中 + 值未变化
        let edits = [
            VelocityEdit {
                track: 0,
                start_tick: 9999,
                key: 60,
                velocity: 80,
            },
            VelocityEdit {
                track: 0,
                start_tick: 100,
                key: 60,
                velocity: 100,
            },
        ];
        assert!(doc.set_notes_velocity(&edits).is_none());
        // 部分有效：只应用有效的那条
        let edits = [
            VelocityEdit {
                track: 1,
                start_tick: 100,
                key: 60,
                velocity: 80,
            },
            VelocityEdit {
                track: 0,
                start_tick: 100,
                key: 60,
                velocity: 55,
            },
        ];
        let action = doc
            .set_notes_velocity(&edits)
            .expect("部分有效应产生 UndoAction");
        assert_eq!(doc.data.model.notes[60][0].velocity, 55);
        match action {
            UndoAction::Notes(delta) => assert_eq!(delta.before.len(), 1),
            _ => panic!("期望 UndoAction::Notes"),
        }
    }

    #[test]
    fn set_notes_velocity_remembers_latest_tick() {
        let mut doc = make_doc_with_note();
        doc.add_note(
            0,
            NoteEvent {
                id: 0,
                start_tick: 200,
                end_tick: 300,
                key: 60,
                velocity: 90,
            },
        );
        // 一笔修改两个音符：t100 改 75，t200 改 60 → 记录时间最晚（t200）的 60
        let edits = [
            VelocityEdit {
                track: 0,
                start_tick: 100,
                key: 60,
                velocity: 75,
            },
            VelocityEdit {
                track: 0,
                start_tick: 200,
                key: 60,
                velocity: 60,
            },
        ];
        assert!(doc.set_notes_velocity(&edits).is_some());
        assert_eq!(doc.edit.default_velocity(0), 60);
        // 未命中/未变化的修改不记录
        let edits = [VelocityEdit {
            track: 0,
            start_tick: 999,
            key: 60,
            velocity: 10,
        }];
        assert!(doc.set_notes_velocity(&edits).is_none());
        assert_eq!(doc.edit.default_velocity(0), 60);
    }

    #[test]
    fn pencil_drag_resize_remembers_gate() {
        let mut doc = make_doc_with_note(); // t100~200 gate100
        // 右拉：200→400 gate 300
        let action = doc
            .pencil_drag_note(&PencilNoteDrag::ResizeRight {
                id: 0,
                track: 0,
                start_tick: 100,
                key: 60,
                new_end_tick: 400,
            })
            .expect("应产生 UndoAction");
        assert!(matches!(action, UndoAction::Notes(_)));
        assert_eq!(doc.edit.default_gate(0, 120), 300);
        // 左拉：start 100→50 gate 350（400-50）
        let action = doc
            .pencil_drag_note(&PencilNoteDrag::ResizeLeft {
                id: 0,
                track: 0,
                start_tick: 100,
                key: 60,
                new_start_tick: 50,
            })
            .expect("应产生 UndoAction");
        assert!(matches!(action, UndoAction::Notes(_)));
        assert_eq!(doc.edit.default_gate(0, 120), 350);
    }

    /// 回归：单选成员经单音符拖拽移出旧选框后，选区查询仍能找到它，
    /// 后续批量移动/力度编辑与撤销重做都以同一音符为目标。
    #[test]
    fn pencil_drag_selected_single_note_keeps_selection_queryable() {
        let mut doc = make_doc_with_note();
        let id = doc.data.model.notes[60][0].id;
        doc.edit.selected.set_members([id]);
        let before = doc.capture_snapshot();
        let action = doc
            .pencil_drag_note(&PencilNoteDrag::Move {
                id,
                track: 0,
                start_tick: 100,
                key: 60,
                delta_ticks: 300,
                delta_keys: 2,
            })
            .expect("单音符移动应成功");
        doc.push_undo(action, "move", before);

        let collected = crate::batch_ops::collect_selected(&doc.data.model, &doc.edit.selected);
        assert_eq!(collected.len(), 1, "移动后选区查询必须仍命中成员");
        assert_eq!((collected[0].0.id, collected[0].0.start_tick), (id, 400));
        assert_eq!(collected[0].1, 62);
        assert_eq!(
            doc.edit.selected.rects,
            vec![(400, 500, 62, 62, 0, 0)],
            "单选成员矩形应跟随到新位置"
        );

        let snap2 = doc.capture_snapshot();
        let action = doc
            .move_selected_notes(25, 0)
            .expect("移动后仍可继续批量移动");
        doc.push_undo(action, "move-again", snap2);
        let collected = crate::batch_ops::collect_selected(&doc.data.model, &doc.edit.selected);
        assert_eq!(collected.len(), 1);
        assert_eq!(collected[0].0.start_tick, 425);

        assert!(doc.undo());
        let collected = crate::batch_ops::collect_selected(&doc.data.model, &doc.edit.selected);
        assert_eq!(collected.len(), 1);
        assert_eq!(collected[0].0.start_tick, 400);
        assert!(doc.redo());
        let collected = crate::batch_ops::collect_selected(&doc.data.model, &doc.edit.selected);
        assert_eq!(collected.len(), 1);
        assert_eq!(collected[0].0.start_tick, 425);
    }

    #[test]
    fn pencil_drag_by_id_moves_only_duplicate_candidate() {
        let mut doc = make_doc_with_note(); // id1 100~200 velocity 100
        doc.add_note(
            0,
            NoteEvent {
                id: 0,
                start_tick: 100,
                end_tick: 200,
                key: 60,
                velocity: 70,
            },
        );
        let notes: Vec<yinhe_types::Note> =
            doc.data.model.notes[60].range(100, 101).copied().collect();
        assert_eq!(notes.len(), 2, "应有两个完全重叠候选");
        let target = notes
            .iter()
            .find(|n| n.velocity == 70)
            .copied()
            .expect("目标候选");
        let other = notes
            .iter()
            .find(|n| n.velocity == 100)
            .copied()
            .expect("旁观候选");
        assert_ne!(target.id, other.id);

        doc.pencil_drag_note(&PencilNoteDrag::Move {
            id: target.id,
            track: 0,
            start_tick: 100,
            key: 60,
            delta_ticks: 120,
            delta_keys: 0,
        })
        .expect("按 id 移动应成功");
        let after: Vec<yinhe_types::Note> = doc.data.model.notes[60].iter().copied().collect();
        assert_eq!(
            after
                .iter()
                .find(|n| n.id == other.id)
                .map(|n| n.start_tick),
            Some(100),
            "旁观重叠音符不得被误改"
        );
        assert_eq!(
            after
                .iter()
                .find(|n| n.id == target.id)
                .map(|n| n.start_tick),
            Some(220),
            "目标候选应精确移动"
        );

        // 再按 id 拉伸旁观候选右边缘，目标候选保持不动。
        doc.pencil_drag_note(&PencilNoteDrag::ResizeRight {
            id: other.id,
            track: 0,
            start_tick: 100,
            key: 60,
            new_end_tick: 260,
        })
        .expect("按 id 拉伸应成功");
        let after: Vec<yinhe_types::Note> = doc.data.model.notes[60].iter().copied().collect();
        assert_eq!(
            after.iter().find(|n| n.id == other.id).map(|n| n.end_tick),
            Some(260)
        );
        assert_eq!(
            after.iter().find(|n| n.id == target.id).map(|n| n.end_tick),
            Some(320)
        );
    }
}
