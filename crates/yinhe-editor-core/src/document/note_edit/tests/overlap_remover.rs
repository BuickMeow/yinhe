use super::*;
use yinhe_core::{OrGrouping, OrMode, OrOptions, OrPriority};
use yinhe_types::Note;

fn opts(mode: OrMode) -> OrOptions {
    OrOptions {
        mode,
        ..OrOptions::default()
    }
}

#[test]
fn exact_duplicate_removes_only_identical_notes() {
    let mut doc = make_doc_with_note(); // k60 [100,200) vel100
    doc.add_note(0, ev(100, 200, 60)); // 完全相同
    doc.add_note(
        0,
        NoteEvent {
            id: 0,
            start_tick: 100,
            end_tick: 200,
            key: 60,
            velocity: 90,
        },
    ); // 力度不同保留
    let snap = doc.capture_snapshot();
    let stats = doc.analyze_overlap_removal(opts(OrMode::ExactDuplicate));
    assert_eq!(stats.original, 3);
    assert_eq!(stats.removed, 1);
    assert_eq!(stats.modified, 0);
    assert_eq!(stats.added, 0);
    assert_eq!(stats.after, 2);

    let action = doc
        .overlap_removal(opts(OrMode::ExactDuplicate))
        .expect("应删一条重复");
    assert_eq!(doc.data.model.notes[60].len(), 2);
    doc.push_undo(action, "or", snap);
    assert!(doc.undo());
    assert_eq!(doc.data.model.notes[60].len(), 3);
    assert!(doc.redo());
    assert_eq!(doc.data.model.notes[60].len(), 2);
    assert!(doc.data.model.notes[60].is_sorted());
}

#[test]
fn remove_covered_keeps_outer_and_touching() {
    let mut doc = make_doc_with_note(); // [100,200)
    doc.add_note(0, ev(120, 180, 60)); // 内部被覆盖
    doc.add_note(0, ev(200, 300, 60)); // 首尾相接保留
    let action = doc
        .overlap_removal(opts(OrMode::RemoveCovered))
        .expect("应删内部");
    assert_eq!(doc.data.model.notes[60].len(), 2);
    let spans: Vec<(u32, u32)> = doc.data.model.notes[60]
        .iter()
        .map(|n| (n.start_tick, n.end_tick))
        .collect();
    assert_eq!(spans, vec![(100, 200), (200, 300)]);
    assert!(matches!(action, UndoAction::Notes(_)));
}

#[test]
fn trim_to_next_truncates_and_preserves_nested_tail_roundtrip() {
    let mut doc = make_doc_with_note(); // [100,200) 长音
    doc.add_note(0, ev(120, 150, 60)); // 嵌套内部音符
    let long_id = doc.data.model.notes[60]
        .iter()
        .find(|n| n.start_tick == 100)
        .unwrap()
        .id;
    let inner_before = doc.data.model.notes[60]
        .iter()
        .find(|n| n.start_tick == 120)
        .unwrap()
        .id;
    let snap = doc.capture_snapshot();
    let stats = doc.analyze_overlap_removal(opts(OrMode::TrimToNext));
    assert_eq!(stats.original, 2);
    assert_eq!(stats.removed, 0);
    assert_eq!(stats.modified, 1);
    assert_eq!(stats.added, 1);
    assert_eq!(stats.after, 3);

    let action = doc
        .overlap_removal(opts(OrMode::TrimToNext))
        .expect("应截断并补尾");
    let spans: Vec<(u32, u32)> = doc.data.model.notes[60]
        .iter()
        .map(|n| (n.start_tick, n.end_tick))
        .collect();
    assert_eq!(spans, vec![(100, 120), (120, 150), (150, 200)]);
    // 原长音保留 id，补充的尾部使用新 id 且继承源属性。
    let first = doc.data.model.notes[60][0];
    let tail = doc.data.model.notes[60][2];
    assert_eq!(first.id, long_id);
    assert_ne!(tail.id, long_id);
    assert_ne!(tail.id, inner_before);
    assert_eq!(tail.velocity, 100);
    assert_eq!(tail.track, 0);

    doc.push_undo(action, "or", snap);
    assert!(doc.undo(), "undo 应还原截断与尾部");
    let restored: Vec<(u32, u32)> = doc.data.model.notes[60]
        .iter()
        .map(|n| (n.start_tick, n.end_tick))
        .collect();
    assert_eq!(restored, vec![(100, 200), (120, 150)]);
    assert!(doc.redo(), "redo 应重现截断与尾部");
    let redone: Vec<(u32, u32)> = doc.data.model.notes[60]
        .iter()
        .map(|n| (n.start_tick, n.end_tick))
        .collect();
    assert_eq!(redone, vec![(100, 120), (120, 150), (150, 200)]);
}

#[test]
fn merge_overlaps_unions_intervals_without_joining_touching() {
    let mut doc = make_doc_with_note(); // [100,200)
    doc.add_note(0, ev(150, 260, 60));
    doc.add_note(0, ev(260, 300, 60));
    let action = doc
        .overlap_removal(opts(OrMode::MergeOverlaps))
        .expect("应合并重叠");
    let spans: Vec<(u32, u32)> = doc.data.model.notes[60]
        .iter()
        .map(|n| (n.start_tick, n.end_tick))
        .collect();
    assert_eq!(spans, vec![(100, 260), (260, 300)]);
    assert!(
        matches!(action, UndoAction::Notes(delta) if delta.before.len() == 2 && delta.after.len() == 1)
    );
}

