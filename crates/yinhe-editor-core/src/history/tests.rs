use std::sync::Arc;

use yinhe_core::{ConductorData, NoteEvent, TrackData, YinModel};
use yinhe_types::{
    AutomationEvent, AutomationLane, AutomationTarget, Region, SegmentShape, TimeSigEvent,
};

use crate::document::note_edit::FlipAxis;
use crate::document::{Document, track_color};

use super::*;
use yinhe_core::Selection;

fn make_doc(name: &str) -> Document {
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
            t.name = name.to_string();
            t
        })],
        ..Default::default()
    };
    Document {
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
        history: UndoStack::new(),
        file_name: "test".into(),
        file_path: None,
        mixer: Default::default(),
        mixer_dirty: false,
        mixer_revision: 0,
        doc_id: 0,
        density: Default::default(),
        density_pr: Default::default(),
    }
}

#[test]
fn push_stores_and_clears_redo() {
    let mut doc = make_doc("a");
    doc.history.push(UndoEntry {
        action: UndoAction::TrackName {
            track_idx: 0,
            old: "a".into(),
            new: "b".into(),
        },
        label: "rename".to_string(),
        snapshot: EditSnapshot::default(),
    });
    assert!(doc.history.can_undo());
    assert!(!doc.history.can_redo());

    doc.undo();
    assert!(!doc.history.can_undo());
    assert!(doc.history.can_redo());

    doc.history.push(UndoEntry {
        action: UndoAction::TrackName {
            track_idx: 0,
            old: "c".into(),
            new: "d".into(),
        },
        label: "rename2".to_string(),
        snapshot: EditSnapshot::default(),
    });
    assert!(!doc.history.can_redo());
    assert!(doc.history.can_undo());
}

#[test]
fn undo_restores_track_name() {
    let mut doc = make_doc("old");
    doc.history.push(UndoEntry {
        action: UndoAction::TrackName {
            track_idx: 0,
            old: "old".into(),
            new: "new".into(),
        },
        label: "rename".to_string(),
        snapshot: EditSnapshot::default(),
    });
    // Apply the forward action manually (simulating the edit)
    {
        let model = Arc::make_mut(&mut doc.data.model);
        let track = Arc::make_mut(&mut model.tracks[0]);
        track.name = "new".into();
    }
    assert_eq!(doc.data.model.tracks[0].name, "new");

    // Undo
    assert!(doc.undo());
    assert_eq!(doc.data.model.tracks[0].name, "old");
    assert!(doc.history.can_redo());

    // Redo
    assert!(doc.redo());
    assert_eq!(doc.data.model.tracks[0].name, "new");
    assert!(doc.history.can_undo());
}

/// 混音台参数 undo/redo：整份参数替换、reversed 交换 before/after，
/// 应用后 mixer_dirty 置位（保存时能落盘）。
#[test]
fn mixer_params_undo_redo_roundtrip() {
    let mut doc = make_doc("t");
    doc.mixer.ensure_len();
    let node = yinhe_types::ChannelId::Lc(doc.mixer.add_track_lc(0));
    doc.mixer.node_mut(node).expect("track lc").gain = 0.25;
    doc.mixer.master.gain = 0.8;
    let before = Box::new(doc.mixer.clone());
    // 模拟一次混音台编辑：通道 0 推子 + master 同时变化。
    doc.mixer.node_mut(node).expect("track lc").gain = 0.5;
    doc.mixer.master.gain = 0.4;
    let after = Box::new(doc.mixer.clone());
    assert_ne!(*before, *after);

    doc.history.push(UndoEntry {
        action: UndoAction::MixerParams { before, after },
        label: "mix".to_string(),
        snapshot: EditSnapshot::default(),
    });
    doc.mixer_dirty = false;

    // Undo 恢复编辑前参数。
    assert!(doc.undo());
    assert_eq!(doc.mixer.node_mut(node).expect("track lc").gain, 0.25);
    assert_eq!(doc.mixer.master.gain, 0.8);
    assert!(doc.mixer_dirty, "undo 后应标脏以便保存");

    // Redo 恢复编辑后参数。
    assert!(doc.redo());
    assert_eq!(doc.mixer.node_mut(node).expect("track lc").gain, 0.5);
    assert_eq!(doc.mixer.master.gain, 0.4);
}

#[test]
fn track_color_undo_redo() {
    let mut doc = make_doc("t");
    doc.edit.track_cache.colors = vec![[0.1, 0.2, 0.3, 1.0]];
    doc.history.push(UndoEntry {
        action: UndoAction::TrackColor {
            track_idx: 0,
            old: [0.1, 0.2, 0.3, 1.0],
            new: [0.4, 0.5, 0.6, 0.5],
        },
        label: "recolor".to_string(),
        snapshot: EditSnapshot::default(),
    });
    // Apply the forward action manually (simulating the edit)
    {
        let model = Arc::make_mut(&mut doc.data.model);
        let track = Arc::make_mut(&mut model.tracks[0]);
        track.color = [0.4, 0.5, 0.6, 0.5];
    }
    doc.edit.track_cache.colors[0] = [0.4, 0.5, 0.6, 0.5];
    assert_eq!(doc.data.model.tracks[0].color, [0.4, 0.5, 0.6, 0.5]);

    // Undo：颜色与显示缓存一起恢复
    assert!(doc.undo());
    assert_eq!(doc.data.model.tracks[0].color, [0.1, 0.2, 0.3, 1.0]);
    assert_eq!(doc.edit.track_cache.colors[0], [0.1, 0.2, 0.3, 1.0]);
    assert!(doc.history.can_redo());

    // Redo
    assert!(doc.redo());
    assert_eq!(doc.data.model.tracks[0].color, [0.4, 0.5, 0.6, 0.5]);
    assert_eq!(doc.edit.track_cache.colors[0], [0.4, 0.5, 0.6, 0.5]);
    assert!(doc.history.can_undo());
}

