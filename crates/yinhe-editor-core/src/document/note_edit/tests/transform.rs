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

/// 回归 1：水平翻转后成员起点落到原可见选框外，第二次翻转仍必须命中并
/// 原样翻回；ID/起止/gate/轨道/力度不变，可见选框不扩张。
#[test]
fn flip_horizontal_twice_finds_moved_member_outside_visible_rect() {
    let mut doc = make_doc_with_note();
    doc.edit.allow_overlapping_notes = true;
    {
        let model = Arc::make_mut(&mut doc.data.model);
        for bucket in &mut model.notes {
            *bucket = Arc::new(yinhe_types::NoteBucket::default());
        }
        model.rebuild_dirty();
    }
    doc.add_note(
        0,
        NoteEvent {
            id: 0,
            start_tick: 400,
            end_tick: 500,
            key: 62,
            velocity: 77,
        },
    );
    let id = doc.data.model.notes[62][0].id;
    doc.edit.selected.clear();
    doc.edit.selected.add_rect_track(100, 401, 60, 64, 0, 0);

    let snap0 = doc.capture_snapshot();
    let action1 = doc
        .flip_selected_notes(FlipAxis::Horizontal)
        .expect("首次翻转应命中选框内起点 400 的音符");
    doc.push_undo(action1, "flip1", snap0);
    let n = doc.data.model.notes[62][0];
    assert_eq!(
        (n.start_tick, n.end_tick, n.id, n.velocity, n.track),
        (1, 101, id, 77, 0),
        "首次翻转按原选框 [100,401) 镜像到 [1,101)"
    );
    assert_eq!(
        doc.edit.selected.rects,
        vec![(100, 401, 60, 64, 0, 0)],
        "可见选框/镜像轴必须保持原值"
    );

    let snap1 = doc.capture_snapshot();
    let action2 = doc
        .flip_selected_notes(FlipAxis::Horizontal)
        .expect("第二次翻转必须仍能找到已落在原选框外的成员");
    doc.push_undo(action2, "flip2", snap1);
    let n = doc.data.model.notes[62][0];
    assert_eq!(
        (n.start_tick, n.end_tick, n.id, n.velocity, n.track),
        (400, 500, id, 77, 0),
        "第二次翻转按同一原选框轴翻回"
    );
    assert_eq!(doc.edit.selected.rects, vec![(100, 401, 60, 64, 0, 0)]);

    // 独立 Undo/Redo：翻回状态、翻出状态、初始状态都可逆。
    assert!(doc.undo(), "撤销第二次翻转");
    let n = doc.data.model.notes[62][0];
    assert_eq!((n.start_tick, n.end_tick, n.id), (1, 101, id));
    assert!(doc.undo(), "撤销第一次翻转");
    let n = doc.data.model.notes[62][0];
    assert_eq!((n.start_tick, n.end_tick, n.id), (400, 500, id));
    assert!(doc.redo(), "重做第一次翻转");
    let n = doc.data.model.notes[62][0];
    assert_eq!((n.start_tick, n.end_tick, n.id), (1, 101, id));
    assert!(doc.redo(), "重做第二次翻转");
    let n = doc.data.model.notes[62][0];
    assert_eq!((n.start_tick, n.end_tick, n.id), (400, 500, id));

    // 撤销到“已翻出”状态后，选区快照仍带附加扫描范围，可直接再次翻转。
    assert!(doc.undo());
    assert!(doc.undo());
    assert!(doc.redo());
    let action3 = doc
        .flip_selected_notes(FlipAxis::Horizontal)
        .expect("撤销恢复的成员态选区仍应能找到翻出成员");
    doc.push_undo(action3, "flip3", doc.capture_snapshot());
    let n = doc.data.model.notes[62][0];
    assert_eq!((n.start_tick, n.end_tick, n.id), (400, 500, id));
}

/// 回归 1b：真正越过 tick 0（无法无损镜像）时整次操作在修改前拒绝，
/// 原音符、选区、历史与文档版本都不变。
#[test]
fn flip_horizontal_rejects_lossy_mirror_before_mutation() {
    let mut doc = make_doc_with_note();
    doc.edit.allow_overlapping_notes = true;
    {
        let model = Arc::make_mut(&mut doc.data.model);
        for bucket in &mut model.notes {
            *bucket = Arc::new(yinhe_types::NoteBucket::default());
        }
        model.rebuild_dirty();
    }
    doc.add_note(
        0,
        NoteEvent {
            id: 0,
            start_tick: 400,
            end_tick: 600,
            key: 62,
            velocity: 88,
        },
    );
    let id = doc.data.model.notes[62][0].id;
    doc.edit.selected.clear();
    doc.edit.selected.add_rect_track(100, 401, 60, 64, 0, 0);
    let selection_before = doc.edit.selected.clone();
    let revision_before = doc.data.revision;
    let labels_before = doc.undo_labels().len();

    let action = doc.flip_selected_notes(FlipAxis::Horizontal);
    assert!(action.is_none(), "镜像到 tick 0 左侧必须拒绝");
    let n = doc.data.model.notes[62][0];
    assert_eq!(
        (n.start_tick, n.end_tick, n.id, n.velocity, n.track),
        (400, 600, id, 88, 0),
        "拒绝时不得截断 gate 或移动音符"
    );
    assert_eq!(doc.edit.selected.rects, selection_before.rects);
    assert_eq!(doc.edit.selected.member_scan_rect(), None);
    assert_eq!(doc.data.revision, revision_before, "拒绝时不得置脏");
    assert_eq!(doc.undo_labels().len(), labels_before, "拒绝时不得写历史");
}

