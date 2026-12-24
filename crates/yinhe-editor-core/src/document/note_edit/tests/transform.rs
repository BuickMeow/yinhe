use super::*;

#[test]
fn transpose_follows_visual_rects() {
    let mut doc = make_doc_with_note();
    doc.edit.sel_rect.rects = vec![(100.0, 201.0, 60, 60)];
    let _ = doc.transpose_selected(2);
    // 数据选区 + PR 视觉选框的 key 一起平移
    assert_eq!(doc.edit.selected.rects[0].2, 62);
    assert_eq!(doc.edit.sel_rect.rects[0], (100.0, 201.0, 62, 62));
}

/// 回归：矩形选框移调后撤销，不得移动目标音高上的旁观音符。
#[test]
fn undo_rect_transpose_keeps_neighbor() {
    let mut doc = make_doc_with_note();
    {
        let model = Arc::make_mut(&mut doc.data.model);
        for bucket in &mut model.notes {
            *bucket = Arc::new(yinhe_types::NoteBucket::default());
        }
        model.rebuild_dirty();
    }
    doc.edit.selected.clear();
    // A 在 key60 [0,3)；B 在 key61 [2,5) 不入选区（选区只覆盖 key60）。
    doc.add_note(0, ev(0, 3, 60));
    doc.add_note(0, ev(2, 5, 61));
    doc.edit.selected.add_rect_track(0, 8, 60, 60, 0, 0);
    let b_id = doc.data.model.notes[61][0].id;

    let snap = doc.capture_snapshot();
    let action = doc.transpose_selected(1).expect("应产生 undo");
    doc.push_undo(action, "transpose", snap);
    let key_of = |doc: &Document, id: u32| -> u8 {
        (0..=yinhe_types::MAX_KEY)
            .find(|&k| doc.data.model.notes[k as usize].iter().any(|n| n.id == id))
            .expect("音符应存在")
    };
    assert_eq!(doc.data.model.notes[60].len(), 0, "A 已离开 key60");
    assert_eq!(doc.data.model.notes[61].len(), 2, "A 与 B 同处 key61");

    assert!(doc.undo());
    assert_eq!(key_of(&doc, b_id), 61, "未选中的 B 不得被撤销搬到 key60");
    assert_eq!(doc.data.model.notes[61].len(), 1);
    assert_eq!(doc.data.model.notes[60].len(), 1);
    assert!(doc.redo());
    assert_eq!(doc.data.model.notes[61].len(), 2);
}

#[test]
fn rescale_selection_span_doubles_notes_and_rects() {
    let mut doc = make_doc_with_note();
    doc.edit.sel_rect.rects = vec![(100.0, 201.0, 60, 60)];
    // 跨度 101 → 202（×2）：音符 start 100→100（起点不动），end 200→300
    let action = doc.rescale_selection_span(202).expect("should edit");
    let n = doc.data.model.notes[60][0];
    assert_eq!(n.start_tick, 100);
    assert_eq!(n.end_tick, 300);
    assert_eq!(doc.edit.selected.rects[0].1, 302);
    assert_eq!(doc.edit.sel_rect.rects[0], (100.0, 302.0, 60, 60));
    match action {
        UndoAction::Notes(delta) => {
            assert_eq!(delta.before[0].0.end_tick, 200);
            assert_eq!(delta.after[0].0.end_tick, 300);
        }
        _ => panic!("expected Notes"),
    }
}

#[test]
fn rescale_selection_span_halves_notes() {
    let mut doc = make_doc_with_note();
    // 跨度 101 → 51（约 /2）：end 200 → 150
    doc.rescale_selection_span(51).expect("should edit");
    let n = doc.data.model.notes[60][0];
    assert_eq!(n.start_tick, 100);
    assert_eq!(n.end_tick, 150);
    assert_eq!(doc.edit.selected.rects[0].1, 151);
}

