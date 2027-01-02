use super::*;
use crate::batch_ops;
use crate::document::note_edit::{QuantizeNotesParams, quantize_note};

fn q_params(interval: u32, start: bool, length: bool, strength: u8) -> QuantizeNotesParams {
    QuantizeNotesParams {
        interval,
        quantize_start: start,
        quantize_length: length,
        strength,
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
fn quantize_strength_table_matches_spec() {
    for (start, strength, expected) in [
        (110u32, 100u8, 120u32),
        (245, 100, 240),
        (370, 100, 360),
        (110, 50, 115),
        (245, 50, 243),
        (370, 50, 365),
        (110, 0, 110),
    ] {
        let note = yinhe_types::Note {
            id: 1,
            start_tick: start,
            end_tick: start + 60,
            velocity: 100,
            track: 0,
        };
        let got = quantize_note(note, &q_params(120, true, false, strength));
        assert_eq!(
            got.start_tick, expected,
            "start={start} strength={strength}"
        );
        assert_eq!(got.end_tick - got.start_tick, 60, "起点单改保持原 gate");
    }
}

#[test]
fn quantize_tie_goes_later_and_length_rounds_positive_grid() {
    // 180 距 120/240 等距 → 取较晚 240。
    assert_eq!(
        quantize_note(
            yinhe_types::Note {
                id: 1,
                start_tick: 180,
                end_tick: 240,
                velocity: 100,
                track: 0,
            },
            &q_params(120, true, false, 100)
        )
        .start_tick,
        240
    );
    // 长度 50 短音向最近正时值 120 靠拢；60 等距取较晚 120。
    for (len, expected) in [(50u32, 120u32), (60, 120), (180, 240)] {
        let note = yinhe_types::Note {
            id: 1,
            start_tick: 240,
            end_tick: 240 + len,
            velocity: 100,
            track: 0,
        };
        let got = quantize_note(note, &q_params(120, false, true, 100));
        assert_eq!(got.start_tick, 240, "长度单改保持起点");
        assert_eq!(got.end_tick, 240 + expected, "len={len}");
    }
}

#[test]
fn quantize_both_fields_use_original_values() {
    // 同时勾选：起点 245→240，原 gate 115→120，均按 50% 从原值算。
    let note = yinhe_types::Note {
        id: 1,
        start_tick: 245,
        end_tick: 360,
        velocity: 100,
        track: 0,
    };
    let got = quantize_note(note, &q_params(120, true, true, 50));
    assert_eq!(got.start_tick, 243);
    assert_eq!(got.end_tick - got.start_tick, 118);
}

#[test]
fn quantize_skips_locked_hidden_non_midi_and_handles_disabled() {
    let mut doc = make_doc_with_note(); // k60 [100,200) track 0
    // 关掉两项：无变化、不推进修订。
    let rev = doc.data.revision;
    assert!(
        doc.quantize_selected_notes(&q_params(120, false, false, 100))
            .is_none()
    );
    assert_eq!(doc.data.revision, rev);
    // 网格不可用：禁写。
    assert!(
        doc.quantize_selected_notes(&q_params(0, true, false, 100))
            .is_none()
    );

    // 锁定轨不处理。
    doc.edit.track_locked = vec![true];
    let rev = doc.data.revision;
    assert!(
        doc.quantize_selected_notes(&q_params(120, true, false, 100))
            .is_none()
    );
    assert_eq!(doc.data.revision, rev);
    doc.edit.track_locked = vec![false];

    // 隐藏轨不处理。
    doc.edit.track_pianoroll_visible = vec![false];
    assert!(
        doc.quantize_selected_notes(&q_params(120, true, false, 100))
            .is_none()
    );
    doc.edit.track_pianoroll_visible = vec![true];

    // 非 MIDI 轨不处理。
    let model = Arc::make_mut(&mut doc.data.model);
    Arc::make_mut(&mut model.tracks[0]).kind = yinhe_core::TrackKind::Audio;
    assert!(
        doc.quantize_selected_notes(&q_params(120, true, false, 100))
            .is_none()
    );
}

#[test]
fn quantize_preserves_overlap_duplicate_identity_and_undo_redo_branch() {
    let mut doc = make_doc_with_note();
    // 同键、同起点重叠的两颗重音各自保留。
    let id_extra = add_selected_note(&mut doc, 0, 60, 110, 200, 80);
    doc.edit.selected.clear();
    doc.edit.selected.add_rect_track(100, 201, 60, 60, 0, 0);
    let orig = notes_on(&doc, 60);
    assert_eq!(orig.len(), 2);
    let rev = doc.data.revision;
    let before = doc.capture_snapshot();
    let action = doc
        .quantize_selected_notes(&q_params(120, true, false, 100))
        .expect("量化应产生 undo");
    let quantized = notes_on(&doc, 60);
    assert_eq!(quantized.len(), 2);
    assert_eq!(quantized[0].0, 120);
    assert_eq!(quantized[1].0, 120);
    assert!(quantized.iter().any(|n| n.2 == 100));
    assert!(quantized.iter().any(|n| n.2 == 80));
    assert!(quantized.iter().any(|n| n.4 == id_extra));
    assert_eq!(doc.data.model.notes[60].len(), 2);
    assert!(doc.data.revision > rev);
    doc.push_undo(action, "quantize", before);
    assert!(doc.undo());
    assert_eq!(notes_on(&doc, 60), orig);
    assert!(doc.redo());
    assert_eq!(notes_on(&doc, 60), quantized);
    // 撤销后新分支仍可量化到不同强度。
    assert!(doc.undo());
    let before2 = doc.capture_snapshot();
    let action2 = doc
        .quantize_selected_notes(&q_params(120, true, false, 50))
        .expect("新分支量化");
    doc.push_undo(action2, "quantize", before2);
    let half = notes_on(&doc, 60);
    assert!(
        half.iter().any(|n| n.0 == 110),
        "原 100 音符 50% → 110: {half:?}"
    );
    assert!(
        half.iter().any(|n| n.0 == 115),
        "原 110 音符 50% → 115: {half:?}"
    );
}

#[test]
fn quantize_never_emits_zero_length_or_wraps_at_model_max() {
    // 异常零长度音符：量化后至少 1 tick。
    let zero = yinhe_types::Note {
        id: 1,
        start_tick: 110,
        end_tick: 110,
        velocity: 100,
        track: 0,
    };
    let got = quantize_note(zero, &q_params(120, true, false, 100));
    assert_eq!((got.start_tick, got.end_tick), (120, 121));
    let len_only = quantize_note(zero, &q_params(120, false, true, 100));
    assert_eq!((len_only.start_tick, len_only.end_tick), (110, 230));

    // 模型上界附近：宽位运算夹在合法 u32 范围，不回绕、不零长度。
    let edge = yinhe_types::Note {
        id: 1,
        start_tick: u32::MAX - 10,
        end_tick: u32::MAX,
        velocity: 100,
        track: 0,
    };
    let got = quantize_note(edge, &q_params(120, true, true, 100));
    assert!(got.start_tick < got.end_tick);
    assert_eq!(got.end_tick, u32::MAX);
    assert!(got.start_tick >= edge.start_tick || got.start_tick == u32::MAX - 120);
}

#[test]
fn quantize_project_grid_tie_at_bar_boundary_prefers_later() {
    // 3/4 拍号 ppq=480：小节 0..1440，1/4 档 120；小节边界 1440 合法候选。
    // 网格 120 + 3/4 下每小节 12 格整除，没有残差；用 7 tick 网格测跨拍号原点变化：
    // 第 2 小节起点 1440 是 7 的倍数（1440/7 不整除），新小节网格以 1440 为原点。
    let mut doc = make_doc_with_note();
    let model = Arc::make_mut(&mut doc.data.model);
    Arc::make_mut(&mut model.conductor).time_sig = vec![yinhe_types::TimeSigEvent {
        tick: 0,
        numerator: 3,
        denominator: 2,
    }];
    doc.edit.quantize_pianoroll = crate::quantize::QuantizePreset::Absolute(512);
    let grid = crate::document::note_edit::QuantizeGridContext::from_model(&doc.data.model);
    let params = QuantizeNotesParams {
        interval: 512,
        quantize_start: true,
        quantize_length: false,
        strength: 100,
    };
    let note = |start: u32| yinhe_types::Note {
        id: 1,
        start_tick: start,
        end_tick: start + 10,
        velocity: 100,
        track: 0,
    };
    // 小节 2 起点 1440：1450 距 1440=10，距 1952=502 → 1440（不是全局 512 倍数 1536）。
    let after = crate::document::note_edit::quantize_note_with_context(note(1450), &params, &grid);
    assert_eq!(after.start_tick, 1440);
    // 等距：1440..1952 中点 1696，距两端相等 → 取较晚 1952。
    let tie = crate::document::note_edit::quantize_note_with_context(note(1696), &params, &grid);
    assert_eq!(tie.start_tick, 1952);
    // 小节边界 1440 前一点（上一小节网格 1024/1536 越界），最近为小节边界 1440。
    let prev = crate::document::note_edit::quantize_note_with_context(note(1430), &params, &grid);
    assert_eq!(prev.start_tick, 1440);
}