#[test]
fn track_color_reset_to_default_falls_back_to_palette() {
    let mut doc = make_doc("t");
    doc.edit.track_cache.colors = vec![[0.4, 0.5, 0.6, 1.0]];
    // 模拟用户设置显式颜色
    {
        let model = Arc::make_mut(&mut doc.data.model);
        let track = Arc::make_mut(&mut model.tracks[0]);
        track.color = [0.4, 0.5, 0.6, 1.0];
    }
    // 模拟用户点击"重置为默认颜色"：写入占位色并提交 undo
    {
        let model = Arc::make_mut(&mut doc.data.model);
        let track = Arc::make_mut(&mut model.tracks[0]);
        track.color = yinhe_core::DEFAULT_TRACK_COLOR;
    }
    doc.edit.track_cache.colors[0] = track_color(&doc.data.model.tracks[0], 0, None);
    doc.history.push(UndoEntry {
        action: UndoAction::TrackColor {
            track_idx: 0,
            old: [0.4, 0.5, 0.6, 1.0],
            new: yinhe_core::DEFAULT_TRACK_COLOR,
        },
        label: "reset color".to_string(),
        snapshot: EditSnapshot::default(),
    });
    // 显示回落到调色板（而非灰色占位色）
    let palette = track_color(&doc.data.model.tracks[0], 0, None);
    assert_ne!(palette, yinhe_core::DEFAULT_TRACK_COLOR);
    assert_eq!(doc.edit.track_cache.colors[0], palette);

    // Undo：恢复显式颜色，缓存同步
    assert!(doc.undo());
    assert_eq!(doc.data.model.tracks[0].color, [0.4, 0.5, 0.6, 1.0]);
    assert_eq!(doc.edit.track_cache.colors[0], [0.4, 0.5, 0.6, 1.0]);

    // Redo：再次重置，缓存仍回落调色板
    assert!(doc.redo());
    assert_eq!(
        doc.data.model.tracks[0].color,
        yinhe_core::DEFAULT_TRACK_COLOR
    );
    assert_eq!(doc.edit.track_cache.colors[0], palette);
}

#[test]
fn note_delta_undo_redo() {
    let mut doc = make_doc("test");
    // Add a note
    let note = NoteEvent {
        id: 0,
        start_tick: 0,
        end_tick: 480,
        key: 60,
        velocity: 100,
    };
    let key = 60;
    {
        let model = Arc::make_mut(&mut doc.data.model);
        Arc::make_mut(&mut model.notes[key as usize]).insert_sorted(yinhe_types::Note {
            id: 0,
            start_tick: note.start_tick,
            end_tick: note.end_tick,
            velocity: note.velocity,
            track: 0,
        });
        model.mark_dirty(key);
        model.rebuild_dirty();
    }

    let removed = {
        let model = Arc::make_mut(&mut doc.data.model);
        let mut sel = Selection::default();
        sel.add_rect_track(0, 480, 60, 60, 0, u16::MAX);
        let r = crate::batch_ops::remove_selected(model, &sel);
        model.rebuild_dirty();
        r
    };
    assert_eq!(removed.len(), 1);

    doc.history.push(UndoEntry {
        action: UndoAction::Notes(NoteDelta {
            before: removed,
            after: vec![],
        }),
        label: "delete".to_string(),
        snapshot: EditSnapshot::default(),
    });

    // Note should be gone
    assert!(doc.data.model.notes[60].is_empty());

    // Undo
    assert!(doc.undo());
    assert_eq!(doc.data.model.notes[60].len(), 1);
    assert_eq!(doc.data.model.notes[60][0].start_tick, 0);

    // Redo
    assert!(doc.redo());
    assert!(doc.data.model.notes[60].is_empty());
}

#[test]
fn undo_returns_none_when_empty() {
    let mut doc = make_doc("x");
    assert!(!doc.undo());
}

#[test]
fn redo_returns_none_when_empty() {
    let mut doc = make_doc("x");
    assert!(!doc.redo());
}

#[test]
fn clear_wipes_everything() {
    let mut doc = make_doc("a");
    doc.history.push(UndoEntry {
        action: UndoAction::TrackName {
            track_idx: 0,
            old: "a".into(),
            new: "b".into(),
        },
        label: "rename".to_string(),
        snapshot: EditSnapshot::default(),
    });
    doc.undo();
    assert!(doc.history.can_undo() || doc.history.can_redo());

    doc.history.clear();
    assert!(!doc.history.can_undo());
    assert!(!doc.history.can_redo());
    assert_eq!(doc.history.past.len(), 0);
    assert_eq!(doc.history.future.len(), 0);
}

// ---------------------------------------------------------------------------
// Undo/redo round-trip：操作 + undo 后模型必须逐字段恢复原状（redo 同理）
// ---------------------------------------------------------------------------

/// 模型内容快照（逐字段，用于 undo/redo 精确比较）。
/// 不含 `next_note_id`：发号器只增不减，undo 不恢复它是设计如此。
#[derive(Clone, PartialEq, Debug, Default)]
struct ModelSnapshot {
    /// 每条 lane 的事件：(track_idx, lane_idx, tick, value_bits, shape)
    events: Vec<(usize, usize, u32, u32, u32)>,
    /// conductor tempo：(tick, value_bits, shape)
    tempo: Vec<(u32, u32, u32)>,
    /// time_sig：(tick, numerator, denominator)
    time_sig: Vec<(u32, u8, u8)>,
    /// 音符：(key, id, start_tick, end_tick, velocity, track)
    notes: Vec<(u8, u32, u32, u32, u8, u16)>,
}

fn shape_tag(shape: SegmentShape) -> u32 {
    match shape {
        SegmentShape::Step => 0,
        SegmentShape::Curve { .. } => 1,
    }
}

fn model_snapshot(model: &YinModel) -> ModelSnapshot {
    let mut events = Vec::new();
    for (ti, track) in model.tracks.iter().enumerate() {
        for (li, lane) in track.automation_lanes.iter().enumerate() {
            for e in &lane.events {
                events.push((ti, li, e.tick, e.value.to_bits(), shape_tag(e.shape)));
            }
        }
    }
    let tempo = model
        .conductor
        .tempo
        .events
        .iter()
        .map(|e| (e.tick, e.value.to_bits(), shape_tag(e.shape)))
        .collect();
    let time_sig = model
        .conductor
        .time_sig
        .iter()
        .map(|e| (e.tick, e.numerator, e.denominator))
        .collect();
    let mut notes: Vec<_> = (0..128u8)
        .flat_map(|k| {
            model.notes[k as usize]
                .iter()
                .map(move |n| (k, n.id, n.start_tick, n.end_tick, n.velocity, n.track))
        })
        .collect();
    notes.sort();
    ModelSnapshot {
        events,
        tempo,
        time_sig,
        notes,
    }
}

/// 断言操作满足 undo/redo 完全往返：undo 后 = 操作前，redo 后 = 操作后。
/// 快照在操作**前**捕获（与生产调用方一致：先 capture 再操作再 push）。
fn assert_roundtrip(
    doc: &mut Document,
    label: &str,
    action: impl FnOnce(&mut Document) -> Option<UndoAction>,
) {
    let before = model_snapshot(&doc.data.model);
    let snapshot = doc.capture_snapshot();
    let action = action(doc);
    let after = model_snapshot(&doc.data.model);
    assert_ne!(before, after, "{label}: 操作必须改变模型");
    let action = action.expect("{label}: 操作必须产生 undo action");
    doc.push_undo(action, label, snapshot);
    assert!(doc.undo(), "{label}: undo 应成功");
    assert_eq!(
        model_snapshot(&doc.data.model),
        before,
        "{label}: undo 后必须逐字段恢复"
    );
    assert!(doc.redo(), "{label}: redo 应成功");
    assert_eq!(
        model_snapshot(&doc.data.model),
        after,
        "{label}: redo 后必须逐字段恢复"
    );
}

