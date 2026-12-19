//! 把文档的待消费音符增量日志合并成按 key 的净变化，供 GPU 增量上传。
//!
//! 两次上传之间同一音符可能被连续修改/移动多次（甚至插入后又删除），
//! 直接按每条 delta 套用会产生中间状态。这里按音符 id 合并：
//! - 第一次以 before 出现的音符视为上次 GPU 同步时已存在，保留最旧 before；
//! - 第一次以 after 出现的音符若此前没有 before，视为上次同步后新增；
//! - latest_after 始终是最终版本，None 表示最终已删除。
//!
//! 最后按旧/新所属 key 分组，得到每 key 的旧版本列表与新版本列表。

use std::collections::{BTreeMap, HashMap};

use yinhe_editor_core::history::NoteDelta;
use yinhe_types::{KEY_COUNT, Note};
use yinhe_wgpu::IncrementalKeyEdit;

pub(crate) struct CoalescedNoteEdits {
    pub edits: Vec<IncrementalKeyEdit>,
    /// 本次日志涉及的 key（含净变化抵消/为空的 key，仍需更新已上传修订）。
    pub touched: [bool; KEY_COUNT],
}

#[derive(Clone, Default)]
struct Entry {
    existed_at_start: bool,
    orig_before: Option<(Note, u8)>,
    latest_after: Option<(Note, u8)>,
}

pub(crate) fn coalesce(deltas: &[NoteDelta]) -> CoalescedNoteEdits {
    let mut map: HashMap<u32, Entry> = HashMap::new();
    let mut touched = [false; KEY_COUNT];
    for delta in deltas {
        for &(note, key) in &delta.before {
            touched[key as usize] = true;
            let e = map.entry(note.id).or_insert_with(|| Entry {
                existed_at_start: true,
                orig_before: None,
                latest_after: None,
            });
            if e.existed_at_start {
                if e.orig_before.is_none() {
                    e.orig_before = Some((note, key));
                }
                e.latest_after = None;
            } else {
                // 同步后新增的音符被删除：净变化为空。
                e.latest_after = None;
            }
        }
        for &(note, key) in &delta.after {
            touched[key as usize] = true;
            let e = map.entry(note.id).or_insert_with(|| Entry {
                existed_at_start: false,
                orig_before: None,
                latest_after: None,
            });
            e.latest_after = Some((note, key));
        }
    }

    let mut by_key: BTreeMap<u8, IncrementalKeyEdit> = BTreeMap::new();
    for (_id, e) in map {
        let old = if e.existed_at_start {
            e.orig_before
        } else {
            None
        };
        let new = e.latest_after;
        let unchanged = match (old, new) {
            (Some((on, ok)), Some((nn, nk))) => {
                ok == nk
                    && on.id == nn.id
                    && on.start_tick == nn.start_tick
                    && on.end_tick == nn.end_tick
                    && on.velocity == nn.velocity
                    && on.track == nn.track
            }
            (None, None) => true,
            _ => false,
        };
        if unchanged {
            continue;
        }
        if let Some((note, key)) = old {
            by_key.entry(key).or_default().key = key;
            by_key.entry(key).or_default().old_notes.push(note);
        }
        if let Some((note, key)) = new {
            by_key.entry(key).or_default().key = key;
            by_key.entry(key).or_default().new_notes.push(note);
        }
    }
    for (key, &t) in touched.iter().enumerate() {
        if t {
            let k = key as u8;
            by_key.entry(k).or_insert_with(|| IncrementalKeyEdit {
                key: k,
                ..Default::default()
            });
        }
    }
    CoalescedNoteEdits {
        edits: by_key.into_values().collect(),
        touched,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use yinhe_editor_core::history::NoteDelta;

    fn note(id: u32, start: u32, end: u32, vel: u8) -> Note {
        Note {
            id,
            start_tick: start,
            end_tick: end,
            velocity: vel,
            track: 0,
        }
    }

    #[test]
    fn coalesce_multiple_edits_same_note_keeps_original_and_latest() {
        let a = note(1, 0, 10, 80);
        let b = note(1, 10, 20, 90);
        let c = note(1, 20, 30, 100);
        let deltas = vec![
            NoteDelta {
                before: vec![(a, 5)],
                after: vec![(b, 5)],
            },
            NoteDelta {
                before: vec![(b, 5)],
                after: vec![(c, 7)],
            },
        ];
        let out = coalesce(&deltas);
        assert_eq!(out.edits.len(), 2);
        let k5 = &out.edits[0];
        assert_eq!(k5.key, 5);
        assert_eq!(k5.old_notes, vec![a]);
        assert!(k5.new_notes.is_empty());
        let k7 = &out.edits[1];
        assert_eq!(k7.key, 7);
        assert!(k7.old_notes.is_empty());
        assert_eq!(k7.new_notes, vec![c]);
        assert!(out.touched[5] && out.touched[7]);
    }

    #[test]
    fn coalesce_insert_then_delete_is_noop_but_touches_key() {
        let a = note(2, 0, 10, 80);
        let deltas = vec![
            NoteDelta {
                before: vec![],
                after: vec![(a, 5)],
            },
            NoteDelta {
                before: vec![(a, 5)],
                after: vec![],
            },
        ];
        let out = coalesce(&deltas);
        assert!(out.touched[5]);
        assert_eq!(out.edits.len(), 1);
        assert!(out.edits[0].old_notes.is_empty());
        assert!(out.edits[0].new_notes.is_empty());
    }

    #[test]
    fn coalesce_unchanged_note_and_move_same_key() {
        let a = note(3, 0, 10, 80);
        let b = note(3, 0, 20, 80);
        let deltas = vec![NoteDelta {
            before: vec![(a, 60)],
            after: vec![(b, 60)],
        }];
        let out = coalesce(&deltas);
        assert!(out.touched[60]);
        assert_eq!(out.edits.len(), 1);
        assert_eq!(out.edits[0].old_notes, vec![a]);
        assert_eq!(out.edits[0].new_notes, vec![b]);
    }
}