fn make_shared_channel_doc() -> Document {
    let mut doc = make_doc_tracks(2);
    doc.add_note(1, ev(100, 200, 60)); // 跨轨同起止/力度
    // 让两条轨共享同一端口/通道。
    let model = Arc::make_mut(&mut doc.data.model);
    let t1 = Arc::make_mut(&mut model.tracks[1]);
    t1.port = 0;
    t1.channel = 0;
    doc
}

#[test]
fn grouping_same_track_vs_port_channel_vs_all_tracks() {
    let base = OrOptions {
        mode: OrMode::ExactDuplicate,
        grouping: OrGrouping::SameTrack,
        priority: OrPriority::OriginalOrder,
    };
    let mut same_track = make_shared_channel_doc();
    assert!(
        same_track.overlap_removal(base).is_none(),
        "同轨分组不得跨轨删除"
    );
    let mut port_channel = make_shared_channel_doc();
    assert!(
        port_channel
            .overlap_removal(OrOptions {
                grouping: OrGrouping::PortChannel,
                ..base
            })
            .is_some(),
        "同端口/通道跨轨重复应删除"
    );
    let mut all_tracks = make_shared_channel_doc();
    assert!(
        all_tracks
            .overlap_removal(OrOptions {
                grouping: OrGrouping::AllTracks,
                ..base
            })
            .is_some(),
        "所有轨道分组应删除重复"
    );
}

#[test]
fn priority_max_velocity_keeps_louder_merged_base() {
    let mut doc = make_doc_with_note(); // vel 100 [100,200)
    doc.add_note(
        0,
        NoteEvent {
            id: 0,
            start_tick: 150,
            end_tick: 180,
            key: 60,
            velocity: 120,
        },
    );
    let action = doc
        .overlap_removal(OrOptions {
            mode: OrMode::MergeOverlaps,
            priority: OrPriority::MaxVelocity,
            ..Default::default()
        })
        .expect("应合并");
    let merged = doc.data.model.notes[60][0];
    assert_eq!(merged.velocity, 120);
    assert_eq!((merged.start_tick, merged.end_tick), (100, 200));
    match action {
        UndoAction::Notes(delta) => {
            assert_eq!(delta.after[0].0.velocity, 120);
        }
        other => panic!("期望 Notes，实际 {other:?}"),
    }
}

#[test]
fn no_changes_returns_none_without_revision_bump() {
    let mut doc = make_doc_with_note();
    let rev = doc.data.revision;
    assert!(doc.overlap_removal(opts(OrMode::ExactDuplicate)).is_none());
    assert_eq!(doc.data.revision, rev);
    let stats = doc.analyze_overlap_removal(opts(OrMode::ExactDuplicate));
    assert_eq!(stats.original, 1);
    assert_eq!(stats.after, 1);
    assert_eq!(stats.removed + stats.modified + stats.added, 0);
}

#[test]
fn selection_filter_does_not_restrict_global_or() {
    let mut doc = make_doc_with_note(); // [100,200)
    doc.add_note(0, ev(100, 200, 60)); // duplicate outside selection
    doc.add_note(0, ev(500, 600, 62));
    doc.add_note(0, ev(500, 600, 62));
    doc.edit.selected.clear();
    doc.edit.selected.add_rect_track(0, 150, 60, 60, 0, 0); // 只框开头
    doc.overlap_removal(opts(OrMode::ExactDuplicate))
        .expect("全曲去重");
    assert_eq!(doc.data.model.notes[60].len(), 1);
    assert_eq!(doc.data.model.notes[62].len(), 1, "框外重复也应处理");
}

#[test]
fn analyze_matches_apply_for_all_modes() {
    for mode in [
        OrMode::ExactDuplicate,
        OrMode::RemoveCovered,
        OrMode::TrimToNext,
        OrMode::MergeOverlaps,
    ] {
        let mut doc = make_doc_with_note(); // [100,200)
        doc.add_note(0, ev(100, 200, 60));
        doc.add_note(0, ev(150, 260, 60));
        doc.add_note(0, ev(300, 400, 60));
        let before = doc.analyze_overlap_removal(opts(mode));
        let action = doc.overlap_removal(opts(mode));
        if before.removed + before.modified + before.added == 0 {
            assert!(action.is_none(), "mode {mode:?} 无变化");
        } else {
            assert!(action.is_some(), "mode {mode:?} 应产生动作");
        }
        let after_len: usize = doc.data.model.notes.iter().map(|b| b.len()).sum();
        assert_eq!(
            after_len as u64, before.after,
            "mode {mode:?} 统计应与实际结果一致"
        );
        let notes: Vec<Note> = doc.data.model.notes[60].iter().copied().collect();
        assert!(notes.windows(2).all(|w| w[0].start_tick <= w[1].start_tick));
    }
}