/// 带一条 CC lane（tick 100/200/300）的 doc，供 automation round-trip 用。
fn make_doc_with_cc_lane() -> Document {
    let mut doc = make_doc("cc");
    let model = Arc::make_mut(&mut doc.data.model);
    let track = Arc::make_mut(&mut model.tracks[0]);
    track.automation_lanes.push(AutomationLane {
        target: AutomationTarget::CC { controller: 7 },
        track: 0,
        events: vec![
            AutomationEvent {
                id: 0,
                tick: 100,
                value: 64.0,
                shape: SegmentShape::Step,
            },
            AutomationEvent {
                id: 0,
                tick: 200,
                value: 32.0,
                shape: SegmentShape::Step,
            },
            AutomationEvent {
                id: 0,
                tick: 300,
                value: 96.0,
                shape: SegmentShape::linear_curve(),
            },
        ],
    });
    doc
}

#[test]
fn automation_add_roundtrips() {
    let mut doc = make_doc_with_cc_lane();
    let target = AutomationTarget::CC { controller: 7 };
    assert_roundtrip(&mut doc, "add", |doc| {
        doc.add_automation_event(
            0,
            target.clone(),
            AutomationEvent {
                id: 0,
                tick: 150,
                value: 50.0,
                shape: SegmentShape::Step,
            },
        )
        .map(|(_, _, a)| a)
    });
    // 增量断言：新增事件的 delta 只含该事件，不是整个 lane。
    let action = doc
        .add_automation_event(
            0,
            target,
            AutomationEvent {
                id: 0,
                tick: 250,
                value: 70.0,
                shape: SegmentShape::Step,
            },
        )
        .map(|(_, _, a)| a)
        .expect("add 应成功");
    match action {
        UndoAction::Automation(delta) => {
            assert_eq!(delta.before.len(), 0);
            assert_eq!(delta.after.len(), 1);
            assert_eq!(delta.after[0].tick, 250);
        }
        _ => panic!("应为 Automation delta"),
    }
}

#[test]
fn automation_add_tempo_roundtrips() {
    let mut doc = make_doc("tempo");
    assert_roundtrip(&mut doc, "add-tempo", |doc| {
        doc.add_automation_event(
            0,
            AutomationTarget::Tempo,
            AutomationEvent {
                id: 0,
                tick: 480,
                value: 140.0,
                shape: SegmentShape::Step,
            },
        )
        .map(|(_, _, a)| a)
    });
}

#[test]
fn typed_param_lanes_keep_identity_and_roundtrip_undo_redo() {
    use yinhe_types::ParamKind;
    let mut doc = make_doc("params");
    let targets = [
        AutomationTarget::from_midi_param(ParamKind::Cc, 7).unwrap(),
        AutomationTarget::from_midi_param(ParamKind::Rpn, 7).unwrap(),
        AutomationTarget::from_midi_param(ParamKind::Nrpn, 7).unwrap(),
        AutomationTarget::from_midi_param(ParamKind::Rpn, 160).unwrap(),
        AutomationTarget::from_midi_param(ParamKind::Nrpn, 160).unwrap(),
        AutomationTarget::from_midi_param(ParamKind::Nrpn, 12_345).unwrap(),
    ];
    for (i, a) in targets.iter().enumerate() {
        for b in &targets[i + 1..] {
            assert_ne!(a, b);
        }
    }
    assert!(AutomationTarget::from_midi_param(ParamKind::Rpn, 16_383).is_none());
    assert!(AutomationTarget::from_midi_param(ParamKind::Nrpn, 16_256).is_none());
    let before = model_snapshot(&doc.data.model);
    let snapshot = doc.capture_snapshot();
    let edits: Vec<yinhe_types::AutomationEdit> = targets
        .iter()
        .enumerate()
        .map(|(i, target)| yinhe_types::AutomationEdit::Add {
            track_idx: 0,
            target: target.clone(),
            tick: (i as u32) * 10,
            value: 0.5,
            shape: SegmentShape::Step,
        })
        .collect();
    let actions = doc.apply_automation_edits(edits);
    doc.push_automation_actions(actions, "add-params", snapshot);
    assert_eq!(
        doc.data.model.tracks[0].automation_lanes.len(),
        targets.len()
    );
    for (lane, target) in doc.data.model.tracks[0]
        .automation_lanes
        .iter()
        .zip(targets.iter())
    {
        assert_eq!(&lane.target, target);
    }
    assert!(doc.undo());
    assert_eq!(model_snapshot(&doc.data.model), before);
    assert!(doc.redo());
    assert_eq!(
        doc.data.model.tracks[0].automation_lanes.len(),
        targets.len()
    );
    for (lane, target) in doc.data.model.tracks[0]
        .automation_lanes
        .iter()
        .zip(targets.iter())
    {
        assert_eq!(&lane.target, target);
    }
}

#[test]
fn automation_add_lane_roundtrips() {
    let mut doc = make_doc_with_cc_lane();
    let target = AutomationTarget::CC { controller: 1 };
    // 空 lane 不产生事件，model_snapshot 看不出差异，手动驱动 undo/redo。
    let snapshot = doc.capture_snapshot();
    let (lane_idx, action) = doc
        .add_automation_lane(0, target.clone())
        .expect("add_automation_lane 应成功");
    assert_eq!(lane_idx, 1, "新 lane 追加到该轨 lanes 末尾");
    assert_eq!(doc.data.model.tracks[0].automation_lanes.len(), 2);
    assert_eq!(doc.data.model.tracks[0].automation_lanes[1].target, target);
    assert!(
        doc.data.model.tracks[0].automation_lanes[1]
            .events
            .is_empty()
    );
    doc.push_undo(action, "add-lane", snapshot);
    assert!(doc.undo(), "undo 应成功");
    assert_eq!(
        doc.data.model.tracks[0].automation_lanes.len(),
        1,
        "undo 后 lane 消失"
    );
    assert!(doc.redo(), "redo 应成功");
    let lanes = &doc.data.model.tracks[0].automation_lanes;
    assert_eq!(lanes.len(), 2, "redo 后 lane 回来");
    assert_eq!(lanes[1].target, target);
    assert_eq!(lanes[1].track, 0, "lane.track 校正为 track_idx");
}

