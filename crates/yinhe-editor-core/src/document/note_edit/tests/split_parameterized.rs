use super::*;
use crate::batch_ops;
use crate::document::note_edit::{
    SplitMode, SplitNotesParams, SplitParamError, count_split_result_notes, split_note_pieces,
    split_preview_notes,
};

fn s_params(mode: SplitMode, interval: u32, parts: u32, duty: u8) -> SplitNotesParams {
    SplitNotesParams {
        mode,
        interval,
        parts,
        duty_percent: duty,
    }
}

fn add_selected_note(
    doc: &mut Document,
    track: u16,
    key: u8,
    start: u32,
    end: u32,
    velocity: u8,
) -> u32 {
    let model = Arc::make_mut(&mut doc.data.model);
    let id = model.alloc_note_id().expect("note id");
    let note = yinhe_types::Note {
        id,
        start_tick: start,
        end_tick: end,
        velocity,
        track,
    };
    let mut by_key = std::collections::HashMap::new();
    by_key.insert(key, vec![note]);
    batch_ops::insert_batch(model, by_key);
    doc.data.rebuild_model_dirty();
    doc.data.bump_revision();
    doc.edit
        .selected
        .add_rect_track(start, end.saturating_add(1), key, key, track, track);
    id
}

fn notes_on(doc: &Document, key: u8) -> Vec<(u32, u32, u8, u16, u32)> {
    let mut out: Vec<_> = doc.data.model.notes[key as usize]
        .iter()
        .map(|n| (n.start_tick, n.end_tick, n.velocity, n.track, n.id))
        .collect();
    out.sort_by_key(|n| (n.0, n.4));
    out
}

#[test]
fn split_equal_ten_ticks_into_three_covers_all_and_keeps_attributes() {
    let params = s_params(SplitMode::Equal, 0, 3, 100);
    let note = yinhe_types::Note {
        id: 7,
        start_tick: 100,
        end_tick: 110,
        velocity: 77,
        track: 0,
    };
    let pieces = split_note_pieces(note, &params).unwrap();
    assert_eq!(pieces, vec![(100, 103), (103, 106), (106, 110)]);
    assert_eq!(pieces[0].0, 100);
    assert_eq!(pieces[2].1, 110);

    let mut doc = make_doc_with_note();
    let id10 = add_selected_note(&mut doc, 0, 60, 100, 110, 77);
    let old = *doc.data.model.notes[60]
        .iter()
        .find(|n| n.id == id10)
        .unwrap();
    doc.edit.selected.clear();
    doc.edit.selected.add_rect_track(100, 111, 60, 60, 0, 0);
    doc.edit.selected.set_members([old.id]);
    let before_notes = notes_on(&doc, 60);
    let before_snap = doc.capture_snapshot();
    let action = doc
        .split_selected_notes_parameterized(&params)
        .unwrap()
        .unwrap();
    let after = notes_on(&doc, 60);
    let pieces_after: Vec<_> = after.iter().filter(|n| n.1 <= 110).collect();
    assert_eq!(pieces_after.len(), 3);
    for p in &pieces_after {
        assert_eq!(p.2, 77);
        assert_eq!(p.3, 0);
    }
    assert_eq!(after.iter().filter(|n| n.4 == old.id).count(), 1);
    assert_eq!(pieces_after.first().unwrap().0, 100);
    assert_eq!(pieces_after.last().unwrap().1, 110);
    doc.push_undo(action, "split", before_snap);
    assert!(doc.undo());
    assert_eq!(notes_on(&doc, 60), before_notes);
    assert!(doc.redo());
    assert_eq!(notes_on(&doc, 60), after);
}

#[test]
fn split_equal_duty_leaves_gaps_and_never_zero_length() {
    let params = s_params(SplitMode::Equal, 0, 2, 50);
    let note = yinhe_types::Note {
        id: 1,
        start_tick: 0,
        end_tick: 10,
        velocity: 100,
        track: 0,
    };
    // 10 等分 2 段各 5 tick，50% 四舍五入 → 3 tick（与起点对齐）。
    assert_eq!(
        split_note_pieces(note, &params).unwrap(),
        vec![(0, 3), (5, 8)]
    );
    // 1 tick 片段即使 50% 也至少 1 tick。
    let one = yinhe_types::Note {
        start_tick: 0,
        end_tick: 1,
        ..note
    };
    assert_eq!(
        split_note_pieces(one, &s_params(SplitMode::Equal, 0, 1, 50)).unwrap(),
        vec![(0, 1)]
    );
}

#[test]
fn split_single_part_and_no_cut_return_no_changes() {
    let params = s_params(SplitMode::Equal, 0, 1, 100);
    let mut doc = make_doc_with_note();
    let rev = doc.data.revision;
    assert!(
        doc.split_selected_notes_parameterized(&params)
            .unwrap()
            .is_none()
    );
    assert_eq!(doc.data.revision, rev);

    // 网格模式音符恰在网格边界内：100..200，网格 100 → 切点 200 在边界不切。
    let grid = s_params(SplitMode::Grid, 100, 0, 100);
    assert!(
        doc.split_selected_notes_parameterized(&grid)
            .unwrap()
            .is_none()
    );
    assert_eq!(doc.data.revision, rev);
}

