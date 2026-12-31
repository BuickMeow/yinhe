//! Round-trip tests: bytes -> YinModel -> bytes -> YinModel

use std::sync::Arc;

use yinhe_core::{ConductorData, NoteEvent, PcEvent, ProjectMeta, TrackData, YinModel};
use yinhe_midi::{
    MidiExportOptions, MidiImportEncoding, parse_bytes, parse_file_with_encoding, write_to_bytes,
    write_to_file, write_with_options,
};
use yinhe_types::TimeSigEvent;
use yinhe_types::automation::{ParamDevice, builtin_synth_param};
use yinhe_types::{AutomationEvent, AutomationLane, AutomationTarget, SegmentShape};

/// 旧版内置参数 target（只用于验证 midi_only 导出跳过 Param；导入/加载已迁移为原生 MIDI target）。
fn legacy_sustain_target(channel: u8) -> AutomationTarget {
    AutomationTarget::Param {
        device: ParamDevice::ChannelInstrument { channel },
        id: builtin_synth_param::SUSTAIN,
        name: String::new(),
    }
}

fn empty_conductor() -> ConductorData {
    ConductorData {
        tempo: AutomationLane {
            target: AutomationTarget::Tempo,
            track: 0,
            events: Vec::new(),
        },
        time_sig: Vec::new(),
        key_sig: Vec::new(),
        markers: Vec::new(),
        lyrics: Vec::new(),
        chord: Vec::new(),
    }
}

/// 单轨模型（仅一条自动化 lane），用于 target 往返测试。
fn model_with_lane(
    target: AutomationTarget,
    events: Vec<AutomationEvent>,
    channel: u8,
) -> YinModel {
    let mut t = TrackData::new(0, channel);
    t.name = "Lane".to_string();
    t.automation_lanes = vec![AutomationLane {
        target,
        track: 0,
        events,
    }];
    let mut model = YinModel {
        conductor: Arc::new(empty_conductor()),
        tracks: vec![Arc::new(t)],
        meta: ProjectMeta {
            ppq: 480,
            ..ProjectMeta::default()
        },
        ..Default::default()
    };
    model.rebuild();
    model
}

/// 单事件 lane 的模型（Step 形状）。
fn model_with_point(target: AutomationTarget, tick: u32, value: f32) -> YinModel {
    model_with_lane(
        target,
        vec![AutomationEvent {
            id: 0,
            tick,
            value,
            shape: SegmentShape::Step,
        }],
        0,
    )
}

/// 手写带颜色事件的 SMF：1 条音轨，音符在 channel 0，
/// 颜色事件（FF 0A Copyright + 魔数 00 0F + ch=0x7F + 红 RGB）。
fn color_event_midi() -> Vec<u8> {
    let mut data = Vec::new();
    data.extend_from_slice(b"MThd");
    data.extend_from_slice(&6u32.to_be_bytes());
    data.extend_from_slice(&[0, 0, 0, 1, 1, 0xE0]);
    data.extend_from_slice(b"MTrk");
    let track: &[u8] = &[
        0x00, 0xFF, 0x0A, 0x08, 0x00, 0x0F, 0x7F, 0x00, 0xFF, 0x00, 0x00,
        0xFF, // 颜色事件
        0x00, 0x90, 60, 100, // NoteOn
        0x81, 0x70, 0x80, 60, 0, // delta=240, NoteOff
        0x00, 0xFF, 0x2F, 0x00,
    ];
    data.extend_from_slice(&(track.len() as u32).to_be_bytes());
    data.extend_from_slice(track);
    data
}

#[test]
fn color_event_parses_into_track_color() {
    let model = parse_bytes(&color_event_midi()).expect("parse failed");
    let t = &model.tracks[1];
    assert_eq!(t.color[0], 1.0);
    assert_eq!(t.color[1], 0.0);
    assert_eq!(t.color[2], 0.0);
    assert_eq!(t.color[3], 1.0); // alpha = 0xFF
}

/// 半透明颜色事件（alpha=0x80）读入后 alpha 归一化为 0.5。
#[test]
fn color_event_alpha_is_preserved() {
    let mut data = Vec::new();
    data.extend_from_slice(b"MThd");
    data.extend_from_slice(&6u32.to_be_bytes());
    data.extend_from_slice(&[0, 0, 0, 1, 1, 0xE0]);
    data.extend_from_slice(b"MTrk");
    let track: &[u8] = &[
        0x00, 0xFF, 0x0A, 0x08, 0x00, 0x0F, 0x7F, 0x00, 0xFF, 0x00, 0x00,
        0x80, // 半透明红
        0x00, 0x90, 60, 100, 0x81, 0x70, 0x80, 60, 0, 0x00, 0xFF, 0x2F, 0x00,
    ];
    data.extend_from_slice(&(track.len() as u32).to_be_bytes());
    data.extend_from_slice(track);

    let model = parse_bytes(&data).expect("parse failed");
    let t = &model.tracks[1];
    assert_eq!(t.color[0], 1.0);
    assert!((t.color[3] - 0.5).abs() < 0.01);
}

/// 同轨两个颜色事件：ch=0（红）与 ch=0x7F（蓝），音符在 channel 0。
/// 精确通道匹配应优先于 0x7F 通配。
#[test]
fn color_event_prefers_exact_channel_match() {
    let mut data = Vec::new();
    data.extend_from_slice(b"MThd");
    data.extend_from_slice(&6u32.to_be_bytes());
    data.extend_from_slice(&[0, 0, 0, 1, 1, 0xE0]);
    data.extend_from_slice(b"MTrk");
    let track: &[u8] = &[
        0x00, 0xFF, 0x0A, 0x08, 0x00, 0x0F, 0x00, 0x00, 0xFF, 0x00, 0x00, 0xFF, // ch=0 红
        0x00, 0xFF, 0x0A, 0x08, 0x00, 0x0F, 0x7F, 0x00, 0x00, 0x00, 0xFF, 0xFF, // ch=0x7F 蓝
        0x00, 0x90, 60, 100, // NoteOn channel 0
        0x81, 0x70, 0x80, 60, 0, 0x00, 0xFF, 0x2F, 0x00,
    ];
    data.extend_from_slice(&(track.len() as u32).to_be_bytes());
    data.extend_from_slice(track);

    let model = parse_bytes(&data).expect("parse failed");
    let t = &model.tracks[1];
    assert_eq!(t.channel, 0);
    assert_eq!(t.color[0], 1.0); // 精确匹配 ch=0 的红色
    assert_eq!(t.color[2], 0.0);
}

/// 颜色 roundtrip：model 带颜色（含 alpha）→ SMF → 再解析颜色一致；
/// 默认色音轨不写出颜色事件（往返不新增事件）。
#[test]
fn color_roundtrip_via_smf() {
    let mut model1 = build_complex_model();
    {
        let t0 = Arc::make_mut(&mut model1.tracks[0]);
        t0.color = [0.2, 0.4, 0.6, 0.5];
    }
    let bytes = write_to_bytes(&model1).unwrap();
    let model2 = parse_bytes(&bytes).unwrap();

    let c2 = model2.tracks[1].color;
    assert!((c2[0] - 0.2).abs() < 0.01);
    assert!((c2[1] - 0.4).abs() < 0.01);
    assert!((c2[2] - 0.6).abs() < 0.01);
    assert!((c2[3] - 0.5).abs() < 0.01); // alpha roundtrip
    // 默认色音轨保持默认（不写出颜色事件）
    assert_eq!(model2.tracks[2].color, yinhe_core::DEFAULT_TRACK_COLOR);
}

/// 渐变变体（12 字节 payload）只取第一组颜色。
#[test]
fn color_event_gradient_takes_first_color() {
    let mut data = Vec::new();
    data.extend_from_slice(b"MThd");
    data.extend_from_slice(&6u32.to_be_bytes());
    data.extend_from_slice(&[0, 0, 0, 1, 1, 0xE0]);
    data.extend_from_slice(b"MTrk");
    let track: &[u8] = &[
        0x00, 0xFF, 0x0A, 0x0C, 0x00, 0x0F, 0x7F, 0x00, 0x80, 0x40, 0x20, 0xFF, 0x10, 0x20, 0x30,
        0xFF, // 12 字节渐变：主色 (128,64,32)，渐变色 (16,32,48)
        0x00, 0x90, 60, 100, 0x81, 0x70, 0x80, 60, 0, 0x00, 0xFF, 0x2F, 0x00,
    ];
    data.extend_from_slice(&(track.len() as u32).to_be_bytes());
    data.extend_from_slice(track);

    let model = parse_bytes(&data).expect("parse failed");
    let t = &model.tracks[1];
    assert!((t.color[0] - 128.0 / 255.0).abs() < 0.01);
    assert!((t.color[1] - 64.0 / 255.0).abs() < 0.01);
    assert!((t.color[2] - 32.0 / 255.0).abs() < 0.01);
}

/// Hand-craft minimal SMF bytes: 1 track, 1 note (C4 quarter note at 120 BPM).
fn minimal_midi_bytes() -> Vec<u8> {
    let mut data = Vec::new();
    // MThd: format 0, 1 track, 480 ppq
    data.extend_from_slice(b"MThd");
    data.extend_from_slice(&6u32.to_be_bytes());
    data.extend_from_slice(&[0, 0, 0, 1, 1, 0xE0]);
    // MTrk: tempo + NoteOn C4 + NoteOff C4
    data.extend_from_slice(b"MTrk");
    let track: &[u8] = &[
        0x00, 0xFF, 0x51, 0x03, 0x07, 0xA1, 0x20, // 120 BPM (mpq=500_000)
        0x00, 0x90, 60, 100, // NoteOn key=60 vel=100
        0x82, 0x40, 0x80, 60, 0, // delta=320 (0x82 0x40 = 320), NoteOff
        0x00, 0xFF, 0x2F, 0x00, // EndOfTrack
    ];
    data.extend_from_slice(&(track.len() as u32).to_be_bytes());
    data.extend_from_slice(track);
    data
}

#[test]
fn parse_minimal_midi() {
    let bytes = minimal_midi_bytes();
    let model = parse_bytes(&bytes).expect("parse failed");

    assert_eq!(model.meta.ppq, 480);
    assert_eq!(model.tracks.len(), 2);
    assert_eq!(model.note_count, 1);
    let n = &model.notes[60][0];
    assert_eq!(n.start_tick, 0);
    assert_eq!(n.end_tick, 320);
    assert_eq!(n.velocity, 100);
    assert_eq!(n.id, 1); // 首个 id 从 1 开始

    assert_eq!(model.conductor.tempo.events.len(), 1);
    assert!((model.conductor.tempo.events[0].value - 120.0).abs() < 0.5);

    assert_eq!(model.note_count, 1);
    assert_eq!(model.tick_length, 320);
    assert_eq!(model.notes[60].len(), 1);
}