#[test]
fn rescale_selection_span_same_span_returns_none() {
    let mut doc = make_doc_with_note();
    assert!(doc.rescale_selection_span(101).is_none());
}

#[test]
fn rescale_selection_span_empty_selection_returns_none() {
    let mut doc = make_doc_with_note();
    doc.edit.selected.clear();
    assert!(doc.rescale_selection_span(200).is_none());
}

/// 快速变速：×2（变慢）把跨度翻倍、音符等比拉长。
#[test]
fn scale_selected_span_doubles() {
    let mut doc = make_doc_with_note(); // 音符 (100,200)，跨度 101
    doc.scale_selected_span(2, 1).expect("should edit");
    let n = doc.data.model.notes[60][0];
    assert_eq!(n.start_tick, 100);
    assert_eq!(n.end_tick, 300, "跨度 ×2 后音符末点翻倍");
}

/// 快速变速：÷2（变快）把跨度减半。
#[test]
fn scale_selected_span_halves() {
    let mut doc = make_doc_with_note();
    doc.scale_selected_span(1, 2).expect("should edit");
    let n = doc.data.model.notes[60][0];
    assert_eq!(n.start_tick, 100);
    assert!(
        n.end_tick < 200,
        "跨度减半后末点应提前，实际 {}",
        n.end_tick
    );
}

/// 变速：空选区 / den=0 无操作。
#[test]
fn scale_selected_span_noop_returns_none() {
    let mut doc = make_doc_with_note();
    assert!(doc.scale_selected_span(2, 0).is_none(), "den=0 无操作");
    doc.edit.selected.clear();
    assert!(doc.scale_selected_span(2, 1).is_none(), "空选区无操作");
}

#[test]
fn rescale_undo_restores_notes_and_rects() {
    let mut doc = make_doc_with_note();
    doc.edit.sel_rect.rects = vec![(100.0, 201.0, 60, 60)];
    let before = doc.capture_snapshot();
    let action = doc.rescale_selection_span(202).expect("should edit");
    doc.push_undo(action, "rescale", before);
    assert_eq!(doc.edit.selected.rects[0].1, 302, "编辑后选区跟随缩放");
    assert!(doc.undo(), "undo 应成功");
    // 音符与选区/选框都恢复编辑前状态
    assert_eq!(doc.data.model.notes[60][0].end_tick, 200);
    assert_eq!(doc.edit.selected.rects[0].1, 201);
    assert_eq!(doc.edit.sel_rect.rects[0], (100.0, 201.0, 60, 60));
    assert!(doc.redo(), "redo 应成功");
    assert_eq!(doc.data.model.notes[60][0].end_tick, 300);
    assert_eq!(doc.edit.selected.rects[0].1, 302);
}

#[test]
fn flip_horizontal_mirrors_ticks() {
    let mut doc = make_doc_with_note();
    // 第二个音符 (150, 250) key 60
    doc.add_note(
        0,
        NoteEvent {
            id: 1,
            start_tick: 150,
            end_tick: 250,
            key: 60,
            velocity: 100,
        },
    );
    doc.edit.selected.add_rect_track(150, 251, 60, 60, 0, 0);
    let action = doc
        .flip_selected_notes(FlipAxis::Horizontal)
        .expect("should flip");
    // t0=100, t1=251：
    // n1 (100,200) → start' = 100 + (251-200) = 151, end' = 100 + (251-100) = 251
    // n2 (150,250) → start' = 100 + (251-250) = 101, end' = 100 + (251-150) = 201
    // 桶内按 start 排序：[(101,201), (151,251)]
    assert_eq!(doc.data.model.notes[60][0].start_tick, 101);
    assert_eq!(doc.data.model.notes[60][0].end_tick, 201);
    assert_eq!(doc.data.model.notes[60][1].start_tick, 151);
    assert_eq!(doc.data.model.notes[60][1].end_tick, 251);
    match action {
        UndoAction::FlipNotes {
            selection, bounds, ..
        } => {
            assert!(!selection.rects.is_empty());
            assert_eq!(bounds, (100, 251, 60, 60));
        }
        other => panic!("expected FlipNotes, got {other:?}"),
    }
}

