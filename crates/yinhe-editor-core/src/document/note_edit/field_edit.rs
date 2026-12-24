//! Info 面板表达式编辑（力度 / gate / key / tick）。

use std::sync::Arc;

use yinhe_core::TrackStatsDelta;

use crate::batch_ops;
use crate::document::Document;
use crate::history::{NoteDelta, UndoAction};
use crate::num_expr::{NumOp, apply_ops_round};

use super::NoteField;

impl Document {
    /// 对选中音符批量应用表达式编辑（Info 面板选框编辑）。
    ///
    /// - Velocity/Gate：就地修改（不改变排序位置）
    /// - Key/Tick：remove + 变换 + 重插
    ///
    /// 加减（所有变化项 delta 一致）时选框跟随平移；乘除/赋值导致
    /// delta 不一致时选框保持不动。返回 `None` 表示没有音符被修改。
    pub fn apply_note_field_edit(&mut self, field: NoteField, ops: &[NumOp]) -> Option<UndoAction> {
        if self.edit.selected.is_empty() || ops.is_empty() {
            return None;
        }
        match field {
            NoteField::Velocity | NoteField::Gate => self.edit_note_props(field, ops, 0),
            NoteField::Key | NoteField::Tick => self.edit_note_positions(field, ops),
        }
    }

    /// 选框下缘拖动：对选中音符做相对力度加法，结果夹在 `1..=127`。
    ///
    /// 与 Info 面板共用 `edit_note_props`，但下限取 1，避免拖成力度 0
    ///（MIDI 中 0 等同 note off，音符会变成哑音）。
    pub fn adjust_selected_velocity(&mut self, delta: i16) -> Option<UndoAction> {
        if delta == 0 || self.edit.selected.is_empty() {
            return None;
        }
        self.edit_note_props(NoteField::Velocity, &[NumOp::Add(f64::from(delta))], 1)
    }

    /// Velocity/Gate：就地修改，不换桶。Gate 加减 uniform 时选框 te 跟随。
    ///
    /// 单趟完成：原地改音符 + 收集 before/after + remember_*（不再先物化
    /// `targets` 中间层——1.64 亿全选下那会多占 ~6GB）。选区先 clone 解开
    /// `self.edit` 与 `self.data.model` 的借用冲突（Selection clone 只深拷
    /// 少量 rects / 位图 BTreeMap，页 Arc 共享）。
    fn edit_note_props(
        &mut self,
        field: NoteField,
        ops: &[NumOp],
        velocity_min: u8,
    ) -> Option<UndoAction> {
        let selection = self.edit.selected.clone();
        let model = Arc::make_mut(&mut self.data.model);
        let mut before: Vec<(yinhe_types::Note, u8)> = Vec::new();
        let mut after: Vec<(yinhe_types::Note, u8)> = Vec::new();
        let mut uniform_delta: Option<i64> = None; // 全部变化项相同 delta 时 Some（gate 加减）
        let mut any = false;
        let ranges_by_key = selection.merged_tick_ranges_by_key();

        for (k, ranges) in ranges_by_key.iter().enumerate() {
            if ranges.is_empty() {
                continue;
            }
            let key = k as u8;
            let stats_current = !model.dirty_stats_keys[k];
            let mut stats_delta = TrackStatsDelta::default();
            let touched = {
                let bucket = Arc::make_mut(&mut model.notes[k]);
                bucket.update_matching_ranges(
                    ranges,
                    |n| selection.accepts_in_rects(n, key),
                    |n| {
                        let old_audible = n.velocity > 1;
                        let new = match field {
                            NoteField::Velocity => {
                                let v = apply_ops_round(ops, n.velocity as f64)
                                    .clamp(f64::from(velocity_min), 127.0)
                                    as u8;
                                yinhe_types::Note { velocity: v, ..*n }
                            }
                            NoteField::Gate => {
                                let gate = (n.end_tick.saturating_sub(n.start_tick)) as f64;
                                // 保持 end > start 且不越过 u32：起点很高时按剩余上限夹紧。
                                let max_gate = (u32::MAX - n.start_tick).max(1);
                                let new_gate = apply_ops_round(ops, gate)
                                    .clamp(1.0, f64::from(max_gate))
                                    as u32;
                                let end_tick = n
                                    .start_tick
                                    .saturating_add(new_gate)
                                    .max(n.start_tick.saturating_add(1));
                                yinhe_types::Note { end_tick, ..*n }
                            }
                            _ => unreachable!(),
                        };
                        let changed = match field {
                            NoteField::Velocity => new.velocity != n.velocity,
                            NoteField::Gate => new.end_tick != n.end_tick,
                            _ => unreachable!(),
                        };
                        if !changed {
                            return;
                        }
                        if field == NoteField::Gate {
                            let d = new.end_tick as i64 - n.end_tick as i64;
                            match uniform_delta {
                                None => uniform_delta = Some(d),
                                Some(u) if u != d => uniform_delta = None,
                                _ => {}
                            }
                        }
                        match field {
                            // 记录"最近修改"：新音符默认值跟随最近一次修改（同轨取时间最晚）。
                            NoteField::Velocity => {
                                self.edit
                                    .remember_velocity(n.track, n.start_tick, new.velocity);
                            }
                            NoteField::Gate => {
                                let gate = new.end_tick - new.start_tick;
                                self.edit.remember_gate(n.track, n.start_tick, gate);
                            }
                            _ => unreachable!(),
                        }
                        before.push((*n, key));
                        after.push((new, key));
                        *n = new;
                        any = true;
                        if stats_current {
                            let new_audible = new.velocity > 1;
                            if old_audible != new_audible {
                                stats_delta.add(
                                    new.track,
                                    0,
                                    new_audible as i64 - old_audible as i64,
                                );
                            }
                        }
                    },
                )
            };
            if touched {
                if stats_current {
                    stats_delta.apply(model, key);
                }
                model.mark_dirty_track_stats_current(key);
            }
        }
        if !any {
            return None;
        }
        model.rebuild_dirty();
        self.data.bump_revision();

        // 选框跟随：gate 加减 uniform → 选框右边缘 te 同步平移（左边缘不动）
        if let Some(d) = uniform_delta {
            self.edit.offset_sel_te(d);
        }
        Some(UndoAction::Notes(NoteDelta { before, after }))
    }

