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

/// 工程拍号/小节网格上下文快照：任务启动时冻结，预览与应用共用。
#[derive(Clone, Debug, PartialEq)]
pub struct QuantizeGridContext {
    pub tpb: u32,
    pub default_num: u8,
    pub default_den: u8,
    pub events: Vec<yinhe_types::TimeSigEvent>,
}

impl QuantizeGridContext {
    pub fn from_model(model: &yinhe_core::YinModel) -> Self {
        let tpb = model.meta.ppq.max(1);
        let (sig_num, sig_den) = model.tempo_map.time_sig_default;
        let (default_num, default_den) = model
            .conductor
            .time_sig
            .first()
            .map(|ev| (ev.numerator, ev.denominator))
            .unwrap_or((sig_num, sig_den));
        Self {
            tpb,
            default_num,
            default_den,
            events: model.conductor.time_sig.clone(),
        }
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

/// 带拍号/小节原点的最近合法网格点：每小节以小节起点为原点铺网格，
/// 小节边界也是合法候选；等距取较晚者。与项目 `snap_tick` 的候选集一致，
/// 但等距严格取较晚值。
#[allow(clippy::too_many_arguments)]
fn nearest_grid_with_bars(
    tick: u32,
    interval: u32,
    tpb: u32,
    default_num: u8,
    default_den: u8,
    events: &[yinhe_types::TimeSigEvent],
) -> u128 {
    let interval = u128::from(interval.max(1));
    let tick_i = i128::from(tick);
    let (bs_f, nb_f) = yinhe_types::measure_bounds_at_tick(
        f64::from(tick),
        tpb.max(1),
        default_num,
        default_den,
        events,
    );
    let bar_start = bs_f.max(0.0).round() as u128;
    let next_bar = nb_f.max(0.0).round() as u128;
    let offset = tick_i - bar_start as i128;
    let grid_point = if offset >= 0 {
        // 四舍五入到最近网格，半格向较晚（正方向）取整。
        let steps = (offset as u128 + interval / 2) / interval;
        bar_start.saturating_add(steps.saturating_mul(interval))
    } else {
        bar_start
    };
    // 小节起点/下一小节与按小节原点取整的网格点共同作为候选。
    let mut best = bar_start;
    let mut best_dist = (tick_i - bar_start as i128).unsigned_abs();
    for cand in [grid_point, next_bar] {
        let dist = (tick_i - cand as i128).unsigned_abs();
        if dist < best_dist || (dist == best_dist && cand > best) {
            best = cand;
            best_dist = dist;
        }
    }
    best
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
/// 结果保证非零长度（异常零长度输入按 1 tick 下限处理，不产生零长度）。
pub fn quantize_note(note: Note, params: &QuantizeNotesParams) -> Note {
    if params.is_noop() {
        return note;
    }
    quantize_note_with(note, params, |tick| {
        nearest_grid(u128::from(tick), u128::from(params.interval))
    })
}

/// 用工程拍号/小节原点上下文量化单颗音符（预览、提交与核心任务共用）。
pub fn quantize_note_with_context(
    note: Note,
    params: &QuantizeNotesParams,
    grid: &QuantizeGridContext,
) -> Note {
    if params.is_noop() {
        return note;
    }
    quantize_note_with(note, params, |tick| {
        nearest_grid_with_bars(
            tick,
            params.interval,
            grid.tpb,
            grid.default_num,
            grid.default_den,
            &grid.events,
        )
    })
}

/// 单颗音符量化的公共实现：起点映射由调用方给出（纯函数用绝对网格，
/// 文档提交/预览用拍号感知的小节网格），其余取整/强度/范围逻辑完全一致。
fn quantize_note_with(
    note: Note,
    params: &QuantizeNotesParams,
    target_start: impl FnOnce(u32) -> u128,
) -> Note {
    let interval = u128::from(params.interval);
    let orig_start = u128::from(note.start_tick);
    let orig_len = u128::from(note.end_tick.saturating_sub(note.start_tick));
    // 模型音符 gate 至少 1 tick；异常零长度输入按 1 tick 参与量化，结果不允许零长度。
    let orig_gate = orig_len.max(1);
    let max_u = u128::from(u32::MAX);

    let desired_start = if params.quantize_start {
        let target = target_start(note.start_tick);
        blend_tick(orig_start, target, params.strength)
    } else {
        orig_start
    };
    let desired_gate = if params.quantize_length {
        let target = nearest_positive_grid(orig_gate, interval);
        blend_tick(orig_gate, target, params.strength).max(1)
    } else {
        orig_gate
    };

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
    /// 按工程拍号/小节原点量化单颗音符（预览与提交共用）。
    pub fn quantize_note_with_project_grid(
        &self,
        note: Note,
        params: &QuantizeNotesParams,
    ) -> Note {
        if params.is_noop() {
            return note;
        }
        let grid = QuantizeGridContext::from_model(&self.data.model);
        quantize_note_with_context(note, params, &grid)
    }

    /// 量化选中的可编辑普通音符（起点/长度独立，网格不可用或无变化返回 None）。
    pub fn quantize_selected_notes(&mut self, params: &QuantizeNotesParams) -> Option<UndoAction> {
        if params.is_noop() {
            return None;
        }
        let originals = self.editable_selected_notes();
        self.quantize_originals(originals, params)
    }

    /// 精确任务锁定成员后应用：作用于给定显式选区，不再按动态轨道状态重新过滤。
    pub fn quantize_notes_in_selection(
        &mut self,
        selection: &yinhe_core::Selection,
        params: &QuantizeNotesParams,
    ) -> Option<UndoAction> {
        if params.is_noop() {
            return None;
        }
        let mut originals = Vec::new();
        batch_ops::for_each_selected(&self.data.model, selection, |note, key| {
            originals.push((*note, key));
        });
        self.quantize_originals(originals, params)
    }

    fn quantize_originals(
        &mut self,
        originals: Vec<(Note, u8)>,
        params: &QuantizeNotesParams,
    ) -> Option<UndoAction> {
        if originals.is_empty() {
            return None;
        }
        let mut before = Vec::new();
        let mut after = Vec::new();
        let mut positions_by_key: std::collections::HashMap<u8, Vec<(u32, u32)>> =
            std::collections::HashMap::new();
        let mut new_by_key: std::collections::HashMap<u8, Vec<Note>> =
            std::collections::HashMap::new();
        let grid = QuantizeGridContext::from_model(&self.data.model);
        for (old, key) in originals {
            let new = quantize_note_with_context(old, params, &grid);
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