/// 回归 1c：多选框间隙、属性筛选、旁观轨与重音/力度均按成员身份精确处理。
#[test]
fn flip_twice_handles_multi_rect_gaps_filter_and_bystanders() {
    let mut doc = make_doc_with_note();
    doc.edit.allow_overlapping_notes = true;
    {
        let model = Arc::make_mut(&mut doc.data.model);
        for bucket in &mut model.notes {
            *bucket = Arc::new(yinhe_types::NoteBucket::default());
        }
        model.rebuild_dirty();
        while model.tracks.len() < 2 {
            let i = model.tracks.len();
            model.tracks.push(Arc::new(TrackData::new(0, i as u8)));
        }
    }
    doc.edit.track_visible = vec![true, true];
    let add = |doc: &mut Document, track, start, end, key, velocity| -> u32 {
        doc.add_note(
            track,
            NoteEvent {
                id: 0,
                start_tick: start,
                end_tick: end,
                key,
                velocity,
            },
        );
        doc.data.model.notes[key as usize]
            .iter()
            .find(|n| n.track == track && n.start_tick == start && n.end_tick == end)
            .expect("新增音符")
            .id
    };
    let a_id = add(&mut doc, 0, 400, 500, 60, 70);
    let b_id = add(&mut doc, 0, 150, 200, 61, 90);
    let c_id = add(&mut doc, 0, 750, 790, 62, 100);
    let low_id = add(&mut doc, 0, 200, 300, 63, 30);
    let bystander_track_id = add(&mut doc, 1, 150, 200, 60, 60);

    doc.edit.selected.clear();
    doc.edit.selected.add_rect_track(100, 401, 60, 61, 0, 0);
    doc.edit.selected.add_rect_track(700, 801, 62, 62, 0, 0);
    // 动态筛选：力度 60..127，排除低力度音符 low 但保留 90 的 b。
    doc.edit.selected.filter.velocity = Some((60, 127));

    doc.flip_selected_notes(FlipAxis::Horizontal)
        .expect("首次翻转应命中筛选后的成员");
    let find = |doc: &Document, key: u8, id: u32| -> (u32, u32, u8, u16, u8) {
        let n = doc.data.model.notes[key as usize]
            .iter()
            .find(|n| n.id == id)
            .copied()
            .expect("音符应存在");
        (n.start_tick, n.end_tick, n.velocity, n.track, key)
    };
    // 选框整体轴 t0=100, t1=801，sum=901。
    assert_eq!(find(&doc, 60, a_id), (401, 501, 70, 0, 60));
    assert_eq!(find(&doc, 61, b_id), (701, 751, 90, 0, 61));
    assert_eq!(find(&doc, 62, c_id), (111, 151, 100, 0, 62));
    // 低力度（被筛掉）与旁观轨/旁观键不动。
    assert_eq!(find(&doc, 63, low_id), (200, 300, 30, 0, 63));
    assert_eq!(find(&doc, 60, bystander_track_id), (150, 200, 60, 1, 60));
    assert_eq!(
        doc.edit.selected.rects,
        vec![(100, 401, 60, 61, 0, 0), (700, 801, 62, 62, 0, 0)],
        "多选框可见范围不得被扩张/累加"
    );

    // 第二次翻转必须跨多选框间隙找回落点（A 在 401，B 在 701，C 在 111）。
    doc.flip_selected_notes(FlipAxis::Horizontal)
        .expect("第二次翻转应跨间隙找回全部命中成员");
    assert_eq!(find(&doc, 60, a_id), (400, 500, 70, 0, 60));
    assert_eq!(find(&doc, 61, b_id), (150, 200, 90, 0, 61));
    assert_eq!(find(&doc, 62, c_id), (750, 790, 100, 0, 62));
    assert_eq!(find(&doc, 63, low_id), (200, 300, 30, 0, 63));
    assert_eq!(find(&doc, 60, bystander_track_id), (150, 200, 60, 1, 60));

    // 清空动态筛选后，被筛掉的 low 不会被误吸收为成员。
    doc.edit.selected.filter = Default::default();
    let low_note = doc.data.model.notes[63][0];
    assert!(
        !doc.edit.selected.accepts_note(&low_note, 63),
        "筛选排除的音符不得被锁定进成员集"
    );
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