/// 回归：解析期预置 Master 后，默认轨名、轨号、统计槽位与原后处理一致。
#[test]
fn master_track_is_preinstalled_with_final_track_numbers() {
    let model = parse_bytes(&minimal_midi_bytes()).expect("parse");
    assert_eq!(model.tracks.len(), 2);
    assert_eq!(model.tracks[0].name, "Master");
    assert_eq!(model.tracks[0].kind, yinhe_core::TrackKind::Master);
    assert_eq!(
        model.tracks[1].name, "",
        "保留源轨原始空名，不写回显示回退名"
    );
    assert_eq!(model.tracks[1].source_index, Some(0));
    assert_eq!(model.tracks[1].source_end_tick, Some(320));
    assert_eq!(model.track_note_count, vec![0, 1]);
    assert_eq!(model.track_audible_count, vec![0, 1]);
    let n = &model.notes[60][0];
    assert_eq!(n.track, 1, "内容轨号应直接使用包含 Master 的最终轨号");
    assert!(!model.tracks[1].clips.is_empty());
    assert_eq!(model.tracks[1].clips[0].start_tick, 0);
    assert_eq!(model.tracks[1].clips[0].end_tick, 320);

    // 只有 EndOfTrack 的空轨输入也应保留唯一的预置 Master 与统计槽位。
    let mut empty = Vec::new();
    empty.extend_from_slice(b"MThd");
    empty.extend_from_slice(&6u32.to_be_bytes());
    empty.extend_from_slice(&[0, 0, 0, 1, 1, 0xE0]);
    empty.extend_from_slice(b"MTrk");
    empty.extend_from_slice(&4u32.to_be_bytes());
    empty.extend_from_slice(&[0x00, 0xFF, 0x2F, 0x00]);
    let empty_model = parse_bytes(&empty).expect("parse empty");
    assert_eq!(empty_model.tracks.len(), 1);
    assert_eq!(empty_model.tracks[0].kind, yinhe_core::TrackKind::Master);
    assert_eq!(empty_model.track_note_count, vec![0]);
    assert_eq!(empty_model.track_audible_count, vec![0]);
}

/// mmap 文件路径与直接解析字节结果一致（音符数/ppq/id 不变）。
#[test]
fn parse_file_with_encoding_matches_bytes() {
    let bytes = minimal_midi_bytes();
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("minimal.mid");
    std::fs::write(&path, &bytes).expect("write midi");

    let from_file =
        parse_file_with_encoding(&path, MidiImportEncoding::Utf8, |_| {}).expect("parse file");
    let from_bytes = parse_bytes(&bytes).expect("parse bytes");

    assert_eq!(from_file.note_count, from_bytes.note_count);
    assert_eq!(from_file.meta.ppq, from_bytes.meta.ppq);
    assert_eq!(from_file.notes[60].len(), 1);
    assert_eq!(from_file.notes[60][0].id, 1);
}

/// 空文件走 fallback，返回解析错误而不是 panic。
#[test]
fn parse_empty_file_returns_error() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("empty.mid");
    std::fs::write(&path, b"").expect("write empty file");
    assert!(parse_file_with_encoding(&path, MidiImportEncoding::Utf8, |_| {}).is_err());
}

#[test]
fn roundtrip_minimal_midi() {
    let bytes1 = minimal_midi_bytes();
    let model1 = parse_bytes(&bytes1).unwrap();
    let bytes2 = write_to_bytes(&model1).unwrap();
    let model2 = parse_bytes(&bytes2).unwrap();

    assert_eq!(model2.meta.ppq, model1.meta.ppq);
    assert_eq!(model2.tracks.len(), model1.tracks.len());
    assert_eq!(model2.note_count, model1.note_count);
    let n1 = &model1.notes[60][0];
    let n2 = &model2.notes[60][0];
    assert_eq!(n2.start_tick, n1.start_tick);
    assert_eq!(n2.end_tick, n1.end_tick);
    assert_eq!(n2.velocity, n1.velocity);
    assert_eq!(
        model2.conductor.tempo.events.len(),
        model1.conductor.tempo.events.len()
    );
}

fn build_complex_model() -> YinModel {
    use std::sync::Arc;

    let conductor = ConductorData {
        tempo: AutomationLane {
            target: AutomationTarget::Tempo,
            track: 0,
            events: vec![
                AutomationEvent {
                    id: 0,
                    tick: 0,
                    value: 120.0,
                    shape: SegmentShape::Step,
                },
                AutomationEvent {
                    id: 0,
                    tick: 1920,
                    value: 60.0,
                    shape: SegmentShape::Step,
                },
            ],
        },
        time_sig: vec![
            TimeSigEvent {
                tick: 0,
                numerator: 4,
                denominator: 2,
            },
            TimeSigEvent {
                tick: 3840,
                numerator: 3,
                denominator: 2,
            },
        ],
        key_sig: Vec::new(),
        markers: Vec::new(),
        lyrics: Vec::new(),
        chord: Vec::new(),
    };

    let mut t0 = TrackData::new(0, 0);
    t0.name = "Lead".to_string();
    let t0_notes = vec![
        NoteEvent {
            id: 0,
            start_tick: 0,
            end_tick: 480,
            key: 60,
            velocity: 100,
        },
        NoteEvent {
            id: 0,
            start_tick: 480,
            end_tick: 960,
            key: 64,
            velocity: 90,
        },
        NoteEvent {
            id: 0,
            start_tick: 1000,
            end_tick: 1500,
            key: 60,
            velocity: 80,
        },
        NoteEvent {
            id: 0,
            start_tick: 1000,
            end_tick: 1400,
            key: 60,
            velocity: 70,
        },
    ];
    t0.automation_lanes = vec![
        AutomationLane {
            target: AutomationTarget::CC { controller: 7 },
            track: 0,
            events: vec![
                AutomationEvent {
                    id: 0,
                    tick: 0,
                    value: 100.0 / 127.0,
                    shape: SegmentShape::Step,
                },
                AutomationEvent {
                    id: 0,
                    tick: 480,
                    value: 80.0 / 127.0,
                    shape: SegmentShape::Step,
                },
            ],
        },
        AutomationLane {
            target: AutomationTarget::PitchBend,
            track: 0,
            events: vec![AutomationEvent {
                id: 0,
                tick: 200,
                value: 2000.0 / 16383.0,
                shape: SegmentShape::Step,
            }],
        },
        AutomationLane {
            target: AutomationTarget::Rpn { parameter: 0 },
            track: 0,
            events: vec![AutomationEvent {
                id: 0,
                tick: 100,
                value: 256.0 / 16383.0,
                shape: SegmentShape::Step,
            }],
        },
    ];
    t0.program_change = vec![PcEvent {
        tick: 0,
        program: 5,
        bank_msb: 0xFF,
        bank_lsb: 0xFF,
    }];

    let mut t1 = TrackData::new(0, 1);
    t1.name = "Bass".to_string();
    let t1_notes = vec![NoteEvent {
        id: 0,
        start_tick: 0,
        end_tick: 1920,
        key: 36,
        velocity: 110,
    }];

    let per_track_notes = vec![t0_notes, t1_notes];

    let meta = ProjectMeta {
        ppq: 480,
        ..ProjectMeta::default()
    };
    let mut model = YinModel {
        conductor: Arc::new(conductor),
        tracks: vec![Arc::new(t0), Arc::new(t1)],
        meta,
        ..Default::default()
    };
    model.load_track_notes(per_track_notes);
    model.rebuild();
    model
}

#[test]
fn roundtrip_complex_model_preserves_everything() {
    let model1 = build_complex_model();
    let bytes = write_to_bytes(&model1).unwrap();
    let model2 = parse_bytes(&bytes).unwrap();

    // Parser inserts a conductor track, so model2 has one more track.
    assert_eq!(model2.tracks.len(), model1.tracks.len() + 1);

    let _l1 = &model1.tracks[0];
    let l2 = &model2.tracks[1];
    assert_eq!(
        model1.track_note_count[0], model2.track_note_count[1],
        "note count mismatch"
    );
    assert_eq!(l2.name, "Lead");
    // Notes equal as a multiset of (start_tick, end_tick, key, velocity).
    // id 在每次解析时由 YinModel 重新分配，SMF round-trip 后具体 id 值可能不同，
    // 所以这里不比较 id，只比较音乐内容。
    let mut s1: Vec<_> = Vec::new();
    for (key, bucket) in model1.notes.iter().enumerate() {
        for n in bucket.iter().filter(|n| n.track == 0) {
            s1.push((n.start_tick, n.end_tick, key as u8, n.velocity));
        }
    }
    let mut s2: Vec<_> = Vec::new();
    for (key, bucket) in model2.notes.iter().enumerate() {
        for n in bucket.iter().filter(|n| n.track == 1) {
            s2.push((n.start_tick, n.end_tick, key as u8, n.velocity));
        }
    }
    s1.sort();
    s2.sort();
    assert_eq!(s1, s2, "note multiset differs");
    // Find lanes by target
    let find_lane = |target: &AutomationTarget| -> Option<&AutomationLane> {
        l2.automation_lanes.iter().find(|l| &l.target == target)
    };
    let cc7 = find_lane(&AutomationTarget::CC { controller: 7 }).expect("CC7 lane");
    assert_eq!(cc7.events.len(), 2);
    assert_eq!(cc7.events[0].value, 100.0 / 127.0);
    assert_eq!(cc7.events[1].value, 80.0 / 127.0);
    let pb = find_lane(&AutomationTarget::PitchBend).expect("PitchBend lane");
    assert_eq!(pb.events.len(), 1);
    assert_eq!(pb.events[0].value, 2000.0 / 16383.0);
    let rpn = find_lane(&AutomationTarget::Rpn { parameter: 0 }).expect("RPN 0 lane");
    assert_eq!(rpn.events.len(), 1);
    assert_eq!(rpn.events[0].value, 256.0 / 16383.0);
    assert_eq!(l2.program_change.len(), 1);
    assert_eq!(l2.program_change[0].program, 5);

    assert_eq!(model2.conductor.tempo.events.len(), 2);
    assert!((model2.conductor.tempo.events[1].value - 60.0).abs() < 0.5);
    assert_eq!(model2.conductor.time_sig.len(), 2);

    let _b1 = &model1.tracks[1];
    let b2 = &model2.tracks[2];
    assert_eq!(model2.track_note_count[2], model1.track_note_count[1]);
    assert_eq!(b2.channel, 1);
}