#[test]
fn split_grid_keeps_partial_head_and_tail() {
    // 音符 [10, 60]，网格 30：内部切点 30 → [10,30) + [30,60)。
    let note = yinhe_types::Note {
        id: 1,
        start_tick: 10,
        end_tick: 60,
        velocity: 100,
        track: 0,
    };
    assert_eq!(
        split_note_pieces(note, &s_params(SplitMode::Grid, 30, 0, 100)).unwrap(),
        vec![(10, 30), (30, 60)]
    );
    // 跨格短尾 [35, 70] 网格 30：内部切点 60 → [35,60)+[60,70)。
    let short = yinhe_types::Note {
        start_tick: 35,
        end_tick: 70,
        ..note
    };
    assert_eq!(
        split_note_pieces(short, &s_params(SplitMode::Grid, 30, 0, 100)).unwrap(),
        vec![(35, 60), (60, 70)]
    );
}

#[test]
fn split_rejects_invalid_inputs_atomically() {
    let mut doc = make_doc_with_note(); // k60 [100,200)
    doc.add_note(0, ev(300, 303, 62)); // 3 tick 短音
    doc.edit.selected.clear();
    doc.edit.selected.add_rect_track(100, 400, 60, 62, 0, 0);
    let before = (
        doc.data.model.notes[60].len(),
        doc.data.model.notes[62].len(),
    );
    for params in [
        s_params(SplitMode::Equal, 0, 0, 100),
        s_params(SplitMode::Equal, 0, 4, 100), // 3 tick 目标无法等分 4 段
        s_params(SplitMode::Grid, 0, 0, 100),
        s_params(SplitMode::Grid, 100, 0, 0),
        s_params(SplitMode::Grid, 100, 0, 101),
    ] {
        let err = doc.split_selected_notes_parameterized(&params).unwrap_err();
        assert!(matches!(
            err,
            SplitParamError::ZeroParts
                | SplitParamError::PartsExceedLength
                | SplitParamError::NoGrid
                | SplitParamError::InvalidDuty
        ));
        assert_eq!(doc.data.model.notes[60].len(), before.0);
        assert_eq!(doc.data.model.notes[62].len(), before.1);
    }
    // 等分 3 对 3 tick 音符合法：恰好成功。
    let ok = s_params(SplitMode::Equal, 0, 3, 100);
    let one = *doc.data.model.notes[62].iter().next().unwrap();
    assert_eq!(
        split_note_pieces(one, &ok).unwrap(),
        vec![(300, 301), (301, 302), (302, 303)]
    );
}

#[test]
fn split_respects_locked_hidden_tracks_and_leaves_bystanders() {
    let mut doc = make_doc_with_note();
    doc.add_note(0, ev(100, 200, 62)); // 旁观音符（未选中）
    let bystander = notes_on(&doc, 62);
    // 锁定轨：不切。
    doc.edit.track_locked = vec![true];
    let rev = doc.data.revision;
    assert!(
        doc.split_selected_notes_parameterized(&s_params(SplitMode::Equal, 0, 2, 100))
            .unwrap()
            .is_none()
    );
    assert_eq!(doc.data.revision, rev);
    doc.edit.track_locked = vec![false];
    // 隐藏轨：不切。
    doc.edit.track_pianoroll_visible = vec![false];
    assert!(
        doc.split_selected_notes_parameterized(&s_params(SplitMode::Equal, 0, 2, 100))
            .unwrap()
            .is_none()
    );
    doc.edit.track_pianoroll_visible = vec![true];

    // 恢复选区只选 k60；旁观 k62 不动。
    doc.edit.selected.clear();
    doc.edit.selected.add_rect_track(100, 201, 60, 60, 0, 0);
    assert!(
        doc.split_selected_notes_parameterized(&s_params(SplitMode::Equal, 0, 2, 100))
            .unwrap()
            .is_some()
    );
    assert_eq!(notes_on(&doc, 62), bystander);
    assert_eq!(notes_on(&doc, 60).len(), 2);
}

#[test]
fn split_preview_count_matches_commit_for_duplicate_onsets() {
    let mut doc = make_doc_with_note();
    let id2 = add_selected_note(&mut doc, 0, 60, 100, 200, 80);
    assert_ne!(
        doc.data.model.notes[60]
            .iter()
            .find(|n| n.id == id2)
            .map(|n| n.velocity),
        None
    );
    doc.edit.selected.clear();
    doc.edit.selected.add_rect_track(100, 201, 60, 60, 0, 0);
    let originals = doc.editable_selected_notes();
    assert_eq!(originals.len(), 2, "同 tick 重音按身份分别计数");
    let params = s_params(SplitMode::Equal, 0, 4, 70);
    let count = count_split_result_notes(&originals, &params).unwrap();
    assert_eq!(count, 8);
    let preview = split_preview_notes(&originals, &params).unwrap();
    assert_eq!(preview.len(), count);
    assert!(preview.iter().any(|(n, _)| n.id == 0));
    doc.split_selected_notes_parameterized(&params)
        .unwrap()
        .unwrap();
    // 每颗原音符 4 段，共 8 颗；力度各自保留。
    let after = notes_on(&doc, 60);
    assert_eq!(after.len(), 8);
    assert_eq!(after.iter().filter(|n| n.2 == 100).count(), 4);
    assert_eq!(after.iter().filter(|n| n.2 == 80).count(), 4);
}
