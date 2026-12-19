//! 音阶模式：隐藏音安全、按级移动/复制与跨调式撤销重放。

use yinhe_types::{PitchLayout, PitchShift, ScaleType, ScaleViewMode, WorkingScale};

use super::*;

fn select_scale_rect(doc: &mut Document, layout: &PitchLayout, key_lo: u8, key_hi: u8) {
    let keys = layout.editable_keys();
    doc.edit.selected.clear();
    doc.edit.selected.set_editable_keys(Some(keys));
    doc.edit
        .selected
        .add_rect_track_keys(0, 1000, key_lo, key_hi, 0, 0, Some(keys));
    let model = doc.data.model.clone();
    doc.edit.selected.materialize_pending(&*model);
}

fn has_note_at(doc: &Document, key: u8, tick: u32) -> bool {
    doc.data.model.notes[key as usize]
        .range(tick, tick + 1)
        .next()
        .is_some()
}

#[test]
fn scale_delete_skips_hidden_out_of_scale_notes() {
    let mut doc = make_doc_with_note(); // C4(60) @100..200
    for key in [61u8, 62, 64] {
        doc.add_note(
            0,
            NoteEvent {
                id: 0,
                start_tick: 100,
                end_tick: 200,
                key,
                velocity: 100,
            },
        );
    }
    let layout = PitchLayout::new(128, WorkingScale::C_MAJOR, ScaleViewMode::Scale);
    doc.edit.pianoroll_view.layout = layout.clone();
    select_scale_rect(&mut doc, &layout, 60, 64);

    doc.delete_selected().expect("应删除调内音符");
    assert!(!has_note_at(&doc, 60, 100));
    assert!(!has_note_at(&doc, 62, 100));
    assert!(!has_note_at(&doc, 64, 100));
    assert!(has_note_at(&doc, 61, 100), "隐藏的 C#4 不得被误删");
}

#[test]
fn select_all_then_collapse_does_not_touch_hidden_key() {
    let mut doc = make_doc_with_note(); // C4
    for key in [61u8, 62] {
        doc.add_note(
            0,
            NoteEvent {
                id: 0,
                start_tick: 100,
                end_tick: 200,
                key,
                velocity: 100,
            },
        );
    }
    // 全部模式下全选（固化当时的可编辑键集）。
    doc.edit.pianoroll_view.layout = PitchLayout::for_key_count(128);
    doc.select_all_pr();
    assert!(!doc.edit.selected.is_empty());
    // 折叠到 C 大调（模拟视图切到音阶并同步当前可编辑键集）。
    let scale = PitchLayout::new(128, WorkingScale::C_MAJOR, ScaleViewMode::Scale);
    doc.edit.pianoroll_view.layout = scale.clone();
    doc.edit
        .selected
        .set_editable_keys(Some(scale.editable_keys()));

    doc.delete_selected().expect("应删除调内音符");
    assert!(!has_note_at(&doc, 60, 100));
    assert!(!has_note_at(&doc, 62, 100));
    assert!(has_note_at(&doc, 61, 100), "折叠后隐藏的 C# 不应被全选误删");
}

