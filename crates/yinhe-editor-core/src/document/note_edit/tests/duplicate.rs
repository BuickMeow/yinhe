use super::*;

/// 回归：重叠选框下复制不产生重复副本。
#[test]
fn overlapping_rects_duplicate_once() {
    let mut doc = make_doc_with_note();
    doc.edit.selected.add_rect_track(50, 150, 60, 60, 0, 0);
    doc.duplicate_selected().expect("复制应产生 undo");
    let total: usize = (0..yinhe_types::KEY_COUNT)
        .map(|k| doc.data.model.notes[k].len())
        .sum();
    assert_eq!(total, 2, "原件 + 恰好一份副本");
}

#[test]
fn repeat_selected_creates_all_steps_in_one_action() {
    let mut doc = make_doc_with_note();
    let action = doc
        .repeat_selected_keys_extent(100, 200, 200, 60, 61, 0)
        .expect("重复应产生 undo");
    let total: usize = (0..yinhe_types::KEY_COUNT)
        .map(|k| doc.data.model.notes[k].len())
        .sum();
    assert_eq!(total, 3, "原件 + 两个重复段");
    assert_eq!(doc.data.model.notes[60].len(), 3);
    assert_eq!(doc.data.model.notes[60][1].start_tick, 200);
    assert_eq!(doc.data.model.notes[60][2].start_tick, 300);
    // 选区保持原位置，方便继续拖动 Riff 方块。
    assert_eq!(doc.edit.selected.rects.len(), 1);
    assert_eq!(doc.edit.selected.rects[0].0, 100);
    assert_eq!(doc.edit.selected.rects[0].1, 201);
    match action {
        UndoAction::Notes(delta) => {
            assert!(delta.before.is_empty());
            assert_eq!(delta.after.len(), 2);
            let before = doc.capture_snapshot();
            doc.push_undo(UndoAction::Notes(delta), "repeat", before);
            assert!(doc.undo(), "重复 Riff 必须进入 undo 栈");
            assert_eq!(
                (0..yinhe_types::KEY_COUNT)
                    .map(|k| doc.data.model.notes[k].len())
                    .sum::<usize>(),
                1,
                "undo 后应只剩原音符"
            );
        }
        _ => panic!("期望 UndoAction::Notes"),
    }
}

#[test]
fn duplicate_selected_to_preserves_original_and_offsets_copy() {
    let mut doc = make_doc_with_note();
    let action = doc
        .duplicate_selected_to(50, 12)
        .expect("should produce action");

    // 原音符保留在 key 60 (tick 100~200)
    assert_eq!(doc.data.model.notes[60].len(), 1, "原音符应在 key 60");
    // 副本在 key 72, tick 150~250
    assert_eq!(doc.data.model.notes[72].len(), 1, "副本应在 key 72");
    let copy = doc.data.model.notes[72][0];
    assert_eq!(copy.start_tick, 150);
    assert_eq!(copy.end_tick, 250);

    // 原音符仍在 key 60
    let orig = doc.data.model.notes[60][0];
    assert_eq!(orig.start_tick, 100);
    assert_eq!(orig.end_tick, 200);

    // 选区跟随副本
    assert_eq!(doc.edit.selected.rects.len(), 1);
    let (ts, te, kl, kh, _tl, _th) = doc.edit.selected.rects[0];
    assert_eq!(ts, 150);
    assert_eq!(te, 251);
    assert_eq!(kl, 72);
    assert_eq!(kh, 72);

    // UndoAction 应该是 Notes，before 空，after 含副本
    match action {
        UndoAction::Notes(delta) => {
            assert!(delta.before.is_empty(), "复制操作 before 应为空");
            assert_eq!(delta.after.len(), 1);
            assert_eq!(delta.after[0].1, 72); // key
        }
        _ => panic!("期望 UndoAction::Notes"),
    }
}

#[test]
fn duplicate_selected_to_empty_selection_returns_none() {
    let mut doc = make_doc_with_note();
    doc.edit.selected.clear();
    assert!(doc.duplicate_selected_to(50, 12).is_none());
}