/// Build SMF bytes with two NoteOns on key=60 at tick=0, then two NoteOffs.
fn build_overlap_midi_bytes() -> Vec<u8> {
    let mut data = Vec::new();
    data.extend_from_slice(b"MThd");
    data.extend_from_slice(&6u32.to_be_bytes());
    data.extend_from_slice(&[0, 0, 0, 1, 1, 0xE0]);
    data.extend_from_slice(b"MTrk");
    let track: &[u8] = &[
        0x00, 0x90, 60, 100, // NoteOn at tick 0, vel=100
        0x00, 0x90, 60, 80, // NoteOn at tick 0 (overlap), vel=80
        0x81, 0x70, 0x80, 60, 0, // delta=240, NoteOff (matches second NoteOn LIFO)
        0x81, 0x70, 0x80, 60, 0, // delta=240 (tick=480), NoteOff (matches first NoteOn)
        0x00, 0xFF, 0x2F, 0x00,
    ];
    data.extend_from_slice(&(track.len() as u32).to_be_bytes());
    data.extend_from_slice(track);
    data
}

#[test]
fn overlapping_notes_get_distinct_ids() {
    // 取代旧的 dup_index 测试：重叠音符现在靠全局唯一 id 区分。
    let bytes = build_overlap_midi_bytes();
    let model = parse_bytes(&bytes).expect("parse failed");
    assert_eq!(model.tracks.len(), 2);
    let key60_at_0: Vec<&yinhe_core::Note> = model.notes[60]
        .iter()
        .filter(|n| n.track == 1 && n.start_tick == 0)
        .collect();
    assert_eq!(
        key60_at_0.len(),
        2,
        "expected two overlapping notes at tick 0"
    );
    let ids: Vec<u32> = key60_at_0.iter().map(|n| n.id).collect();
    assert_ne!(ids[0], ids[1], "overlapping notes must have distinct ids");
    assert!(
        ids.iter().all(|&id| id != 0),
        "ids must be assigned (non-zero)"
    );
}

/// Build SMF bytes with a CC101+CC100+CC6 RPN sequence.
fn build_rpn_midi_bytes() -> Vec<u8> {
    let mut data = Vec::new();
    data.extend_from_slice(b"MThd");
    data.extend_from_slice(&6u32.to_be_bytes());
    data.extend_from_slice(&[0, 0, 0, 1, 1, 0xE0]);
    data.extend_from_slice(b"MTrk");
    let track: &[u8] = &[
        // RPN MSB=0 (CC101=0)
        0x00, 0xB0, 101, 0,
        // RPN LSB=0 (CC100=0) → selects RPN 0/0 (Pitch Bend Sensitivity)
        0x00, 0xB0, 100, 0, // Data Entry MSB=2 (CC6=2)
        0x00, 0xB0, 6, 2, 0x00, 0xFF, 0x2F, 0x00,
    ];
    data.extend_from_slice(&(track.len() as u32).to_be_bytes());
    data.extend_from_slice(track);
    data
}

#[test]
fn rpn_sequence_decodes_to_rpn_event() {
    let bytes = build_rpn_midi_bytes();
    let model = parse_bytes(&bytes).expect("parse failed");
    assert_eq!(model.tracks.len(), 2);
    let t = &model.tracks[1];
    // CC101/100/6 should NOT appear as plain CC lanes
    assert!(t.automation_lanes.iter().all(|l| match &l.target {
        AutomationTarget::CC { controller } =>
            *controller != 101 && *controller != 100 && *controller != 6,
        _ => true,
    }));
    // RPN 0/0 是原生 Rpn target（14-bit：CC6 高 7 位=半音，未发 CC38 时低位=0）
    let lane = t
        .automation_lanes
        .iter()
        .find(|l| l.target == AutomationTarget::Rpn { parameter: 0 })
        .expect("PB sensitivity lane");
    assert_eq!(lane.events.len(), 1);
    assert_eq!(lane.events[0].value, 256.0 / 16383.0);
}

/// 手写含 CC7=100 的 SMF：导入保留为低层 CC 事件（CC 广播方案——
/// 回放时广播给 insert 链上订阅的效果器，同时透传乐器插件）。
#[test]
fn cc7_import_stays_low_level() {
    let mut data = Vec::new();
    data.extend_from_slice(b"MThd");
    data.extend_from_slice(&6u32.to_be_bytes());
    data.extend_from_slice(&[0, 0, 0, 1, 1, 0xE0]);
    data.extend_from_slice(b"MTrk");
    let track: &[u8] = &[
        0x00, 0xB0, 7, 100, // CC7 = 100
        0x00, 0x90, 60, 100, // NoteOn
        0x81, 0x70, 0x80, 60, 0, // NoteOff
        0x00, 0xFF, 0x2F, 0x00,
    ];
    data.extend_from_slice(&(track.len() as u32).to_be_bytes());
    data.extend_from_slice(track);

    let model = parse_bytes(&data).expect("parse failed");
    let t = &model.tracks[1];
    let lane = t
        .automation_lanes
        .iter()
        .find(|l| l.target == AutomationTarget::CC { controller: 7 })
        .expect("CC7 lane");
    assert_eq!(lane.events.len(), 1);
    assert_eq!(lane.events[0].value, 100.0 / 127.0);
}

/// 设备参数导出为绑定的 CC，重新解析后为低层 CC 事件（值无损）。
///
/// CC 往返：导入保留低层身份（CC 广播方案），值经归一化存储后必须逐位无损。
#[test]
fn cc7_roundtrip_low_level() {
    let model1 = model_with_point(AutomationTarget::CC { controller: 7 }, 0, 100.0 / 127.0);
    let bytes = write_to_bytes(&model1).unwrap();
    let model2 = parse_bytes(&bytes).unwrap();

    let lane = model2.tracks[1]
        .automation_lanes
        .iter()
        .find(|l| l.target == AutomationTarget::CC { controller: 7 })
        .expect("CC7 lane");
    assert_eq!(lane.events.len(), 1);
    assert_eq!(lane.events[0].value, 100.0 / 127.0);
}

/// PB / RPN0 / RPN1 往返：原始整数经归一化存储后应逐位还原。
#[test]
fn pb_and_rpn_roundtrip() {
    let mut t = TrackData::new(0, 0);
    t.name = "Lane".to_string();
    t.automation_lanes = vec![
        AutomationLane {
            target: AutomationTarget::PitchBend,
            track: 0,
            events: vec![AutomationEvent {
                id: 0,
                tick: 0,
                value: 8192.0 / 16383.0,
                shape: SegmentShape::Step,
            }],
        },
        AutomationLane {
            target: AutomationTarget::Rpn { parameter: 0 },
            track: 0,
            events: vec![AutomationEvent {
                id: 0,
                tick: 10,
                value: 256.0 / 16383.0,
                shape: SegmentShape::Step,
            }],
        },
        AutomationLane {
            target: AutomationTarget::Rpn { parameter: 1 },
            track: 0,
            events: vec![AutomationEvent {
                id: 0,
                tick: 20,
                value: 8192.0 / 16383.0,
                shape: SegmentShape::Step,
            }],
        },
    ];
    let mut model1 = YinModel {
        conductor: Arc::new(empty_conductor()),
        tracks: vec![Arc::new(t)],
        meta: ProjectMeta {
            ppq: 480,
            ..ProjectMeta::default()
        },
        ..Default::default()
    };
    model1.rebuild();

    let bytes = write_to_bytes(&model1).unwrap();
    let model2 = parse_bytes(&bytes).unwrap();
    let t2 = &model2.tracks[1];
    let find = |target: &AutomationTarget| {
        t2.automation_lanes
            .iter()
            .find(|l| &l.target == target)
            .unwrap_or_else(|| panic!("lane missing: {target:?}"))
    };

    let pb = find(&AutomationTarget::PitchBend);
    assert_eq!(pb.events[0].value, 8192.0 / 16383.0);
    let sens = find(&AutomationTarget::Rpn { parameter: 0 });
    assert_eq!(sens.events[0].value, 256.0 / 16383.0);
    let fine = find(&AutomationTarget::Rpn { parameter: 1 });
    assert_eq!(fine.events[0].value, 8192.0 / 16383.0);
}

/// 未绑定设备的 CC 保持低层 target，值仍归一化往返。
#[test]
fn unmapped_cc_stays_low_level() {
    let model1 = model_with_point(AutomationTarget::CC { controller: 1 }, 0, 64.0 / 127.0);
    let bytes = write_to_bytes(&model1).unwrap();
    let model2 = parse_bytes(&bytes).unwrap();

    let lane = model2.tracks[1]
        .automation_lanes
        .iter()
        .find(|l| l.target == AutomationTarget::CC { controller: 1 })
        .expect("CC1 lane");
    assert_eq!(lane.events.len(), 1);
    assert_eq!(lane.events[0].value, 64.0 / 127.0);
}

/// Build SMF with port + channel-prefix metas
fn build_port_channel_midi() -> Vec<u8> {
    let mut data = Vec::new();
    data.extend_from_slice(b"MThd");
    data.extend_from_slice(&6u32.to_be_bytes());
    data.extend_from_slice(&[0, 0, 0, 1, 1, 0xE0]);
    data.extend_from_slice(b"MTrk");
    let track: &[u8] = &[
        // MidiPort = 2 (FF 21 01 02)
        0x00, 0xFF, 0x21, 0x01, 0x02, // MidiChannel prefix = 5 (FF 20 01 05)
        0x00, 0xFF, 0x20, 0x01, 0x05, // NoteOn channel=3 key=60
        0x00, 0x93, 60, 100, 0x81, 0x70, 0x83, 60, 0, // NoteOff
        0x00, 0xFF, 0x2F, 0x00,
    ];
    data.extend_from_slice(&(track.len() as u32).to_be_bytes());
    data.extend_from_slice(track);
    data
}

#[test]
fn port_and_channel_prefix_captured() {
    let bytes = build_port_channel_midi();
    let model = parse_bytes(&bytes).unwrap();
    let t = &model.tracks[1];
    assert_eq!(t.port, 2);
    assert_eq!(t.channel_prefix, Some(5));
    // First MIDI event uses channel 3 (raw); td.channel reflects that
    assert_eq!(t.channel, 3);
}