    /// Key/Tick：remove + 变换 + 重插。加减 uniform 时选框跟随平移。
    fn edit_note_positions(&mut self, field: NoteField, ops: &[NumOp]) -> Option<UndoAction> {
        let model = Arc::make_mut(&mut self.data.model);
        let originals = batch_ops::remove_selected(model, &self.edit.selected);
        if originals.is_empty() {
            return None;
        }

        let mut new_by_key: std::collections::HashMap<u8, Vec<yinhe_types::Note>> =
            std::collections::HashMap::new();
        let mut uniform_tick: Option<i64> = None;
        let mut uniform_key: Option<i32> = None;
        let mut changed = false;
        for (note, old_key) in &originals {
            match field {
                NoteField::Key => {
                    let new_key = apply_ops_round(ops, *old_key as f64)
                        .clamp(0.0, yinhe_types::MAX_KEY as f64)
                        as u8;
                    if new_key != *old_key {
                        changed = true;
                        let d = new_key as i32 - *old_key as i32;
                        match uniform_key {
                            None => uniform_key = Some(d),
                            Some(u) if u != d => uniform_key = None,
                            _ => {}
                        }
                    }
                    new_by_key.entry(new_key).or_default().push(*note);
                }
                NoteField::Tick => {
                    let len = note.end_tick.saturating_sub(note.start_tick);
                    // 保留原 gate：新起点不能越过 `u32::MAX - len`，否则 end 会回绕。
                    let max_start = u32::MAX - len;
                    let new_start = apply_ops_round(ops, note.start_tick as f64)
                        .clamp(0.0, f64::from(max_start))
                        as u32;
                    let new_note = yinhe_types::Note {
                        start_tick: new_start,
                        end_tick: new_start + len,
                        ..*note
                    };
                    if new_start != note.start_tick {
                        changed = true;
                        let d = new_start as i64 - note.start_tick as i64;
                        match uniform_tick {
                            None => uniform_tick = Some(d),
                            Some(u) if u != d => uniform_tick = None,
                            _ => {}
                        }
                    }
                    new_by_key.entry(*old_key).or_default().push(new_note);
                }
                _ => unreachable!(),
            }
        }
        if !changed {
            // 原样插回，模型内容不变（无 undo 动作）
            batch_ops::insert_batch(model, new_by_key);
            model.rebuild_dirty();
            return None;
        }

        let after = batch_ops::flatten_by_key(&new_by_key);
        batch_ops::insert_batch(model, new_by_key);
        model.rebuild_dirty();
        self.data.bump_revision();

        // 选框跟随：加减 uniform 时平移；非 uniform 时逐个补齐成员所在范围，
        // 避免成员态选区出现「显式成员仍在、矩形扫描却找不到」。
        if let Some(dt) = uniform_tick {
            self.edit.offset_sel_ticks(dt);
        } else if field == NoteField::Tick {
            for (note, key) in &after {
                self.edit.selected.follow_member_note(note, *key);
            }
        }
        if let Some(dk) = uniform_key {
            self.edit.offset_sel_keys(dk);
        } else if field == NoteField::Key {
            for (note, key) in &after {
                self.edit.selected.follow_member_note(note, *key);
            }
        }
        Some(UndoAction::Notes(NoteDelta {
            before: originals,
            after,
        }))
    }
}
