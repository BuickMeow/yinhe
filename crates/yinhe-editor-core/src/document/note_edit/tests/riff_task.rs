use super::*;

use crate::document::note_edit::{RepeatExtentParams, riff_ghost_notes_in_window};

fn riff_params(
    sel_start: i64,
    sel_end: i64,
    extent_ticks: i64,
    key_start: i64,
    key_end: i64,
    extent_keys: i64,
) -> RepeatExtentParams {
    RepeatExtentParams {
        sel_start,
        sel_end,
        extent_ticks,
        key_start,
        key_end,
        extent_keys,
    }
}

fn all_note_tuples(doc: &Document) -> Vec<(u32, u32, u8, u16, u8)> {
    let mut out = Vec::new();
    for key in 0..yinhe_types::KEY_COUNT {
        for n in doc.data.model.notes[key].iter() {
            out.push((n.start_tick, n.end_tick, key as u8, n.track, n.velocity));
        }
    }
    out.sort();
    out
}

fn ghost_tuples(mut ghosts: Vec<(u32, u32, u8, u16, u8)>) -> Vec<(u32, u32, u8, u16, u8)> {
    ghosts.sort();
    ghosts
}

#[test]
fn riff_stats_and_ghost_match_commit_without_clip_and_with_tail() {
    let mut doc = make_doc_with_note(); // k60 [100,200)
    let params = riff_params(100, 200, 200, 60, 61, 0);
    let stats = doc.repeat_keys_extent_stats(&doc.edit.selected, params, false);
    assert_eq!(stats.added_notes, 2);
    assert_eq!(stats.added_regions, 0);
    let originals = doc.editable_selected_notes();
    let ghosts = riff_ghost_notes_in_window(
        &doc.data.model,
        false,
        &originals,
        100,
        params,
        60,
        60,
        0,
        500,
    );
    assert_eq!(ghosts.len(), 2, "预览副本应精确命中窗口且不含原件");
    let before = doc.capture_snapshot();
    let action = doc
        .repeat_selected_keys_extent(100, 200, 200, 60, 61, 0)
        .unwrap();
    let after = match &action {
        UndoAction::Notes(delta) => delta.after.clone(),
        other => panic!("期望 Notes，实际 {other:?}"),
    };
    assert_eq!(after.len(), stats.added_notes as usize);
    assert_eq!(
        ghost_tuples(ghosts),
        ghost_tuples(
            after
                .iter()
                .map(|(n, k)| (n.start_tick, n.end_tick, *k, n.track, n.velocity))
                .collect()
        )
    );
    assert_eq!(
        all_note_tuples(&doc),
        vec![
            (100, 200, 60, 0, 100),
            (200, 300, 60, 0, 100),
            (300, 400, 60, 0, 100)
        ],
        "原件 + 2 次 = 3 份且无裁剪"
    );
    doc.push_undo(action, "riff", before);
    assert!(doc.undo());
    assert_eq!(all_note_tuples(&doc), vec![(100, 200, 60, 0, 100)]);

    // 部分尾段：延伸 150 = 完整 100 + 尾段 50（按源窗口裁剪为 50 tick）。
    let mut doc = make_doc_with_note();
    let partial = riff_params(100, 200, 150, 60, 61, 0);
    let stats = doc.repeat_keys_extent_stats(&doc.edit.selected, partial, false);
    assert_eq!(stats.added_notes, 2);
    let originals = doc.editable_selected_notes();
    let ghosts = riff_ghost_notes_in_window(
        &doc.data.model,
        false,
        &originals,
        100,
        partial,
        60,
        60,
        300,
        350,
    );
    assert_eq!(
        ghost_tuples(ghosts),
        vec![(300, 350, 60, 0, 100)],
        "窗口内只显示尾段副本"
    );
    let action = doc
        .repeat_selected_keys_extent(100, 200, 150, 60, 61, 0)
        .unwrap();
    let after = match action {
        UndoAction::Notes(delta) => delta.after,
        other => panic!("期望 Notes，实际 {other:?}"),
    };
    assert_eq!(after.len(), 2);
    assert_eq!(
        all_note_tuples(&doc),
        vec![
            (100, 200, 60, 0, 100),
            (200, 300, 60, 0, 100),
            (300, 350, 60, 0, 100)
        ]
    );
}