/// 回归测试：同一 tick 多个 tempo 事件时后者覆盖前者（tan90.mid 的
/// tick 0 处连续写了 60 / 50 / 50 BPM，最终生效的是 50）。
#[test]
fn same_tick_tempo_last_one_wins() {
    let mut data = Vec::new();
    data.extend_from_slice(b"MThd");
    data.extend_from_slice(&6u32.to_be_bytes());
    data.extend_from_slice(&[0, 0, 0, 1, 1, 0x80]); // format 0, 1 track, 384 tpb
    data.extend_from_slice(b"MTrk");
    let track: &[u8] = &[
        0x00, 0xFF, 0x51, 0x03, 0x0F, 0x42, 0x40, // tick 0: 60 BPM
        0x00, 0xFF, 0x51, 0x03, 0x12, 0x4F, 0x80, // tick 0: 50 BPM
        0x00, 0xFF, 0x51, 0x03, 0x12, 0x4F, 0x80, // tick 0: 50 BPM
        0xBC, 0x00, 0xFF, 0x51, 0x03, 0x04, 0x93, 0xE0, // delta=7680: 200 BPM
        0x00, 0xFF, 0x2F, 0x00,
    ];
    data.extend_from_slice(&(track.len() as u32).to_be_bytes());
    data.extend_from_slice(track);

    let model = parse_bytes(&data).expect("parse failed");
    let events = &model.conductor.tempo.events;
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].tick, 0);
    assert!(
        (events[0].value - 50.0).abs() < 0.01,
        "tick 0 应为 50 BPM，实际 {}",
        events[0].value
    );
    assert_eq!(events[1].tick, 7680);
    assert!((events[1].value - 200.0).abs() < 0.01);
}

/// 手写 SMF：format 1，track 0 含 TrackName + Copyright（artist），
/// track 1 含单个音符。
fn build_title_artist_midi() -> Vec<u8> {
    let mut data = Vec::new();
    data.extend_from_slice(b"MThd");
    data.extend_from_slice(&6u32.to_be_bytes());
    data.extend_from_slice(&[0, 1, 0, 2, 1, 0xE0]); // format 1, 2 tracks, 480 ppq

    let name = b"Song A";
    let artist = b"Artist B";

    data.extend_from_slice(b"MTrk");
    let mut t0: Vec<u8> = Vec::new();
    t0.extend_from_slice(&[0x00, 0xFF, 0x03, name.len() as u8]);
    t0.extend_from_slice(name);
    t0.extend_from_slice(&[0x00, 0xFF, 0x02, artist.len() as u8]);
    t0.extend_from_slice(artist);
    t0.extend_from_slice(&[0x00, 0xFF, 0x51, 0x03, 0x07, 0xA1, 0x20]); // 120 BPM
    t0.extend_from_slice(&[0x00, 0xFF, 0x2F, 0x00]);
    data.extend_from_slice(&(t0.len() as u32).to_be_bytes());
    data.extend_from_slice(&t0);

    data.extend_from_slice(b"MTrk");
    let t1: &[u8] = &[
        0x00, 0x90, 60, 100, // NoteOn
        0x81, 0x70, 0x80, 60, 0, // NoteOff
        0x00, 0xFF, 0x2F, 0x00,
    ];
    data.extend_from_slice(&(t1.len() as u32).to_be_bytes());
    data.extend_from_slice(t1);

    data
}

#[test]
fn import_parses_title_and_artist() {
    let model = parse_bytes(&build_title_artist_midi()).expect("parse failed");
    assert_eq!(model.meta.name, "Song A");
    assert_eq!(model.meta.artist, "Artist B");
    assert_eq!(model.meta.artists.len(), 1);
    assert_eq!(model.meta.artists[0].name, "Artist B");
}

/// 首个 Copyright 为空时，artist 取首个非空文本。
#[test]
fn import_artist_uses_first_non_empty_copyright() {
    let mut data = Vec::new();
    data.extend_from_slice(b"MThd");
    data.extend_from_slice(&6u32.to_be_bytes());
    data.extend_from_slice(&[0, 0, 0, 1, 1, 0xE0]); // format 0, 1 track
    data.extend_from_slice(b"MTrk");
    let track: &[u8] = &[
        0x00, 0xFF, 0x02, 0x00, // Copyright 空
        0x00, 0xFF, 0x02, 0x03, b'A', b'r', b't', // Copyright "Art"
        0x00, 0x90, 60, 100, 0x81, 0x70, 0x80, 60, 0, 0x00, 0xFF, 0x2F, 0x00,
    ];
    data.extend_from_slice(&(track.len() as u32).to_be_bytes());
    data.extend_from_slice(track);

    let model = parse_bytes(&data).expect("parse failed");
    assert_eq!(model.meta.artist, "Art");
    assert_eq!(model.meta.artists.len(), 1);
    assert_eq!(model.meta.artists[0].name, "Art");
}

/// 多条 Copyright 各对应一位艺术家；空文本和重复文本忽略。
#[test]
fn import_collects_multiple_copyrights_as_artists() {
    let mut data = Vec::new();
    data.extend_from_slice(b"MThd");
    data.extend_from_slice(&6u32.to_be_bytes());
    data.extend_from_slice(&[0, 0, 0, 1, 1, 0xE0]); // format 0, 1 track
    data.extend_from_slice(b"MTrk");
    let track: &[u8] = &[
        0x00, 0xFF, 0x02, 0x01, b'A', // Copyright "A"
        0x00, 0xFF, 0x02, 0x00, // 空
        0x00, 0xFF, 0x02, 0x01, b'B', // Copyright "B"
        0x00, 0xFF, 0x02, 0x01, b'A', // 重复
        0x00, 0x90, 60, 100, 0x81, 0x70, 0x80, 60, 0, 0x00, 0xFF, 0x2F, 0x00,
    ];
    data.extend_from_slice(&(track.len() as u32).to_be_bytes());
    data.extend_from_slice(track);

    let model = parse_bytes(&data).expect("parse failed");
    assert_eq!(model.meta.artist, "A");
    let names: Vec<&str> = model.meta.artists.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(names, ["A", "B"]);
}

/// name + artist 经 SMF 往返后保留。
#[test]
fn title_artist_roundtrip_via_smf() {
    let mut model1 = build_complex_model();
    model1.meta.name = "Round Song".to_string();
    model1.meta.artist = "Round Artist".to_string();
    model1.meta.artists = vec![
        yinhe_core::ArtistRef {
            name: "Round Artist".into(),
            ..Default::default()
        },
        yinhe_core::ArtistRef {
            name: "Featured".into(),
            ..Default::default()
        },
    ];
    let bytes = write_to_bytes(&model1).unwrap();
    let model2 = parse_bytes(&bytes).unwrap();
    assert_eq!(model2.meta.name, "Round Song");
    assert_eq!(model2.meta.artist, "Round Artist");
    let names: Vec<&str> = model2
        .meta
        .artists
        .iter()
        .map(|a| a.name.as_str())
        .collect();
    assert_eq!(names, ["Round Artist", "Featured"]);
}

fn cut_note(start: u32, end: u32, key: u8) -> NoteEvent {
    NoteEvent {
        id: 0,
        start_tick: start,
        end_tick: end,
        key,
        velocity: 100,
    }
}

#[test]
fn export_zero_bpm_as_min_tempo_keeps_timeline() {
    let mut conductor = empty_conductor();
    conductor.tempo.events = vec![
        AutomationEvent {
            id: 0,
            tick: 0,
            value: 120.0,
            shape: SegmentShape::Step,
        },
        AutomationEvent {
            id: 0,
            tick: 480,
            value: 0.0,
            shape: SegmentShape::Step,
        },
        AutomationEvent {
            id: 0,
            tick: 960,
            value: 60.0,
            shape: SegmentShape::Step,
        },
    ];
    let mut track = TrackData::new(0, 0);
    track.name = "Cut".to_string();
    let mut model = YinModel {
        conductor: Arc::new(conductor),
        tracks: vec![Arc::new(track)],
        meta: ProjectMeta {
            ppq: 480,
            ..ProjectMeta::default()
        },
        ..Default::default()
    };
    model.load_track_notes(vec![vec![
        cut_note(0, 1000, 60),
        cut_note(600, 700, 61),
        cut_note(960, 1200, 62),
    ]]);
    model.rebuild();

    let bytes = write_to_bytes(&model).unwrap();
    let out = parse_bytes(&bytes).unwrap();

    // MIDI 导出保留完整时间轴和 0 BPM 事件（写成 24-bit 最大 MPQ）；
    // 重新导入时最大 MPQ 还原为模型内的 0 BPM。
    assert_eq!(out.notes[60].len(), 1);
    assert_eq!(out.notes[60][0].end_tick, 1000);
    assert_eq!(out.notes[61].len(), 1);
    assert_eq!(out.notes[61][0].start_tick, 600);
    assert_eq!(out.notes[62].len(), 1);
    assert_eq!(out.notes[62][0].start_tick, 960);

    let tempos = &out.conductor.tempo.events;
    assert_eq!(tempos.len(), 3);
    assert_eq!(tempos[0].tick, 0);
    assert!((tempos[0].value - 120.0).abs() < 0.5);
    assert_eq!(tempos[1].tick, 480);
    assert_eq!(tempos[1].value, 0.0);
    assert_eq!(tempos[2].tick, 960);
    assert!((tempos[2].value - 60.0).abs() < 0.5);
}

#[test]
fn streaming_file_matches_in_memory_export() {
    let model = build_complex_model();
    let bytes = write_to_bytes(&model).expect("in-memory export");
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("stream.mid");
    write_to_file(&model, &path, &MidiExportOptions::default()).expect("streaming export");
    let read = std::fs::read(&path).expect("read exported");
    assert_eq!(read, bytes, "流式导出必须与内存导出逐字节一致");
}

/// 同 key 相邻音符在同一 tick 上：前一个的 NoteOff 必须先于后一个的 NoteOn，
/// 否则播放器会立刻关掉刚开始的音符。
#[test]
fn same_tick_note_off_precedes_next_note_on() {
    let mut track = TrackData::new(0, 0);
    track.name = "Adjacent".to_string();
    let mut model = YinModel {
        conductor: Arc::new(empty_conductor()),
        tracks: vec![Arc::new(track)],
        meta: ProjectMeta {
            ppq: 480,
            ..ProjectMeta::default()
        },
        ..Default::default()
    };
    model.load_track_notes(vec![vec![cut_note(0, 100, 60), cut_note(100, 200, 60)]]);

    let bytes = write_to_bytes(&model).unwrap();
    let smf = midly::Smf::parse(&bytes).unwrap();
    let mut abs = 0u32;
    let mut at_100 = Vec::new();
    for ev in &smf.tracks[1] {
        abs += ev.delta.as_int();
        if abs == 100 {
            at_100.push(ev.kind);
        }
    }
    assert_eq!(at_100.len(), 2, "tick 100 应有一个 Off 和一个 On");
    // NoteOff 以 NoteOn(vel=0) 编码（running status 可跨 On/Off 连续省略）。
    assert!(
        matches!(
            at_100[0],
            midly::TrackEventKind::Midi {
                message: midly::MidiMessage::NoteOn { vel, .. },
                ..
            } if vel.as_int() == 0
        ),
        "前一个音符的 Off（NoteOn vel=0）必须先于后一个 On"
    );
    assert!(matches!(
        at_100[1],
        midly::TrackEventKind::Midi {
            message: midly::MidiMessage::NoteOn { vel, .. },
            ..
        } if vel.as_int() > 0
    ));
}