#[test]
fn flip_vertical_mirrors_keys() {
    let mut doc = make_doc_with_note(); // key 60（alloc id 1）
    doc.add_note(
        0,
        NoteEvent {
            id: 2,
            start_tick: 100,
            end_tick: 200,
            key: 64,
            velocity: 100,
        },
    );
    doc.edit.selected.add_rect_track(100, 201, 64, 64, 0, 0);
    doc.flip_selected_notes(FlipAxis::Vertical)
        .expect("should flip");
    // kl=60, kh=64：60↔64（add_note 忽略传入 id，按 alloc 顺序为 1、2）
    assert!(
        doc.data.model.notes[64].iter().any(|n| n.id == 1),
        "key 60 的音符应镜像到 64"
    );
    assert!(
        doc.data.model.notes[60].iter().any(|n| n.id == 2),
        "key 64 的音符应镜像到 60"
    );
}

#[test]
fn flip_undo_restores_notes() {
    let mut doc = make_doc_with_note();
    let before = doc.capture_snapshot();
    let action = doc
        .flip_selected_notes(FlipAxis::Horizontal)
        .expect("should flip");
    doc.push_undo(action, "flip", before);
    assert!(doc.undo(), "undo 应成功");
    let n = doc.data.model.notes[60][0];
    assert_eq!(n.start_tick, 100);
    assert_eq!(n.end_tick, 200);
}

#[test]
fn warp_selection_keeps_endpoints_and_moves_inner_notes() {
    let mut doc = make_doc_with_note(); // [100,200) k60
    doc.repeat_selected_keys_extent(100, 200, 200, 60, 61, 0)
        .expect("先造出 100/200/300 三个起点");
    doc.edit.selected.clear_rects();
    doc.edit.selected.add_rect_track(100, 400, 60, 60, 0, 0);
    doc.edit.sel_rect.rects = vec![(100.0, 400.0, 60, 60)];

    let starts_before: Vec<u32> = doc.data.model.notes[60]
        .iter()
        .map(|n| n.start_tick)
        .collect();
    let action = doc
        .warp_selected_time(100.0, 400.0, -2.0)
        .expect("上拉应产生渐变");
    let starts_after: Vec<u32> = doc.data.model.notes[60]
        .iter()
        .map(|n| n.start_tick)
        .collect();

    assert_eq!(starts_before, vec![100, 200, 300]);
    assert_eq!(starts_after[0], 100, "左端固定");
    assert!(
        starts_after[1] > 200 && starts_after[2] > starts_after[1],
        "上拉后内部音符应右移且保持顺序: {starts_after:?}"
    );
    assert_eq!(
        doc.edit.sel_rect.rects[0],
        (100.0, 400.0, 60, 60),
        "选框时间范围不随内部重排变化"
    );
    match action {
        UndoAction::Notes(delta) => {
            assert!(delta.before.len() >= 2);
            assert!(delta.after.len() >= 2);
        }
        _ => panic!("expected Notes"),
    }
}