#[test]
fn automation_remove_lane_roundtrips_with_events() {
    let mut doc = make_doc_with_cc_lane();
    // lane 里有 3 个事件：undo 必须连 lane 带事件完整恢复，redo 又删掉。
    assert_roundtrip(&mut doc, "remove-lane", |doc| {
        doc.remove_automation_lane(0, 0)
    });
}

#[test]
fn automation_add_lane_duplicate_target_returns_none() {
    let mut doc = make_doc_with_cc_lane();
    assert!(
        doc.add_automation_lane(0, AutomationTarget::CC { controller: 7 })
            .is_none(),
        "同 target lane 已存在时返回 None"
    );
    assert_eq!(doc.data.model.tracks[0].automation_lanes.len(), 1);
}

#[test]
fn automation_add_lane_tempo_returns_none() {
    let mut doc = make_doc("tempo-lane");
    // Tempo lane 由 conductor 持有，不走 track.automation_lanes。
    assert!(
        doc.add_automation_lane(0, AutomationTarget::Tempo)
            .is_none()
    );
}

#[test]
fn automation_move_roundtrips_including_conflict() {
    let mut doc = make_doc_with_cc_lane();
    // tick 200 → 300：tick 300 处已有事件（冲突项）会被移除，undo 必须恢复它。
    assert_roundtrip(&mut doc, "move-with-conflict", |doc| {
        doc.move_automation_event(
            0,
            0,
            &AutomationTarget::CC { controller: 7 },
            200,
            300,
            88.0,
        )
    });
}

#[test]
fn automation_move_value_only_roundtrips() {
    let mut doc = make_doc_with_cc_lane();
    // 只改 value（tick 不变）
    assert_roundtrip(&mut doc, "move-value-only", |doc| {
        doc.move_automation_event(
            0,
            0,
            &AutomationTarget::CC { controller: 7 },
            200,
            200,
            10.0,
        )
    });
}

#[test]
fn automation_batch_move_roundtrips_including_conflict() {
    let mut doc = make_doc_with_cc_lane();
    // 批量：100→150、200→300（300 处冲突）、300→400
    assert_roundtrip(&mut doc, "batch-move", |doc| {
        let moves = vec![(100, 150, 10.0), (200, 300, 20.0), (300, 400, 30.0)];
        doc.move_automation_events_batch(0, 0, &AutomationTarget::CC { controller: 7 }, &moves)
    });
}

#[test]
fn automation_delete_roundtrips() {
    let mut doc = make_doc_with_cc_lane();
    assert_roundtrip(&mut doc, "delete", |doc| {
        doc.delete_automation_event(0, 0, &AutomationTarget::CC { controller: 7 }, 200)
    });
    // 增量断言：delta 只含被删事件。
    let action = doc
        .delete_automation_event(0, 0, &AutomationTarget::CC { controller: 7 }, 100)
        .expect("delete 应成功");
    match action {
        UndoAction::Automation(delta) => {
            assert_eq!(delta.before.len(), 1);
            assert_eq!(delta.before[0].tick, 100);
            assert_eq!(delta.after.len(), 0);
        }
        _ => panic!("应为 Automation delta"),
    }
}

#[test]
fn automation_shape_roundtrips() {
    let mut doc = make_doc_with_cc_lane();
    assert_roundtrip(&mut doc, "shape", |doc| {
        doc.set_automation_shape(
            0,
            0,
            &AutomationTarget::CC { controller: 7 },
            200,
            SegmentShape::linear_curve(),
        )
    });
}

#[test]
fn automation_mixed_sequence_roundtrips() {
    // 连续多操作（add → move → delete → shape）逐个 undo，栈序回放。
    let mut doc = make_doc_with_cc_lane();
    let target = AutomationTarget::CC { controller: 7 };
    let mut expected = vec![model_snapshot(&doc.data.model)];
    let mut apply = |doc: &mut Document, label: &str, action: Option<UndoAction>| {
        if let Some(a) = action {
            doc.push_undo(a, label, doc.capture_snapshot());
            expected.push(model_snapshot(&doc.data.model));
        }
    };
    let a1 = doc
        .add_automation_event(
            0,
            target.clone(),
            AutomationEvent {
                id: 0,
                tick: 150,
                value: 50.0,
                shape: SegmentShape::Step,
            },
        )
        .map(|(_, _, a)| a);
    apply(&mut doc, "add", a1);
    let a2 = doc.move_automation_event(0, 0, &target, 150, 250, 60.0);
    apply(&mut doc, "move", a2);
    let a3 = doc.delete_automation_event(0, 0, &target, 250);
    apply(&mut doc, "delete", a3);
    let a4 = doc.set_automation_shape(0, 0, &target, 100, SegmentShape::linear_curve());
    apply(&mut doc, "shape", a4);

    // 逐个 undo：每一步都精确回到前一个快照。
    let final_state = expected.last().unwrap().clone();
    expected.pop(); // 当前终态，无需验证
    while let Some(prev) = expected.pop() {
        assert!(doc.undo(), "逐步 undo 应成功");
        assert_eq!(
            model_snapshot(&doc.data.model),
            prev,
            "逐步 undo 快照精确恢复"
        );
    }
    assert!(!doc.history.can_undo());
    // 逐个 redo：回到所有操作后的终态。
    while doc.redo() {}
    assert_eq!(
        model_snapshot(&doc.data.model),
        final_state,
        "全部 redo 后回到终态"
    );
}

// ---------------------------------------------------------------------------
// 方案 2：操作式 undo（MoveNotes / FlipNotes）round-trip
// ---------------------------------------------------------------------------

/// 带两个音符（tick 100/400）的 doc，供音符 round-trip 用。
fn make_doc_with_notes() -> Document {
    let mut doc = make_doc("notes");
    let model = Arc::make_mut(&mut doc.data.model);
    model.load_track_notes(vec![vec![
        NoteEvent {
            id: 0,
            start_tick: 100,
            end_tick: 200,
            key: 60,
            velocity: 100,
        },
        NoteEvent {
            id: 0,
            start_tick: 400,
            end_tick: 500,
            key: 64,
            velocity: 90,
        },
    ]]);
    model.rebuild();
    doc
}

#[test]
fn move_notes_uses_operational_undo_and_roundtrips() {
    let mut doc = make_doc_with_notes();
    doc.edit
        .selected
        .add_rect_track(100, 501, 60, 64, 0, u16::MAX);
    let action = doc.move_selected_notes(300, 2).expect("move 应成功");
    // 无 clamp → 操作式（O(1) 内存，无数据副本）
    assert!(
        matches!(action, UndoAction::MoveNotes { .. }),
        "无 clamp 移动应为 MoveNotes"
    );
    doc.push_undo(action, "move", doc.capture_snapshot());
    assert!(doc.undo());
    let n = &doc.data.model.notes[60];
    assert_eq!(n.get(0).unwrap().start_tick, 100);
    assert!(doc.redo());
    let n = &doc.data.model.notes[62];
    assert_eq!(n.get(0).unwrap().start_tick, 400);
    assert_eq!(n.get(0).unwrap().end_tick, 500);
}