/// 方案 C：导出时独立 Track 只占 Port A；AP 轨保留自己的 MIDI 通道。
#[test]
fn export_confines_independent_tracks_to_port_a() {
    use yinhe_types::LogicalChannelId;

    let mut own_a = TrackData::new(1, 5);
    own_a.name = "OwnA".into();
    own_a.lc = Some(LogicalChannelId(yinhe_types::TRACK_LC_BASE));
    let mut own_b = TrackData::new(1, 6);
    own_b.name = "OwnB".into();
    own_b.lc = Some(LogicalChannelId(yinhe_types::TRACK_LC_BASE + 1));
    // AP 轨：lc = None，保留 P16（port 15, channel 15）。
    let ap = TrackData::new(15, 15);

    let mut model = YinModel {
        conductor: Arc::new(empty_conductor()),
        tracks: vec![Arc::new(own_a), Arc::new(own_b), Arc::new(ap)],
        meta: ProjectMeta {
            ppq: 480,
            ..ProjectMeta::default()
        },
        ..Default::default()
    };
    model.load_track_notes(vec![
        vec![cut_note(0, 100, 60)],
        vec![cut_note(0, 100, 61)],
        vec![cut_note(0, 100, 62)],
    ]);

    let bytes = write_to_bytes(&model).unwrap();
    let parsed = parse_bytes(&bytes).unwrap();
    let find = |name: &str| {
        parsed
            .tracks
            .iter()
            .find(|t| t.name == name)
            .map(|t| (t.port, t.channel))
    };
    assert_eq!(find("OwnA"), Some((0, 0)), "独立轨应落到 A1");
    assert_eq!(find("OwnB"), Some((0, 1)), "独立轨应落到 A2");
    assert_eq!(
        parsed.tracks.last().map(|t| (t.port, t.channel)),
        Some((15, 15)),
        "AP 轨应保留 P16"
    );
}

/// 公共导出通道分配与实际 SMF 写出保持一致：AP 保留通道、OwnLc 用 Port A
/// 空闲槽、非 MIDI 轨不参与分配、Port B AP 不占 A 槽、同通道 AP 复用。
#[test]
fn export_channel_map_matches_parsed_smf_for_mixed_tracks() {
    use yinhe_types::LogicalChannelId;

    let mut ap_a = TrackData::new(0, 4);
    ap_a.name = "ApA".into();
    let mut own_1 = TrackData::new(7, 9);
    own_1.name = "Own1".into();
    own_1.lc = Some(LogicalChannelId(yinhe_types::TRACK_LC_BASE));
    let mut audio = TrackData::new(3, 7);
    audio.kind = yinhe_core::TrackKind::Audio;
    audio.name = "Audio".into();
    let mut ap_a2 = TrackData::new(0, 0);
    ap_a2.name = "ApA2".into();
    let mut own_2 = TrackData::new(15, 15);
    own_2.name = "Own2".into();
    own_2.lc = Some(LogicalChannelId(yinhe_types::TRACK_LC_BASE + 1));
    let mut ap_b = TrackData::new(5, 2);
    ap_b.name = "ApB".into();
    let mut ap_shared = TrackData::new(0, 4);
    ap_shared.name = "ApShared".into();

    let names = ["ApA", "Own1", "Audio", "ApA2", "Own2", "ApB", "ApShared"];
    let tracks: Vec<Arc<TrackData>> = [ap_a, own_1, audio, ap_a2, own_2, ap_b, ap_shared]
        .into_iter()
        .map(Arc::new)
        .collect();
    let mut model = YinModel {
        conductor: Arc::new(empty_conductor()),
        tracks,
        meta: ProjectMeta {
            ppq: 480,
            ..ProjectMeta::default()
        },
        ..Default::default()
    };
    let mut per_track: Vec<Vec<NoteEvent>> = (0..names.len())
        .map(|i| vec![cut_note(0, 100, 60 + i as u8)])
        .collect();
    per_track[2].clear(); // 音频轨不写出
    model.load_track_notes(per_track);

    let map = yinhe_midi::export_channel_map(&model);
    assert_eq!(map[0], (0, 4));
    assert_eq!(map[1], (0, 1));
    assert_eq!(map[2], (3, 7));
    assert_eq!(map[3], (0, 0));
    assert_eq!(map[4], (0, 2));
    assert_eq!(map[5], (5, 2));
    assert_eq!(map[6], (0, 4), "同通道 AP 复用原通道");

    let bytes = write_to_bytes(&model).unwrap();
    let parsed = parse_bytes(&bytes).unwrap();
    let find = |name: &str| {
        parsed
            .tracks
            .iter()
            .find(|t| t.name == name)
            .map(|t| (t.port, t.channel))
    };
    for (idx, name) in names.iter().enumerate() {
        if *name == "Audio" {
            assert_eq!(find(name), None, "音频轨不应写出");
            continue;
        }
        assert_eq!(
            find(name),
            Some(map[idx]),
            "{name} 实际 SMF 通道应匹配分配表"
        );
    }
}

/// 导出把 NoteOff 写成 NoteOn(vel=0)：状态字节一致，running status 才能
/// 跨 On/Off 连续省略（黑乐谱导出体积差异的主要来源）。
#[test]
fn exported_track_uses_running_status_across_note_on_off() {
    let mut track = TrackData::new(0, 0);
    track.name = "RS".to_string();
    let mut model = YinModel {
        conductor: Arc::new(empty_conductor()),
        tracks: vec![Arc::new(track)],
        meta: ProjectMeta {
            ppq: 480,
            ..ProjectMeta::default()
        },
        ..Default::default()
    };
    // 一串同通道、音高各异的音符：Off 与 On 交替出现。
    model.load_track_notes(vec![vec![
        cut_note(0, 100, 60),
        cut_note(100, 200, 61),
        cut_note(200, 300, 62),
        cut_note(300, 400, 63),
    ]]);

    let bytes = write_to_bytes(&model).unwrap();
    let smf = midly::Smf::parse(&bytes).unwrap();
    let mut note_on = 0;
    let mut note_off = 0;
    for ev in &smf.tracks[1] {
        match ev.kind {
            midly::TrackEventKind::Midi {
                message: midly::MidiMessage::NoteOn { .. },
                ..
            } => note_on += 1,
            midly::TrackEventKind::Midi {
                message: midly::MidiMessage::NoteOff { .. },
                ..
            } => note_off += 1,
            _ => {}
        }
    }
    assert_eq!(note_on, 8, "4 个音符 On + 4 个 Off 全部编码为 NoteOn");
    assert_eq!(note_off, 0, "导出不应再写 0x8n 状态字节");
}

/// `dedup_overlaps` 丢弃同 key 上与上一个音符重叠的音符。
#[test]
fn dedup_overlaps_drops_overlapping_same_key_notes() {
    let mut track = TrackData::new(0, 0);
    track.name = "Dedup".to_string();
    let mut model = YinModel {
        conductor: Arc::new(empty_conductor()),
        tracks: vec![Arc::new(track)],
        meta: ProjectMeta {
            ppq: 480,
            ..ProjectMeta::default()
        },
        ..Default::default()
    };
    model.load_track_notes(vec![vec![
        cut_note(0, 1000, 60),
        cut_note(600, 700, 60),
        cut_note(1000, 1200, 60),
    ]]);

    let opts = MidiExportOptions {
        dedup_overlaps: true,
        ..MidiExportOptions::default()
    };
    let bytes = write_with_options(&model, &opts).unwrap();
    let parsed = parse_bytes(&bytes).unwrap();
    assert_eq!(parsed.note_count, 2, "重叠音符应被丢弃");
}

/// 导出进度回调：索引/写出两个阶段都有中间值，且单调推进到 100%。
#[test]
fn export_progress_callback_is_monotonic_and_complete() {
    let mut model = YinModel::new_empty_with_16_tracks();
    let notes: Vec<NoteEvent> = (0..100_000u32)
        .map(|i| NoteEvent {
            id: 0,
            start_tick: i * 10,
            end_tick: i * 10 + 5,
            key: 60 + (i % 12) as u8,
            velocity: 100,
        })
        .collect();
    model.load_track_notes(vec![Vec::new(), notes]);
    model.rebuild();

    let mut out = std::io::Cursor::new(Vec::new());
    let mut samples = Vec::new();
    yinhe_midi::write_to_writer_with_progress(
        &model,
        &MidiExportOptions::default(),
        &mut out,
        |p| samples.push(p),
    )
    .expect("export");

    assert!(!samples.is_empty());
    assert_eq!(
        samples.first().unwrap().stage,
        yinhe_midi::MidiExportStage::Indexing
    );
    assert_eq!(
        samples.last().unwrap().stage,
        yinhe_midi::MidiExportStage::Writing
    );
    assert_eq!(samples.last().unwrap().notes_total, 100_000);
    assert_eq!(samples.last().unwrap().notes_done, 100_000);
    assert_eq!(samples.last().unwrap().fraction(), 1.0);
    assert!(
        samples
            .windows(2)
            .all(|w| w[1].fraction() >= w[0].fraction()),
        "进度必须单调不减：{samples:?}"
    );
    assert!(
        samples.iter().any(|p| {
            p.stage == yinhe_midi::MidiExportStage::Indexing
                && p.notes_done > 0
                && p.notes_done < p.notes_total
        }),
        "索引阶段应有中间进度：{samples:?}"
    );
    assert!(
        samples.iter().any(|p| {
            p.stage == yinhe_midi::MidiExportStage::Writing
                && p.notes_done > 0
                && p.notes_done < p.notes_total
        }),
        "写出阶段应有中间进度：{samples:?}"
    );
}

