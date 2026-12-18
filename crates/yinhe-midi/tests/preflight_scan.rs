//! 超大 MIDI 预检：原始轨目录扫描 + 选中轨转换。

use std::sync::atomic::{AtomicBool, Ordering};

use yinhe_midi::{
    MidiError, MidiImportEncoding, parse_bytes, parse_bytes_with_track_selection,
    parse_bytes_with_track_selection_cancel, parse_file_with_track_selection,
    parse_file_with_track_selection_cancel, scan_bytes, scan_bytes_with_encoding,
    scan_bytes_with_encoding_cancel,
};
use yinhe_types::AutomationTarget;

fn var_len(mut value: u32) -> Vec<u8> {
    let mut bytes = vec![(value & 0x7F) as u8];
    value >>= 7;
    while value > 0 {
        bytes.push(((value & 0x7F) as u8) | 0x80);
        value >>= 7;
    }
    bytes.reverse();
    bytes
}

struct Ev {
    delta: u32,
    bytes: Vec<u8>,
}

impl Ev {
    fn new(delta: u32, bytes: &[u8]) -> Self {
        Self {
            delta,
            bytes: bytes.to_vec(),
        }
    }

    fn meta(delta: u32, kind: u8, data: &[u8]) -> Self {
        let mut bytes = vec![0xFF, kind];
        bytes.extend(var_len(data.len() as u32));
        bytes.extend_from_slice(data);
        Self { delta, bytes }
    }

    fn text_meta(delta: u32, kind: u8, text: &str) -> Self {
        Self::meta(delta, kind, text.as_bytes())
    }

    fn end() -> Self {
        Self::new(0, &[0xFF, 0x2F, 0x00])
    }
}

fn make_smf(format: u16, ppq: u16, tracks: &[Vec<Ev>]) -> Vec<u8> {
    let mut data = Vec::new();
    data.extend_from_slice(b"MThd");
    data.extend_from_slice(&6u32.to_be_bytes());
    data.extend_from_slice(&format.to_be_bytes());
    data.extend_from_slice(&(tracks.len() as u16).to_be_bytes());
    data.extend_from_slice(&ppq.to_be_bytes());
    for track in tracks {
        let mut body = Vec::new();
        for ev in track {
            body.extend_from_slice(&var_len(ev.delta));
            body.extend_from_slice(&ev.bytes);
        }
        data.extend_from_slice(b"MTrk");
        data.extend_from_slice(&(body.len() as u32).to_be_bytes());
        data.extend_from_slice(&body);
    }
    data
}

fn conductor_track() -> Vec<Ev> {
    vec![
        Ev::text_meta(0, 0x03, "Song"),
        Ev::text_meta(0, 0x02, "Artist"),
        Ev::meta(0, 0x51, &[0x07, 0xA1, 0x20]), // 500000 us = 120 BPM
        Ev::meta(0, 0x58, &[4, 2, 24, 8]),      // 4/4
        Ev::meta(0, 0x59, &[0, 0]),             // C major
        Ev::text_meta(0, 0x06, "Mark"),
        Ev::text_meta(0, 0x05, "la"),
        Ev::text_meta(0, 0x03, "ConductorName"),
        Ev::meta(480, 0x51, &[0x03, 0xD0, 0x90]), // 250000 us = 240 BPM
        Ev::end(),
    ]
}

fn lead_track() -> Vec<Ev> {
    vec![
        Ev::text_meta(0, 0x03, "Lead"),
        Ev::meta(0, 0x21, &[1]),      // port B (1)
        Ev::new(0, &[0xB5, 7, 100]),  // channel 5 (1-based 6), CC7
        Ev::new(0, &[0x95, 60, 100]), // NoteOn vel 100
        Ev::meta(0, 0x21, &[1]),
        Ev::new(480, &[0x85, 60, 0]), // NoteOff via vel 0
        Ev::new(0, &[0x95, 60, 1]),   // audible upper bound: vel=1
        Ev::new(480, &[0x85, 60, 0]),
        Ev::end(),
    ]
}

fn empty_meta_track() -> Vec<Ev> {
    vec![Ev::text_meta(0, 0x03, "MetaOnly"), Ev::end()]
}

