//! 事件顶栏行编辑的落地：把 UI 产生的 [`EventRowEdit`] 应用到 Document 并接入 undo。

use std::collections::{HashMap, HashSet};

use yinhe_editor_core::document::Document;
use yinhe_editor_core::history::EventListTarget;
use yinhe_types::automation::AutomationEdit;
use yinhe_types::{AutomationTarget, EventRowKind, ScaleType};

/// 事件顶栏某一行的编辑值。
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum EventRowValue {
    /// 拍号（分子，分母 2 的幂指数，与 `TimeSigEvent.denominator` 对齐）。
    Meter(u8, u8),
    /// 调号（根音 %12，音阶）。
    Key(u8, ScaleType),
    /// Tempo（BPM）。
    Tempo(f32),
    /// 文本事件（和弦 / 歌词）。
    Text(String),
}

/// 从文档读取事件顶栏某行当前值（供右键编辑弹层使用）。
pub(crate) fn read_event_row_value(
    doc: &Document,
    kind: EventRowKind,
    tick: u32,
) -> Option<EventRowValue> {
    match kind {
        EventRowKind::Meter => doc
            .data
            .model
            .conductor
            .time_sig
            .iter()
            .find(|e| e.tick == tick)
            .map(|e| EventRowValue::Meter(e.numerator, e.denominator)),
        EventRowKind::Key => doc
            .data
            .model
            .conductor
            .key_sig
            .iter()
            .find(|e| e.tick == tick)
            .map(|e| EventRowValue::Key(e.root, e.scale)),
        EventRowKind::Tempo => doc
            .data
            .model
            .conductor
            .tempo
            .events
            .iter()
            .find(|e| e.tick == tick)
            .map(|e| EventRowValue::Tempo(e.value)),
        EventRowKind::Chord => doc
            .data
            .model
            .conductor
            .chord
            .iter()
            .find(|e| e.tick == tick)
            .map(|e| EventRowValue::Text(e.text.clone())),
        EventRowKind::Lyrics => doc
            .data
            .model
            .conductor
            .lyrics
            .iter()
            .find(|e| e.tick == tick)
            .map(|e| EventRowValue::Text(e.text.clone())),
        EventRowKind::Marker => doc
            .data
            .model
            .conductor
            .markers
            .iter()
            .find(|e| e.tick == tick)
            .map(|e| EventRowValue::Text(e.text.clone())),
        EventRowKind::Loop => None,
    }
}

impl EventRowValue {
    /// 行内编辑框初始文本。
    pub(crate) fn edit_text(&self) -> String {
        match self {
            EventRowValue::Meter(num, den) => format!("{}/{}", num, 1u32 << (*den).min(31)),
            EventRowValue::Key(root, scale) => {
                format!(
                    "{} {}",
                    yinhe_types::NOTE_NAMES[(*root % 12) as usize],
                    scale.english_name()
                )
            }
            EventRowValue::Tempo(bpm) => {
                if (*bpm - bpm.round()).abs() < 1e-4 {
                    format!("{:.0}", bpm)
                } else {
                    format!("{:.2}", bpm)
                }
            }
            EventRowValue::Text(text) => text.clone(),
        }
    }
}

/// 事件顶栏一次编辑动作。
#[derive(Clone, Debug)]
pub(crate) enum EventRowEdit {
    Add {
        kind: EventRowKind,
        tick: u32,
        value: EventRowValue,
    },
    /// 修改/移动已有事件（`new_tick` 可与 `tick` 相同）。
    Set {
        kind: EventRowKind,
        tick: u32,
        new_tick: u32,
        value: EventRowValue,
    },
    Delete {
        kind: EventRowKind,
        ticks: Vec<u32>,
    },
    /// 多选整体拖动：`moves = [(old_tick, new_tick)]`，保持各事件值/形状。
    Move {
        kind: EventRowKind,
        moves: Vec<(u32, u32)>,
    },
}