/// 回归：同 key 原地移动路径必须与 for_each_selected 的命中判定一致
///（rects 的 tick/key/track 范围 + 属性筛选），且移动后桶内保持有序。
#[test]
fn operational_undo_actions_emit_gpu_note_deltas() {
    // 增量前后列表是各自独立的集合，按 key/选择遍历顺序可能不同，比较时排序。
    let starts = |notes: &[(yinhe_types::Note, u8)]| {
        let mut v: Vec<u32> = notes.iter().map(|(n, _)| n.start_tick).collect();
        v.sort_unstable();
        v
    };
    let ends = |notes: &[(yinhe_types::Note, u8)]| {
        let mut v: Vec<u32> = notes.iter().map(|(n, _)| n.end_tick).collect();
        v.sort_unstable();
        v
    };
    // MoveNotes：前进/撤销/重做都要产出 GPU 可消费的旧→新音符增量。
    let mut doc = make_doc_with_notes();
    doc.edit
        .selected
        .add_rect_track(100, 501, 60, 64, 0, u16::MAX);
    let action = doc.move_selected_notes(300, 2).expect("move 应成功");
    assert!(matches!(action, UndoAction::MoveNotes { .. }));
    assert_eq!(doc.data.pending_gpu_note_deltas.len(), 1);
    let forward = &doc.data.pending_gpu_note_deltas[0];
    assert_eq!(forward.before.len(), 2);
    assert_eq!(forward.after.len(), 2);
    assert_eq!(starts(&forward.before), vec![100, 400]);
    assert_eq!(starts(&forward.after), vec![400, 700]);
    doc.push_undo(action, "move", doc.capture_snapshot());
    assert_eq!(
        doc.data.pending_gpu_note_deltas.len(),
        1,
        "push_undo 不应重复收集操作式 delta"
    );
    doc.data.pending_gpu_note_deltas.clear();
    let effect = doc.undo_with_sync();
    assert!(
        effect.changed && effect.notes_only,
        "操作式 MoveNotes Undo 应走桌面轻量 notes 同步"
    );
    assert_eq!(doc.data.pending_gpu_note_deltas.len(), 1);
    let backward = &doc.data.pending_gpu_note_deltas[0];
    assert_eq!(starts(&backward.before), vec![400, 700]);
    assert_eq!(starts(&backward.after), vec![100, 400]);
    doc.data.pending_gpu_note_deltas.clear();
    let effect = doc.redo_with_sync();
    assert!(
        effect.changed && effect.notes_only,
        "操作式 MoveNotes Redo 应走桌面轻量 notes 同步"
    );
    assert_eq!(doc.data.pending_gpu_note_deltas.len(), 1);
    let again = &doc.data.pending_gpu_note_deltas[0];
    assert_eq!(starts(&again.before), vec![100, 400]);
    assert_eq!(starts(&again.after), vec![400, 700]);

    // ResizeNotes：快速路径同样记录单边拉伸增量。
    let mut doc = make_doc_with_notes();
    doc.edit
        .selected
        .add_rect_track(100, 501, 60, 64, 0, u16::MAX);
    let action = doc
        .resize_selected_notes(crate::edit_state::ResizeSide::Right, 50)
        .expect("resize 应成功");
    assert!(matches!(action, UndoAction::ResizeNotes { .. }));
    assert_eq!(doc.data.pending_gpu_note_deltas.len(), 1);
    assert_eq!(
        ends(&doc.data.pending_gpu_note_deltas[0].before),
        vec![200, 500]
    );
    assert_eq!(
        ends(&doc.data.pending_gpu_note_deltas[0].after),
        vec![250, 550]
    );
    doc.push_undo(action, "resize", doc.capture_snapshot());
    doc.data.pending_gpu_note_deltas.clear();
    let effect = doc.undo_with_sync();
    assert!(
        effect.changed && effect.notes_only,
        "操作式 ResizeNotes Undo 应走桌面轻量 notes 同步"
    );
    assert_eq!(doc.data.pending_gpu_note_deltas.len(), 1);
    assert_eq!(
        ends(&doc.data.pending_gpu_note_deltas[0].before),
        vec![250, 550]
    );
    assert_eq!(
        ends(&doc.data.pending_gpu_note_deltas[0].after),
        vec![200, 500]
    );

    // FlipNotes：自逆翻转也要记录增量。
    let mut doc = make_doc_with_notes();
    doc.edit
        .selected
        .add_rect_track(100, 501, 60, 64, 0, u16::MAX);
    let action = doc
        .flip_selected_notes(FlipAxis::Horizontal)
        .expect("flip 应成功");
    assert!(matches!(action, UndoAction::FlipNotes { .. }));
    assert_eq!(doc.data.pending_gpu_note_deltas.len(), 1);
    assert_eq!(
        starts(&doc.data.pending_gpu_note_deltas[0].before),
        vec![100, 400]
    );
    assert_eq!(
        starts(&doc.data.pending_gpu_note_deltas[0].after),
        vec![101, 401]
    );
    doc.push_undo(action, "flip", doc.capture_snapshot());
    doc.data.pending_gpu_note_deltas.clear();
    let effect = doc.undo_with_sync();
    assert!(
        effect.changed && effect.notes_only,
        "操作式 FlipNotes Undo 应走桌面轻量 notes 同步"
    );
    assert_eq!(doc.data.pending_gpu_note_deltas.len(), 1);
    assert_eq!(
        starts(&doc.data.pending_gpu_note_deltas[0].before),
        vec![101, 401]
    );
    assert_eq!(
        starts(&doc.data.pending_gpu_note_deltas[0].after),
        vec![100, 400]
    );
}

#[test]
fn move_notes_in_place_respects_rects_and_filter() {
    let mut doc = make_doc_with_notes();
    // 只覆盖 key 60 音符（tick 100-200），key 64（tick 400-500）在范围外。
    doc.edit
        .selected
        .add_rect_track(0, 300, 60, 60, 0, u16::MAX);
    let action = doc.move_selected_notes(50, 0).expect("move 应成功");
    assert!(matches!(action, UndoAction::MoveNotes { .. }));
    doc.push_undo(action, "move-rect", doc.capture_snapshot());

    assert_eq!(doc.data.model.notes[60].get(0).unwrap().start_tick, 150);
    assert_eq!(doc.data.model.notes[60].get(0).unwrap().end_tick, 250);
    assert_eq!(
        doc.data.model.notes[64].get(0).unwrap().start_tick,
        400,
        "范围外的 key 64 不应被移动"
    );
    assert!(doc.data.model.notes[60].is_sorted(), "移动后桶内应有序");

    assert!(doc.undo());
    assert_eq!(doc.data.model.notes[60].get(0).unwrap().start_tick, 100);
    assert!(doc.redo());
    assert_eq!(doc.data.model.notes[60].get(0).unwrap().start_tick, 150);
}