#[test]
fn riff_stats_and_ghost_match_dual_axis_and_key_boundary() {
    // 双轴：横向 +100、纵向 +2 key，一音符变成 2×3 网格（去掉原点）的 5 个新副本。
    let mut doc = make_doc_with_note();
    let params = riff_params(100, 200, 100, 60, 61, 2);
    let stats = doc.repeat_keys_extent_stats(&doc.edit.selected, params, false);
    assert_eq!(stats.added_notes, 5);
    let originals = doc.editable_selected_notes();
    let ghosts = riff_ghost_notes_in_window(
        &doc.data.model,
        false,
        &originals,
        100,
        params,
        60,
        62,
        0,
        500,
    );
    assert_eq!(ghost_tuples(ghosts.clone()), {
        let mut v = vec![
            (200, 300, 60, 0, 100),
            (100, 200, 61, 0, 100),
            (200, 300, 61, 0, 100),
            (100, 200, 62, 0, 100),
            (200, 300, 62, 0, 100),
        ];
        v.sort();
        v
    });
    // 视口窗口只看 key 62：只返回该行两个副本。
    let only62 = riff_ghost_notes_in_window(
        &doc.data.model,
        false,
        &originals,
        100,
        params,
        62,
        62,
        0,
        500,
    );
    assert_eq!(only62.len(), 2);
    let action = doc
        .repeat_selected_keys_extent(100, 200, 100, 60, 61, 2)
        .unwrap();
    let after = match action {
        UndoAction::Notes(delta) => delta.after,
        other => panic!("期望 Notes，实际 {other:?}"),
    };
    assert_eq!(after.len(), 5);

    // 边界音高：k1 向下延伸 2 key，只复制到 k0，越界段跳过。
    let mut doc = make_doc_with_note();
    doc.edit.selected.clear();
    doc.add_note(0, ev(100, 200, 1));
    doc.edit.selected.add_rect_track(100, 201, 1, 1, 0, 0);
    let edge = riff_params(100, 200, 0, 1, 2, -2);
    let stats = doc.repeat_keys_extent_stats(&doc.edit.selected, edge, false);
    assert_eq!(stats.added_notes, 1);
    let originals = doc.editable_selected_notes();
    let ghosts =
        riff_ghost_notes_in_window(&doc.data.model, false, &originals, 100, edge, 0, 1, 0, 300);
    assert_eq!(ghosts.len(), 1);
    assert_eq!(ghosts[0].2, 0);
    let action = doc
        .repeat_selected_keys_extent(100, 200, 0, 1, 2, -2)
        .unwrap();
    match action {
        UndoAction::Notes(delta) => assert_eq!(delta.after.len(), 1),
        other => panic!("期望 Notes，实际 {other:?}"),
    }
    assert_eq!(
        all_note_tuples(&doc)
            .into_iter()
            .filter(|n| n.0 == 100 && n.2 == 0)
            .count(),
        1
    );
}

#[test]
fn riff_overlap_rule_shared_by_stats_preview_and_commit() {
    let mut doc = make_doc_with_note(); // k60 [100,200) selected
    let original_id = doc.data.model.notes[60][0].id;
    // 目标第一份 [200,300) 已被占用；关闭允许重叠。
    doc.add_note(0, ev(200, 300, 60));
    doc.edit.selected.clear();
    doc.edit.selected.add_rect_track(100, 200, 60, 60, 0, 0);
    doc.edit.selected.set_members([original_id]);
    doc.edit.allow_overlapping_notes = false;
    let params = riff_params(100, 200, 200, 60, 61, 0);
    let stats = doc.repeat_keys_extent_stats(&doc.edit.selected, params, false);
    assert_eq!(stats.added_notes, 1, "重叠副本跳过，仅余第二份");
    let originals = doc.editable_selected_notes();
    let ghosts = riff_ghost_notes_in_window(
        &doc.data.model,
        false,
        &originals,
        100,
        params,
        60,
        60,
        200,
        400,
    );
    // 现有音符 [200,300) 不会被当作新副本 ghost；仅第二份 [300,400) 出现。
    assert_eq!(ghost_tuples(ghosts), vec![(300, 400, 60, 0, 100)]);
    let action = doc
        .repeat_selected_keys_extent(100, 200, 200, 60, 61, 0)
        .unwrap();
    match action {
        UndoAction::Notes(delta) => {
            assert_eq!(delta.after.len(), 1);
            assert_eq!(delta.after[0].0.start_tick, 300);
        }
        other => panic!("期望 Notes，实际 {other:?}"),
    }
}