/// 解析行内编辑框文本为指定行的值；非法输入返回 `None`（调用方保留原值）。
pub(crate) fn parse_event_row_value(
    kind: EventRowKind,
    text: &str,
    current: &EventRowValue,
) -> Option<EventRowValue> {
    match kind {
        EventRowKind::Meter => {
            let (num, den) = text.trim().split_once('/')?;
            let num: u8 = num.trim().parse().ok()?;
            let den_val: u32 = den.trim().parse().ok()?;
            if num == 0 || num > 32 || den_val == 0 || !den_val.is_power_of_two() || den_val > 64 {
                return None;
            }
            Some(EventRowValue::Meter(num, den_val.trailing_zeros() as u8))
        }
        EventRowKind::Key => {
            let mut parts = text.split_whitespace();
            let root_s = parts.next()?;
            let root = yinhe_types::NOTE_NAMES
                .iter()
                .position(|n| n.eq_ignore_ascii_case(root_s))? as u8;
            let scale_name = parts.collect::<Vec<_>>().join(" ");
            let scale = ScaleType::ALL
                .iter()
                .copied()
                .find(|s| s.english_name().eq_ignore_ascii_case(&scale_name))?;
            Some(EventRowValue::Key(root, scale))
        }
        EventRowKind::Tempo => {
            let base = match current {
                EventRowValue::Tempo(b) => f64::from(*b),
                _ => 120.0,
            };
            let bpm = crate::widgets::numeric_input::decimal_parser_with_base(text, base)?;
            if !bpm.is_finite() || bpm <= 0.0 || bpm > 60_000_000.0 {
                return None;
            }
            Some(EventRowValue::Tempo(bpm as f32))
        }
        EventRowKind::Chord | EventRowKind::Lyrics | EventRowKind::Marker => {
            Some(EventRowValue::Text(text.to_owned()))
        }
        EventRowKind::Loop => None,
    }
}

fn apply_list_edit(
    doc: &mut Document,
    target: EventListTarget,
    label: &str,
    edit: impl FnOnce(&mut Document),
) -> bool {
    doc.event_list_edit_with_undo(target, label, edit)
}

fn event_list_edit_with_undo(
    doc: &mut Document,
    target: EventListTarget,
    label: &str,
    edit: impl FnOnce(&mut Document),
) -> bool {
    doc.event_list_edit_with_undo(target, label, edit)
}

fn apply_tempo_edit(doc: &mut Document, edit: &EventRowEdit) -> bool {
    let before = doc.capture_snapshot();
    let (edits, label) = match edit {
        EventRowEdit::Add {
            tick,
            value: EventRowValue::Tempo(bpm),
            ..
        } => (
            vec![AutomationEdit::Add {
                track_idx: 0,
                target: AutomationTarget::Tempo,
                tick: *tick,
                value: *bpm,
                shape: AutomationTarget::Tempo.default_shape(),
            }],
            "undo.insert_automation_event",
        ),
        EventRowEdit::Set {
            tick,
            new_tick,
            value: EventRowValue::Tempo(bpm),
            ..
        } => (
            vec![AutomationEdit::Move {
                track_idx: 0,
                lane_idx: 0,
                target: AutomationTarget::Tempo,
                old_tick: *tick,
                new_tick: *new_tick,
                new_value: *bpm,
            }],
            "undo.edit_automation",
        ),
        EventRowEdit::Delete { ticks, .. } => (
            ticks
                .iter()
                .map(|&tick| AutomationEdit::Delete {
                    track_idx: 0,
                    lane_idx: 0,
                    target: AutomationTarget::Tempo,
                    tick,
                })
                .collect(),
            "undo.delete_automation_event",
        ),
        EventRowEdit::Move { moves, .. } => {
            let lane = &doc.data.model.conductor.tempo.events;
            let moves: Vec<(u32, u32, f32)> = moves
                .iter()
                .filter_map(|&(old, new)| {
                    lane.iter()
                        .find(|e| e.tick == old)
                        .map(|e| (old, new, e.value))
                })
                .collect();
            (
                if moves.is_empty() {
                    Vec::new()
                } else {
                    vec![AutomationEdit::MoveBatch {
                        track_idx: 0,
                        lane_idx: 0,
                        target: AutomationTarget::Tempo,
                        moves,
                    }]
                },
                "undo.edit_automation",
            )
        }
        _ => return false,
    };
    if edits.is_empty() {
        return false;
    }
    let actions = doc.apply_automation_edits(edits);
    if actions.is_empty() {
        return false;
    }
    let label = rust_i18n::t!(label).to_string();
    crate::right_panel::automation_undo::push_automation_actions(doc, actions, &label, before);
    true
}

