//! H0 基线回归：身份、无变化、历史与旧行为样本。
//!
//! 这些断言在新增桌面编辑 HUD 之前建立，HUD 与侧栏复用同一套 Document
//! 字段编辑/Humanize 入口时不得改变结果。

use super::*;
use crate::num_expr::parse_num_expr;

fn doc_with_two_velocities() -> Document {
    let mut doc = make_doc_with_note();
    doc.edit.selected.clear();
    // 清掉初始音符：只保留下面两颗可控音符。
    {
        let model = Arc::make_mut(&mut doc.data.model);
        model.notes[60] = Default::default();
        model.rebuild();
        doc.edit.selected.clear();
    }
    for (start, vel) in [(0u32, 40u8), (100u32, 80u8)] {
        let mut ev = ev(start, start + 100, 60);
        ev.velocity = vel;
        doc.add_note(0, ev).expect("add note");
    }
    doc.edit.selected.clear();
    doc.edit.selected.add_rect_track(0, 300, 60, 60, 0, 0);
    doc
}

fn velocities(doc: &Document, key: u8) -> Vec<u8> {
    doc.data.model.notes[key as usize]
        .iter()
        .map(|n| n.velocity)
        .collect()
}

#[test]
fn hud_batch_velocity_samples_match_legacy_results() {
    for (expr, expected) in [
        ("+10", vec![50u8, 90u8]),
        ("x0.8", vec![32u8, 64u8]),
        ("100", vec![100u8, 100u8]),
    ] {
        let mut doc = doc_with_two_velocities();
        let before = doc.capture_snapshot();
        let ops = parse_num_expr(expr).expect("expression parses");
        let action = doc
            .apply_note_field_edit(NoteField::Velocity, &ops)
            .expect("expression changes velocity");
        doc.push_undo(action, "batch", before);
        assert_eq!(velocities(&doc, 60), expected, "expr {expr}");
        assert_eq!(doc.undo_past_len(), 1);
        assert!(doc.undo());
        assert_eq!(velocities(&doc, 60), vec![40, 80], "undo restores {expr}");
        assert!(doc.redo());
        assert_eq!(velocities(&doc, 60), expected, "redo restores {expr}");
    }
}

#[test]
fn hud_identity_edits_only_explicit_member_at_duplicate_position() {
    let mut doc = make_doc_tracks(2);
    {
        let model = Arc::make_mut(&mut doc.data.model);
        model.notes[60] = Default::default();
        model.notes[62] = Default::default();
        model.rebuild();
        doc.edit.selected.clear();
    }
    // 同轨同 tick 同 key 的重音 A/B；另一轨同位置 C；旁观 D。
    let mut a = ev(100, 200, 60);
    a.velocity = 40;
    let mut b = ev(100, 200, 60);
    b.velocity = 120;
    let mut c = ev(100, 200, 60);
    c.velocity = 70;
    let mut d = ev(300, 360, 62);
    d.velocity = 90;
    doc.add_note(0, a).unwrap();
    doc.add_note(0, b).unwrap();
    doc.add_note(1, c).unwrap();
    doc.add_note(0, d).unwrap();
    let id_a = doc.data.model.notes[60]
        .iter()
        .find(|n| n.track == 0 && n.velocity == 40)
        .unwrap()
        .id;
    doc.edit.selected.clear();
    doc.edit.selected.add_rect_track(100, 201, 60, 60, 0, 0);
    doc.edit.selected.set_members([id_a]);

    let before = doc.capture_snapshot();
    let ops = parse_num_expr("+10").unwrap();
    let action = doc
        .apply_note_field_edit(NoteField::Velocity, &ops)
        .unwrap();
    doc.push_undo(action, "hud", before);
    let track0: Vec<(u32, u8)> = doc.data.model.notes[60]
        .iter()
        .filter(|n| n.track == 0)
        .map(|n| (n.id, n.velocity))
        .collect();
    assert!(track0.contains(&(id_a, 50)), "只改显式成员 A: {track0:?}");
    assert!(
        track0.iter().any(|&(id, v)| id != id_a && v == 120),
        "同位置 B 不动"
    );
    assert_eq!(
        doc.data.model.notes[60]
            .iter()
            .find(|n| n.track == 1)
            .unwrap()
            .velocity,
        70,
        "其他轨不动"
    );
    assert_eq!(
        doc.data.model.notes[62].iter().next().unwrap().velocity,
        90,
        "旁观 D 不动"
    );

    // 撤销恢复，重做一致。
    assert!(doc.undo());
    assert!(
        doc.data.model.notes[60]
            .iter()
            .any(|n| n.id == id_a && n.velocity == 40)
    );
    assert!(doc.redo());
    assert!(
        doc.data.model.notes[60]
            .iter()
            .any(|n| n.id == id_a && n.velocity == 50)
    );
}