#[test]
fn riff_stats_accounts_regions_and_generation_without_mutating() {
    use yinhe_types::Region;
    let mut doc = make_doc_with_note();
    doc.edit.selected.clear();
    let (rid, _) = doc
        .create_region(
            0,
            Region::swept_line((100.0, 60.0), (200.0, 60.0), 60.0),
            Vec::new(),
            90,
        )
        .unwrap();
    doc.edit.selected.set_region_members([rid]);
    let ppq = doc.data.model.meta.ppq;
    let before_notes = all_note_tuples(&doc);
    let before_regions = doc.data.model.regions.len();
    let params = riff_params(100, 200, 200, 60, 61, 0);
    let stats = doc.repeat_keys_extent_stats(&doc.edit.selected, params, false);
    assert_eq!(stats.added_notes, 0, "仅区域被选中，普通音符不参与");
    assert_eq!(stats.added_regions, 2);
    let source_generated = doc.region(rid).unwrap().generated_stats(ppq).0;
    assert_eq!(stats.added_region_generated, source_generated * 2);
    assert_eq!(all_note_tuples(&doc), before_notes, "统计不改文档");
    assert_eq!(doc.data.model.regions.len(), before_regions);

    let action = doc
        .repeat_selected_keys_extent(100, 200, 200, 60, 61, 0)
        .unwrap();
    assert!(
        matches!(action, UndoAction::Regions(_)),
        "仅区域时返回 Regions，实际 {action:?}"
    );
    assert_eq!(doc.data.model.regions.len(), 3);
    let new_generated: u64 = doc
        .data
        .model
        .regions
        .values()
        .filter(|r| r.id != rid)
        .map(|r| r.generated_stats(ppq).0)
        .sum();
    assert_eq!(new_generated, stats.added_region_generated);
    let ids: std::collections::BTreeSet<_> = doc.data.model.regions.keys().copied().collect();
    assert_eq!(ids.len(), 3, "每个副本独立 RegionId");
}

#[test]
fn riff_invalid_zero_span_and_generated_copy_is_independent() {
    let mut doc = make_doc_with_note();
    // 零跨度：不产生任何副本。
    let zero = riff_params(100, 100, 100, 60, 61, 0);
    assert_eq!(
        doc.repeat_keys_extent_stats(&doc.edit.selected, zero, false)
            .added_notes,
        0
    );
    assert!(
        doc.repeat_selected_keys_extent(100, 100, 100, 60, 61, 0)
            .is_none()
    );
    // 后改副本不影响原件。
    doc.repeat_selected_keys_extent(100, 200, 100, 60, 61, 0)
        .unwrap();
    let orig = doc.data.model.notes[60]
        .iter()
        .find(|n| n.start_tick == 100)
        .copied()
        .unwrap();
    let copy = doc.data.model.notes[60]
        .iter()
        .find(|n| n.start_tick == 200)
        .copied()
        .unwrap();
    assert_ne!(orig.id, copy.id);
    let model = Arc::make_mut(&mut doc.data.model);
    let bucket = Arc::make_mut(&mut model.notes[60]);
    bucket.update_by_id(copy.id, |n| {
        n.velocity = 55;
        n.end_tick = 250;
    });
    let orig_after = doc.data.model.notes[60]
        .iter()
        .find(|n| n.id == orig.id)
        .copied()
        .unwrap();
    assert_eq!(orig_after.velocity, orig.velocity);
    assert_eq!(orig_after.end_tick, orig.end_tick);
}