/// 回归：属性筛选（velocity）在原地路径生效。
#[test]
fn move_notes_in_place_respects_velocity_filter() {
    let mut doc = make_doc_with_notes();
    doc.edit
        .selected
        .add_rect_track(0, 1000, 0, 255, 0, u16::MAX);
    doc.edit.selected.filter.velocity = Some((95, 127));
    let action = doc.move_selected_notes(50, 0).expect("move 应成功");
    assert!(matches!(action, UndoAction::MoveNotes { .. }));
    doc.push_undo(action, "move-filter", doc.capture_snapshot());

    assert_eq!(doc.data.model.notes[60].get(0).unwrap().start_tick, 150);
    assert_eq!(
        doc.data.model.notes[64].get(0).unwrap().start_tick,
        400,
        "vel=90 不满足筛选，不应被移动"
    );

    assert!(doc.undo());
    assert_eq!(doc.data.model.notes[60].get(0).unwrap().start_tick, 100);
}

#[test]
fn move_notes_clamp_falls_back_to_snapshot() {
    let mut doc = make_doc_with_notes();
    doc.edit
        .selected
        .add_rect_track(100, 501, 60, 64, 0, u16::MAX);
    // 左移 300：tick 100 的音符触发 clamp 0（100-300 < 0），不可逆 → 回退副本制。
    let action = doc.move_selected_notes(-300, 0).expect("move 应成功");
    assert!(
        matches!(action, UndoAction::Notes(_)),
        "clamp 移动必须回退副本制"
    );
    // 副本制 round-trip 依然精确。
    doc.push_undo(action, "move-clamp", doc.capture_snapshot());
    assert!(doc.undo());
    assert_eq!(doc.data.model.notes[60].get(0).unwrap().start_tick, 100);
    assert!(doc.redo());
    assert_eq!(doc.data.model.notes[60].get(0).unwrap().start_tick, 0);
}

#[test]
fn transpose_uses_operational_undo_and_roundtrips() {
    let mut doc = make_doc_with_notes();
    doc.edit
        .selected
        .add_rect_track(100, 501, 60, 64, 0, u16::MAX);
    let action = doc.transpose_selected(12).expect("transpose 应成功");
    assert!(
        matches!(action, UndoAction::MoveNotes { .. }),
        "无 clamp transpose 应为 MoveNotes"
    );
    doc.push_undo(action, "transpose", doc.capture_snapshot());
    assert!(doc.undo());
    assert_eq!(doc.data.model.notes[60].get(0).unwrap().start_tick, 100);
    assert!(doc.redo());
    assert_eq!(doc.data.model.notes[72].get(0).unwrap().start_tick, 100);
}

#[test]
fn transpose_clamp_falls_back_to_snapshot() {
    let mut doc = make_doc_with_notes();
    doc.edit
        .selected
        .add_rect_track(100, 501, 60, 64, 0, u16::MAX);
    // transpose 接口是 i8 半音（±127），够不到 MAX_KEY=255 上界，
    // 改走下边界：key 60 下移 127 → -67 超出 0 → clamp → 回退副本制。
    let action = doc.transpose_selected(-127).expect("transpose 应成功");
    assert!(
        matches!(action, UndoAction::Notes(_)),
        "clamp transpose 必须回退副本制"
    );
}

#[test]
fn flip_horizontal_roundtrips_operationally() {
    let mut doc = make_doc_with_notes();
    doc.edit
        .selected
        .add_rect_track(100, 501, 60, 64, 0, u16::MAX);
    let action = doc
        .flip_selected_notes(FlipAxis::Horizontal)
        .expect("flip 应成功");
    // 两个音符 end(200/500) <= t1(501) → flip_safe → 操作式。
    assert!(
        matches!(action, UndoAction::FlipNotes { .. }),
        "选框内音符 flip 应为 FlipNotes"
    );
    doc.push_undo(action, "flip-h", doc.capture_snapshot());
    assert!(doc.undo());
    let n = &doc.data.model.notes[60];
    assert_eq!(n.get(0).unwrap().start_tick, 100);
    assert_eq!(n.get(0).unwrap().end_tick, 200);
    assert!(doc.redo());
    let n = &doc.data.model.notes[60];
    assert_eq!(n.get(0).unwrap().start_tick, 401);
    assert_eq!(n.get(0).unwrap().end_tick, 501);
}

#[test]
fn flip_overflow_falls_back_to_snapshot() {
    let mut doc = make_doc_with_notes();
    // 音符 (100,200) 和 (400,500)：选区覆盖两个，t1=401 → (400,500) 的
    // end_tick=500 跨出选框 → 镜像触发 clamp，回退副本制。
    doc.edit
        .selected
        .add_rect_track(100, 401, 60, 64, 0, u16::MAX);
    let action = doc
        .flip_selected_notes(FlipAxis::Horizontal)
        .expect("flip 应成功");
    assert!(
        matches!(action, UndoAction::Notes(_)),
        "跨选框 flip 必须回退副本制"
    );
}

#[test]
fn flip_vertical_roundtrips_operationally() {
    let mut doc = make_doc_with_notes();
    doc.edit
        .selected
        .add_rect_track(100, 501, 60, 64, 0, u16::MAX);
    let action = doc
        .flip_selected_notes(FlipAxis::Vertical)
        .expect("flip 应成功");
    assert!(
        matches!(action, UndoAction::FlipNotes { .. }),
        "垂直 flip 应为 FlipNotes"
    );
    doc.push_undo(action, "flip-v", doc.capture_snapshot());
    assert!(doc.undo());
    assert_eq!(doc.data.model.notes[60].get(0).unwrap().start_tick, 100);
    assert!(doc.redo());
    assert_eq!(doc.data.model.notes[64].get(0).unwrap().start_tick, 100);
}