/// 同一 tick 叠 70k 音符（黑乐谱和弦）时，写出阶段也必须有中间进度，
/// 不能等整批和弦写完才从 0 跳到 100%。
#[test]
fn export_progress_advances_within_same_tick_chord() {
    let mut model = YinModel::new_empty_with_16_tracks();
    let notes: Vec<NoteEvent> = (0..70_000u32)
        .map(|i| NoteEvent {
            id: 0,
            start_tick: 0,
            end_tick: 10,
            key: 60 + (i % 12) as u8,
            velocity: 100,
        })
        .collect();
    model.load_track_notes(vec![Vec::new(), notes]);
    model.rebuild();

    let mut out = std::io::Cursor::new(Vec::new());
    let mut samples = Vec::new();
    yinhe_midi::write_to_writer_with_progress(
        &model,
        &MidiExportOptions::default(),
        &mut out,
        |p| samples.push(p),
    )
    .expect("export");
    assert!(
        samples.iter().any(|p| {
            p.stage == yinhe_midi::MidiExportStage::Writing
                && p.notes_done > 0
                && p.notes_done < p.notes_total
        }),
        "同 tick 大和弦也应有中间进度：{samples:?}"
    );
}

/// 单轨黑乐谱解析必须按 NoteOn 数持续前进，不能只在“完成 1/1 条轨”时
/// 从 0 跳到 80%。
#[test]
fn parse_progress_advances_within_single_track() {
    let mut model = YinModel::new_empty_with_16_tracks();
    let notes: Vec<NoteEvent> = (0..200_000u32)
        .map(|i| NoteEvent {
            id: 0,
            start_tick: i / 12,
            end_tick: i / 12 + 10,
            key: 60 + (i % 12) as u8,
            velocity: 100,
        })
        .collect();
    model.load_track_notes(vec![Vec::new(), notes]);
    model.rebuild();

    let mut bytes = std::io::Cursor::new(Vec::new());
    yinhe_midi::write_to_writer(&model, &MidiExportOptions::default(), &mut bytes).expect("export");
    let mut samples = Vec::new();
    let parsed = yinhe_midi::parse_bytes_with_encoding(
        bytes.get_ref(),
        yinhe_midi::MidiImportEncoding::Utf8,
        |p| samples.push(p),
    )
    .expect("parse");

    assert_eq!(parsed.note_count, 200_000);
    assert!(
        samples.windows(2).all(|w| w[1].fraction >= w[0].fraction),
        "解析进度必须单调：{samples:?}"
    );
    assert!(
        samples.iter().any(|p| {
            p.notes_done > 0
                && p.notes_done < p.notes_total
                && p.fraction > 0.05
                && p.fraction < 0.80
        }),
        "单轨解析也应有 NoteOn 级中间进度：{samples:?}"
    );
    assert_eq!(samples.last().expect("progress").fraction, 1.0);
}

/// 黑乐谱导出：只写纯 MIDI target；`Param`（即使能映射成 CC）不导出。
#[test]
fn midi_only_export_skips_param_automation() {
    let mut model = model_with_point(AutomationTarget::CC { controller: 7 }, 0, 1.0);
    let track = Arc::make_mut(&mut model.tracks[0]);
    track.automation_lanes.push(AutomationLane {
        target: legacy_sustain_target(0),
        track: 0,
        events: vec![AutomationEvent {
            id: 1,
            tick: 0,
            value: 1.0,
            shape: SegmentShape::Step,
        }],
    });
    model.rebuild();

    let opts = MidiExportOptions {
        midi_only_automation: true,
        strip_empty_tracks: false,
        ..MidiExportOptions::default()
    };
    let bytes = write_with_options(&model, &opts).unwrap();
    let parsed = parse_bytes(&bytes).unwrap();
    let lanes: Vec<&AutomationLane> = parsed
        .tracks
        .iter()
        .flat_map(|t| t.automation_lanes.iter())
        .collect();
    assert!(
        lanes
            .iter()
            .any(|l| l.target == AutomationTarget::CC { controller: 7 }),
        "CC7 必须导出"
    );
    assert!(
        !lanes
            .iter()
            .any(|l| l.target == AutomationTarget::CC { controller: 64 }),
        "Param(Sustain→CC64) 在黑乐谱导出中应被跳过"
    );
}

/// RPN0 Pitch Bend Sensitivity 支持 CC38 音分低位；只发 CC6 时低位为 0。
#[test]
fn rpn0_preserves_cc38_cents() {
    let mut data = Vec::new();
    data.extend_from_slice(b"MThd");
    data.extend_from_slice(&6u32.to_be_bytes());
    data.extend_from_slice(&[0, 0, 0, 1, 1, 0xE0]);
    data.extend_from_slice(b"MTrk");
    let track: &[u8] = &[
        0x00, 0xB0, 101, 0, // RPN MSB
        0x00, 0xB0, 100, 0, // RPN LSB -> RPN0
        0x00, 0xB0, 6, 7, // CC6 MSB=7 半音
        0x00, 0xB0, 38, 50, // CC38 LSB=50 音分
        0x00, 0xFF, 0x2F, 0x00,
    ];
    data.extend_from_slice(&(track.len() as u32).to_be_bytes());
    data.extend_from_slice(track);
    let model = parse_bytes(&data).unwrap();
    let lane = model.tracks[1]
        .automation_lanes
        .iter()
        .find(|l| l.target == AutomationTarget::Rpn { parameter: 0 })
        .expect("RPN0 lane");
    assert_eq!(lane.events.len(), 1, "CC6 + CC38 应合并为同 tick 一条事件");
    let raw = (lane.events[0].value * 16383.0).round() as u16;
    assert_eq!(raw, (7u16 << 7) | 50);

    // 导出再解析：保留 7 半音 + 50 音分。
    let bytes = write_to_bytes(&model).unwrap();
    let model2 = parse_bytes(&bytes).unwrap();
    let lane2 = model2.tracks[1]
        .automation_lanes
        .iter()
        .find(|l| l.target == AutomationTarget::Rpn { parameter: 0 })
        .expect("RPN0 lane roundtrip");
    assert_eq!(
        (lane2.events[0].value * 16383.0).round() as u16,
        (7u16 << 7) | 50
    );
}

/// CC38 先于 CC6 到达同 tick：低位不丢，最终值 = MSB<<7 | LSB。
#[test]
fn rpn0_cc38_before_cc6_same_tick_keeps_lsb() {
    let mut data = Vec::new();
    data.extend_from_slice(b"MThd");
    data.extend_from_slice(&6u32.to_be_bytes());
    data.extend_from_slice(&[0, 0, 0, 1, 1, 0xE0]);
    data.extend_from_slice(b"MTrk");
    let track: &[u8] = &[
        0x00, 0xB0, 101, 0, 0x00, 0xB0, 100, 0, 0x00, 0xB0, 38, 25, // LSB 先到
        0x00, 0xB0, 6, 7, // MSB 后到
        0x00, 0xFF, 0x2F, 0x00,
    ];
    data.extend_from_slice(&(track.len() as u32).to_be_bytes());
    data.extend_from_slice(track);
    let model = parse_bytes(&data).unwrap();
    let lane = model.tracks[1]
        .automation_lanes
        .iter()
        .find(|l| l.target == AutomationTarget::Rpn { parameter: 0 })
        .expect("RPN0 lane");
    assert_eq!(lane.events.len(), 1);
    assert_eq!(
        (lane.events[0].value * 16383.0).round() as u16,
        (7u16 << 7) | 25
    );
}

/// RPN/NRPN 选择器互斥：切到 NRPN 后不能再落到 RPN；127/127 null 选择取消参数。
#[test]
fn rpn_nrpn_selector_mutual_exclusion_and_null_clear() {
    let mut data = Vec::new();
    data.extend_from_slice(b"MThd");
    data.extend_from_slice(&6u32.to_be_bytes());
    data.extend_from_slice(&[0, 0, 0, 1, 1, 0xE0]);
    data.extend_from_slice(b"MTrk");
    let track: &[u8] = &[
        0x00, 0xB0, 101, 0, 0x00, 0xB0, 100, 0, // RPN0
        0x00, 0xB0, 99, 1, // 切到 NRPN MSB=1
        0x00, 0xB0, 98, 2, // NRPN LSB=2 → parameter = 1<<7 | 2 = 130
        0x00, 0xB0, 6, 10, 0x00, 0xB0, 38, 20, 0x00, 0xB0, 101, 127, // RPN null
        0x00, 0xB0, 100, 127, 0x00, 0xB0, 6, 5, // 无选择 → 普通 CC6
        0x00, 0xFF, 0x2F, 0x00,
    ];
    data.extend_from_slice(&(track.len() as u32).to_be_bytes());
    data.extend_from_slice(track);
    let model = parse_bytes(&data).unwrap();
    let lanes = &model.tracks[1].automation_lanes;
    assert!(
        lanes
            .iter()
            .all(|l| l.target != AutomationTarget::Rpn { parameter: 0 }),
        "切到 NRPN 后 RPN0 不应再产出事件: {lanes:?}"
    );
    let nrpn = lanes
        .iter()
        .find(|l| l.target == AutomationTarget::Nrpn { parameter: 130 })
        .expect("NRPN 130 lane");
    assert_eq!(nrpn.events.len(), 1);
    assert_eq!(
        (nrpn.events[0].value * 16383.0).round() as u16,
        (10u16 << 7) | 20
    );
    let cc6 = lanes
        .iter()
        .find(|l| l.target == AutomationTarget::CC { controller: 6 })
        .expect("null 选择后 CC6 落回普通 CC");
    assert_eq!(cc6.events[0].value, 5.0 / 127.0);

    // 导出再解析：NRPN 参数号按标准 14-bit (MSB 1, LSB 2) 写入，roundtrip 保持 130。
    let exported = write_to_bytes(&model).unwrap();
    let reparsed = parse_bytes(&exported).unwrap();
    let nrpn2 = reparsed.tracks[1]
        .automation_lanes
        .iter()
        .find(|l| l.target == AutomationTarget::Nrpn { parameter: 130 })
        .expect("NRPN 130 roundtrip");
    assert_eq!(
        (nrpn2.events[0].value * 16383.0).round() as u16,
        (10u16 << 7) | 20
    );
}

/// format 1 跨轨同通道共享 RPN 选择状态：轨 A 选 RPN0，轨 B 只发 CC6。
#[test]
fn rpn_selection_is_global_across_tracks() {
    let mut data = Vec::new();
    data.extend_from_slice(b"MThd");
    data.extend_from_slice(&6u32.to_be_bytes());
    data.extend_from_slice(&[0, 1, 0, 2, 1, 0xE0]); // format 1, 2 tracks
    data.extend_from_slice(b"MTrk");
    let t0: &[u8] = &[
        0x00, 0xB0, 101, 0, 0x00, 0xB0, 100, 0, // 同通道选择 RPN0
        0x00, 0xFF, 0x2F, 0x00,
    ];
    data.extend_from_slice(&(t0.len() as u32).to_be_bytes());
    data.extend_from_slice(t0);
    data.extend_from_slice(b"MTrk");
    let t1: &[u8] = &[
        0x81, 0x70, 0xB0, 6, 5, // tick 240，同通道 CC6=5 半音
        0x00, 0xFF, 0x2F, 0x00,
    ];
    data.extend_from_slice(&(t1.len() as u32).to_be_bytes());
    data.extend_from_slice(t1);
    let model = parse_bytes(&data).unwrap();
    let lane = model
        .tracks
        .iter()
        .flat_map(|t| t.automation_lanes.iter())
        .find(|l| l.target == AutomationTarget::Rpn { parameter: 0 })
        .expect("跨轨 RPN0 lane");
    assert_eq!(lane.events.len(), 1);
    assert_eq!((lane.events[0].value * 16383.0).round() as u16, 5u16 << 7);
}

