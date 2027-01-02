//! 参数化切分：网格切点或按每颗原音符等分 + 占空比。
//!
//! 网格模式复用现有 `grid_cuts_in_note` 的绝对网格切点（首尾不足格保留）；
//! 等分从原始总长度直接计算每个边界，不逐段累加。仅处理可编辑普通 MIDI 音符。

use std::collections::HashMap;
use std::sync::Arc;

use yinhe_types::Note;

use crate::batch_ops;
use crate::document::Document;
use crate::history::{NoteDelta, UndoAction};

/// 参数化切分模式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SplitMode {
    /// 按绝对网格线切分，首尾不足一格保留。
    Grid,
    /// 每颗原音符按等分边界切分。
    Equal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SplitNotesParams {
    pub mode: SplitMode,
    /// Grid 模式网格步长（tick）；0 不可用。
    pub interval: u32,
    /// Equal 模式等分数；必须为正且不超过任一目标长度。
    pub parts: u32,
    /// 占空比 1..=100，100 为无缝。
    pub duty_percent: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SplitParamError {
    NoGrid,
    ZeroParts,
    PartsExceedLength,
    InvalidDuty,
    IdExhausted,
}

impl SplitNotesParams {
    /// 与目标无关的参数校验；返回错误表示整体拒绝。
    pub fn validate(&self) -> Result<(), SplitParamError> {
        if !(1..=100).contains(&self.duty_percent) {
            return Err(SplitParamError::InvalidDuty);
        }
        match self.mode {
            SplitMode::Grid if self.interval == 0 => Err(SplitParamError::NoGrid),
            SplitMode::Equal if self.parts == 0 => Err(SplitParamError::ZeroParts),
            _ => Ok(()),
        }
    }
}

/// 切分一个音符得到的片段 `(start, end)`；错误不修改文档。
pub fn split_note_pieces(
    note: Note,
    params: &SplitNotesParams,
) -> Result<Vec<(u32, u32)>, SplitParamError> {
    params.validate()?;
    let start = note.start_tick;
    let end = note.end_tick;
    let len = end.saturating_sub(start);
    let mut raw_pieces: Vec<(u32, u32)> = Vec::new();
    match params.mode {
        SplitMode::Grid => {
            if len == 0 {
                raw_pieces.push((start, end));
            } else {
                let cuts =
                    super::tools::grid_cuts_in_note(&note, start, end, u64::from(params.interval));
                let mut seg_start = start;
                for cut in cuts {
                    if cut > seg_start && cut < end {
                        raw_pieces.push((seg_start, cut));
                        seg_start = cut;
                    }
                }
                raw_pieces.push((seg_start, end));
            }
        }
        SplitMode::Equal => {
            if u64::from(params.parts) > u64::from(len) {
                return Err(SplitParamError::PartsExceedLength);
            }
            let len128 = u128::from(len);
            let parts = u128::from(params.parts);
            for i in 0..params.parts {
                let b0 = start + ((len128 * u128::from(i)) / parts) as u32;
                let b1 = if i + 1 == params.parts {
                    end
                } else {
                    start + ((len128 * u128::from(i + 1)) / parts) as u32
                };
                if b1 <= b0 {
                    return Err(SplitParamError::PartsExceedLength);
                }
                raw_pieces.push((b0, b1));
            }
        }
    }
    let duty = u128::from(params.duty_percent);
    let trimmed = raw_pieces
        .into_iter()
        .map(|(s, e)| {
            let piece_len = e.saturating_sub(s);
            if params.duty_percent >= 100 || piece_len <= 1 {
                (s, e)
            } else {
                let new_len = ((u128::from(piece_len) * duty + 50) / 100)
                    .clamp(1, u128::from(piece_len)) as u32;
                (s, s + new_len)
            }
        })
        .collect();
    Ok(trimmed)
}

fn replace_notes_in_model(
    model: &mut yinhe_core::YinModel,
    positions_by_key: &HashMap<u8, Vec<(u32, u32)>>,
    new_by_key: HashMap<u8, Vec<Note>>,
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
    /// 参数化切分选中的可编辑普通音符：Grid 按网格、Equal 按每颗原音符等分。
    /// 任一目标非法即整体拒绝（不静默减段），无变化返回 Ok(None)。
    /// 首段保留原 id，其余段依次分配新 id；一次调用一个 UndoAction。
    pub fn split_selected_notes_parameterized(
        &mut self,
        params: &SplitNotesParams,
    ) -> Result<Option<UndoAction>, SplitParamError> {
        params.validate()?;
        let originals = self.editable_selected_notes();
        self.split_originals(originals, params)
    }

    /// 精确任务锁定成员后应用：作用于给定显式选区，不再按动态轨道状态重新过滤。
    pub fn split_notes_in_selection(
        &mut self,
        selection: &yinhe_core::Selection,
        params: &SplitNotesParams,
    ) -> Result<Option<UndoAction>, SplitParamError> {
        params.validate()?;
        let originals = self.split_originals_in_selection(selection);
        self.split_originals(originals, params)
    }

    fn split_originals_in_selection(&self, selection: &yinhe_core::Selection) -> Vec<(Note, u8)> {
        let mut out = Vec::new();
        batch_ops::for_each_selected(&self.data.model, selection, |note, key| {
            out.push((*note, key));
        });
        out
    }

    fn split_originals(
        &mut self,
        originals: Vec<(Note, u8)>,
        params: &SplitNotesParams,
    ) -> Result<Option<UndoAction>, SplitParamError> {
        if originals.is_empty() {
            return Ok(None);
        }
        type SplitPlan = ((Note, u8), Vec<(u32, u32)>);
        let mut plans: Vec<SplitPlan> = Vec::new();
        let mut extra_ids = 0usize;
        for (old, key) in originals {
            let pieces = split_note_pieces(old, params)?;
            if pieces.len() == 1 && pieces[0] == (old.start_tick, old.end_tick) {
                continue;
            }
            extra_ids = extra_ids.saturating_add(pieces.len().saturating_sub(1));
            plans.push(((old, key), pieces));
        }
        if plans.is_empty() {
            return Ok(None);
        }
        // 先一次性分配所有新 id，失败不改动任何音符。
        let new_ids: Vec<u32> = {
            let model = Arc::make_mut(&mut self.data.model);
            let mut ids = Vec::with_capacity(extra_ids);
            for _ in 0..extra_ids {
                match model.alloc_note_id() {
                    Some(id) => ids.push(id),
                    None => return Err(SplitParamError::IdExhausted),
                }
            }
            ids
        };
        let mut id_cursor = 0usize;
        let mut before = Vec::new();
        let mut after = Vec::new();
        let mut positions_by_key: HashMap<u8, Vec<(u32, u32)>> = HashMap::new();
        let mut new_by_key: HashMap<u8, Vec<Note>> = HashMap::new();
        for ((old, key), pieces) in plans {
            before.push((old, key));
            positions_by_key
                .entry(key)
                .or_default()
                .push((old.start_tick, old.id));
            for (idx, (s, e)) in pieces.into_iter().enumerate() {
                let id = if idx == 0 {
                    old.id
                } else {
                    let id = new_ids[id_cursor];
                    id_cursor += 1;
                    id
                };
                let piece = Note {
                    id,
                    start_tick: s,
                    end_tick: e,
                    velocity: old.velocity,
                    track: old.track,
                };
                after.push((piece, key));
                new_by_key.entry(key).or_default().push(piece);
            }
        }
        let model = Arc::make_mut(&mut self.data.model);
        if !replace_notes_in_model(model, &positions_by_key, new_by_key) {
            return Ok(None);
        }
        self.data.bump_revision();
        Ok(Some(UndoAction::Notes(NoteDelta { before, after })))
    }
}

/// 给定音符集合按参数预计结果数（非法返回 Err；与提交共用 `split_note_pieces`）。
pub fn count_split_result_notes(
    originals: &[(Note, u8)],
    params: &SplitNotesParams,
) -> Result<usize, SplitParamError> {
    params.validate()?;
    let mut total = 0usize;
    for (note, _) in originals {
        total = total.saturating_add(split_note_pieces(*note, params)?.len());
    }
    Ok(total)
}

/// 给定音符集合按参数生成预览片段（非法返回 Err）。
/// 原 id 仅首段保留，其余段 id=0（预览不分配真实 id）。
pub fn split_preview_notes(
    originals: &[(Note, u8)],
    params: &SplitNotesParams,
) -> Result<Vec<(Note, u8)>, SplitParamError> {
    params.validate()?;
    let mut out = Vec::new();
    for (note, key) in originals {
        for (idx, (start, end)) in split_note_pieces(*note, params)?.into_iter().enumerate() {
            out.push((
                Note {
                    id: if idx == 0 { note.id } else { 0 },
                    start_tick: start,
                    end_tick: end,
                    velocity: note.velocity,
                    track: note.track,
                },
                *key,
            ));
        }
    }
    Ok(out)
}