#[test]
fn duplicate_selected_to_clamps_key_boundary() {
    let mut doc = make_doc_with_note();
    // key 60 + 200 半音 = 260, 应 clamp 到 MAX_KEY(255)
    let _ = doc.duplicate_selected_to(0, 200);
    assert_eq!(
        doc.data.model.notes[yinhe_types::MAX_KEY as usize].len(),
        1,
        "应 clamp 到 key MAX_KEY"
    );
}

/// Bug 7 回归：Alt 拖动复制后必须 bump 文档 revision，否则 GPU 层缓存不失效、画面不更新。
#[test]
fn duplicate_selected_to_bumps_revision() {
    let mut doc = make_doc_with_note();
    let rev_before = doc.data.revision;
    assert!(doc.duplicate_selected_to(50, 12).is_some(), "复制应成功");
    assert!(
        doc.data.revision > rev_before,
        "复制后文档 revision 必须前进（GPU 缓存失效依据）"
    );
    // per-key revision 也应前进（GPU cull 增量上传依据）
    assert!(
        doc.data.note_revisions()[72] > 0,
        "副本所在 key 的 revision 应前进"
    );
}

#[test]
fn duplicate_follows_visual_rects() {
    let mut doc = make_doc_with_note();
    doc.edit.sel_rect.rects = vec![(100.0, 201.0, 60, 60)];
    let _ = doc.duplicate_selected();
    // 数据选区 + PR 视觉选框一起平移到副本（tick 偏移 100）
    assert_eq!(doc.edit.selected.rects[0].0, 200);
    assert_eq!(doc.edit.sel_rect.rects[0], (200.0, 301.0, 60, 60));
}

/// duplicate_selected：与已有音符重叠的副本跳过，其余正常插入。
#[test]
fn duplicate_selected_skips_overlapping_copy() {
    let mut doc = make_doc_with_note(); // A [100,200) k60（选中）
    doc.add_note(0, ev(100, 150, 62)); // B k62（待选中）
    // C k60 [250,350)：在选区外，但与 A 的副本目标 [200,300) 相交
    doc.add_note(0, ev(250, 350, 60));
    doc.edit.selected.clear();
    doc.edit.selected.add_rect_track(100, 201, 60, 62, 0, 0); // 选中 A、B
    doc.edit.allow_overlapping_notes = false;

    // offset = 100：A 副本 [200,300) 被 C 拦下；B 副本 k62 [200,250) 插入
    let action = doc.duplicate_selected().expect("应有部分副本插入");
    match action {
        UndoAction::Notes(delta) => {
            assert_eq!(delta.after.len(), 1, "只有 B 的副本被插入");
            assert_eq!(delta.after[0].1, 62);
        }
        other => panic!("期望 UndoAction::Notes，实际 {other:?}"),
    }
    assert_eq!(doc.data.model.notes[60].len(), 2, "k60 只有 A 和 C");
    assert_eq!(doc.data.model.notes[62].len(), 2, "B 及其副本");
}

/// duplicate_selected：副本全被拦时返回 None。
#[test]
fn duplicate_selected_all_blocked_returns_none() {
    let mut doc = make_doc_with_note(); // A [100,200) k60（选中）
    doc.add_note(0, ev(250, 350, 60)); // C 拦下副本目标 [200,300)
    doc.edit.allow_overlapping_notes = false;
    assert!(
        doc.duplicate_selected().is_none(),
        "副本全被拦时应返回 None"
    );
    assert_eq!(doc.data.model.notes[60].len(), 2);
}