#[test]
fn region_create_update_delete_undo_redo_roundtrips() {
    let mut doc = make_doc("a");
    let geometry = Region::swept_line((0.0, 60.0), (480.0, 64.0), 120.0);
    let (id, create) = doc
        .create_region(0, geometry.clone(), Vec::new(), 88)
        .expect("创建区域");
    let label = "region-create";
    doc.push_undo(create, label, doc.capture_snapshot());
    assert_eq!(doc.region(id).unwrap().velocity, 88);
    assert!(doc.undo());
    assert!(doc.region(id).is_none(), "撤销创建应移除区域");
    assert!(doc.redo());
    assert_eq!(doc.region(id).unwrap().id, id, "重做恢复原 RegionId");

    let mut moved = geometry.clone();
    moved.translate(240.0, 0.0);
    let update = doc
        .update_region_geometry(id, moved.clone(), Vec::new())
        .expect("更新几何");
    doc.push_undo(update, "region-update", doc.capture_snapshot());
    assert_eq!(doc.region(id).unwrap().geometry, moved);
    assert!(doc.undo());
    assert_eq!(
        doc.region(id).unwrap().geometry,
        geometry,
        "撤销更新恢复旧几何"
    );
    assert!(doc.redo());
    assert_eq!(doc.region(id).unwrap().geometry, moved);

    let remove = doc.remove_region(id).expect("删除区域");
    doc.push_undo(remove, "region-delete", doc.capture_snapshot());
    assert!(doc.region(id).is_none());
    assert!(doc.undo());
    assert_eq!(
        doc.region(id).unwrap().geometry,
        moved,
        "撤销删除恢复区域与几何"
    );
    assert_eq!(doc.region(id).unwrap().velocity, 88);
    assert!(doc.redo());
    assert!(doc.region(id).is_none());
}

#[test]
fn region_create_marks_document_dirty_and_undo_is_clean() {
    let mut doc = make_doc("a");
    doc.mark_saved();
    assert!(!doc.is_dirty());
    let geometry = Region::swept_line((0.0, 60.0), (480.0, 64.0), 120.0);
    let (_id, action) = doc.create_region(0, geometry, Vec::new(), 100).unwrap();
    doc.push_undo(action, "region", doc.capture_snapshot());
    assert!(doc.is_dirty());
    assert!(doc.undo());
    assert!(!doc.is_dirty(), "撤销回到保存点应干净");
}

fn push_rename(doc: &mut Document, old: &str, new: &str) {
    doc.history.push(UndoEntry {
        action: UndoAction::TrackName {
            track_idx: 0,
            old: old.into(),
            new: new.into(),
        },
        label: "rename".to_string(),
        snapshot: EditSnapshot::default(),
    });
}

#[test]
fn dirty_is_not_lost_when_undo_stack_evicts_oldest() {
    let mut doc = make_doc("a");
    for _ in 0..MAX_DEPTH {
        push_rename(&mut doc, "a", "b");
    }
    assert_eq!(doc.history.past_len(), MAX_DEPTH);
    doc.mark_saved();
    assert!(!doc.is_dirty());

    // 栈已满：这次 push 会淘汰最旧条目，长度仍是 MAX_DEPTH。
    push_rename(&mut doc, "b", "c");
    assert_eq!(doc.history.past_len(), MAX_DEPTH);
    assert!(doc.is_dirty(), "栈满淘汰后新编辑必须仍为脏");
}

#[test]
fn undo_back_to_saved_marker_is_clean() {
    let mut doc = make_doc("a");
    push_rename(&mut doc, "a", "b");
    push_rename(&mut doc, "b", "c");
    doc.mark_saved();
    assert!(!doc.is_dirty());

    push_rename(&mut doc, "c", "d");
    assert!(doc.is_dirty());

    assert!(doc.undo());
    assert!(!doc.is_dirty(), "undo 回保存点应恢复干净");
    assert!(doc.undo());
    assert!(doc.is_dirty(), "继续 undo 越过保存点应再次变脏");
}

#[test]
fn async_save_marker_does_not_swallow_later_edits() {
    let mut doc = make_doc("a");
    push_rename(&mut doc, "a", "b");
    let marker = doc.undo_marker();

    // 保存进行期间又改了一次。
    push_rename(&mut doc, "b", "c");

    // 保存完成：按发起时的 marker 标记，保存期间的新编辑保持 dirty。
    doc.mark_saved_at(marker, doc.mixer_revision);
    assert!(doc.is_dirty());
}

#[test]
fn mixer_edit_during_async_save_keeps_dirty() {
    let mut doc = make_doc("a");
    let rev = doc.mixer_revision;
    doc.mark_saved_at(doc.undo_marker(), rev);
    assert!(!doc.mixer_dirty);

    // 保存进行期间改了混音台。
    doc.mark_mixer_dirty();
    assert!(doc.mixer_dirty);
    let rev_after_edit = doc.mixer_revision;

    // 旧快照完成：不能把这次修改误标为已保存。
    doc.mark_saved_at(doc.undo_marker(), rev);
    assert!(doc.mixer_dirty);

    // 新快照完成：清脏。
    doc.mark_saved_at(doc.undo_marker(), rev_after_edit);
    assert!(!doc.mixer_dirty);
}

#[test]
fn ppq_rescale_undo_redo_scales_selection_and_cursor() {
    let mut doc = make_doc("a");
    let old = doc.data.model.meta.ppq;
    let new = old * 2;

    doc.edit.selected.add_rect_track(100, 200, 60, 60, 0, 0);
    doc.edit.cursor_tick = Some(150.0);
    doc.edit.playback.set_loop_range(100, 200);
    let snapshot = doc.capture_snapshot();

    // 模拟异步 rescale 完成：模型 + 编辑态一起缩放，再推 undo。
    std::sync::Arc::make_mut(&mut doc.data.model).rescale_ppq(new);
    doc.rescale_edit_ticks(old, new);
    doc.push_undo(
        UndoAction::ProjectPpq {
            old,
            new,
            rescale: true,
        },
        "ppq",
        snapshot,
    );

    assert_eq!(doc.data.model.meta.ppq, new);
    assert_eq!(doc.edit.selected.rects[0].0, 200);
    assert_eq!(doc.edit.cursor_tick, Some(300.0));
    assert_eq!(doc.edit.playback.loop_range(), (200, 400));

    assert!(doc.undo());
    assert_eq!(doc.data.model.meta.ppq, old);
    assert_eq!(doc.edit.selected.rects[0].0, 100, "选框随 undo 缩回");
    assert_eq!(doc.edit.cursor_tick, Some(150.0), "光标随 undo 缩回");
    assert_eq!(doc.edit.playback.loop_range(), (100, 200));

    assert!(doc.redo());
    assert_eq!(doc.data.model.meta.ppq, new);
    assert_eq!(doc.edit.selected.rects[0].0, 200, "redo 后选框再次放大");
    assert_eq!(doc.edit.cursor_tick, Some(300.0));
    assert_eq!(doc.edit.playback.loop_range(), (200, 400));
}