#[test]
fn scale_group_move_uses_rows_and_undo_redo_survives_layout_change() {
    let mut doc = make_doc_with_note(); // C4(60)
    for key in [64u8, 67] {
        doc.add_note(
            0,
            NoteEvent {
                id: 0,
                start_tick: 100,
                end_tick: 200,
                key,
                velocity: 100,
            },
        );
    }
    let layout = PitchLayout::new(128, WorkingScale::C_MAJOR, ScaleViewMode::Scale);
    doc.edit.pianoroll_view.layout = layout.clone();
    select_scale_rect(&mut doc, &layout, 60, 67);

    let before = doc.capture_snapshot();
    let action = doc
        .move_selected_notes_by_rows(0, &layout, 1)
        .expect("按级移动应成功");
    assert!(matches!(action, UndoAction::MoveNotesRows { .. }));
    // C E G → D F A
    for (old, new) in [(60u8, 62u8), (64, 65), (67, 69)] {
        assert!(!has_note_at(&doc, old, 100));
        assert!(has_note_at(&doc, new, 100), "应落到 {new}");
    }
    doc.push_undo(action, "scale move", before);

    // 切到另一个调式后撤销/重做仍按操作时的布局映射重放。
    let other = PitchLayout::new(
        128,
        WorkingScale {
            root: 2,
            scale: ScaleType::Major,
        },
        ScaleViewMode::Scale,
    );
    doc.edit.pianoroll_view.layout = other.clone();
    doc.edit
        .selected
        .set_editable_keys(Some(other.editable_keys()));

    let (ts, te, _, _, _, _) = doc.edit.selected.rects[0];
    assert!(ts <= 100 && te > 100);
    assert!(doc.undo(), "撤销");
    for key in [60u8, 64, 67] {
        assert!(has_note_at(&doc, key, 100), "撤销应回到 {key}");
    }
    assert!(doc.redo(), "重做");
    for key in [62u8, 65, 69] {
        assert!(has_note_at(&doc, key, 100), "重做应回到 {key}");
    }

    // 切回 C 大调并重新同步选区键集后，整组 +5 行：D F A → B D F。
    doc.edit.pianoroll_view.layout = layout.clone();
    doc.edit
        .selected
        .set_editable_keys(Some(layout.editable_keys()));
    let action6 = doc
        .move_selected_notes_by_rows(0, &layout, 5)
        .expect("+5 行应从 D F A 到 B D F");
    assert!(matches!(action6, UndoAction::MoveNotesRows { .. }));
    assert!(has_note_at(&doc, 71, 100));
    assert!(has_note_at(&doc, 74, 100));
    assert!(has_note_at(&doc, 77, 100));
}

#[test]
fn duplicate_to_rows_keeps_original_and_creates_diatonic_chord() {
    let mut doc = make_doc_with_note(); // C4
    for key in [64u8, 67] {
        doc.add_note(
            0,
            NoteEvent {
                id: 0,
                start_tick: 100,
                end_tick: 200,
                key,
                velocity: 100,
            },
        );
    }
    let layout = PitchLayout::new(128, WorkingScale::C_MAJOR, ScaleViewMode::Scale);
    doc.edit.pianoroll_view.layout = layout.clone();
    select_scale_rect(&mut doc, &layout, 60, 67);
    let pitch = PitchShift::Rows {
        layout: layout.clone(),
        delta_rows: 6,
    };
    let action = doc
        .duplicate_selected_to_pitch(0, &pitch)
        .expect("按级复制应成功");
    assert!(matches!(action, UndoAction::Notes(_)));
    // 原和弦保留，副本为 B D F。
    for key in [60u8, 64, 67, 71, 74, 77] {
        assert!(has_note_at(&doc, key, 100), "key {key} 应存在");
    }
}

#[test]
fn hidden_members_skip_group_move_and_property_write() {
    let mut doc = make_doc_with_note(); // C4
    for (key, velocity) in [(61u8, 80u8), (62u8, 100u8)] {
        doc.add_note(
            0,
            NoteEvent {
                id: 0,
                start_tick: 100,
                end_tick: 200,
                key,
                velocity,
            },
        );
    }
    let layout = PitchLayout::new(128, WorkingScale::C_MAJOR, ScaleViewMode::Scale);
    doc.edit.pianoroll_view.layout = layout.clone();
    // 成员位图显式包含隐藏的 C#（模拟展开时选中后收起）。
    let ids: Vec<u32> = [60u8, 61, 62]
        .iter()
        .flat_map(|&k| doc.data.model.notes[k as usize].iter().map(|n| n.id))
        .collect();
    doc.edit.selected.clear();
    doc.edit
        .selected
        .set_editable_keys(Some(layout.editable_keys()));
    doc.edit
        .selected
        .add_rect_track_keys(0, 1000, 60, 62, 0, 0, None);
    doc.edit.selected.set_members(ids);

    doc.adjust_selected_velocity(20).expect("属性写入成功");
    assert_eq!(
        doc.data.model.notes[61].get(0).unwrap().velocity,
        80,
        "隐藏成员力度不变"
    );
    assert_eq!(doc.data.model.notes[60].get(0).unwrap().velocity, 120);
    assert_eq!(doc.data.model.notes[62].get(0).unwrap().velocity, 120);

    doc.move_selected_notes_by_rows(0, &layout, 1)
        .expect("组移动成功");
    assert!(has_note_at(&doc, 61, 100), "隐藏成员位置不变");
    assert!(has_note_at(&doc, 62, 100)); // C4 -> D4
    assert!(has_note_at(&doc, 64, 100)); // D4 -> E4
}