/// duplicate_selected_to：与已有音符重叠的副本跳过。
#[test]
fn duplicate_selected_to_skips_overlapping_copy() {
    let mut doc = make_doc_with_note(); // A [100,200) k60（选中）
    doc.add_note(0, ev(500, 600, 60)); // C k60 占位
    doc.edit.allow_overlapping_notes = false;

    // 副本目标 [500,600) 与 C 重叠 → 全部跳过
    assert!(doc.duplicate_selected_to(400, 0).is_none());
    assert_eq!(doc.data.model.notes[60].len(), 2);

    // 换 key 方向（k62）无阻挡 → 正常插入
    assert!(doc.duplicate_selected_to(400, 2).is_some());
    assert_eq!(doc.data.model.notes[62].len(), 1);
}

// ── 二维 Riff（下拉/上推/对角线）──

#[test]
fn repeat_selected_keys_fills_down() {
    let mut doc = make_doc_with_note(); // k60, tick 100..200
    let action = doc
        .repeat_selected_keys_extent(100, 200, 0, 60, 61, -1)
        .expect("向下 Riff 应产生 undo");
    assert_eq!(doc.data.model.notes[59].len(), 1);
    assert_eq!(doc.data.model.notes[59][0].start_tick, 100);
    assert_eq!(doc.data.model.notes[60].len(), 1, "原音符保留");
    match action {
        UndoAction::Notes(delta) => assert_eq!(delta.after.len(), 1),
        _ => panic!("期望 UndoAction::Notes"),
    }
}

#[test]
fn repeat_selected_keys_fills_up() {
    let mut doc = make_doc_with_note();
    doc.repeat_selected_keys_extent(100, 200, 0, 60, 61, 1)
        .expect("向上 Riff 应产生 undo");
    assert_eq!(doc.data.model.notes[61].len(), 1);
    assert_eq!(doc.data.model.notes[60].len(), 1);
}

#[test]
fn repeat_selected_keys_diagonal_fills_block() {
    let mut doc = make_doc_with_note();
    let action = doc
        .repeat_selected_keys_extent(100, 200, 100, 60, 61, -1)
        .expect("右下 Riff 应产生 undo");
    // 原 k60/t100 + 右 k60/t200 + 下 k59/t100 + 右下 k59/t200
    assert_eq!(doc.data.model.notes[60].len(), 2);
    assert_eq!(doc.data.model.notes[59].len(), 2);
    match action {
        UndoAction::Notes(delta) => assert_eq!(delta.after.len(), 3),
        _ => panic!("期望 UndoAction::Notes"),
    }
}

#[test]
fn repeat_selected_keys_truncates_at_key_zero() {
    let mut doc = Document::empty();
    doc.add_note(1, ev(100, 200, 1));
    doc.add_note(1, ev(100, 200, 2));
    doc.edit.selected.add_rect_track(100, 201, 1, 2, 1, 1);

    // 选区高度 2：k2 -> k0 有效，k1 -> k-1 截断
    let action = doc
        .repeat_selected_keys_extent(100, 200, 0, 1, 3, -1)
        .expect("部分 key 有效时仍应复制");
    assert_eq!(doc.data.model.notes[0].len(), 1);
    assert!(doc.data.model.notes[1].is_empty() || doc.data.model.notes[1].len() == 1);
    match action {
        UndoAction::Notes(delta) => assert_eq!(delta.after.len(), 1),
        _ => panic!("期望 UndoAction::Notes"),
    }
}

#[test]
fn repeat_selected_tracks_fills_down() {
    let mut doc = Document::empty(); // 0 = Conductor，1..16 = MIDI
    doc.add_note(1, ev(100, 200, 60));
    doc.edit.selected.add_rect_track(100, 201, 60, 60, 1, 1);

    doc.repeat_selected_tracks_extent(100, 200, 0, 1, 2, 1)
        .expect("AR 向下 Riff 应产生 undo");
    assert_eq!(
        doc.data.model.notes[60]
            .iter()
            .filter(|n| n.track == 2)
            .count(),
        1
    );
}

