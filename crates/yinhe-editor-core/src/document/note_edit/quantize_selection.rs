//! 选中普通音符量化：起点/长度独立、强度混合、宽位取整。
//!
//! 纯映射函数与提交共用；网格间隔由 UI 按当前量化档与拍号规则解析后传入。

use std::sync::Arc;

use yinhe_types::Note;

use crate::batch_ops;
use crate::document::Document;
use crate::history::{NoteDelta, UndoAction};

/// 选中普通音符量化参数。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QuantizeNotesParams {
    /// 正网格步长（tick）；0 = 网格不可用。
    pub interval: u32,
    /// 是否量化起点。
    pub quantize_start: bool,
    /// 是否量化长度（gate）。
    pub quantize_length: bool,
    /// 强度 0..=100。
    pub strength: u8,
}

impl QuantizeNotesParams {
    pub fn is_noop(&self) -> bool {
        self.interval == 0 || (!self.quantize_start && !self.quantize_length) || self.strength == 0
    }
}

/// 最近网格点：等距取较晚者；宽位运算避免溢出。
fn nearest_grid(tick: u128, interval: u128) -> u128 {
    ((tick + interval / 2) / interval) * interval
}

/// 最近正网格时值（至少一个 interval）；等距取较大值。
fn nearest_positive_grid(value: u128, interval: u128) -> u128 {
    (((value + interval / 2) / interval).max(1)) * interval
}

/// 按强度从原值向目标插值，最终 tick 四舍五入、半 tick 向较大值。
fn blend_tick(orig: u128, target: u128, strength: u8) -> u128 {
    let s = i128::from(strength.min(100));
    let numer = orig as i128 * 100 + (target as i128 - orig as i128) * s;
    let rounded = (numer + 50) / 100;
    rounded.max(0) as u128
}

/// 单个音符的量化结果（与提交逐字段一致；无效果/非法时返回原音符）。
///
/// 起点单改保持原 gate，长度单改保持起点，同时修改分别从原起点与原 gate 计算。
/// 结果保证非零长度（原本零长度且不量化长度时保持原样，不隐式修复）。
pub fn quantize_note(note: Note, params: &QuantizeNotesParams) -> Note {
    if params.is_noop() {
        return note;
    }
    let interval = u128::from(params.interval);
    let orig_start = u128::from(note.start_tick);
    let orig_len = u128::from(note.end_tick.saturating_sub(note.start_tick));
    let orig_has_len = orig_len > 0;
    let max_u = u128::from(u32::MAX);

    let desired_start = if params.quantize_start {
        let target = nearest_grid(orig_start, interval);
        blend_tick(orig_start, target, params.strength)
    } else {
        orig_start
    };
    let desired_gate = if params.quantize_length {
        let gate_base = orig_len.max(1);
        let target = nearest_positive_grid(gate_base, interval);
        blend_tick(gate_base, target, params.strength).max(1)
    } else {
        orig_len
    };
    if !orig_has_len && !params.quantize_length {
        // 异常零长度音符在只量化起点时保持长度，不凭空延长。
        let new_start = desired_start.min(max_u) as u32;
        if new_start == note.start_tick {
            return note;
        }
        return Note {
            start_tick: new_start,
            end_tick: new_start,
            ..note
        };
    }

    let max_gate = max_u.saturating_sub(1).max(1);
    let new_gate = desired_gate.clamp(1, max_gate);
    let max_start = max_u.saturating_sub(new_gate);
    let new_start = desired_start.min(max_start);
    let new_end = new_start + new_gate;
    let new_start = new_start as u32;
    let new_end = new_end as u32;
    if new_start == note.start_tick && new_end == note.end_tick {
        note
    } else {
        Note {
            start_tick: new_start,
            end_tick: new_end,
            ..note
        }
    }
}

fn replace_notes_in_model(
    model: &mut yinhe_core::YinModel,
    positions_by_key: &std::collections::HashMap<u8, Vec<(u32, u32)>>,
    new_by_key: std::collections::HashMap<u8, Vec<Note>>,
) -> bool {
    for (&key, positions) in positions_by_key {
        let removed = Arc::make_mut(&mut model.notes[key as usize]).remove_by_positions(positions);
        if removed.len() != positions.len() {
            return false;
        }
        model.apply_removed_notes_stats(key, &removed);
    }
    batch_ops::insert_batch(model, new_by_key);
    model.rebuild_dirty();
    true
}

impl Document {
    /// 量化选中的可编辑普通音符（起点/长度独立，网格不可用或无变化返回 None）。
    pub fn quantize_selected_notes(&mut self, params: &QuantizeNotesParams) -> Option<UndoAction> {
        if params.is_noop() {
            return None;
        }
        let originals = self.editable_selected_notes();
        if originals.is_empty() {
            return None;
        }
        let mut before = Vec::new();
        let mut after = Vec::new();
        let mut positions_by_key: std::collections::HashMap<u8, Vec<(u32, u32)>> =
            std::collections::HashMap::new();
        let mut new_by_key: std::collections::HashMap<u8, Vec<Note>> =
            std::collections::HashMap::new();
        for (old, key) in originals {
            let new = quantize_note(old, params);
            if new.start_tick == old.start_tick && new.end_tick == old.end_tick {
                continue;
            }
            before.push((old, key));
            after.push((new, key));
            positions_by_key
                .entry(key)
                .or_default()
                .push((old.start_tick, old.id));
            new_by_key.entry(key).or_default().push(new);
        }
        if before.is_empty() {
            return None;
        }
        let model = Arc::make_mut(&mut self.data.model);
        if !replace_notes_in_model(model, &positions_by_key, new_by_key) {
            return None;
        }
        self.data.bump_revision();
        Some(UndoAction::Notes(NoteDelta { before, after }))
    }
}
