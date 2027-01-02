use super::*;

fn tick_params(timing: u32, velocity: u8, gate: u32) -> HumanizeParams {
    HumanizeParams::from_ticks(timing, velocity, gate)
}

#[test]
fn humanize_applies_bounded_offsets() {
    let mut doc = make_doc_with_note(); // 音符：100~200，key 60，velocity 100
    let before = doc.data.model.notes[60][0];
    let params = tick_params(10, 8, 6);
    let action = doc.humanize_selected_with_seed(params, 0x1234_5678_9ABC_DEF0);
    assert!(action.is_some(), "有选中音符应产生动作");
    let after = doc.data.model.notes[60][0];

    let dt = after.start_tick as i64 - before.start_tick as i64;
    assert!(dt.abs() <= 10, "时间偏移应在 ±10，实际 {dt}");
    let dv = after.velocity as i64 - before.velocity as i64;
    assert!(dv.abs() <= 8, "力度偏移应在 ±8，实际 {dv}");
    let gate_before = (before.end_tick - before.start_tick) as i64;
    let gate_after = (after.end_tick - after.start_tick) as i64;
    assert!(
        (gate_after - gate_before).abs() <= 6,
        "时值偏移应在 ±6，实际 {}",
        gate_after - gate_before
    );
    assert!(after.end_tick > after.start_tick, "end 必须大于 start");
}

#[test]
fn humanize_undo_restores_original() {
    let mut doc = make_doc_with_note();
    let before = doc.data.model.notes[60][0];
    let snap = doc.capture_snapshot();
    let action = doc
        .humanize_selected_with_seed(tick_params(12, 6, 8), 42)
        .expect("应产生动作");
    doc.push_undo(action, "humanize", snap);
    assert!(doc.undo(), "undo 应成功");
    let restored = doc.data.model.notes[60][0];
    assert_eq!(restored.start_tick, before.start_tick);
    assert_eq!(restored.end_tick, before.end_tick);
    assert_eq!(restored.velocity, before.velocity);
    assert_eq!(restored.id, before.id);
}

/// 人性化移动音符起点后，选区矩形必须跟随，后续删除不能漏掉移出旧框的音符。
#[test]
fn humanize_keeps_moved_note_selected_for_followup_delete() {
    for seed in 0..256u64 {
        let mut doc = make_doc_with_note(); // [100,200) 选框从 100 起
        doc.edit.sel_rect.rects = vec![(100.0, 201.0, 60, 60)];
        let before = doc.data.model.notes[60][0];
        let action = doc.humanize_selected_with_seed(tick_params(20, 0, 0), seed);
        let Some(_action) = action else {
            continue;
        };
        let after = doc.data.model.notes[60][0];
        if after.start_tick >= before.start_tick {
            continue;
        }
        assert!(
            doc.edit.selected.accepts_note(&after, 60),
            "移出旧选框左侧的音符仍应被选中"
        );
        assert!(
            doc.edit.sel_rect.rects[0].0 <= f64::from(after.start_tick),
            "可视选框左缘跟随新起点"
        );
        assert!(
            doc.delete_selected().is_some(),
            "人性化后的选区内音符应可继续删除"
        );
        assert_eq!(doc.data.model.notes[60].len(), 0);
        return;
    }
    panic!("测试参数应在 256 个种子内产生一次向左偏移");
}

#[test]
fn humanize_noop_or_empty_returns_none() {
    let mut doc = make_doc_with_note();
    assert!(
        doc.humanize_selected_with_seed(tick_params(0, 0, 0), 7)
            .is_none(),
        "全 0 参数应无动作"
    );
    doc.edit.selected.clear();
    assert!(
        doc.humanize_selected_with_seed(tick_params(5, 5, 5), 7)
            .is_none(),
        "空选区应无动作"
    );
}