#[test]
fn catalog_scans_raw_tracks_and_conductor_without_model() {
    let data = make_smf(
        1,
        480,
        &[conductor_track(), lead_track(), empty_meta_track()],
    );
    let mut progress = Vec::new();
    let catalog = scan_bytes_with_encoding(&data, MidiImportEncoding::Utf8, |p| {
        progress.push(p.fraction)
    })
    .expect("scan");

    assert_eq!(catalog.ppq, 480);
    assert_eq!(catalog.tracks.len(), 3);
    assert_eq!(catalog.song_title.as_deref(), Some("Song"));
    assert_eq!(catalog.artists, vec!["Artist".to_string()]);
    assert_eq!(catalog.tempo_events, 2);
    assert_eq!(catalog.time_sig_events, 1);
    assert_eq!(catalog.key_sig_events, 1);
    assert_eq!(catalog.marker_events, 1);
    assert_eq!(catalog.lyric_events, 1);
    assert_eq!(catalog.note_count, 2);
    assert_eq!(catalog.audible_note_count, 1);

    let cond = &catalog.tracks[0];
    assert_eq!(cond.raw_index, 0);
    assert!(!cond.has_midi_message);
    assert_eq!(cond.note_count, 0);
    let lead = &catalog.tracks[1];
    assert_eq!(lead.raw_index, 1);
    assert_eq!(lead.name, "Lead");
    assert_eq!(lead.port, 1);
    assert_eq!(lead.channel, 5);
    assert!(lead.has_midi_message);
    assert_eq!(lead.note_count, 2);
    assert_eq!(lead.audible_note_count, 1);
    assert!(lead.has_automation);
    let meta = &catalog.tracks[2];
    assert_eq!(meta.raw_index, 2);
    assert_eq!(meta.name, "MetaOnly");
    assert!(!meta.has_midi_message);

    assert!(
        progress.windows(2).all(|w| w[1] >= w[0]),
        "扫描进度必须单调：{progress:?}"
    );
    assert_eq!(progress.last().copied(), Some(1.0));
    assert!(scan_bytes(&data).is_ok());
}

fn two_content_tracks_with_conductor() -> Vec<u8> {
    let track_a = vec![
        Ev::text_meta(0, 0x03, "A"),
        Ev::meta(0, 0x21, &[1]),
        Ev::new(0, &[0x95, 60, 100]),
        Ev::new(0, &[0xB5, 7, 100]),
        Ev::new(480, &[0x85, 60, 0]),
        Ev::end(),
    ];
    let track_b = vec![
        Ev::text_meta(0, 0x03, "B"),
        Ev::new(0, &[0xC0, 5]),
        Ev::new(0, &[0x90, 64, 80]),
        Ev::new(960, &[0x80, 64, 0]),
        Ev::end(),
    ];
    make_smf(1, 480, &[conductor_track(), track_a, track_b])
}

#[test]
fn selected_parse_matches_full_parse_for_selected_tracks() {
    let data = two_content_tracks_with_conductor();
    let full = parse_bytes(&data).expect("full parse");
    assert_eq!(full.tracks.len(), 3, "Master + A + B");
    assert_eq!(full.tracks[1].name, "A");
    assert_eq!(full.tracks[2].name, "B");

    // 只选 raw track 1（A；raw 0 是指挥轨）。
    let only_a = parse_bytes_with_track_selection(
        &data,
        MidiImportEncoding::Utf8,
        &[false, true, false],
        |_| {},
    )
    .expect("select A");
    assert_eq!(only_a.tracks.len(), 2);
    assert_eq!(only_a.tracks[1].name, "A");
    assert_eq!(only_a.tracks[1].port, 1);
    assert_eq!(only_a.tracks[1].channel, 5);
    assert_eq!(only_a.note_count, full.track_note_count[1]);
    assert_eq!(only_a.tracks[1].automation_lanes.len(), 1);
    assert!(
        only_a.tracks.iter().all(|t| t.name != "B"),
        "未选中的 B 不能进入模型：{:?}",
        only_a
            .tracks
            .iter()
            .map(|t| t.name.clone())
            .collect::<Vec<_>>()
    );
    let note = only_a.notes[60].iter().next().copied().expect("A note");
    assert_eq!(note.start_tick, 0);
    assert_eq!(note.end_tick, 480);
    assert_eq!(note.track, 1);
    assert_eq!(
        format!("{:?}", only_a.conductor),
        format!("{:?}", full.conductor)
    );

    // 只选 raw track 2（B）。
    let only_b = parse_bytes_with_track_selection(
        &data,
        MidiImportEncoding::Utf8,
        &[false, false, true],
        |_| {},
    )
    .expect("select B");
    assert_eq!(only_b.tracks.len(), 2);
    assert_eq!(only_b.tracks[1].name, "B");
    assert_eq!(only_b.tracks[1].program_change.len(), 1);
    assert_eq!(only_b.tracks[1].program_change[0].program, 5);
    assert_eq!(only_b.note_count, full.track_note_count[2]);
    assert_eq!(
        only_b.notes[64].iter().next().map(|n| n.end_tick),
        Some(960)
    );

    // 复选全部内容轨，应与全量解析结果一致。
    let both = parse_bytes_with_track_selection(
        &data,
        MidiImportEncoding::Utf8,
        &[false, true, true],
        |_| {},
    )
    .expect("select A+B");
    assert_eq!(both.tracks.len(), full.tracks.len());
    assert_eq!(both.track_note_count, full.track_note_count);
    assert_eq!(both.note_count, full.note_count);
    assert_eq!(
        both.notes[60]
            .iter()
            .map(|n| (n.start_tick, n.end_tick, n.track))
            .collect::<Vec<_>>(),
        full.notes[60]
            .iter()
            .map(|n| (n.start_tick, n.end_tick, n.track))
            .collect::<Vec<_>>()
    );
    assert_eq!(both.tracks[2].program_change, full.tracks[2].program_change);
}

