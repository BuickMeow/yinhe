//! 编辑目标过滤：可编辑普通 MIDI 音符（仅本地选区、未锁、PR 可见）。
//!
//! 量化与参数化切分的预览/计数/提交共用这一份过滤，避免两边漂移；
//! 区域、AM 事件与锁定/隐藏/非 MIDI 轨音符不属于目标。

use crate::batch_ops;
use crate::document::Document;
use yinhe_types::Note;

impl Document {
    /// 是否为可编辑普通 MIDI 音符：MIDI 轨、PR 可见、未锁定，并被选中轨集合包含。
    pub fn is_editable_note(&self, note: &Note) -> bool {
        let track = note.track as usize;
        let Some(model_track) = self.data.model.tracks.get(track) else {
            return false;
        };
        if model_track.kind != yinhe_core::TrackKind::Midi {
            return false;
        }
        if self.edit.track_locked.get(track).copied().unwrap_or(false) {
            return false;
        }
        if !self
            .edit
            .track_pianoroll_visible
            .get(track)
            .copied()
            .unwrap_or(true)
        {
            return false;
        }
        let selected = &self.edit.track_selected;
        selected.is_empty() || selected.contains(&note.track)
    }

    /// 收集给定选区中的可编辑普通音符（按身份去重，保持遍历顺序）。
    pub fn editable_selected_notes_in(&self, selection: &yinhe_core::Selection) -> Vec<(Note, u8)> {
        let mut out = Vec::new();
        batch_ops::for_each_selected(&self.data.model, selection, |note, key| {
            if self.is_editable_note(note) {
                out.push((*note, key));
            }
        });
        out
    }

    /// 收集当前选区中的可编辑普通音符（按身份去重，保持遍历顺序）。
    pub fn editable_selected_notes(&self) -> Vec<(Note, u8)> {
        self.editable_selected_notes_in(&self.edit.selected)
    }
}