/// 黑乐谱导出：原生 PitchBend / RPN0 必须保留（不能像旧 Param 那样被过滤）。
#[test]
fn midi_only_export_keeps_native_pitch_bend_and_rpn() {
    let mut model = model_with_point(AutomationTarget::PitchBend, 0, 8192.0 / 16383.0);
    let track = Arc::make_mut(&mut model.tracks[0]);
    track.automation_lanes.push(AutomationLane {
        target: AutomationTarget::Rpn { parameter: 0 },
        track: 0,
        events: vec![AutomationEvent {
            id: 1,
            tick: 10,
            value: 12.0 * 128.0 / 16383.0,
            shape: SegmentShape::Step,
        }],
    });
    model.rebuild();
    let opts = MidiExportOptions {
        midi_only_automation: true,
        strip_empty_tracks: false,
        ..MidiExportOptions::default()
    };
    let bytes = write_with_options(&model, &opts).unwrap();
    let parsed = parse_bytes(&bytes).unwrap();
    let lanes: Vec<&AutomationLane> = parsed
        .tracks
        .iter()
        .flat_map(|t| t.automation_lanes.iter())
        .collect();
    assert!(
        lanes
            .iter()
            .any(|l| l.target == AutomationTarget::PitchBend)
    );
    assert!(
        lanes
            .iter()
            .any(|l| l.target == AutomationTarget::Rpn { parameter: 0 })
    );
}

/// 回归：tick 0 的 MidiPort / Program Change 必须先于同 tick NoteOn 写入。
/// 旧实现先写音符再写 aux，导致端口 meta 落在 NoteOn 之后，解析往返时
/// NoteOn 用默认 port 配对、NoteOff 用新 port 配对而丢失音符。
#[test]
fn tick0_aux_events_precede_note_on() {
    let mut track = TrackData::new(1, 0);
    track.name = "Port B".to_string();
    track.program_change = vec![PcEvent {
        tick: 0,
        program: 42,
        bank_msb: 0xFF,
        bank_lsb: 0xFF,
    }];
    let mut model = YinModel {
        conductor: Arc::new(empty_conductor()),
        tracks: vec![Arc::new(track)],
        meta: ProjectMeta {
            ppq: 480,
            ..ProjectMeta::default()
        },
        ..Default::default()
    };
    model.load_track_notes(vec![vec![NoteEvent {
        id: 0,
        start_tick: 0,
        end_tick: 480,
        key: 60,
        velocity: 100,
    }]]);

    let bytes = write_to_bytes(&model).unwrap();
    let smf = midly::Smf::parse(&bytes).unwrap();
    let mut sequence = Vec::new();
    for ev in &smf.tracks[1] {
        match ev.kind {
            midly::TrackEventKind::Meta(midly::MetaMessage::MidiPort(p)) if p.as_int() == 1 => {
                sequence.push("port")
            }
            midly::TrackEventKind::Midi {
                message: midly::MidiMessage::ProgramChange { program },
                ..
            } if program.as_int() == 42 => sequence.push("pc"),
            midly::TrackEventKind::Midi {
                message: midly::MidiMessage::NoteOn { vel, .. },
                ..
            } if vel.as_int() > 0 => sequence.push("note_on"),
            _ => {}
        }
    }
    assert_eq!(
        &sequence[..3],
        &["port", "pc", "note_on"],
        "tick 0 顺序应为 MidiPort -> Program Change -> NoteOn: {sequence:?}"
    );

    let parsed = parse_bytes(&bytes).unwrap();
    let t = parsed
        .tracks
        .iter()
        .find(|t| t.name == "Port B")
        .expect("导出轨应保留端口/Program Change");
    assert_eq!(t.port, 1);
    assert_eq!(t.channel, 0);
    assert_eq!(t.program_change[0].program, 42);
    assert_eq!(parsed.track_note_count.iter().sum::<u32>(), 1);
}

/// 回归：同 key 重叠音符的 LIFO 配对不能被其他 key 的关音打乱。
/// 旧实现用 Vec + swap_remove，删除其他 key 时把栈顶同音高音符搬到前面，
/// 导致后续 NoteOff 配到错误的起音。
#[test]
fn overlapping_same_key_lifo_survives_other_key_off() {
    fn smf_with_events(events: &[u8]) -> Vec<u8> {
        let mut data = Vec::new();
        data.extend_from_slice(b"MThd");
        data.extend_from_slice(&6u32.to_be_bytes());
        data.extend_from_slice(&[0, 0, 0, 1, 1, 0xE0]);
        let mut track = Vec::new();
        track.extend_from_slice(events);
        track.extend_from_slice(&[0x00, 0xFF, 0x2F, 0x00]);
        data.extend_from_slice(b"MTrk");
        data.extend_from_slice(&(track.len() as u32).to_be_bytes());
        data.extend_from_slice(&track);
        data
    }
    // tick0 On key40 (X), tick1 On key38 (A), tick2 On key38 (B),
    // tick3 Off key40 (X), tick4 Off key38 (应关 B), tick5 Off key38 (应关 A)
    let events: &[u8] = &[
        0x00, 0x91, 40, 100, // X start=0
        0x01, 0x91, 38, 90, // A start=1
        0x01, 0x91, 38, 80, // B start=2
        0x01, 0x81, 40, 0, // X off at 3
        0x01, 0x91, 38, 0, // B off at 4
        0x01, 0x91, 38, 0, // A off at 5
    ];
    let model = parse_bytes(&smf_with_events(events)).expect("parse");
    let mut notes: Vec<(u32, u32, u8)> = model.notes[38]
        .iter()
        .map(|n| (n.start_tick, n.end_tick, n.velocity))
        .collect();
    notes.sort_unstable();
    assert_eq!(
        notes,
        vec![(1, 5, 90), (2, 4, 80)],
        "LIFO 应把 2 起音配给 4 关音；实际 {notes:?}"
    );
}

/// 回归：配对栈按 global_ch（端口 + 通道）隔离，且同槽位弹空后可继续复用。
#[test]
fn pairing_stacks_are_port_scoped_and_reusable() {
    let mut data = Vec::new();
    data.extend_from_slice(b"MThd");
    data.extend_from_slice(&6u32.to_be_bytes());
    data.extend_from_slice(&[0, 0, 0, 1, 1, 0xE0]);
    let track: &[u8] = &[
        0x00, 0xFF, 0x21, 0x01, 0x00, // port 0
        0x00, 0x90, 60, 100, // port0 on, tick 0
        0x01, 0xFF, 0x21, 0x01, 0x01, // port 1 at tick 1
        0x00, 0x90, 60, 90, // port1 on, tick 1
        0x01, 0x80, 60, 0, // port1 off, tick 2
        0x01, 0xFF, 0x21, 0x01, 0x00, // back port0 at tick 3
        0x00, 0x80, 60, 0, // port0 off, tick 3
        0x01, 0x90, 60, 70, // port0 on, tick 4（栈空后复用）
        0x01, 0x80, 60, 0, // port0 off, tick 5
        0x00, 0xFF, 0x2F, 0x00,
    ];
    data.extend_from_slice(b"MTrk");
    data.extend_from_slice(&(track.len() as u32).to_be_bytes());
    data.extend_from_slice(track);
    let model = parse_bytes(&data).expect("parse");
    let notes: Vec<(u32, u32, u8)> = model.notes[60]
        .iter()
        .map(|n| (n.start_tick, n.end_tick, n.velocity))
        .collect();
    assert_eq!(
        notes,
        vec![(0, 3, 100), (1, 2, 90), (4, 5, 70)],
        "端口隔离与弹空复用后的配对必须保持原语义"
    );
}

// ── KAR（Soft Karaoke）兼容 ──

fn kar_vlq(mut v: u32) -> Vec<u8> {
    let mut out = vec![v as u8 & 0x7F];
    v >>= 7;
    while v > 0 {
        out.push((v as u8 & 0x7F) | 0x80);
        v >>= 7;
    }
    out.reverse();
    out
}

fn kar_meta(typ: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = vec![0xFF, typ];
    out.extend(kar_vlq(payload.len() as u32));
    out.extend_from_slice(payload);
    out
}

fn kar_track(events: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let mut body = Vec::new();
    let mut prev = 0u32;
    for (tick, ev) in events {
        body.extend(kar_vlq(tick.saturating_sub(prev)));
        body.extend_from_slice(ev);
        prev = *tick;
    }
    body.extend([0x00, 0xFF, 0x2F, 0x00]);
    let mut out = b"MTrk".to_vec();
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    out.extend(body);
    out
}

fn kar_smf(tracks: &[Vec<u8>]) -> Vec<u8> {
    let mut out = b"MThd".to_vec();
    out.extend_from_slice(&6u32.to_be_bytes());
    out.extend_from_slice(&[0, 1, 0, tracks.len() as u8, 1, 0xE0]);
    for t in tracks {
        out.extend_from_slice(t);
    }
    out
}