#[test]
fn selection_preserves_cross_track_rpn_and_same_tick_order() {
    // 选中的轨只发 CC6，选择器在未选中的轨 0 上；仍需按跨轨 RPN 解码。
    let selector = vec![
        Ev::new(0, &[0xB0, 101, 0]),
        Ev::new(0, &[0xB0, 100, 0]),
        Ev::end(),
    ];
    let data_only = vec![
        Ev::new(0, &[0xB0, 6, 5]),
        Ev::meta(0, 0x21, &[0]),
        Ev::end(),
    ];
    let bytes = make_smf(1, 480, &[selector, data_only]);
    let model =
        parse_bytes_with_track_selection(&bytes, MidiImportEncoding::Utf8, &[false, true], |_| {})
            .expect("select data track");
    let rpn = model
        .tracks
        .iter()
        .flat_map(|t| t.automation_lanes.iter())
        .find(|l| l.target == AutomationTarget::Rpn { parameter: 0 })
        .expect("跨轨 RPN0 lane");
    assert_eq!(
        (rpn.events[0].value * 16383.0).round() as u16,
        5u16 << 7,
        "未选中轨的 RPN 选择器仍须影响后续选中轨"
    );

    // 同 tick 轨序：track0 先发 CC6、track1 后选 RPN；CC6 发生时没有选择，
    // 应落回普通 CC6，而不是被后到的轨 1 选择器解释成 RPN。
    let early_cc = vec![Ev::new(0, &[0xB0, 6, 5]), Ev::end()];
    let late_selector = vec![
        Ev::new(0, &[0xB0, 101, 0]),
        Ev::new(0, &[0xB0, 100, 0]),
        Ev::end(),
    ];
    let bytes = make_smf(1, 480, &[early_cc, late_selector]);
    let model =
        parse_bytes_with_track_selection(&bytes, MidiImportEncoding::Utf8, &[true, false], |_| {})
            .expect("select early CC track");
    let lanes = &model.tracks.last().expect("track").automation_lanes;
    assert!(
        lanes
            .iter()
            .all(|l| l.target != AutomationTarget::Rpn { parameter: 0 }),
        "同 tick 轨序不能颠倒：{lanes:?}"
    );
    let cc6 = lanes
        .iter()
        .find(|l| l.target == AutomationTarget::CC { controller: 6 })
        .expect("普通 CC6 lane");
    assert_eq!(cc6.events[0].value, 5.0 / 127.0);
}

#[test]
fn selection_length_mismatch_is_an_error() {
    let bytes = two_content_tracks_with_conductor();
    let err = parse_bytes_with_track_selection(&bytes, MidiImportEncoding::Utf8, &[true], |_| {})
        .unwrap_err();
    assert!(matches!(
        err,
        MidiError::InvalidTrackSelection {
            expected: 3,
            actual: 1
        }
    ));
}

#[test]
fn scan_can_be_cancelled_between_tracks_and_before_start() {
    let data = make_smf(
        1,
        480,
        &[conductor_track(), lead_track(), empty_meta_track()],
    );
    let cancel = AtomicBool::new(false);
    let err =
        scan_bytes_with_encoding_cancel(&data, MidiImportEncoding::Utf8, &cancel, |progress| {
            if progress.current_track >= 1 {
                cancel.store(true, Ordering::Relaxed);
            }
        })
        .unwrap_err();
    assert!(matches!(err, MidiError::Cancelled));

    let cancel = AtomicBool::new(true);
    let err = scan_bytes_with_encoding_cancel(&data, MidiImportEncoding::Utf8, &cancel, |_| {})
        .unwrap_err();
    assert!(matches!(err, MidiError::Cancelled));
}