#[test]
fn hud_overlapping_rects_apply_once_and_leave_bystander_track() {
    let mut doc = make_doc_tracks(2);
    {
        let model = Arc::make_mut(&mut doc.data.model);
        model.notes[60] = Default::default();
        model.rebuild();
        doc.edit.selected.clear();
    }
    let mut a = ev(100, 200, 60);
    a.velocity = 40;
    let mut b = ev(120, 180, 60);
    b.velocity = 60;
    let mut c = ev(100, 200, 60);
    c.velocity = 70;
    doc.add_note(0, a).unwrap();
    doc.add_note(0, b).unwrap();
    doc.add_note(1, c).unwrap();
    doc.edit.selected.clear();
    // 交叠选框重复覆盖同一颗音符。
    doc.edit.selected.add_rect_track(90, 210, 60, 60, 0, 0);
    doc.edit.selected.add_rect_track(100, 150, 60, 60, 0, 0);
    let ops = parse_num_expr("+10").unwrap();
    let action = doc
        .apply_note_field_edit(NoteField::Velocity, &ops)
        .expect("overlapping rects edit");
    doc.push_undo(action, "hud", doc.capture_snapshot());
    let mut track0: Vec<u8> = doc.data.model.notes[60]
        .iter()
        .filter(|n| n.track == 0)
        .map(|n| n.velocity)
        .collect();
    track0.sort_unstable();
    assert_eq!(track0, vec![50, 70], "每颗只应用一次 +10");
    assert_eq!(
        doc.data.model.notes[60]
            .iter()
            .find(|n| n.track == 1)
            .unwrap()
            .velocity,
        70
    );
    assert_eq!(doc.undo_past_len(), 1);
}

#[test]
fn hud_noop_edit_keeps_history_dirty_and_revision_unchanged() {
    let mut doc = doc_with_two_velocities();
    doc.file_path = Some("hud-baseline.yin".into());
    doc.mark_saved();
    assert!(!doc.is_dirty());
    let history_len = doc.undo_past_len();
    let marker = doc.undo_marker();
    let revision = doc.data.revision;
    for expr in ["+0", "x1", "-0", "=v"] {
        let ops = parse_num_expr(expr).unwrap();
        assert!(
            doc.apply_note_field_edit(NoteField::Velocity, &ops)
                .is_none(),
            "无变化表达式 {expr} 不得产生 undo"
        );
    }
    // Gate/Tick/Key 同样：输入后结果与当前值相同。
    for (field, expr) in [
        (NoteField::Gate, "+0"),
        (NoteField::Tick, "+0"),
        (NoteField::Key, "+0"),
    ] {
        let ops = parse_num_expr(expr).unwrap();
        assert!(
            doc.apply_note_field_edit(field, &ops).is_none(),
            "{field:?} {expr} 无变化不得产生 undo"
        );
    }
    assert_eq!(doc.undo_past_len(), history_len);
    assert_eq!(doc.undo_marker(), marker);
    assert_eq!(doc.data.revision, revision, "无变化不得推进修订号");
    assert!(!doc.is_dirty(), "无变化不得置脏");
}