#[test]
fn track_mute_undo_redo_restores_overrides() {
    use crate::document::TrackOverride;

    let mut doc = make_doc("a");
    doc.edit.track_overrides = vec![TrackOverride::default(), TrackOverride::default()];
    let before = vec![
        TrackOverride {
            muted: false,
            solo: false,
        },
        TrackOverride {
            muted: false,
            solo: false,
        },
    ];
    let after = vec![
        TrackOverride {
            muted: false,
            solo: false,
        },
        TrackOverride {
            muted: true,
            solo: false,
        },
    ];
    doc.edit.track_overrides = after.clone();

    let action = UndoAction::TrackMute {
        before: before.clone(),
        after: after.clone(),
    };
    let reversed = action.reversed();
    reversed.redo(&mut doc);
    assert_eq!(doc.edit.track_overrides, before, "undo 恢复手势前状态");
    let again = UndoAction::TrackMute {
        before: before.clone(),
        after: after.clone(),
    };
    again.redo(&mut doc);
    assert_eq!(doc.edit.track_overrides, after, "redo 恢复手势后状态");
}

#[test]
fn undo_redo_note_delta_touches_only_hit_chunk_and_no_stats_rescan() {
    let total = 150_000u32;
    let mut model = YinModel {
        tracks: vec![Arc::new(TrackData::new(0, 0))],
        ..Default::default()
    };
    let notes: Vec<NoteEvent> = (0..total)
        .map(|i| NoteEvent {
            id: 0,
            start_tick: i * 2,
            end_tick: i * 2 + 10,
            key: 60,
            velocity: 100,
        })
        .collect();
    model.load_track_notes(vec![notes]);
    model.rebuild();
    let mut doc = make_doc("large");
    doc.data = crate::project_data::ProjectData::new(
        Arc::new(model),
        Default::default(),
        Default::default(),
    );
    assert_eq!(doc.data.model.notes[60].chunk_data_ptrs().len(), 3);

    let picks: Vec<(u32, u32)> = {
        let bucket = &doc.data.model.notes[60];
        (70_000..70_003)
            .map(|idx| {
                let note = bucket.get(idx).expect("测试桶应有目标音符");
                (note.id, note.start_tick)
            })
            .collect()
    };
    let mut selection = Selection::default();
    for &(_, tick) in &picks {
        selection.add_rect_track(tick, tick + 1, 60, 60, 0, u16::MAX);
    }
    selection.set_members(picks.iter().map(|&(id, _)| id));
    doc.edit.selected = selection;
    let snapshot = doc.capture_snapshot();
    let action = doc.delete_selected().expect("应删掉 3 个音符");
    doc.push_undo(action, "delete", snapshot);
    doc.data.bump_revision();
    assert_eq!(doc.data.model.note_count, total - 3);

    let shared_before_undo = doc.data.model.clone();
    let ptrs_before_undo = shared_before_undo.notes[60].chunk_data_ptrs();
    assert!(doc.undo());
    assert_eq!(doc.data.model.note_count, total);
    assert_eq!(
        doc.data.model.stats_rescan_notes, 0,
        "Undo 不应重扫整桶轨道统计"
    );
    let ptrs_after_undo = doc.data.model.notes[60].chunk_data_ptrs();
    assert_eq!(ptrs_after_undo[0], ptrs_before_undo[0], "未命中块应复用");
    assert_ne!(ptrs_after_undo[1], ptrs_before_undo[1], "命中块应复制");
    assert_eq!(ptrs_after_undo[2], ptrs_before_undo[2], "未命中块应复用");
    let restored_ids: Vec<u32> = doc.data.model.notes[60]
        .range(140_000, 140_006)
        .map(|n| n.id)
        .collect();
    for &(id, _) in &picks {
        assert!(restored_ids.contains(&id));
    }

    let shared_before_redo = doc.data.model.clone();
    let ptrs_before_redo = shared_before_redo.notes[60].chunk_data_ptrs();
    assert!(doc.redo());
    assert_eq!(doc.data.model.note_count, total - 3);
    assert_eq!(
        doc.data.model.stats_rescan_notes, 0,
        "Redo 不应重扫整桶轨道统计"
    );
    let ptrs_after_redo = doc.data.model.notes[60].chunk_data_ptrs();
    assert_eq!(ptrs_after_redo[0], ptrs_before_redo[0], "未命中块应复用");
    assert_ne!(ptrs_after_redo[1], ptrs_before_redo[1], "命中块应复制");
    assert_eq!(ptrs_after_redo[2], ptrs_before_redo[2], "未命中块应复用");
    assert!(
        doc.data.model.notes[60]
            .iter()
            .all(|n| !picks.iter().any(|&(id, _)| id == n.id))
    );
}

#[test]
fn history_sync_classification_matches_applied_actions() {
    use crate::history::{NoteDelta, action_is_notes_only};

    assert!(action_is_notes_only(&UndoAction::MoveNotesRows {
        selection: Selection::default(),
        delta_ticks: 1,
        layout: yinhe_types::PitchLayout::new(
            128,
            yinhe_types::WorkingScale::C_MAJOR,
            yinhe_types::ScaleViewMode::Scale,
        ),
        delta_rows: 1,
    }));

    let mut doc = make_doc("a");
    doc.history.push(UndoEntry {
        action: UndoAction::Notes(NoteDelta {
            before: Vec::new(),
            after: Vec::new(),
        }),
        label: "notes".into(),
        snapshot: EditSnapshot::default(),
    });
    let effect = doc.undo_with_sync();
    assert!(
        effect.changed && effect.notes_only,
        "纯音符 undo 应走轻量同步"
    );
    let effect = doc.redo_with_sync();
    assert!(
        effect.changed && effect.notes_only,
        "纯音符 redo 应走轻量同步"
    );
    let effect = doc.jump_history_to_with_sync(0);
    assert!(
        effect.changed && effect.notes_only,
        "纯音符历史跳转应走轻量同步"
    );
    let effect = doc.jump_history_to_with_sync(1);
    assert!(effect.changed && effect.notes_only);

    doc.history.push(UndoEntry {
        action: UndoAction::TrackName {
            track_idx: 0,
            old: "a".into(),
            new: "b".into(),
        },
        label: "rename".into(),
        snapshot: EditSnapshot::default(),
    });
    let effect = doc.undo_with_sync();
    assert!(
        effect.changed && !effect.notes_only,
        "轨道名等非音符操作必须保留完整同步"
    );
    let effect = doc.redo_with_sync();
    assert!(effect.changed && !effect.notes_only);
    let effect = doc.jump_history_to_with_sync(0);
    assert!(
        effect.changed && !effect.notes_only,
        "历史跳转经过非音符操作时不得降级为 notes-only"
    );
}