/// Format 1 KAR：标记轨 + Words 歌词轨（只有文本事件）+ 音符轨。
#[test]
fn kar_imports_ff01_lyrics_with_track_ownership_and_encoding() {
    let soft = kar_track(&[
        (0, kar_meta(0x03, b"Soft karaoke")),
        (0, kar_meta(0x01, b"@KMIDI KARAOKE FILE")),
    ]);
    let words = kar_track(&[
        (0, kar_meta(0x03, b"Words")),
        (0, kar_meta(0x01, b"@LFRENCH")),
        (0, kar_meta(0x01, b"@TCaf\xe9")),
        (0, kar_meta(0x01, b"@TArtist")),
        (10, kar_meta(0x01, b"\\\xd4")),
        (20, kar_meta(0x01, b" la")),
        (30, kar_meta(0x01, b"/vie")),
        (40, kar_meta(0x01, b"\\bis")),
    ]);
    let notes = kar_track(&[(0, vec![0x90, 60, 100]), (100, vec![0x80, 60, 0])]);
    let bytes = kar_smf(&[soft, words, notes]);
    let model =
        yinhe_midi::parse_bytes_with_encoding(&bytes, MidiImportEncoding::Windows1252, |_| {})
            .expect("KAR 应可解析");

    assert_eq!(model.meta.name, "Café", "KAR @T 标题应识别");
    assert_eq!(model.meta.language, "fr", "@L 语言码应识别");
    assert_eq!(model.meta.artists.len(), 1);
    assert_eq!(model.meta.artists[0].name, "Artist");

    let lyric_track = model
        .tracks
        .iter()
        .find(|t| t.name == "Words")
        .expect("只有文本事件的歌词轨也应保留");
    let lyrics: Vec<(u32, &str)> = lyric_track
        .lyrics
        .iter()
        .map(|e| (e.tick, e.text.as_str()))
        .collect();
    assert_eq!(
        lyrics,
        vec![(10, "Ô"), (20, " la"), (30, "\nvie"), (40, "\n\nbis"),],
        "tick/轨道归属/编码/换行换段应保持"
    );
    assert_eq!(
        model
            .tracks
            .iter()
            .filter(|t| t.kind == yinhe_core::TrackKind::Master)
            .count(),
        1
    );
    assert!(
        model.notes[60]
            .iter()
            .any(|n| n.start_tick == 0 && n.end_tick == 100)
    );

    // 导出为标准 .mid：歌词转为 FF 05，重开一致。
    let mid = write_to_bytes(&model).expect("导出 MIDI");
    let reopened = parse_bytes(&mid).expect("重开 MIDI");
    let reopened_words = reopened
        .tracks
        .iter()
        .find(|t| t.name == "Words")
        .expect("导出后歌词轨仍存在");
    let reopened_lyrics: Vec<(u32, &str)> = reopened_words
        .lyrics
        .iter()
        .map(|e| (e.tick, e.text.as_str()))
        .collect();
    assert_eq!(
        reopened_lyrics,
        vec![(10, "Ô"), (20, " la"), (30, "\nvie"), (40, "\n\nbis"),]
    );
}

/// 普通 MIDI 的 FF 01 文本备注不是歌词。
#[test]
fn plain_midi_text_is_not_lyric() {
    let track = kar_track(&[
        (0, kar_meta(0x03, b"Piano")),
        (0, kar_meta(0x01, b"sequenced by someone")),
        (0, vec![0x90, 60, 100]),
        (10, vec![0x80, 60, 0]),
    ]);
    let bytes = kar_smf(&[track]);
    let model = parse_bytes(&bytes).expect("parse");
    assert!(model.conductor.lyrics.is_empty());
    assert!(model.tracks.iter().all(|t| t.lyrics.is_empty()));
    assert!(model.meta.language.is_empty());
}

/// 同时存在 KAR FF 01 与标准 FF 05 时，优先 FF 05，避免重复歌词。
#[test]
fn kar_prefers_ff05_when_both_exist() {
    let soft = kar_track(&[(0, kar_meta(0x01, b"@KMIDI KARAOKE FILE"))]);
    let words = kar_track(&[
        (0, kar_meta(0x03, b"Words")),
        (0, kar_meta(0x01, b"@LENGL")),
        (10, kar_meta(0x01, b"text lyric")),
        (20, kar_meta(0x05, b"standard lyric")),
    ]);
    let bytes = kar_smf(&[soft, words]);
    let model = parse_bytes(&bytes).expect("parse");
    let words = model
        .tracks
        .iter()
        .find(|t| t.name == "Words")
        .expect("Words track");
    let texts: Vec<&str> = words.lyrics.iter().map(|e| e.text.as_str()).collect();
    assert_eq!(texts, vec!["standard lyric"], "只保留 FF 05 歌词");
    assert_eq!(model.meta.language, "en");
}

/// MIRINAE 区域生成音符与普通音符一起导出到标准 MIDI，力度与音高正确。
#[test]
fn export_includes_region_generated_notes() {
    use yinhe_types::{MirinaeRegion, Region, RegionId};

    let mut track = TrackData::new(0, 0);
    track.name = "Region".to_string();
    let mut model = YinModel {
        conductor: Arc::new(empty_conductor()),
        tracks: vec![Arc::new(track)],
        meta: ProjectMeta {
            ppq: 480,
            ..ProjectMeta::default()
        },
        ..Default::default()
    };
    model.load_track_notes(vec![vec![cut_note(240, 300, 60)]]);
    model.rebuild();
    let geometry = Region::swept_line((0.0, 62.0), (480.0, 64.0), 120.0);
    assert_eq!(geometry.note_slots(480).len(), 3);
    assert!(model.insert_region(MirinaeRegion::new(RegionId(1), 0, geometry, 90)));
    model.bump_region_revision();
    model.rebuild_region_stats();
    assert_eq!(model.view_note_count(), 4);

    let bytes = write_to_bytes(&model).expect("export");
    let smf = midly::Smf::parse(&bytes).expect("parse smf");
    let mut note_ons = Vec::new();
    let mut note_offs = 0usize;
    for ev in &smf.tracks[1] {
        if let midly::TrackEventKind::Midi {
            message: midly::MidiMessage::NoteOn { key, vel },
            ..
        } = ev.kind
        {
            if vel.as_int() > 0 {
                note_ons.push((key.as_int(), vel.as_int()));
            } else {
                note_offs += 1;
            }
        }
    }
    note_ons.sort_unstable();
    assert_eq!(note_ons.len(), 4, "1 普通 + 3 区域音符都应导出");
    assert!(note_ons.contains(&(60, 100)));
    assert!(note_ons.iter().any(|&(key, vel)| key == 62 && vel == 90));
    assert!(note_ons.iter().any(|&(key, vel)| key == 64 && vel == 90));
    assert_eq!(note_offs, 4, "Off 以 NoteOn vel=0 编码");
}

/// 同 tick 重叠同键音符（不同力度/结束）、零长度音符、嵌套音符、
/// Program Change 与端口/通道前缀在并行导出后往返语义保持一致。
#[test]
fn parallel_export_preserves_same_tick_nested_notes_and_controls() {
    let mut t0 = TrackData::new(0, 3);
    t0.name = "Nested".to_string();
    t0.channel_prefix = Some(3);
    t0.program_change = vec![
        PcEvent {
            tick: 0,
            program: 5,
            bank_msb: 1,
            bank_lsb: 2,
        },
        PcEvent {
            tick: 240,
            program: 7,
            bank_msb: 0xFF,
            bank_lsb: 0xFF,
        },
    ];
    let mut t1 = TrackData::new(2, 5);
    t1.name = "Port2".to_string();
    t1.program_change = vec![PcEvent {
        tick: 0,
        program: 9,
        bank_msb: 0xFF,
        bank_lsb: 0xFF,
    }];

    let notes0 = vec![
        // 故意按短音在前、长音在后输入；导出必须按 end 降序写同 start 的
        // NoteOn，LIFO 配对才能恢复原来的结束 tick 与力度。
        NoteEvent {
            id: 3,
            start_tick: 0,
            end_tick: 0,
            key: 60,
            velocity: 70,
        },
        NoteEvent {
            id: 2,
            start_tick: 0,
            end_tick: 240,
            key: 60,
            velocity: 80,
        },
        NoteEvent {
            id: 1,
            start_tick: 0,
            end_tick: 480,
            key: 60,
            velocity: 60,
        },
        NoteEvent {
            id: 0,
            start_tick: 0,
            end_tick: 960,
            key: 60,
            velocity: 100,
        },
        NoteEvent {
            id: 4,
            start_tick: 120,
            end_tick: 200,
            key: 60,
            velocity: 50,
        },
        NoteEvent {
            id: 5,
            start_tick: 240,
            end_tick: 240,
            key: 64,
            velocity: 40,
        },
    ];
    let notes1 = vec![
        NoteEvent {
            id: 6,
            start_tick: 0,
            end_tick: 960,
            key: 60,
            velocity: 111,
        },
        NoteEvent {
            id: 7,
            start_tick: 0,
            end_tick: 360,
            key: 60,
            velocity: 55,
        },
        NoteEvent {
            id: 8,
            start_tick: 0,
            end_tick: 360,
            key: 60,
            velocity: 66,
        },
    ];

    let mut model = YinModel {
        conductor: Arc::new(empty_conductor()),
        tracks: vec![Arc::new(t0), Arc::new(t1)],
        meta: ProjectMeta {
            ppq: 480,
            ..ProjectMeta::default()
        },
        ..Default::default()
    };
    model.load_track_notes(vec![notes0.clone(), notes1.clone()]);
    model.rebuild();

    let bytes = write_to_bytes(&model).unwrap();
    let parsed = parse_bytes(&bytes).unwrap();
    assert_eq!(parsed.tracks.len(), model.tracks.len() + 1);

    let mut before0: Vec<_> = notes0
        .iter()
        .map(|n| (n.start_tick, n.end_tick, n.key, n.velocity))
        .collect();
    let mut after0: Vec<_> = Vec::new();
    for (key, bucket) in parsed.notes.iter().enumerate() {
        for n in bucket.iter().filter(|n| n.track == 1) {
            after0.push((n.start_tick, n.end_tick, key as u8, n.velocity));
        }
    }
    before0.sort();
    after0.sort();
    assert_eq!(before0, after0, "同 tick 重叠/零长度音符配对语义改变");

    let mut before1: Vec<_> = notes1
        .iter()
        .map(|n| (n.start_tick, n.end_tick, n.key, n.velocity))
        .collect();
    let mut after1: Vec<_> = Vec::new();
    for (key, bucket) in parsed.notes.iter().enumerate() {
        for n in bucket.iter().filter(|n| n.track == 2) {
            after1.push((n.start_tick, n.end_tick, key as u8, n.velocity));
        }
    }
    before1.sort();
    after1.sort();
    assert_eq!(before1, after1, "多轨并行编码后第二轨音符语义改变");

    let p0 = &parsed.tracks[1];
    assert_eq!(p0.name, "Nested");
    assert_eq!(p0.port, 0);
    assert_eq!(p0.channel, 3);
    assert_eq!(p0.channel_prefix, Some(3));
    assert_eq!(p0.program_change.len(), 2);
    assert_eq!(
        (p0.program_change[0].tick, p0.program_change[0].program),
        (0, 5)
    );
    assert_eq!(
        (p0.program_change[1].tick, p0.program_change[1].program),
        (240, 7)
    );

    let p1 = &parsed.tracks[2];
    assert_eq!(p1.port, 2);
    assert_eq!(p1.channel, 5);
    assert_eq!(p1.program_change.len(), 1);
    assert_eq!(p1.program_change[0].program, 9);
}