#[test]
fn repeat_selected_tracks_up_skips_conductor() {
    let mut doc = Document::empty();
    doc.add_note(2, ev(100, 200, 60));
    doc.edit.selected.add_rect_track(100, 201, 60, 60, 2, 2);

    // 上一步目标 track 1（MIDI）有效
    doc.repeat_selected_tracks_extent(100, 200, 0, 2, 3, -1)
        .expect("AR 向上 Riff 应产生 undo");
    assert_eq!(
        doc.data.model.notes[60]
            .iter()
            .filter(|n| n.track == 1)
            .count(),
        1
    );

    // 从 track 1 再上一步只有 Conductor(0)，应全部忽略
    doc.edit.selected.clear_rects();
    doc.edit.selected.add_rect_track(100, 201, 60, 60, 1, 1);
    assert!(
        doc.repeat_selected_tracks_extent(100, 200, 0, 1, 2, -1)
            .is_none()
    );
}

#[test]
fn repeat_selected_left_still_works() {
    let mut doc = make_doc_with_note(); // t100..200
    doc.repeat_selected_keys_extent(100, 200, -100, 60, 61, 0)
        .expect("向左 Riff 应产生 undo");
    let starts: Vec<u32> = doc.data.model.notes[60]
        .iter()
        .map(|n| n.start_tick)
        .collect();
    assert_eq!(starts, vec![0, 100], "副本落在 [0,100)，原件保留");
}

// ── 按量化延伸的 Riff（最后一段裁剪）──

#[test]
fn repeat_extent_right_adds_partial_tail() {
    let mut doc = make_doc_with_note(); // 音符 [100,200)，选区宽 100
    doc.repeat_selected_keys_extent(100, 200, 125, 60, 61, 0)
        .expect("应产生完整 + 部分副本");
    let notes = &doc.data.model.notes[60];
    let spans: Vec<(u32, u32)> = notes.iter().map(|n| (n.start_tick, n.end_tick)).collect();
    assert_eq!(
        spans,
        vec![(100, 200), (200, 300), (300, 325)],
        "1.25 个选区宽 = 1 个完整副本 + 开头 0.25 的部分副本"
    );
}

#[test]
fn repeat_extent_left_clips_selection_tail() {
    let mut doc = Document::empty();
    doc.add_note(1, ev(200, 300, 60));
    doc.edit.selected.add_rect_track(200, 301, 60, 60, 1, 1);
    doc.repeat_selected_keys_extent(200, 300, -125, 60, 61, 0)
        .expect("应产生完整 + 部分副本");
    let notes = &doc.data.model.notes[60];
    let spans: Vec<(u32, u32)> = notes.iter().map(|n| (n.start_tick, n.end_tick)).collect();
    assert_eq!(
        spans,
        vec![(75, 100), (100, 200), (200, 300)],
        "向左延伸裁剪选区尾部"
    );
}

#[test]
fn repeat_extent_two_axes_fills_block() {
    let mut doc = make_doc_with_note();
    doc.repeat_selected_keys_extent(100, 200, 125, 60, 61, -1)
        .expect("二维 Riff 应产生副本");
    assert_eq!(doc.data.model.notes[60].len(), 3, "本行：原 + 完整 + 部分");
    assert_eq!(
        doc.data.model.notes[59].len(),
        3,
        "下行：纵向 + 横向完整/部分"
    );
}

#[test]
fn repeat_extent_down_copies_partial_first_row() {
    let mut doc = Document::empty();
    doc.add_note(1, ev(100, 200, 60));
    doc.add_note(2, ev(100, 200, 62));
    doc.edit
        .selected
        .add_rect_track(100, 201, 0, yinhe_types::MAX_KEY, 1, 2);

    // 选两轨（1、2），向下延伸一轨：第三轨只复制第一轨（选区前 1/2）。
    doc.repeat_selected_tracks_extent(100, 200, 0, 1, 3, 1)
        .expect("应产生部分纵向副本");
    let count = |key: usize, track: u16| {
        doc.data.model.notes[key]
            .iter()
            .filter(|n| n.track == track)
            .count()
    };
    assert_eq!(count(60, 1), 1, "源轨 1 保留");
    assert_eq!(count(62, 2), 1, "源轨 2 保留");
    assert_eq!(count(60, 3), 1, "第三轨复制第一轨");
    assert_eq!(
        doc.data.model.notes[60]
            .iter()
            .find(|n| n.track == 3)
            .unwrap()
            .end_tick,
        200
    );
}