fn dense_selected_track(note_count: u32) -> Vec<Ev> {
    let mut events = vec![Ev::text_meta(0, 0x03, "Dense")];
    for i in 0..note_count {
        let key = (i % 128) as u8;
        events.push(Ev::new(0, &[0x90, key, 100]));
        events.push(Ev::new(1, &[0x80, key, 0]));
    }
    events.push(Ev::end());
    events
}

#[test]
fn selection_cancel_before_start_and_during_mid_track_conversion() {
    let data = two_content_tracks_with_conductor();
    let cancel = AtomicBool::new(true);
    let mut progress_calls = 0usize;
    let err = parse_bytes_with_track_selection_cancel(
        &data,
        MidiImportEncoding::Utf8,
        &[false, true, false],
        &cancel,
        |_| progress_calls += 1,
    )
    .unwrap_err();
    assert!(matches!(err, MidiError::Cancelled));
    assert_eq!(progress_calls, 0, "启动前已取消不应发布进度");

    // 70,000 个 NoteOn 会在解析第一遍中途触发 65,536 进度批次；在回调里取消，
    // 选中轨转换必须在事件循环内硬中止，不能等到整轨解析完或进入模型汇总。
    let data = make_smf(1, 480, &[conductor_track(), dense_selected_track(70_000)]);
    let cancel = AtomicBool::new(false);
    let mut max_fraction = 0.0f32;
    let err = parse_bytes_with_track_selection_cancel(
        &data,
        MidiImportEncoding::Utf8,
        &[false, true],
        &cancel,
        |progress| {
            max_fraction = max_fraction.max(progress.fraction);
            if progress.notes_done >= 65_536 && progress.fraction < 0.80 {
                cancel.store(true, Ordering::Relaxed);
            }
        },
    )
    .unwrap_err();
    assert!(matches!(err, MidiError::Cancelled));
    assert!(
        max_fraction < 0.80,
        "取消后不应完成整轨解析/模型汇总：max_fraction={max_fraction}"
    );
}

#[test]
fn selection_cancel_during_model_assembly_discards_partial_model() {
    let data = two_content_tracks_with_conductor();
    let cancel = AtomicBool::new(false);
    let mut max_fraction = 0.0f32;
    let err = parse_bytes_with_track_selection_cancel(
        &data,
        MidiImportEncoding::Utf8,
        &[false, true, true],
        &cancel,
        |progress| {
            max_fraction = max_fraction.max(progress.fraction);
            // 0.80 之前是轨解析；NoteLoader 按桶写回模型时进入 0.80..0.95。
            if progress.fraction > 0.8001 {
                cancel.store(true, Ordering::Relaxed);
            }
        },
    )
    .unwrap_err();
    assert!(matches!(err, MidiError::Cancelled));
    assert!(
        max_fraction > 0.80 && max_fraction < 1.0,
        "取消应命中模型汇总阶段且在完成前停止：max_fraction={max_fraction}"
    );

    // 取消的半成品不得污染下一次转换：同一输入重新解析应完整成功。
    let model = parse_bytes_with_track_selection(
        &data,
        MidiImportEncoding::Utf8,
        &[false, true, true],
        |_| {},
    )
    .expect("取消后重新解析应成功");
    assert_eq!(model.tracks.len(), 3);
    assert_eq!(model.note_count, 2);
}

#[test]
fn file_selection_cancel_uses_same_hard_abort() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("cancel.mid");
    std::fs::write(&path, two_content_tracks_with_conductor()).unwrap();
    let cancel = AtomicBool::new(true);
    let err = parse_file_with_track_selection_cancel(
        &path,
        MidiImportEncoding::Utf8,
        &[false, true, false],
        &cancel,
        |_| {},
    )
    .unwrap_err();
    assert!(matches!(err, MidiError::Cancelled));

    let model = parse_file_with_track_selection(
        &path,
        MidiImportEncoding::Utf8,
        &[false, true, false],
        |_| {},
    )
    .expect("同路径正常转换应成功");
    assert_eq!(model.tracks.len(), 2);
    assert_eq!(model.notes[60].len(), 1);
    assert!(model.notes[64].is_empty(), "未选中的 B 不应进入模型");
}