fn apply_conductor_move(doc: &mut Document, kind: EventRowKind, moves: &[(u32, u32)]) -> bool {
    if moves.is_empty() {
        return false;
    }
    let map: HashMap<u32, u32> = moves.iter().copied().collect();
    let model = std::sync::Arc::make_mut(&mut doc.data.model);
    {
        let conductor = std::sync::Arc::make_mut(&mut model.conductor);
        match kind {
            EventRowKind::Meter => {
                for e in &mut conductor.time_sig {
                    if let Some(&nt) = map.get(&e.tick) {
                        e.tick = nt;
                    }
                }
                conductor.time_sig.sort_by_key(|e| e.tick);
            }
            EventRowKind::Key => {
                for e in &mut conductor.key_sig {
                    if let Some(&nt) = map.get(&e.tick) {
                        e.tick = nt;
                    }
                }
                conductor.key_sig.sort_by_key(|e| e.tick);
            }
            EventRowKind::Chord => {
                for e in &mut conductor.chord {
                    if let Some(&nt) = map.get(&e.tick) {
                        e.tick = nt;
                    }
                }
                conductor.chord.sort_by_key(|e| e.tick);
            }
            EventRowKind::Lyrics => {
                for e in &mut conductor.lyrics {
                    if let Some(&nt) = map.get(&e.tick) {
                        e.tick = nt;
                    }
                }
                conductor.lyrics.sort_by_key(|e| e.tick);
            }
            _ => return false,
        }
    }
    if kind == EventRowKind::Meter {
        model.rebuild_tempo_map();
    }
    doc.data.bump_revision();
    true
}