#[test]
fn humanize_many_rounds_stay_valid() {
    let mut doc = make_doc_with_note();
    // 全时间轴选中，保证每轮都命中音符（抖动后不脱出）。
    doc.edit.selected.clear();
    doc.edit.selected.add_rect_track(0, u32::MAX, 60, 60, 0, 0);
    let params = tick_params(500, 127, 500);
    for seed in 1..=200u64 {
        let _ = doc.humanize_selected_with_seed(params, seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let n = doc.data.model.notes[60][0];
        assert!(n.end_tick > n.start_tick, "seed {seed}: end 应大于 start");
        assert!(n.velocity <= 127, "seed {seed}: velocity 应 ≤127");
    }
}

#[test]
fn humanize_same_seed_is_deterministic() {
    let mut a = make_doc_with_note();
    let mut b = make_doc_with_note();
    doc_humanize(&mut a, 12345);
    doc_humanize(&mut b, 12345);
    assert_eq!(note_tuples(&a), note_tuples(&b));
    let mut c = make_doc_with_note();
    doc_humanize(&mut c, 54321);
    assert_ne!(note_tuples(&a), note_tuples(&c), "不同种子应产生不同扰动");
}

fn doc_humanize(doc: &mut Document, seed: u64) {
    let _ = doc.humanize_selected_with_seed(
        HumanizeParams {
            chord_sync: 80,
            distribution: HumanizeDistribution::Natural,
            ..tick_params(10, 8, 8)
        },
        seed,
    );
}

#[test]
fn humanize_chord_sync_shares_timing_and_velocity() {
    let mut doc = make_doc_with_note(); // k60 [100,200)
    doc.add_note(
        0,
        NoteEvent {
            id: 0,
            start_tick: 100,
            end_tick: 250,
            key: 64,
            velocity: 90,
        },
    );
    doc.edit.selected.clear();
    doc.edit.selected.add_rect_track(100, 251, 60, 64, 0, 0);
    let params = HumanizeParams {
        timing: 10,
        timing_unit: HumanizeTimingUnit::Ticks,
        velocity: 6,
        gate: 0,
        gate_unit: HumanizeGateUnit::Ticks,
        chord_sync: 100,
        distribution: HumanizeDistribution::Natural,
    };
    let action = doc.humanize_selected_with_seed(params, 98765);
    assert!(action.is_some());
    let n60 = doc.data.model.notes[60][0];
    let n64 = doc.data.model.notes[64][0];
    let d60 = n60.start_tick as i64 - 100;
    let d64 = n64.start_tick as i64 - 100;
    assert_eq!(d60, d64, "同步度 100% 时同轨同起点共享时间偏移");
    let dv60 = n60.velocity as i64 - 100;
    let dv64 = n64.velocity as i64 - 90;
    assert_eq!(dv60, dv64, "同步度 100% 时力度偏移也共享");
    assert_eq!(n60.end_tick - n60.start_tick, 100, "时间平移不改变长度");
    assert_eq!(n64.end_tick - n64.start_tick, 150);
}

#[test]
fn humanize_timing_near_zero_preserves_gate_length() {
    for seed in 0..64u64 {
        let mut doc = make_doc_with_note();
        let note_before = doc.data.model.notes[60][0];
        let _ = doc.humanize_selected_with_seed(
            HumanizeParams {
                gate: 0,
                ..HumanizeParams::from_ticks(20, 0, 0)
            },
            seed,
        );
        let note_after = doc.data.model.notes[60][0];
        assert_eq!(
            note_after.end_tick - note_after.start_tick,
            note_before.end_tick - note_before.start_tick,
            "seed {seed}: 只开时间偏移不得改变音符长度"
        );
    }
}

#[test]
fn humanize_relative_gate_tracks_original_length() {
    for seed in 0..64u64 {
        let mut doc = make_doc_with_note();
        doc.add_note(0, ev(400, 1400, 62)); // 长度 1000
        doc.edit.selected.clear();
        doc.edit.selected.add_rect_track(300, 1500, 60, 64, 0, 0);
        let params = HumanizeParams {
            timing: 0,
            timing_unit: HumanizeTimingUnit::Ticks,
            velocity: 0,
            gate: 5,
            gate_unit: HumanizeGateUnit::Percent,
            chord_sync: 0,
            distribution: HumanizeDistribution::Natural,
        };
        let _ = doc.humanize_selected_with_seed(params, seed);
        let n60 = doc.data.model.notes[60][0];
        let n62 = doc.data.model.notes[62][0];
        assert!(
            ((n60.end_tick - n60.start_tick) as i64 - 100).abs() <= 5,
            "短音符 ±5% 至多 ±5 tick"
        );
        assert!(
            ((n62.end_tick - n62.start_tick) as i64 - 1000).abs() <= 50,
            "长音符 ±5% 至多 ±50 tick"
        );
    }
}

// ── 框选填缝 / 框选合并（见 docs/2026-10/spec-note-fill-merge.md）──

/// 填缝：断续音符终点逐个贴合下一个起点；同一轨道内跨 key 共享起音网格。
#[test]
fn fill_gaps_extends_to_next_start_across_keys() {
    let mut doc = make_doc_with_note(); // k60 [100,200)（已选中）
    doc.add_note(0, ev(300, 320, 62));
    doc.add_note(0, ev(400, 410, 62)); // 最后一个起点：保持原终点
    doc.edit.selected.clear();
    doc.edit.selected.add_rect_track(0, 1000, 0, 127, 0, 0);
    let snap = doc.capture_snapshot();
    let rev = doc.data.revision;

    let action = doc.fill_gaps_selected().expect("应有终点变化");
    assert_eq!(spans(&doc, 60), vec![(100, 300, 0)], "k60 终点贴合 300");
    assert_eq!(
        spans(&doc, 62),
        vec![(300, 400, 0), (400, 410, 0)],
        "k62 贴合 400；最后一个起点保持 410"
    );
    assert!(doc.data.revision > rev);
    match &action {
        UndoAction::Notes(delta) => {
            assert_eq!(delta.before.len(), 2);
            assert_eq!(delta.after.len(), 2);
        }
        other => panic!("期望副本制 Notes，实际 {other:?}"),
    }

    doc.push_undo(action, "fill", snap);
    assert!(doc.undo(), "undo 应恢复原终点");
    assert_eq!(spans(&doc, 60), vec![(100, 200, 0)]);
    assert_eq!(spans(&doc, 62), vec![(300, 320, 0), (400, 410, 0)]);
    assert!(doc.redo(), "redo 应再次贴合");
    assert_eq!(spans(&doc, 60), vec![(100, 300, 0)]);
}

/// 填缝：长音符被剪短贴合下一个起点；同起点音符终点统一；最后一个起音组不改。
#[test]
fn fill_gaps_trims_overlap_and_unifies_same_start() {
    let mut doc = make_doc_with_note(); // k60 [100,200)
    doc.add_note(0, ev(0, 300, 60)); // 跨过后面所有起点 → 剪短
    doc.add_note(0, ev(100, 200, 60)); // 与 [100,300) 同起点旧终点
    doc.add_note(0, ev(0, 50, 60)); // 与 A 同起点 [0,300)
    doc.add_note(0, ev(300, 400, 60)); // 最后一个起点：保持原终点
    doc.edit.selected.clear();
    doc.edit.selected.add_rect_track(0, 500, 60, 60, 0, 0);

    doc.fill_gaps_selected().expect("应有终点变化");
    let got = spans(&doc, 60);
    assert_eq!(
        got,
        vec![
            (0, 100, 0),
            (0, 100, 0),
            (100, 300, 0),
            (100, 300, 0),
            (300, 400, 0),
        ],
        "重叠剪短 + 同起点统一到 100；最后一个起点保持 400"
    );
}

/// 填缝：只有一个不同起点 → 无变化返回 None，不 bump revision。
#[test]
fn fill_gaps_single_start_returns_none() {
    let mut doc = make_doc_with_note(); // k60 [100,200)（唯一选中音符）
    let before = note_tuples(&doc);
    let rev = doc.data.revision;
    assert!(doc.fill_gaps_selected().is_none());
    assert_eq!(note_tuples(&doc), before);
    assert_eq!(doc.data.revision, rev, "无变化不得 bump revision");
}

/// 填缝：按轨道分组——其他轨道的起点不作为本轨道的贴合目标。
#[test]
fn fill_gaps_groups_by_track() {
    let mut doc = make_doc_tracks(2); // track0 k60 [100,200)
    doc.add_note(1, ev(150, 400, 62)); // track1：若全局分组会把 k60 剪到 150
    doc.edit.selected.clear();
    doc.edit.selected.add_rect_track(0, 1000, 0, 127, 0, 1);
    assert!(
        doc.fill_gaps_selected().is_none(),
        "各轨只有一个起点：不得跨轨道贴合"
    );
    assert_eq!(spans(&doc, 60), vec![(100, 200, 0)]);
    assert_eq!(spans(&doc, 62), vec![(150, 400, 1)]);

    // 在 track0 再放一条：track0 内部贴合，track1 不受影响。
    doc.add_note(0, ev(500, 600, 62));
    doc.fill_gaps_selected().expect("track0 应有贴合");
    assert_eq!(spans(&doc, 60), vec![(100, 500, 0)]);
    assert_eq!(
        spans(&doc, 62),
        vec![(150, 400, 1), (500, 600, 0)],
        "track1 音符不被跨轨影响且自身保持原终点"
    );
}

/// 填缝：框外音符不参与（既不被改，也不作为贴合目标）。
#[test]
fn fill_gaps_ignores_notes_outside_selection() {
    let mut doc = make_doc_with_note(); // k60 [100,200)（选中，选区至 201）
    doc.add_note(0, ev(250, 300, 60)); // 框外
    let before = note_tuples(&doc);
    assert!(
        doc.fill_gaps_selected().is_none(),
        "框外音符不得作为贴合目标"
    );
    assert_eq!(note_tuples(&doc), before, "框外音符不得被修改");
}

/// 填缝：属性筛选生效——被筛掉的音符不参与、不作为贴合目标。
#[test]
fn fill_gaps_honors_selection_filter() {
    let mut doc = make_doc_with_note(); // k60 [100,200) v100
    doc.add_note(0, ev(300, 400, 60));
    doc.add_note(0, ev(500, 600, 60));
    let ids: Vec<u32> = doc.data.model.notes[60].iter().map(|n| n.id).collect();
    set_velocity(&mut doc, 60, ids[2], 30); // 最后一条力度 30 → 被筛选排除
    doc.edit.selected.clear();
    doc.edit.selected.add_rect_track(0, 1000, 60, 60, 0, 0);
    doc.edit.selected.filter.velocity = Some((90, 127));

    doc.fill_gaps_selected().expect("应有贴合到 300");
    assert_eq!(
        spans(&doc, 60),
        vec![(100, 300, 0), (300, 400, 0), (500, 600, 0)],
        "被筛掉的 [500,600) 不参与且不被改"
    );
}

/// 合并：首尾严格相接的链压成一条，保留链首 id/力度，终点取链尾终点。
#[test]
fn merge_adjacent_chain_keeps_head_attributes() {
    let mut doc = make_doc_with_note(); // k60 [100,200)
    doc.add_note(0, ev(200, 250, 60));
    doc.add_note(0, ev(250, 300, 60));
    doc.edit.selected.clear();
    doc.edit.selected.add_rect_track(100, 301, 60, 60, 0, 0);
    let ids: Vec<u32> = doc.data.model.notes[60].iter().map(|n| n.id).collect();
    set_velocity(&mut doc, 60, ids[2], 40); // 链尾力度不同 → 以链首为准
    let snap = doc.capture_snapshot();

    let action = doc.merge_adjacent_selected().expect("应合并成一条");
    assert_eq!(spans(&doc, 60), vec![(100, 300, 0)]);
    let merged = doc.data.model.notes[60][0];
    assert_eq!(merged.id, ids[0], "保留链首 id");
    assert_eq!(merged.velocity, 100, "保留链首力度");
    match &action {
        UndoAction::Notes(delta) => {
            assert_eq!(delta.before.len(), 3, "before 含链上全部音符");
            assert_eq!(delta.after.len(), 1);
        }
        other => panic!("期望副本制 Notes，实际 {other:?}"),
    }

    doc.push_undo(action, "merge", snap);
    assert!(doc.undo(), "undo 应恢复 3 条");
    assert_eq!(doc.data.model.notes[60].len(), 3);
    assert!(doc.redo(), "redo 应再次合并");
    assert_eq!(spans(&doc, 60), vec![(100, 300, 0)]);
    assert!(doc.data.model.notes[60].is_sorted(), "桶保持有序");
}

/// 合并：1 tick 空隙或重叠都断开（不合并）。
#[test]
fn merge_adjacent_gap_or_overlap_breaks_chain() {
    // 1 tick 空隙
    let mut doc = make_doc_with_note(); // k60 [100,200)
    doc.add_note(0, ev(201, 300, 60));
    doc.edit.selected.add_rect_track(0, 1000, 60, 60, 0, 0);
    assert!(
        doc.merge_adjacent_selected().is_none(),
        "1 tick 空隙不得合并"
    );
    assert_eq!(doc.data.model.notes[60].len(), 2);

    // 1 tick 重叠
    let mut doc2 = make_doc_with_note(); // k60 [100,200)
    doc2.add_note(0, ev(199, 300, 60));
    doc2.edit.selected.add_rect_track(0, 1000, 60, 60, 0, 0);
    assert!(doc2.merge_adjacent_selected().is_none(), "重叠不得合并");
    assert_eq!(doc2.data.model.notes[60].len(), 2);
}

/// 合并：链上音符必须全部被框选——被筛选排除的音符会断开链。
#[test]
fn merge_adjacent_requires_all_selected() {
    let mut doc = make_doc_with_note(); // k60 [100,200) 选中
    doc.add_note(0, ev(200, 250, 60)); // 相接
    doc.add_note(0, ev(250, 300, 60)); // 相接
    let ids: Vec<u32> = doc.data.model.notes[60].iter().map(|n| n.id).collect();
    set_velocity(&mut doc, 60, ids[1], 30); // 中间一条力度 30
    doc.edit.selected.add_rect_track(0, 1000, 60, 60, 0, 0);
    doc.edit.selected.filter.velocity = Some((90, 127)); // 中间的排除

    assert!(
        doc.merge_adjacent_selected().is_none(),
        "中间音符未选中 → 链断裂，两侧不合并"
    );
    assert_eq!(doc.data.model.notes[60].len(), 3);
}

/// 合并：同 key 不同轨道不合并；同轨链正常合并。
#[test]
fn merge_adjacent_same_track_only() {
    let mut doc = make_doc_tracks(2); // track0 k60 [100,200)
    doc.add_note(1, ev(200, 300, 60)); // track1 同 key 相接
    doc.edit.selected.clear();
    doc.edit.selected.add_rect_track(0, 1000, 60, 60, 0, 1);
    assert!(
        doc.merge_adjacent_selected().is_none(),
        "跨轨同 key 不得合并"
    );
    assert_eq!(spans(&doc, 60).len(), 2);

    doc.add_note(0, ev(200, 300, 60)); // track0 相接 → 与 track0 链合并
    doc.merge_adjacent_selected().expect("track0 相邻链应合并");
    assert_eq!(
        spans(&doc, 60),
        vec![(100, 300, 0), (200, 300, 1)],
        "只合并 track0 的链，track1 音符不动"
    );
}

/// 合并：同一次点击处理多条链，单 undo 项整体回滚。
#[test]
fn merge_adjacent_multiple_chains_one_undo() {
    let mut doc = make_doc_with_note(); // k60 [100,200)
    doc.add_note(0, ev(200, 300, 60)); // 与上一条相连
    doc.add_note(0, ev(500, 510, 60));
    doc.add_note(0, ev(510, 520, 60));
    doc.add_note(0, ev(520, 530, 60)); // 三条链
    doc.edit.selected.clear();
    doc.edit.selected.add_rect_track(0, 1000, 60, 60, 0, 0);
    let snap = doc.capture_snapshot();

    let action = doc.merge_adjacent_selected().expect("两条链都应合并");
    assert_eq!(spans(&doc, 60), vec![(100, 300, 0), (500, 530, 0)]);
    match &action {
        UndoAction::Notes(delta) => {
            assert_eq!(delta.before.len(), 5);
            assert_eq!(delta.after.len(), 2);
        }
        other => panic!("期望副本制 Notes，实际 {other:?}"),
    }

    doc.push_undo(action, "merge", snap);
    assert!(doc.undo());
    assert_eq!(doc.data.model.notes[60].len(), 5, "一次 undo 恢复全部");
    assert!(doc.redo());
    assert_eq!(spans(&doc, 60), vec![(100, 300, 0), (500, 530, 0)]);
}

#[test]
fn humanize_preview_matches_apply_and_is_independent_of_target_order() {
    use yinhe_types::NoteSource;
    let mut doc = make_doc_with_note();
    // 再补一个同轨双音和弦与不同起点音符，覆盖同步度和多个目标。
    doc.add_note(
        0,
        yinhe_core::NoteEvent {
            id: 0,
            start_tick: 100,
            end_tick: 200,
            key: 64,
            velocity: 90,
        },
    );
    doc.add_note(
        0,
        yinhe_core::NoteEvent {
            id: 0,
            start_tick: 300,
            end_tick: 380,
            key: 67,
            velocity: 70,
        },
    );
    doc.edit.selected.clear();
    doc.edit.selected.add_rect_track(0, 1000, 0, 127, 0, 1);
    doc.edit
        .selected
        .materialize_pending(doc.data.model.as_ref());
    let mut targets: Vec<(yinhe_types::Note, u8)> = Vec::new();
    crate::batch_ops::for_each_selected(&doc.data.model, &doc.edit.selected, |note, key| {
        targets.push((*note, key))
    });
    targets.sort_by_key(|(n, k)| (*k, n.start_tick, n.id));
    assert_eq!(targets.len(), 3);
    let params = HumanizeParams {
        timing: 12,
        timing_unit: HumanizeTimingUnit::Ticks,
        velocity: 16,
        gate: 10,
        gate_unit: HumanizeGateUnit::Percent,
        chord_sync: 80,
        distribution: HumanizeDistribution::Uniform,
    };
    let seed = 0x5EED_1234_5678_9ABC;
    let preview = humanize_preview_notes(&doc.data.model, &targets, params, seed);

    // 目标顺序反转不改变逐音符结果。
    let mut reversed = targets.clone();
    reversed.reverse();
    let mut preview_reversed = humanize_preview_notes(&doc.data.model, &reversed, params, seed);
    preview_reversed.reverse();
    assert_eq!(preview, preview_reversed);

    // 相同种子提交结果与预览逐项一致（ID/音高/起止/力度）。
    let action = doc
        .humanize_selected_with_seed(params, seed)
        .expect("应产生动作");
    let _ = action;
    let applied: Vec<(yinhe_types::Note, u8)> = preview
        .iter()
        .map(|(after, key)| {
            let note = doc
                .data
                .model
                .key_notes_in_range(*key, after.start_tick, after.start_tick.saturating_add(1))
                .find(|n| n.id == after.id)
                .copied()
                .expect("提交后的音符存在");
            (note, *key)
        })
        .collect();
    assert_eq!(applied, preview, "预览与提交逐项一致");
}