/// 自由变换：以选区底边 key 60 为锚点向上拉高，60/64/72 等比放大并允许落到同一音高。
#[test]
fn transform_selected_notes_scales_pitch_and_time_from_anchor() {
    let mut doc = make_doc_with_note(); // key 60, tick 100..200
    doc.add_note(
        0,
        NoteEvent {
            id: 2,
            start_tick: 150,
            end_tick: 250,
            key: 64,
            velocity: 100,
        },
    );
    doc.add_note(
        0,
        NoteEvent {
            id: 3,
            start_tick: 150,
            end_tick: 250,
            key: 72,
            velocity: 100,
        },
    );
    doc.edit.sel_rect.rects = vec![(100.0, 201.0, 60, 72)];
    doc.edit.selected.add_rect_track(100, 251, 60, 72, 0, 0);
    let before = doc.capture_snapshot();
    let action = doc
        .transform_selected_notes(Some((100.0, 2.0)), Some((60.0, 0.5)))
        .expect("should transform");
    // 时间以 100 为锚点 ×2；音高以 60 为锚点 ×0.5 → 60/62/66
    {
        let notes = &doc.data.model.notes;
        assert_eq!(notes[60][0].start_tick, 100);
        assert_eq!(notes[60][0].end_tick, 300);
        assert_eq!(notes[62][0].start_tick, 200);
        assert_eq!(notes[62][0].end_tick, 400);
        assert_eq!(notes[66][0].start_tick, 200);
        assert_eq!(notes[66][0].end_tick, 400);
    }
    assert_eq!(doc.edit.sel_rect.rects[0], (100.0, 302.0, 60, 66));
    assert!(matches!(action, UndoAction::Notes(_)));
    doc.push_undo(action, "transform", before);
    assert!(doc.undo(), "变换应可撤销");
    {
        let notes = &doc.data.model.notes;
        assert_eq!(notes[60][0].start_tick, 100);
        assert_eq!(notes[60][0].end_tick, 200);
        assert_eq!(notes[64][0].start_tick, 150);
        assert_eq!(notes[64][0].end_tick, 250);
        assert_eq!(notes[72][0].start_tick, 150);
        assert_eq!(notes[72][0].end_tick, 250);
    }
    assert_eq!(doc.edit.sel_rect.rects[0], (100.0, 201.0, 60, 72));
    assert!(doc.redo(), "变换应可重做");
    assert_eq!(doc.data.model.notes[66][0].start_tick, 200);
    assert_eq!(doc.edit.sel_rect.rects[0], (100.0, 302.0, 60, 66));

    // 再缩到 0.05 倍：多个音符允许落到同一音高，不做去重。
    doc.edit.selected.clear_rects();
    doc.edit.selected.add_rect_track(100, 402, 60, 66, 0, 0);
    doc.transform_selected_notes(None, Some((60.0, 0.05)))
        .expect("collapse");
    let bucket_60 = &doc.data.model.notes[60];
    assert_eq!(bucket_60.len(), 3, "所有音符允许折叠到同一 key");
    assert!(doc.data.model.notes[62].is_empty());
}

/// 共用映射规则：自由变换预览与提交同一取整，选框保持非空宽度。
#[test]
fn shared_transform_mapping_rounds_and_clamps() {
    assert_eq!(map_transform_tick(150.0, Some((100.0, 0.5))), 125.0);
    assert_eq!(map_transform_tick(-100.0, Some((0.0, 2.0))), 0.0);
    assert_eq!(
        map_transform_tick(f64::from(u32::MAX), Some((0.0, 2.0))),
        f64::from(u32::MAX)
    );
    assert_eq!(map_transform_key(60, Some((60.0, 0.5))), 60);
    assert_eq!(
        map_transform_key(200, Some((0.0, 2.0))),
        yinhe_types::MAX_KEY
    );
    assert_eq!(
        map_transform_rect((100.0, 100.0, 70, 60), None, Some((60.0, 0.5))),
        (100.0, 101.0, 60, 65)
    );
}

/// 共用变速规则：小数组件按四舍五入并保持 gate >= 1，与 core 提交一致。
#[test]
fn shared_scale_bounds_match_core_rounding() {
    // 跨度 480 → 601：240 * 601/480 = 300.5 → round = 301。
    assert_eq!(
        scale_selection_note_bounds(0.0, 601.0 / 480.0, 0, 240),
        (0, 301)
    );
    assert_eq!(scale_selection_note_bounds(0.0, 0.01, 100, 100), (1, 2));
    assert_eq!(
        scale_selection_rect(0.0, 601.0 / 480.0, (0.0, 480.0, 100, 110)),
        (0.0, 601.0, 100, 110)
    );
}