/// 把一次事件顶栏编辑应用到文档（自动生成单个 undo entry）。
/// 返回是否真正产生了改动。
pub(crate) fn apply_event_row_edit(doc: &mut Document, edit: EventRowEdit) -> bool {
    match edit {
        EventRowEdit::Add { kind, tick, value } => match (kind, value) {
            (EventRowKind::Meter, EventRowValue::Meter(num, den)) => apply_list_edit(
                doc,
                EventListTarget::TimeSig,
                "undo.insert_timesig_event",
                |d| d.insert_time_sig_event(tick, num, den),
            ),
            (EventRowKind::Key, EventRowValue::Key(root, scale)) => apply_list_edit(
                doc,
                EventListTarget::KeySig,
                "undo.insert_keysig_event",
                |d| d.insert_key_sig_event(tick, root, scale),
            ),
            (EventRowKind::Chord, EventRowValue::Text(text)) => apply_list_edit(
                doc,
                EventListTarget::ConductorChord,
                "undo.insert_chord_event",
                |d| {
                    d.insert_conductor_chord_event(tick);
                    if !text.is_empty() {
                        d.set_conductor_chord_event(tick, tick, text);
                    }
                },
            ),
            (EventRowKind::Lyrics, EventRowValue::Text(text)) => apply_list_edit(
                doc,
                EventListTarget::ConductorLyrics,
                "undo.insert_lyrics_event",
                |d| {
                    d.insert_conductor_lyrics_event(tick);
                    if !text.is_empty() {
                        d.set_conductor_lyrics_event(tick, tick, text);
                    }
                },
            ),
            (EventRowKind::Marker, EventRowValue::Text(text)) => event_list_edit_with_undo(
                doc,
                EventListTarget::Marker,
                "undo.insert_marker_event",
                |d| {
                    d.insert_marker_event(tick);
                    if !text.is_empty() {
                        d.set_marker_event(tick, tick, text);
                    }
                },
            ),
            (EventRowKind::Tempo, EventRowValue::Tempo(bpm)) => apply_tempo_edit(
                doc,
                &EventRowEdit::Add {
                    kind,
                    tick,
                    value: EventRowValue::Tempo(bpm),
                },
            ),
            _ => false,
        },
        EventRowEdit::Set {
            kind,
            tick,
            new_tick,
            value,
        } => match (kind, value) {
            (EventRowKind::Meter, EventRowValue::Meter(num, den)) => {
                apply_list_edit(doc, EventListTarget::TimeSig, "undo.edit_timesig", |d| {
                    d.set_time_sig_event(tick, new_tick, num, den)
                })
            }
            (EventRowKind::Key, EventRowValue::Key(root, scale)) => {
                apply_list_edit(doc, EventListTarget::KeySig, "undo.edit_keysig", |d| {
                    d.set_keysig_event(tick, new_tick, root, scale)
                })
            }
            (EventRowKind::Chord, EventRowValue::Text(text)) => apply_list_edit(
                doc,
                EventListTarget::ConductorChord,
                "undo.edit_chord",
                |d| d.set_conductor_chord_event(tick, new_tick, text),
            ),
            (EventRowKind::Lyrics, EventRowValue::Text(text)) => apply_list_edit(
                doc,
                EventListTarget::ConductorLyrics,
                "undo.edit_lyrics",
                |d| d.set_conductor_lyrics_event(tick, new_tick, text),
            ),
            (EventRowKind::Marker, EventRowValue::Text(text)) => event_list_edit_with_undo(
                doc,
                EventListTarget::Marker,
                if new_tick == tick {
                    "undo.rename_marker_event"
                } else {
                    "undo.move_marker_event"
                },
                |d| d.set_marker_event(tick, new_tick, text),
            ),
            (EventRowKind::Tempo, EventRowValue::Tempo(bpm)) => apply_tempo_edit(
                doc,
                &EventRowEdit::Set {
                    kind,
                    tick,
                    new_tick,
                    value: EventRowValue::Tempo(bpm),
                },
            ),
            _ => false,
        },
        EventRowEdit::Delete { kind, ticks } => match kind {
            EventRowKind::Meter => apply_list_edit(
                doc,
                EventListTarget::TimeSig,
                "undo.delete_timesig_event",
                |d| {
                    let ticks: HashSet<u32> = ticks.into_iter().collect();
                    d.delete_time_sig_events(&ticks);
                },
            ),
            EventRowKind::Key => apply_list_edit(
                doc,
                EventListTarget::KeySig,
                "undo.delete_keysig_event",
                |d| {
                    let ticks: HashSet<u32> = ticks.into_iter().collect();
                    d.delete_key_sig_events(&ticks);
                },
            ),
            EventRowKind::Chord => apply_list_edit(
                doc,
                EventListTarget::ConductorChord,
                "undo.delete_chord_event",
                |d| {
                    let ticks: HashSet<u32> = ticks.into_iter().collect();
                    d.delete_conductor_chord_events(&ticks);
                },
            ),
            EventRowKind::Lyrics => apply_list_edit(
                doc,
                EventListTarget::ConductorLyrics,
                "undo.delete_lyrics_event",
                |d| {
                    let ticks: HashSet<u32> = ticks.into_iter().collect();
                    d.delete_conductor_lyrics_events(&ticks);
                },
            ),
            EventRowKind::Marker => event_list_edit_with_undo(
                doc,
                EventListTarget::Marker,
                "undo.delete_marker_event",
                |d| {
                    let ticks: HashSet<u32> = ticks.into_iter().collect();
                    d.delete_marker_events(&ticks);
                },
            ),
            EventRowKind::Tempo => apply_tempo_edit(doc, &EventRowEdit::Delete { kind, ticks }),
            EventRowKind::Loop => false,
        },
        EventRowEdit::Move { kind, moves } => match kind {
            EventRowKind::Tempo => apply_tempo_edit(doc, &EventRowEdit::Move { kind, moves }),
            EventRowKind::Meter
            | EventRowKind::Key
            | EventRowKind::Chord
            | EventRowKind::Lyrics => {
                let target = match kind {
                    EventRowKind::Meter => EventListTarget::TimeSig,
                    EventRowKind::Key => EventListTarget::KeySig,
                    EventRowKind::Chord => EventListTarget::ConductorChord,
                    _ => EventListTarget::ConductorLyrics,
                };
                let label = match kind {
                    EventRowKind::Meter => "undo.edit_timesig",
                    EventRowKind::Key => "undo.edit_keysig",
                    EventRowKind::Chord => "undo.move_notes",
                    _ => "undo.move_notes",
                };
                let moves2 = moves.clone();
                apply_list_edit(doc, target, label, move |d| {
                    let _ = apply_conductor_move(d, kind, &moves2);
                })
            }
            EventRowKind::Marker => {
                let map: HashMap<u32, u32> = moves.iter().copied().collect();
                event_list_edit_with_undo(
                    doc,
                    EventListTarget::Marker,
                    "undo.move_marker_event",
                    |d| {
                        let model = std::sync::Arc::make_mut(&mut d.data.model);
                        let conductor = std::sync::Arc::make_mut(&mut model.conductor);
                        for e in &mut conductor.markers {
                            if let Some(&nt) = map.get(&e.tick) {
                                e.tick = nt;
                            }
                        }
                        conductor.markers.sort_by_key(|e| e.tick);
                    },
                )
            }
            EventRowKind::Loop => false,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_set_delete_timesig_with_single_undo_roundtrip() {
        let mut doc = Document::empty();
        let added = apply_event_row_edit(
            &mut doc,
            EventRowEdit::Add {
                kind: EventRowKind::Meter,
                tick: 480,
                value: EventRowValue::Meter(3, 2),
            },
        );
        assert!(added);
        assert!(
            doc.data
                .model
                .conductor
                .time_sig
                .iter()
                .any(|e| e.tick == 480 && e.numerator == 3)
        );
        let set = apply_event_row_edit(
            &mut doc,
            EventRowEdit::Set {
                kind: EventRowKind::Meter,
                tick: 480,
                new_tick: 960,
                value: EventRowValue::Meter(6, 3),
            },
        );
        assert!(set);
        assert!(
            doc.data
                .model
                .conductor
                .time_sig
                .iter()
                .any(|e| e.tick == 960 && e.numerator == 6 && e.denominator == 3)
        );
        assert!(doc.undo());
        assert!(
            doc.data
                .model
                .conductor
                .time_sig
                .iter()
                .any(|e| e.tick == 480 && e.numerator == 3)
        );
        assert!(doc.undo());
        assert!(
            !doc.data
                .model
                .conductor
                .time_sig
                .iter()
                .any(|e| e.tick == 480)
        );
    }

    #[test]
    fn tempo_and_text_edits_apply_with_undo() {
        let mut doc = Document::empty();
        assert!(apply_event_row_edit(
            &mut doc,
            EventRowEdit::Add {
                kind: EventRowKind::Tempo,
                tick: 0,
                value: EventRowValue::Tempo(140.0),
            },
        ));
        assert!((doc.data.model.conductor.tempo.events[0].value - 140.0).abs() < 1e-3);
        assert!(apply_event_row_edit(
            &mut doc,
            EventRowEdit::Set {
                kind: EventRowKind::Tempo,
                tick: 0,
                new_tick: 0,
                value: EventRowValue::Tempo(90.0),
            },
        ));
        assert!((doc.data.model.conductor.tempo.events[0].value - 90.0).abs() < 1e-3);
        assert!(doc.undo());
        assert!((doc.data.model.conductor.tempo.events[0].value - 140.0).abs() < 1e-3);

        assert!(apply_event_row_edit(
            &mut doc,
            EventRowEdit::Add {
                kind: EventRowKind::Lyrics,
                tick: 0,
                value: EventRowValue::Text("la".into()),
            },
        ));
        assert_eq!(doc.data.model.conductor.lyrics[0].text, "la");
    }

    #[test]
    fn parse_edit_text_rejects_invalid_values() {
        let cur = EventRowValue::Tempo(120.0);
        assert_eq!(
            parse_event_row_value(EventRowKind::Meter, "3/4", &cur),
            Some(EventRowValue::Meter(3, 2))
        );
        assert_eq!(
            parse_event_row_value(EventRowKind::Meter, "3/5", &cur),
            None
        );
        assert!(parse_event_row_value(EventRowKind::Key, "C Major", &cur).is_some());
        assert_eq!(
            parse_event_row_value(EventRowKind::Key, "H Nope", &cur),
            None
        );
        assert_eq!(
            parse_event_row_value(EventRowKind::Tempo, "=v*2", &cur),
            Some(EventRowValue::Tempo(240.0))
        );
        assert_eq!(
            parse_event_row_value(EventRowKind::Tempo, "abc", &cur),
            None
        );
    }

    #[test]
    fn multi_move_and_delete_event_row_with_single_undo() {
        let mut doc = Document::empty();
        for tick in [480u32, 960] {
            assert!(apply_event_row_edit(
                &mut doc,
                EventRowEdit::Add {
                    kind: EventRowKind::Meter,
                    tick,
                    value: EventRowValue::Meter(4, 2),
                },
            ));
        }
        assert!(apply_event_row_edit(
            &mut doc,
            EventRowEdit::Move {
                kind: EventRowKind::Meter,
                moves: vec![(480, 720), (960, 1200)],
            },
        ));
        let ticks: Vec<u32> = doc
            .data
            .model
            .conductor
            .time_sig
            .iter()
            .map(|e| e.tick)
            .collect();
        assert!(ticks.contains(&720) && ticks.contains(&1200));
        assert!(doc.undo());
        assert!(
            !doc.data
                .model
                .conductor
                .time_sig
                .iter()
                .any(|e| e.tick == 720)
        );
        assert!(doc.redo());

        assert!(apply_event_row_edit(
            &mut doc,
            EventRowEdit::Delete {
                kind: EventRowKind::Meter,
                ticks: vec![720, 1200],
            },
        ));
        assert!(
            !doc.data
                .model
                .conductor
                .time_sig
                .iter()
                .any(|e| e.tick == 720 || e.tick == 1200)
        );
        assert!(doc.undo());
        assert!(
            doc.data
                .model
                .conductor
                .time_sig
                .iter()
                .any(|e| e.tick == 720)
        );
    }

    #[test]
    fn popup_value_reader_matches_text_and_tempo() {
        let mut doc = Document::empty();
        assert!(apply_event_row_edit(
            &mut doc,
            EventRowEdit::Add {
                kind: EventRowKind::Meter,
                tick: 480,
                value: EventRowValue::Meter(3, 2),
            },
        ));
        assert!(apply_event_row_edit(
            &mut doc,
            EventRowEdit::Add {
                kind: EventRowKind::Tempo,
                tick: 480,
                value: EventRowValue::Tempo(132.5),
            },
        ));
        assert!(apply_event_row_edit(
            &mut doc,
            EventRowEdit::Add {
                kind: EventRowKind::Chord,
                tick: 480,
                value: EventRowValue::Text("Cmaj7".into()),
            },
        ));
        assert_eq!(
            read_event_row_value(&doc, EventRowKind::Meter, 480),
            Some(EventRowValue::Meter(3, 2))
        );
        assert_eq!(
            read_event_row_value(&doc, EventRowKind::Tempo, 480),
            Some(EventRowValue::Tempo(132.5))
        );
        assert_eq!(
            read_event_row_value(&doc, EventRowKind::Chord, 480),
            Some(EventRowValue::Text("Cmaj7".into()))
        );
    }
    #[test]
    fn marker_row_edits_add_set_move_delete_with_undo() {
        let mut doc = Document::empty();
        assert!(apply_event_row_edit(
            &mut doc,
            EventRowEdit::Add {
                kind: EventRowKind::Marker,
                tick: 240,
                value: EventRowValue::Text("Intro".into()),
            },
        ));
        assert_eq!(doc.data.model.conductor.markers.len(), 1);
        assert_eq!(
            read_event_row_value(&doc, EventRowKind::Marker, 240),
            Some(EventRowValue::Text("Intro".into()))
        );
        assert!(apply_event_row_edit(
            &mut doc,
            EventRowEdit::Set {
                kind: EventRowKind::Marker,
                tick: 240,
                new_tick: 480,
                value: EventRowValue::Text("Verse".into()),
            },
        ));
        assert_eq!(doc.data.model.conductor.markers[0].tick, 480);
        assert_eq!(doc.data.model.conductor.markers[0].text, "Verse");
        assert!(apply_event_row_edit(
            &mut doc,
            EventRowEdit::Move {
                kind: EventRowKind::Marker,
                moves: vec![(480, 960)],
            },
        ));
        assert_eq!(doc.data.model.conductor.markers[0].tick, 960);
        assert!(apply_event_row_edit(
            &mut doc,
            EventRowEdit::Delete {
                kind: EventRowKind::Marker,
                ticks: vec![960],
            },
        ));
        assert!(doc.data.model.conductor.markers.is_empty());
        assert!(doc.undo());
        assert_eq!(doc.data.model.conductor.markers[0].tick, 960);
    }
}