#[test]
fn hud_humanize_fixed_seed_legacy_sample_is_stable() {
    // 固定样本：三颗不同角色音符，默认弹窗参数（8ms/6/5%/80/自然分布）。
    let mut doc = make_doc_with_note();
    doc.edit.selected.clear();
    {
        let model = Arc::make_mut(&mut doc.data.model);
        model.notes[60] = Default::default();
        model.notes[64] = Default::default();
        model.rebuild();
    }
    for (key, start, end, vel) in [
        (60u8, 100u32, 200u32, 100u8),
        (64, 100, 220, 90),
        (60, 300, 420, 110),
    ] {
        let mut ev = ev(start, end, key);
        ev.velocity = vel;
        doc.add_note(0, ev).unwrap();
    }
    doc.edit.selected.clear();
    doc.edit.selected.add_rect_track(0, 500, 60, 64, 0, 0);
    let params = HumanizeParams {
        timing: 8,
        timing_unit: HumanizeTimingUnit::Milliseconds,
        velocity: 6,
        gate: 5,
        gate_unit: HumanizeGateUnit::Percent,
        chord_sync: 80,
        distribution: HumanizeDistribution::Natural,
    };
    let action = doc
        .humanize_selected_with_seed(params, 0x0BAD_5EED_5757_1234)
        .expect("humanize sample changes notes");
    let mut after: Vec<(u8, u32, u32, u8)> = Vec::new();
    for key in [60u8, 64] {
        for n in doc.data.model.notes[key as usize].iter() {
            after.push((key, n.start_tick, n.end_tick, n.velocity));
        }
    }
    // H0.2 旧行为样本：之后任何改动必须保持该确定性输出。
    assert_eq!(
        after,
        vec![(60, 102, 199, 102), (60, 299, 416, 107), (64, 102, 224, 91),]
    );
    assert!(action_is_notes(&action));
    // 同种子在独立文档上重复得到相同样本。
    let mut doc2 = make_doc_with_note();
    doc2.edit.selected.clear();
    {
        let model = Arc::make_mut(&mut doc2.data.model);
        model.notes[60] = Default::default();
        model.notes[64] = Default::default();
        model.rebuild();
    }
    for (key, start, end, vel) in [
        (60u8, 100u32, 200u32, 100u8),
        (64, 100, 220, 90),
        (60, 300, 420, 110),
    ] {
        let mut ev = ev(start, end, key);
        ev.velocity = vel;
        doc2.add_note(0, ev).unwrap();
    }
    doc2.edit.selected.clear();
    doc2.edit.selected.add_rect_track(0, 500, 60, 64, 0, 0);
    doc2.humanize_selected_with_seed(params, 0x0BAD_5EED_5757_1234);
    let mut after2: Vec<(u8, u32, u32, u8)> = Vec::new();
    for key in [60u8, 64] {
        for n in doc2.data.model.notes[key as usize].iter() {
            after2.push((key, n.start_tick, n.end_tick, n.velocity));
        }
    }
    assert_eq!(after, after2);
}

fn action_is_notes(action: &UndoAction) -> bool {
    matches!(action, UndoAction::Notes(_))
}

#[test]
fn hud_relative_gate_key_tick_keep_spacing_and_bystanders() {
    let mut doc = doc_with_two_velocities();
    // 初始：key60 @0..100 / @100..200；改成不同音高并加一颗旁观音符。
    let ops = parse_num_expr("+10").unwrap();
    doc.apply_note_field_edit(NoteField::Gate, &ops).unwrap();
    let ops = parse_num_expr("+2").unwrap();
    doc.apply_note_field_edit(NoteField::Key, &ops).unwrap();
    doc.edit.selected.clear();
    doc.edit.selected.add_rect_track(0, 300, 62, 62, 0, 0);
    let mut bystander = ev(500, 600, 70);
    bystander.velocity = 90;
    doc.add_note(0, bystander).unwrap();
    let snapshot = |doc: &Document| {
        let mut out = Vec::new();
        for key in [62u8, 70] {
            for n in doc.data.model.notes[key as usize].iter() {
                out.push((key, n.start_tick, n.end_tick, n.velocity));
            }
        }
        out
    };
    let before = snapshot(&doc);

    // 起点整体 +20：保留两颗间距 100，旁观者不变。
    let before_snap = doc.capture_snapshot();
    let action = doc
        .apply_note_field_edit(NoteField::Tick, &parse_num_expr("+20").unwrap())
        .unwrap();
    doc.push_undo(action, "tick", before_snap);
    let notes62: Vec<_> = doc.data.model.notes[62]
        .iter()
        .map(|n| (n.start_tick, n.end_tick))
        .collect();
    assert_eq!(notes62, vec![(20, 130), (120, 230)]);
    assert_eq!(snapshot(&doc)[2], before[2], "旁观者不变");
    assert!(doc.undo());
    assert_eq!(snapshot(&doc), before);

    // 力度/音高/起点相对拖动请求走同一 apply_note_field_edit 规则。
    let req = crate::num_expr::parse_num_expr("+0").unwrap();
    assert!(doc.apply_note_field_edit(NoteField::Gate, &req).is_none());
}

#[test]
fn hud_summary_ranges_track_min_max_without_losing_uniform_values() {
    let doc = doc_with_two_velocities(); // 0..100 / 100..200：两颗 gate 都是 100
    let summary = crate::batch_ops::summarize_selected(&doc.data.model, &doc.edit.selected);
    assert_eq!(summary.count, 2);
    assert_eq!(summary.velocity, None);
    assert_eq!(summary.velocity_range, Some((40, 80)));
    assert_eq!(summary.tick_range, Some((0, 100)));
    assert_eq!(summary.key_range, Some((60, 60)));
    assert_eq!(summary.gate_range, Some((100, 100)));
}