#[test]
fn repeat_riff_tiles_selected_regions_with_independent_ids() {
    use yinhe_types::{Region, RegionId};
    let mut doc = make_doc_with_note();
    doc.edit.selected.set_region_members([]);
    let (rid, _) = doc
        .create_region(
            0,
            Region::swept_line((100.0, 60.0), (200.0, 60.0), 60.0),
            Vec::new(),
            90,
        )
        .unwrap();
    doc.edit.selected.set_region_members([rid]);
    let action = doc
        .repeat_selected_keys_extent(100, 200, 200, 60, 61, 0)
        .expect("区域 Riff 应产生副本");
    assert!(matches!(action, UndoAction::Composite(_)));
    assert_eq!(doc.data.model.regions.len(), 3, "原区域 + 2 个重复副本");
    let mut starts: Vec<f64> = doc
        .data
        .model
        .regions
        .values()
        .map(|r| r.geometry.start_point().unwrap().0)
        .collect();
    starts.sort_by(|a, b| a.partial_cmp(b).unwrap());
    assert_eq!(starts, vec![100.0, 200.0, 300.0]);
    let ids: std::collections::BTreeSet<RegionId> =
        doc.data.model.regions.keys().copied().collect();
    assert_eq!(ids.len(), 3, "每个 Riff 区域具有独立 RegionId");
    assert!(doc.edit.selected.region_members_contains(rid));
    assert_eq!(doc.edit.selected.region_member_count(), 1, "原选区保持");
}

#[test]
fn repeat_riff_tiles_regions_across_tracks_and_skips_invalid_tracks() {
    use yinhe_types::{Region, RegionId};
    let mut doc = Document::empty(); // 0 = Conductor，1..16 = MIDI（共 17 轨）
    let (rid_invalid, _) = doc
        .create_region(
            16,
            Region::swept_line((100.0, 60.0), (200.0, 60.0), 60.0),
            Vec::new(),
            90,
        )
        .unwrap();
    doc.edit.selected.clear();
    doc.edit
        .selected
        .add_rect_track(100, 201, 0, yinhe_types::MAX_KEY, 16, 16);
    doc.edit.selected.set_region_members([rid_invalid]);
    // 轨 16 向下延伸 1 轨：目标轨 17 越界，应没有任何区域副本。
    assert!(
        doc.repeat_selected_tracks_extent(100, 200, 0, 16, 17, 1)
            .is_none()
    );
    assert_eq!(doc.data.model.regions.len(), 1);

    // 选区 14..16 向下延伸 2 轨：轨 14 的区域复制到轨 16（合法 MIDI 轨）。
    let (rid, _) = doc
        .create_region(
            14,
            Region::swept_line((100.0, 60.0), (200.0, 60.0), 60.0),
            Vec::new(),
            90,
        )
        .unwrap();
    doc.edit.selected.clear();
    doc.edit
        .selected
        .add_rect_track(100, 201, 0, yinhe_types::MAX_KEY, 14, 15);
    doc.edit.selected.set_region_members([rid]);
    doc.repeat_selected_tracks_extent(100, 200, 0, 14, 16, 2)
        .expect("AR 轨 Riff 应产生副本");
    let ids: std::collections::BTreeSet<RegionId> =
        doc.data.model.regions.keys().copied().collect();
    assert_eq!(ids.len(), 3, "原区域 + 合法跨轨副本，越界跳过不产生区域");
    let copied: Vec<_> = doc
        .data
        .model
        .regions
        .values()
        .filter(|r| r.id != rid && r.id != rid_invalid)
        .collect();
    assert_eq!(copied.len(), 1);
    assert_eq!(copied[0].track, 16);
    assert_eq!(copied[0].geometry.start_point().unwrap().0, 100.0);
}
