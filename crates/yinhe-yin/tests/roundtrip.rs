//! Round-trip tests: YinModel -> .yin bytes -> YinModel.

use std::sync::Arc;

use yinhe_core::{ConductorData, NoteEvent, PcEvent, ProjectMeta, TrackData, YinModel};
use yinhe_types::automation::{ParamDevice, builtin_synth_param};
use yinhe_types::{AutomationEvent, AutomationLane, AutomationTarget, SegmentShape, TimeSigEvent};
use yinhe_yin::{load_yin, load_yin_bytes, save_yin, save_yin_bytes};

fn build_complex_model() -> YinModel {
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
        key_sig: vec![
            yinhe_types::KeySigEvent {
                tick: 0,
                root: 0, // C
                scale: yinhe_types::ScaleType::Major,
            },
            yinhe_types::KeySigEvent {
                tick: 1920,
                root: 9, // A
                scale: yinhe_types::ScaleType::NaturalMinor,
            },
        ],
        markers: Vec::new(),
        lyrics: Vec::new(),
        chord: Vec::new(),
    };

    let mut t0 = TrackData::new(0, 0);
    t0.name = "Lead".to_string();
    t0.color = [0.8, 0.3, 0.2, 1.0];
    t0.muted = true;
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
            target: AutomationTarget::CC { controller: 11 },
            track: 0,
            events: vec![AutomationEvent {
                id: 0,
                tick: 100,
                value: 64.0 / 127.0,
                shape: SegmentShape::Step,
            }],
        },
        AutomationLane {
            target: AutomationTarget::PitchBend,
            track: 0,
            events: vec![
                AutomationEvent {
                    id: 0,
                    tick: 200,
                    value: 2000.0 / 16383.0,
                    shape: SegmentShape::Step,
                },
                AutomationEvent {
                    id: 0,
                    tick: 400,
                    value: 1000.0 / 16383.0,
                    shape: SegmentShape::Step,
                },
            ],
        },
        AutomationLane {
            target: AutomationTarget::Rpn { parameter: 0x0000 },
            track: 0,
            events: vec![AutomationEvent {
                id: 0,
                tick: 100,
                value: 256.0 / 16383.0,
                shape: SegmentShape::Step,
            }],
        },
        AutomationLane {
            target: AutomationTarget::Rpn { parameter: 0x0001 },
            track: 0,
            events: vec![AutomationEvent {
                id: 0,
                tick: 200,
                value: 8192.0 / 16383.0,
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
    t1.color = [0.2, 0.5, 0.9, 1.0];
    let t1_notes = vec![NoteEvent {
        id: 0,
        start_tick: 0,
        end_tick: 1920,
        key: 36,
        velocity: 110,
    }];

    let mut t2 = TrackData::new(1, 9);
    t2.name = "Drums".to_string();
    let t2_notes = vec![
        NoteEvent {
            id: 0,
            start_tick: 0,
            end_tick: 60,
            key: 36,
            velocity: 127,
        },
        NoteEvent {
            id: 0,
            start_tick: 240,
            end_tick: 300,
            key: 38,
            velocity: 100,
        },
    ];

    let per_track_notes = vec![t0_notes, t1_notes, t2_notes];

    let meta = ProjectMeta {
        name: "My Black MIDI".to_string(),
        artist: "Jieneng".to_string(),
        description: "Test project".to_string(),
        ppq: 480,
        compression_level: 3,
        ..Default::default()
    };

    let mut model = YinModel {
        conductor: Arc::new(conductor),
        tracks: vec![Arc::new(t0), Arc::new(t1), Arc::new(t2)],
        meta,
        ..Default::default()
    };
    model.load_track_notes(per_track_notes);
    model.rebuild();
    model
}

#[test]
fn roundtrip_in_memory() {
    let m1 = build_complex_model();
    let bytes = save_yin_bytes(&m1).unwrap();
    let m2 = load_yin_bytes(&bytes).unwrap();

    assert_eq!(m2.meta.name, "My Black MIDI");
    assert_eq!(m2.meta.artist, "Jieneng");
    assert_eq!(m2.meta.ppq, 480);

    assert_eq!(m2.conductor.tempo.events.len(), 2);
    assert!((m2.conductor.tempo.events[1].value - 60.0).abs() < 1e-6);
    assert_eq!(m2.conductor.time_sig.len(), 2);

    // 回归：key_sig 非空时必须能完成 postcard 往返（曾经 untagged 导致 deserialize_any 失败）
    assert_eq!(m2.conductor.key_sig.len(), 2);
    assert_eq!(m2.conductor.key_sig[0].root, 0);
    assert_eq!(m2.conductor.key_sig[0].scale, yinhe_types::ScaleType::Major);
    assert_eq!(m2.conductor.key_sig[1].tick, 1920);
    assert_eq!(
        m2.conductor.key_sig[1].scale,
        yinhe_types::ScaleType::NaturalMinor
    );

    // v8：id 随文件落盘，加载后保留（不再重新分配）。
    let ids_of = |m: &YinModel| {
        let mut v: Vec<u32> = m
            .notes
            .iter()
            .flat_map(|b| b.iter().map(|n| n.id))
            .collect();
        v.sort_unstable();
        v
    };
    let ids1 = ids_of(&m1);
    let mut ids2 = ids_of(&m2);
    let id_count = ids2.len();
    assert_eq!(ids1, ids2, "id 应在 roundtrip 后逐音符保留");
    assert_eq!(
        ids2.first(),
        Some(&1),
        "build_complex_model 的 id 从 1 开始"
    );
    ids2.dedup();
    assert_eq!(id_count, m2.note_count as usize);
    assert_eq!(ids2.len(), id_count, "id 必须全局唯一");
    assert_eq!(
        m2.next_note_id,
        *ids2.last().unwrap() + 1,
        "发号器应推进到 max+1"
    );

    assert_eq!(m2.tracks.len(), 3);

    let lead = m2.tracks.iter().find(|t| t.name == "Lead").expect("Lead");
    let lead_idx = m2.tracks.iter().position(|t| t.name == "Lead").unwrap() as u16;
    assert_eq!(lead.color, [0.8, 0.3, 0.2, 1.0]);
    assert!(lead.muted);
    assert_eq!(m2.track_note_count[lead_idx as usize], 4);

    // Check CC automation lanes
    let cc7 = lead
        .automation_lanes
        .iter()
        .find(|l| l.target == AutomationTarget::CC { controller: 7 })
        .expect("CC 7 lane");
    assert_eq!(cc7.events.len(), 2);

    let cc11 = lead
        .automation_lanes
        .iter()
        .find(|l| l.target == AutomationTarget::CC { controller: 11 })
        .expect("CC 11 lane");
    assert_eq!(cc11.events.len(), 1);

    // Check PitchBend automation lane
    let pb = lead
        .automation_lanes
        .iter()
        .find(|l| l.target == AutomationTarget::PitchBend)
        .expect("PitchBend lane");
    assert_eq!(pb.events.len(), 2);
    assert_eq!(pb.events[1].value, 1000.0 / 16383.0);

    assert_eq!(lead.program_change.len(), 1);
    assert_eq!(lead.program_change[0].program, 5);

    // Check RPN automation lanes
    let rpn0 = lead
        .automation_lanes
        .iter()
        .find(|l| l.target == AutomationTarget::Rpn { parameter: 0x0000 })
        .expect("RPN 0x0000 lane");
    assert_eq!(rpn0.events.len(), 1);
    assert_eq!(rpn0.events[0].value, 256.0 / 16383.0);

    let rpn1 = lead
        .automation_lanes
        .iter()
        .find(|l| l.target == AutomationTarget::Rpn { parameter: 0x0001 })
        .expect("RPN 0x0001 lane");
    assert_eq!(rpn1.events[0].value, 8192.0 / 16383.0);

    let bass = m2.tracks.iter().find(|t| t.name == "Bass").expect("Bass");
    let bass_idx = m2.tracks.iter().position(|t| t.name == "Bass").unwrap() as u16;
    let bass_notes: Vec<&yinhe_core::Note> = m2.notes_for_track(bass_idx).collect();
    assert_eq!(bass_notes[0].start_tick, 0); // key is bucket index, not on Note
    assert_eq!(bass.channel, 1);
    assert_eq!(bass.port, 0);

    let drums = m2.tracks.iter().find(|t| t.name == "Drums").expect("Drums");
    let drums_idx = m2.tracks.iter().position(|t| t.name == "Drums").unwrap() as u16;
    assert_eq!(drums.port, 1);
    assert_eq!(drums.channel, 9);
    assert_eq!(m2.track_note_count[drums_idx as usize], 2);

    assert_eq!(m2.note_count, 7);
    assert_eq!(m2.tick_length, 1920);
    assert_eq!(m2.notes.len(), yinhe_types::KEY_COUNT);
}

#[test]
fn roundtrip_to_disk() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.yin");

    let m1 = build_complex_model();
    save_yin(&m1, &path).unwrap();
    assert!(path.exists());

    let m2 = load_yin(&path).unwrap();
    assert_eq!(m2.tracks.len(), m1.tracks.len());
    assert_eq!(m2.note_count, m1.note_count);
}

/// 回归：桶内乱序时保存必须兜底排序（否则 delta 编码下溢 panic / 数据损坏）。
#[test]
fn unsorted_bucket_save_is_safe() {
    let mut m1 = build_complex_model();
    // 手动打乱 key=60 桶（模型不变量被破坏的极端情况）
    let bucket = Arc::make_mut(&mut m1.notes[60]);
    {
        let mut it = bucket.iter_mut();
        let a = it.next().expect("bucket 非空");
        let b = it.next().expect("bucket 非空");
        std::mem::swap(&mut a.start_tick, &mut b.start_tick); // 反序：破坏 start_tick 序
    }

    let bytes = save_yin_bytes(&m1).unwrap();
    let m2 = load_yin_bytes(&bytes).unwrap();

    // 保存时按 start_tick 排序，音符集合不丢；加载后桶内必须有序
    assert_eq!(m2.note_count, m1.note_count);
    assert!(m2.notes[60].is_sorted());
}

/// 回归：音轨 channel 乱序 + port 交错（真实 MIDI 常见：APT.mid 的
/// port=1 音轨插在 port=0 音轨中间）时，保存→加载必须保持音轨号、名字、
/// 通道、音符归属与 automation lane.track 完全不变。曾经 data.bin 的
/// meta payload 按 mapping.flat_tracks() 顺序写，而音符流 track 列仍为
/// model 索引，两空间不一致导致保存→加载后音轨名/通道/内容整体错位。
#[test]
fn track_order_preserved_when_ports_interleave() {
    // 故意交错：t0 port1、t1 port0、t2 port1、t3 port0（channel 也乱序）
    let mut t0 = TrackData::new(1, 0);
    t0.name = "Drums".to_string();
    let mut t1 = TrackData::new(0, 2);
    t1.name = "Solo".to_string();
    let mut t2 = TrackData::new(1, 1);
    t2.name = "Percussion".to_string();
    let mut t3 = TrackData::new(0, 0);
    t3.name = "Lead".to_string();

    t0.automation_lanes = vec![AutomationLane {
        target: AutomationTarget::CC { controller: 7 },
        track: 0,
        events: vec![AutomationEvent {
            id: 0,
            tick: 0,
            value: 100.0 / 127.0,
            shape: SegmentShape::Step,
        }],
    }];

    let per_track_notes = vec![
        vec![NoteEvent {
            id: 0,
            start_tick: 0,
            end_tick: 60,
            key: 36,
            velocity: 127,
        }],
        vec![NoteEvent {
            id: 0,
            start_tick: 0,
            end_tick: 480,
            key: 60,
            velocity: 100,
        }],
        vec![NoteEvent {
            id: 0,
            start_tick: 0,
            end_tick: 120,
            key: 42,
            velocity: 120,
        }],
        vec![NoteEvent {
            id: 0,
            start_tick: 480,
            end_tick: 960,
            key: 62,
            velocity: 90,
        }],
    ];

    let mut model = YinModel {
        tracks: vec![Arc::new(t0), Arc::new(t1), Arc::new(t2), Arc::new(t3)],
        ..Default::default()
    };
    model.load_track_notes(per_track_notes);
    model.rebuild();

    let m2 = load_yin_bytes(&save_yin_bytes(&model).unwrap()).unwrap();

    // 音轨号（顺序）、名字、port、channel 全部不变
    let expected: [(&str, u8, u8); 4] = [
        ("Drums", 1, 0),
        ("Solo", 0, 2),
        ("Percussion", 1, 1),
        ("Lead", 0, 0),
    ];
    assert_eq!(m2.tracks.len(), expected.len());
    for (i, (name, port, ch)) in expected.iter().enumerate() {
        assert_eq!(m2.tracks[i].name, *name, "track {i} 名字");
        assert_eq!(m2.tracks[i].port, *port, "track {i} port");
        assert_eq!(m2.tracks[i].channel, *ch, "track {i} channel");
    }

    // 每轨音符归属不变（音符 track 索引 = 保存前 model 索引）
    let mut total: u64 = 0;
    for (i, (name, _, _)) in expected.iter().enumerate() {
        let count = m2.notes_for_track(i as u16).count();
        total += count as u64;
        assert!(count > 0, "track {i} ({name}) 必须有音符");
    }
    assert_eq!(total, u64::from(m2.note_count));

    // automation lane.track 保持 model 索引，仍挂在原音轨上
    assert_eq!(m2.tracks[0].automation_lanes.len(), 1);
    assert_eq!(m2.tracks[0].automation_lanes[0].track, 0);
    assert!(m2.tracks[1..].iter().all(|t| t.automation_lanes.is_empty()));
}

/// 工程级内置音源参数：只落非默认项，加载后按通道恢复。
#[test]
fn synth_params_roundtrip() {
    let mut m = YinModel::default();
    m.synth_params_mut(3).brightness_cents = 1200.0;
    m.synth_params_mut(3).volume_db = -6.0;
    m.synth_params_mut(3).attack_scale = 2.0;

    let bytes = save_yin_bytes(&m).unwrap();
    // 未修改的通道不应膨胀 project 文件（只存非默认项）。
    let m2 = load_yin_bytes(&bytes).unwrap();
    let p = m2.synth_params_at(3);
    assert_eq!(p.brightness_cents, 1200.0);
    assert_eq!(p.volume_db, -6.0);
    assert_eq!(p.attack_scale, 2.0);
    assert!(m2.synth_params_at(0).is_default());
}

#[test]
fn empty_model_roundtrips() {
    let m1 = YinModel::default();
    let bytes = save_yin_bytes(&m1).unwrap();
    let m2 = load_yin_bytes(&bytes).unwrap();
    assert_eq!(m2.tracks.len(), 0);
    assert_eq!(m2.note_count, 0);
}

#[test]
fn bad_magic_rejected() {
    let mut bytes = save_yin_bytes(&YinModel::default()).unwrap();
    bytes[0] = b'X';
    let err = load_yin_bytes(&bytes).unwrap_err();
    assert!(matches!(err, yinhe_yin::YinError::BadMagic));
}

#[test]
fn truncated_rejected() {
    let bytes = save_yin_bytes(&YinModel::default()).unwrap();
    let truncated = &bytes[..bytes.len() - 4];
    let err = load_yin_bytes(truncated).unwrap_err();
    assert!(matches!(err, yinhe_yin::YinError::Truncated { .. }));
}

#[test]
fn project_json_is_human_readable() {
    let m = build_complex_model();
    let bytes = save_yin_bytes(&m).unwrap();
    let project_len = u32::from_le_bytes([bytes[6], bytes[7], bytes[8], bytes[9]]) as usize;
    let project_str = std::str::from_utf8(&bytes[10..10 + project_len]).unwrap();
    assert!(project_str.contains("My Black MIDI"));
    assert!(project_str.contains("Jieneng"));
}

#[test]
fn mapping_json_carries_track_metadata() {
    let m = build_complex_model();
    let bytes = save_yin_bytes(&m).unwrap();
    let project_len = u32::from_le_bytes([bytes[6], bytes[7], bytes[8], bytes[9]]) as usize;
    let mapping_len_at = 10 + project_len;
    let mapping_len = u32::from_le_bytes([
        bytes[mapping_len_at],
        bytes[mapping_len_at + 1],
        bytes[mapping_len_at + 2],
        bytes[mapping_len_at + 3],
    ]) as usize;
    let mapping_start = mapping_len_at + 4;
    let mapping_str =
        std::str::from_utf8(&bytes[mapping_start..mapping_start + mapping_len]).unwrap();
    assert!(mapping_str.contains("Lead"));
    assert!(mapping_str.contains("Bass"));
    assert!(mapping_str.contains("Drums"));
    assert!(mapping_str.contains("\"port\": 1"));
}

/// v8 回归：id 落盘后加载保留；空洞/乱序 id（zigzag 负 delta）与跨轨段
/// 连续累加都不丢。
#[test]
fn note_ids_with_holes_persist_across_roundtrip() {
    let mut t0 = TrackData::new(0, 0);
    t0.name = "A".into();
    let mut t1 = TrackData::new(0, 1);
    t1.name = "B".into();
    let t0_notes = vec![
        NoteEvent {
            id: 1000,
            start_tick: 0,
            end_tick: 10,
            key: 60,
            velocity: 100,
        },
        NoteEvent {
            id: 5,
            start_tick: 10,
            end_tick: 20,
            key: 60,
            velocity: 100,
        },
        NoteEvent {
            id: 0,
            start_tick: 20,
            end_tick: 30,
            key: 61,
            velocity: 100,
        },
    ];
    let t1_notes = vec![
        NoteEvent {
            id: 777,
            start_tick: 0,
            end_tick: 10,
            key: 40,
            velocity: 100,
        },
        NoteEvent {
            id: 0,
            start_tick: 10,
            end_tick: 20,
            key: 40,
            velocity: 100,
        },
    ];
    let mut m1 = YinModel {
        tracks: vec![Arc::new(t0), Arc::new(t1)],
        ..Default::default()
    };
    m1.load_track_notes(vec![t0_notes, t1_notes]);
    m1.rebuild();

    let bytes = save_yin_bytes(&m1).unwrap();
    let m2 = load_yin_bytes(&bytes).unwrap();

    let snapshot = |m: &YinModel| {
        let mut v: Vec<(u16, u32, u32, u8)> = m
            .notes
            .iter()
            .enumerate()
            .flat_map(|(k, b)| {
                b.iter()
                    .map(move |n| (n.track, n.start_tick, n.id, k as u8))
            })
            .collect();
        v.sort_unstable();
        v
    };
    assert_eq!(snapshot(&m1), snapshot(&m2), "id/位置应在 roundtrip 后一致");

    // id=0 的两个音符重新分配（1、2），发号器推进到已用最大 id + 1。
    assert_eq!(m2.next_note_id, 1001);
}

#[test]
fn dense_score_compresses_well() {
    let t = TrackData::new(0, 0);
    let per_track_notes: Vec<Vec<NoteEvent>> = vec![
        (0..100_000u32)
            .map(|i| NoteEvent {
                id: 0,
                start_tick: i * 10,
                end_tick: i * 10 + 5,
                key: 60,
                velocity: 100,
            })
            .collect(),
    ];
    let mut model = YinModel {
        tracks: vec![Arc::new(t)],
        ..Default::default()
    };
    model.meta.compression_level = 3;
    model.load_track_notes(per_track_notes);
    model.rebuild();

    let bytes = save_yin_bytes(&model).unwrap();
    // v8 轨段列式 raw ~= 5 列 × 100k ≈ 500KB（delta/key/vel/gate/id delta）。
    // zstd 应压到远小于 50%：id delta 恒为 1、key/vel 常量、tick 单调递增。
    assert!(
        bytes.len() < 800_000,
        ".yin compression unexpectedly poor: {} bytes (raw ~500 KB)",
        bytes.len()
    );

    // Roundtrip preserves count.
    let m2 = load_yin_bytes(&bytes).unwrap();
    assert_eq!(m2.tracks.len(), 1);
    assert_eq!(m2.note_count, 100_000);
}

/// v10 → v11 迁移：旧 .yin 的内置 Param PB/RPN0 lane 转原生 target，
/// 旧 RPN0 半音值域按 (MSB 半音, LSB 音分) 重编码为 14-bit；同名 lane 合并。
#[test]
fn v10_legacy_midi_automation_migrates_on_load() {
    let mut t = TrackData::new(0, 0);
    t.name = "Lead".to_string();
    t.automation_lanes = vec![
        AutomationLane {
            target: AutomationTarget::Param {
                device: ParamDevice::ChannelInstrument { channel: 0 },
                id: builtin_synth_param::PITCH_BEND,
                name: String::new(),
            },
            track: 0,
            events: vec![AutomationEvent {
                id: 0,
                tick: 0,
                value: 8192.0 / 16383.0,
                shape: SegmentShape::Step,
            }],
        },
        AutomationLane {
            target: AutomationTarget::Param {
                device: ParamDevice::ChannelInstrument { channel: 0 },
                id: builtin_synth_param::PB_SENSITIVITY,
                name: String::new(),
            },
            track: 0,
            events: vec![AutomationEvent {
                id: 0,
                tick: 0,
                value: 12.0 / 127.0,
                shape: SegmentShape::Step,
            }],
        },
        AutomationLane {
            target: AutomationTarget::Rpn { parameter: 0 },
            track: 0,
            events: vec![AutomationEvent {
                id: 0,
                tick: 10,
                value: 5.5 / 127.0,
                shape: SegmentShape::Step,
            }],
        },
        // v10 旧参数号编码 (MSB<<8)|LSB → 新格式标准 14-bit 0x88。
        AutomationLane {
            target: AutomationTarget::Nrpn { parameter: 0x0108 },
            track: 0,
            events: vec![AutomationEvent {
                id: 0,
                tick: 20,
                value: 0.5,
                shape: SegmentShape::Step,
            }],
        },
    ];
    let mut model = YinModel {
        tracks: vec![Arc::new(t)],
        ..Default::default()
    };
    model.rebuild();
    let mut bytes = save_yin_bytes(&model).unwrap();
    // 同样 payload 伪装为 v10：加载器必须运行迁移。
    bytes[4] = 10;
    bytes[5] = 0;
    let loaded = load_yin_bytes(&bytes).expect("load v10");
    let lead = loaded
        .tracks
        .iter()
        .find(|t| t.name == "Lead")
        .expect("Lead");
    assert!(
        lead.automation_lanes
            .iter()
            .any(|l| l.target == AutomationTarget::PitchBend)
    );
    assert!(
        lead.automation_lanes
            .iter()
            .all(|l| !matches!(l.target, AutomationTarget::Param { .. })),
        "旧内置 Param lane 应已迁移: {:?}",
        lead.automation_lanes
    );
    let rpn0 = lead
        .automation_lanes
        .iter()
        .find(|l| l.target == AutomationTarget::Rpn { parameter: 0 })
        .expect("RPN0");
    assert_eq!(
        rpn0.events.len(),
        2,
        "旧 Param PB_SENSITIVITY 与原生 RPN0 合并"
    );
    assert_eq!((rpn0.events[0].value * 16383.0).round() as u16, 12u16 << 7);
    assert_eq!(
        (rpn0.events[1].value * 16383.0).round() as u16,
        (5u16 << 7) | 50
    );
    let nrpn = lead
        .automation_lanes
        .iter()
        .find(|l| l.target == AutomationTarget::Nrpn { parameter: 0x0088 })
        .expect("NRPN 0088");
    assert_eq!(nrpn.events.len(), 1);
    assert_eq!(nrpn.events[0].tick, 20);
}

#[test]
fn version_bump_rejected() {
    let mut bytes = save_yin_bytes(&YinModel::default()).unwrap();
    // Set version to 999 (LE: 0xE7 0x03)
    bytes[4] = 0xE7;
    bytes[5] = 0x03;
    let err = load_yin_bytes(&bytes).unwrap_err();
    assert!(matches!(err, yinhe_yin::YinError::BadVersion(999)));
}

// ──────────────────────── SoundFont persistence ────────────────────────

use yinhe_yin::{
    ProjectSoundFonts, SfChannelOverride, SfEntryJson, load_yin_bytes_with_sf,
    save_yin_bytes_with_sf,
};

fn sample_sf_state() -> ProjectSoundFonts {
    ProjectSoundFonts {
        overrides: vec![
            SfChannelOverride {
                channel: 0,
                entries: vec![
                    SfEntryJson {
                        path: "/sf2/piano.sf2".to_string(),
                        name: "Piano".to_string(),
                        enabled: true,
                    },
                    SfEntryJson {
                        path: "/sf2/strings.sf2".to_string(),
                        name: "Strings".to_string(),
                        enabled: false,
                    },
                ],
            },
            SfChannelOverride {
                channel: 3,
                entries: vec![SfEntryJson {
                    path: "/sf2/drums.sf2".to_string(),
                    name: "Drums".to_string(),
                    enabled: true,
                }],
            },
        ],
    }
}

#[test]
fn sf_roundtrip_preserves_channel_entries() {
    let model = build_complex_model();
    let sf = sample_sf_state();

    let bytes = save_yin_bytes_with_sf(&model, &sf).unwrap();
    let (m2, sf2, _mapping) = load_yin_bytes_with_sf(&bytes).unwrap();

    // Model is intact.
    assert_eq!(m2.tracks.len(), model.tracks.len());
    assert_eq!(m2.note_count, model.note_count);

    // SF state is intact.
    assert_eq!(sf2.overrides.len(), 2);

    let c0 = &sf2.overrides[0];
    assert_eq!(c0.channel, 0);
    assert_eq!(c0.entries.len(), 2);
    assert_eq!(c0.entries[0].path, "/sf2/piano.sf2");
    assert_eq!(c0.entries[0].name, "Piano");
    assert!(c0.entries[0].enabled);
    assert_eq!(c0.entries[1].path, "/sf2/strings.sf2");
    assert!(!c0.entries[1].enabled);

    let c3 = &sf2.overrides[1];
    assert_eq!(c3.channel, 3);
    assert_eq!(c3.entries.len(), 1);
    assert_eq!(c3.entries[0].name, "Drums");
}

/// mapping 的 RGBA 四元素颜色正常反序列化，alpha 原样保留。
#[test]
fn rgba_color_deserializes_as_is() {
    let json = r#"{"version":1,"ports":[{"port":0,"channels":[{"channel":0,"tracks":[{"uuid":"u1","name":"t","color":[1.0,0.0,0.0,0.5]}]}]}]}"#;
    let mf: yinhe_yin::MappingFile = serde_json::from_str(json).expect("parse mapping");
    let tm = &mf.ports[0].channels[0].tracks[0];
    assert_eq!(tm.color, [1.0, 0.0, 0.0, 0.5]);
}

#[test]
fn sf_save_without_state_loads_as_empty() {
    // Old-style save (no SF) round-trips through with-sf load as default state.
    let model = build_complex_model();
    let bytes = save_yin_bytes(&model).unwrap();
    let (_m2, sf2, _mapping) = load_yin_bytes_with_sf(&bytes).unwrap();
    assert!(sf2.overrides.is_empty());
}

#[test]
fn sf_save_with_state_loads_through_plain_load() {
    // SF-bearing file should still load fine through the plain `load_yin`
    // API (SF info is silently dropped).
    let model = build_complex_model();
    let sf = sample_sf_state();
    let bytes = save_yin_bytes_with_sf(&model, &sf).unwrap();
    let m2 = load_yin_bytes(&bytes).unwrap();
    assert_eq!(m2.tracks.len(), model.tracks.len());
    assert_eq!(m2.note_count, model.note_count);
}

#[test]
fn sf_empty_overrides_roundtrip() {
    // 空覆盖列表（全部通道用全局音色库）应正常往返。
    let model = build_complex_model();
    let sf = ProjectSoundFonts { overrides: vec![] };
    let bytes = save_yin_bytes_with_sf(&model, &sf).unwrap();
    let (_m2, sf2, _mapping) = load_yin_bytes_with_sf(&bytes).unwrap();
    assert!(sf2.overrides.is_empty());
}

// ---------------------------------------------------------------------------
//  混音段（可选第 4 段）roundtrip
// ---------------------------------------------------------------------------

#[test]
fn mixer_section_roundtrips() {
    use yinhe_mixer::{InsertRef, MixerParams, StripParams};
    use yinhe_types::{ApChannelId, ApGroupId, ChannelId, ChannelSource};

    let m = build_complex_model();
    let mut mixer = MixerParams::default();
    mixer.ensure_len();
    mixer.ensure_ap(3);
    let ap = ChannelId::Ap(ApChannelId::new(ApGroupId(3), 0));
    let audio_lc = mixer.ensure_lc_node(ChannelSource::Audio(1));
    let audio = ChannelId::Lc(audio_lc);
    mixer.set_node_output(ap, Some(audio));
    mixer.set_node_strip(
        ap,
        StripParams {
            gain: 0.7,
            pan: -0.5,
            mute: true,
        },
    );
    mixer.master.gain = 0.8;
    mixer
        .node_inserts_mut(ap)
        .expect("channel inserts")
        .push(InsertRef {
            uid: 0,
            format: yinhe_mixer::PluginFormat::Clap,
            plugin_path: "/Library/Audio/Plug-Ins/CLAP/Example.clap".into(),
            plugin_id: "com.example.effect".into(),
            name: "Example FX".into(),
            bypassed: true,
            state: Some(vec![1, 2, 3, 4, 5]),
        });
    mixer.master.inserts.push(InsertRef {
        uid: 0,
        format: yinhe_mixer::PluginFormat::Clap,
        plugin_path: "/x.clap".into(),
        plugin_id: "com.example.limiter".into(),
        name: "Limiter".into(),
        bypassed: false,
        state: None,
    });

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mixer.yin");
    let project = yinhe_yin::ProjectFile::from_meta(&m.meta);
    let mapping = yinhe_yin::MappingFile::from_tracks(&m.tracks);
    yinhe_yin::save_yin_with_files(&m, &path, &project, &mapping, Some(&mixer)).unwrap();

    let (_m2, _sf, _mapping, mixer2) = yinhe_yin::load_yin_with_sf(&path).unwrap();
    let mut mixer2 = mixer2.expect("mixer section should round-trip");
    assert_eq!(mixer2.node_strip(ap), mixer.node_strip(ap));
    assert_eq!(mixer2.master.strip, mixer.master.strip);
    assert_eq!(
        mixer2.node_inserts_mut(ap).expect("channel inserts"),
        mixer.node_inserts_mut(ap).expect("channel inserts")
    );
    assert_eq!(mixer2.master.inserts, mixer.master.inserts);
    assert_eq!(mixer2.node_output(ap), Some(audio));
    assert!(mixer2.node(ap).is_some());
}

#[test]
fn file_without_mixer_section_loads_with_none() {
    // 无混音段的文件（save_yin_bytes 路径）加载后 mixer 为 None，不报错。
    let m = build_complex_model();
    let bytes = save_yin_bytes(&m).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("old.yin");
    std::fs::write(&path, &bytes).unwrap();
    let (_m2, _sf, _mapping, mixer) = yinhe_yin::load_yin_with_sf(&path).unwrap();
    assert!(mixer.is_none());
}

#[test]
fn extended_keys_roundtrip() {
    // 256 键数据回归：边界键 0/127/128/200/255 的音符在保存→重开后逐条一致。
    let t0 = TrackData::new(0, 0);
    let mut t1 = TrackData::new(0, 1);
    t1.name = "Wide".to_string();
    let notes: Vec<NoteEvent> = [0u8, 127, 128, 200, 255]
        .into_iter()
        .map(|key| NoteEvent {
            id: 0,
            start_tick: key as u32 * 10,
            end_tick: key as u32 * 10 + 480,
            key,
            velocity: 100,
        })
        .collect();
    let mut model = YinModel {
        conductor: Arc::new(ConductorData::default()),
        tracks: vec![Arc::new(t0), Arc::new(t1)],
        meta: ProjectMeta::default(),
        ..Default::default()
    };
    model.load_track_notes(vec![vec![], notes]);
    model.rebuild();

    let bytes = save_yin_bytes(&model).unwrap();
    let m2 = load_yin_bytes(&bytes).unwrap();

    assert_eq!(m2.note_count, 5);
    for key in [0u8, 127, 128, 200, 255] {
        assert_eq!(
            m2.notes[key as usize].len(),
            1,
            "key {key} 的音符必须跨保存/重开保持"
        );
    }
}

// ---------------------------------------------------------------------------
//  音频段（可选第 5 段）roundtrip
// ---------------------------------------------------------------------------

#[test]
fn audio_sources_persist_without_mixer_section() {
    // 有音频段、无混音段：pack 写长度为 0 的 mixer 占位，加载时 mixer 为 None、
    // 音频素材完整还原（覆盖段序占位路径）。
    let mut m = build_complex_model();
    m.audio_sources = vec![
        Arc::new(yinhe_core::AudioSource {
            uuid: "src-a".into(),
            name: "kick.wav".into(),
            data: Arc::new(vec![1, 2, 3, 4, 5]),
            duration_seconds: 1.25,
        }),
        Arc::new(yinhe_core::AudioSource {
            uuid: "src-b".into(),
            name: "snare.wav".into(),
            data: Arc::new(vec![9, 9, 9]),
            duration_seconds: 0.5,
        }),
    ];

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("audio.yin");
    let project = yinhe_yin::ProjectFile::from_meta(&m.meta);
    let mapping = yinhe_yin::MappingFile::from_tracks(&m.tracks);
    yinhe_yin::save_yin_with_files(&m, &path, &project, &mapping, None).unwrap();

    let (m2, _sf, _mapping, mixer) = yinhe_yin::load_yin_with_sf(&path).unwrap();
    assert!(mixer.is_none());
    assert_eq!(m2.audio_sources.len(), 2);
    assert_eq!(m2.audio_sources[0].uuid, "src-a");
    assert_eq!(m2.audio_sources[0].name, "kick.wav");
    assert_eq!(&*m2.audio_sources[0].data, &[1, 2, 3, 4, 5]);
    assert!((m2.audio_sources[0].duration_seconds - 1.25).abs() < 1e-9);
    assert_eq!(m2.audio_sources[1].uuid, "src-b");
    assert_eq!(&*m2.audio_sources[1].data, &[9, 9, 9]);
}

#[test]
fn no_audio_sources_writes_no_trailing_sections() {
    let m = build_complex_model();
    let bytes = save_yin_bytes(&m).unwrap();
    // 手工走容器：magic(4) + version(2) + 3 个 length-prefixed 段。
    let mut pos = 6;
    for _ in 0..3 {
        let len = u32::from_le_bytes(bytes[pos..pos + 4].try_into().unwrap()) as usize;
        pos += 4 + len;
    }
    assert_eq!(pos, bytes.len(), "无混音/音频素材时不应写尾部段");
}

#[test]
fn channel_instruments_roundtrip() {
    let mut m = build_complex_model();
    m.channel_instruments[3] = Some(yinhe_core::ChannelInstrument {
        bank_msb: 0,
        bank_lsb: 0,
        program: 42,
        is_drum: false,
    });
    m.channel_instruments[9] = Some(yinhe_core::ChannelInstrument {
        bank_msb: 0,
        bank_lsb: 0,
        program: 0,
        is_drum: true,
    });
    m.channel_instruments[3].as_mut().unwrap().bank_msb = 7;
    m.channel_instruments[3].as_mut().unwrap().bank_lsb = 2;
    m.ensure_channel_drum_defaults();
    m.channel_drum_defaults[3] = None; // 显式跟随设备，不因 is_drum=false 变成显式旋律
    m.channel_drum_defaults[9] = Some(true);
    m.channel_drum_defaults[4] = Some(false);
    let bytes = save_yin_bytes(&m).unwrap();
    let loaded = load_yin_bytes(&bytes).unwrap();
    assert_eq!(
        loaded.channel_instruments[3],
        Some(yinhe_core::ChannelInstrument {
            bank_msb: 7,
            bank_lsb: 2,
            program: 42,
            is_drum: false,
        })
    );
    assert_eq!(
        loaded.channel_instruments[9],
        Some(yinhe_core::ChannelInstrument {
            bank_msb: 0,
            bank_lsb: 0,
            program: 0,
            is_drum: true,
        })
    );
    assert_eq!(loaded.channel_instruments[0], None);
    assert_eq!(loaded.channel_drum_default(3), None);
    assert_eq!(loaded.channel_drum_default(9), Some(true));
    assert_eq!(loaded.channel_drum_default(4), Some(false));
    let inst3 = loaded.channel_instruments[3].unwrap();
    assert_eq!((inst3.bank_msb, inst3.bank_lsb, inst3.program), (7, 2, 42));
}

#[test]
fn zero_bpm_jump_marker_roundtrips() {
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
            ],
        },
        time_sig: Vec::new(),
        key_sig: Vec::new(),
        markers: Vec::new(),
        lyrics: Vec::new(),
        chord: Vec::new(),
    };
    let mut model = YinModel {
        conductor: Arc::new(conductor),
        tracks: vec![Arc::new(TrackData::new(0, 0))],
        meta: ProjectMeta {
            ppq: 480,
            ..ProjectMeta::default()
        },
        ..Default::default()
    };
    model.load_track_notes(vec![vec![NoteEvent {
        id: 0,
        start_tick: 0,
        end_tick: 1920,
        key: 60,
        velocity: 100,
    }]]);
    model.rebuild();

    let loaded = load_yin_bytes(&save_yin_bytes(&model).unwrap()).unwrap();
    let values: Vec<f32> = loaded
        .conductor
        .tempo
        .events
        .iter()
        .map(|e| e.value)
        .collect();
    assert_eq!(values, vec![120.0, 0.0, 60.0]);
    assert_eq!(loaded.tempo_map.skip_ranges, vec![(480, 960)]);
}

/// 歌曲元数据字段必须随 project.json 往返；旧文件缺失时 serde default 生效。
#[test]
fn song_metadata_roundtrip() {
    let mut m = YinModel::default();
    m.meta.name = "Song".into();
    m.meta.artist = "Artist".into();
    m.meta.description = "Desc".into();
    m.meta.album = "Album".into();
    m.meta.album_artist = "Album Artist".into();
    m.meta.genre = "Black MIDI".into();
    m.meta.year = "2026".into();
    m.meta.track_no = 3;
    m.meta.disc_no = 2;
    m.meta.copyright = "(c) Jieneng".into();
    m.meta.artists = vec![yinhe_core::ArtistRef {
        id: "artist-1".into(),
        name: "Artist".into(),
        role: "main".into(),
        websites: vec!["https://example.com".into()],
        bio: "Bio".into(),
    }];
    m.meta.work_time_secs = 1234;

    let bytes = save_yin_bytes(&m).expect("save");
    let loaded = load_yin_bytes(&bytes).expect("load");
    assert_eq!(loaded.meta.album, "Album");
    assert_eq!(loaded.meta.album_artist, "Album Artist");
    assert_eq!(loaded.meta.genre, "Black MIDI");
    assert_eq!(loaded.meta.year, "2026");
    assert_eq!(loaded.meta.track_no, 3);
    assert_eq!(loaded.meta.disc_no, 2);
    assert_eq!(loaded.meta.copyright, "(c) Jieneng");
    assert_eq!(loaded.meta.artists, m.meta.artists);
    assert_eq!(loaded.meta.work_time_secs, 1234);
}

/// 封面走独立段：保存/加载往返，且不写进 project.json（不增大库扫描）。
#[test]
fn cover_section_roundtrip() {
    use std::sync::Arc;
    use yinhe_core::CoverArt;
    use yinhe_yin::{MappingFile, ProjectFile};

    let dir = std::env::temp_dir().join(format!(
        "yinhe-cover-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("cover.yin");

    let model = YinModel::default();
    let mut project = ProjectFile::from_meta(&model.meta);
    let data = vec![0xFF, 0xD8, 0xFF, 0xE0, 1, 2, 3, 4];
    project.cover = Some(CoverArt {
        mime: "image/jpeg".into(),
        data: Arc::new(data.clone()),
        thumb: Arc::new(vec![9, 9]),
    });
    yinhe_yin::save_yin_with_files(&model, &path, &project, &MappingFile::default(), None)
        .expect("save");

    // project.json 里不应出现封面二进制（只读头部的库扫描不会被撑大）。
    let header = yinhe_yin::read_project_file(&path).expect("read project");
    assert_eq!(header.name, "");
    assert!(header.cover.is_none(), "cover 不写进 project.json");

    let (_model, _sf, _mapping, _mixer, cover) =
        yinhe_yin::load_yin_with_sf_progress(&path, |_| {}).expect("load");
    let cover = cover.expect("cover");
    assert_eq!(cover.mime, "image/jpeg");
    assert_eq!(&*cover.data, &data);
    assert_eq!(&*cover.thumb, &[9, 9]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn midi_clips_roundtrip() {
    let m = build_complex_model();
    assert!(
        m.tracks.iter().any(|t| !t.clips.is_empty()),
        "loader 应生成初始 Clip"
    );
    let bytes = save_yin_bytes(&m).unwrap();
    let loaded = load_yin_bytes(&bytes).unwrap();
    assert_eq!(loaded.tracks.len(), m.tracks.len());
    for (a, b) in m.tracks.iter().zip(loaded.tracks.iter()) {
        assert_eq!(a.clips, b.clips, "Clip 元数据应随 .yin 往返");
    }
    assert_eq!(loaded.next_clip_id, m.next_clip_id);
}

/// MIRINAE 永久区域随 .yin 可选第 7 段往返，几何、联动、轨道、力度与发号器保持一致。
#[test]
fn mirinae_regions_roundtrip_preserves_notes_and_ownership() {
    use yinhe_types::region::Region;
    use yinhe_types::region_edit::quick_link;
    use yinhe_types::{MirinaeRegion, RegionId, RegionId as Id};

    let mut model = YinModel {
        tracks: vec![
            Arc::new(TrackData::new(0, 0)),
            Arc::new(TrackData::new(0, 1)),
            Arc::new(TrackData::new(0, 2)),
        ],
        ..YinModel::default()
    };
    let geometry = Region::swept_line((0.0, 62.0), (480.0, 64.0), 120.0);
    let links = geometry
        .primary_contour()
        .and_then(quick_link)
        .into_iter()
        .collect();
    let mut region = MirinaeRegion::new(Id(7), 2, geometry, 100);
    region.links = links;
    model.regions.insert(RegionId(7), region.clone());
    model.sync_next_region_id();
    model.insert_note(
        62,
        yinhe_types::Note {
            id: 1,
            start_tick: 240,
            end_tick: 300,
            velocity: 50,
            track: 0,
        },
    );
    model.rebuild();

    let bytes = save_yin_bytes(&model).expect("save");
    let loaded = load_yin_bytes(&bytes).expect("load");
    assert_eq!(loaded.regions.len(), 1);
    assert_eq!(loaded.region(RegionId(7)), Some(&region));
    assert_eq!(loaded.next_region_id, 8);
    assert_eq!(loaded.note_count, 1, "区域不物化成普通音符");
    assert_eq!(loaded.region_note_count, 3);
    assert_eq!(loaded.view_note_count(), 4);
    let raw = yinhe_types::NoteSource::key_notes(&loaded, 62);
    assert_eq!(raw.len(), 1, "重开权威桶只含手工音符");
    assert_eq!(raw.first().unwrap().id, 1);
    assert_eq!(raw.first().unwrap().velocity, 50);
    let mut region_notes = Vec::new();
    yinhe_types::NoteSource::collect_region_notes(&loaded, 62, &mut region_notes);
    assert!(!region_notes.is_empty());
    assert!(region_notes.iter().all(|n| n.id == 0), "区域流只含生成音符");
    assert!(
        region_notes
            .iter()
            .all(|n| n.velocity == 100 && n.track == 2)
    );
    let merged: Vec<yinhe_types::Note> =
        yinhe_types::NoteSource::key_notes_all(&loaded, 62).collect();
    assert_eq!(merged.len(), 2, "普通 + 区域音符都保留且归属正确");
    assert!(
        merged
            .windows(2)
            .all(|w| w[0].start_tick <= w[1].start_tick)
    );
    assert!(merged.iter().any(|n| n.id == 1 && n.velocity == 50));
    assert!(merged.iter().any(|n| n.id == 0 && n.velocity == 100));

    // 真实磁盘文件保存/重开同样保留区域与普通音符的归属。
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mirinae-own.yin");
    save_yin(&model, &path).expect("save yin to disk");
    let from_disk = load_yin(&path).expect("load yin from disk");
    assert_eq!(from_disk.region(RegionId(7)), Some(&region));
    assert_eq!(from_disk.note_count, 1);
    assert_eq!(from_disk.region_note_count, 3);
    assert_eq!(
        yinhe_types::NoteSource::key_notes(&from_disk, 62).len(),
        1,
        "磁盘重开只保留手工音符到权威桶"
    );
    assert_eq!(
        yinhe_types::NoteSource::key_notes_all(&from_disk, 62).count(),
        2,
        "磁盘重开合并流包含手工与区域音符"
    );
}

/// 旧 v11 文件没有区域段仍可读取，且不会再次执行 v10 自动化迁移。
#[test]
fn v11_file_without_regions_still_loads() {
    let mut m = build_complex_model();
    // 保存为当前 v12 后把版本头改回 11；无区域时布局与旧文件一致。
    m.regions.clear();
    let mut bytes = save_yin_bytes(&m).expect("save");
    bytes[4..6].copy_from_slice(&11u16.to_le_bytes());
    let loaded = load_yin_bytes(&bytes).expect("v11 应可读");
    assert!(loaded.regions.is_empty());
    let lead = &loaded.tracks[0];
    assert!(
        lead.automation_lanes
            .iter()
            .all(|l| !matches!(l.target, AutomationTarget::Param { .. })),
        "v11 不应重复执行 v10 迁移"
    );
}

/// 区域段存在但损坏时：工程可打开抢救普通音符，但必须禁止覆盖保存。
#[test]
fn corrupt_regions_section_blocks_save_and_preserves_original() {
    use yinhe_types::region::Region;
    use yinhe_types::{MirinaeRegion, RegionId};

    let mut model = YinModel::default();
    let geometry = Region::swept_line((0.0, 60.0), (240.0, 62.0), 120.0);
    model.regions.insert(
        RegionId(3),
        MirinaeRegion::new(RegionId(3), 0, geometry, 90),
    );
    let mut bytes = save_yin_bytes(&model).expect("save");
    // 翻转最后一字节，让 regions 段的 zstd/postcard 解码失败。
    *bytes.last_mut().unwrap() ^= 0xFF;
    let loaded = load_yin_bytes(&bytes).expect("损坏区域段仍应打开工程本体");
    assert!(loaded.regions.is_empty());
    assert!(
        loaded.mirinae_load_error.is_some(),
        "必须标记区域段损坏，不能当作没有区域"
    );
    let err = save_yin_bytes(&loaded).unwrap_err();
    assert!(
        matches!(err, yinhe_yin::YinError::CorruptMirinaeSection(_)),
        "损坏加载后禁止保存覆盖原工程"
    );
}

/// 截断区域段不阻断工程本体加载。
#[test]
fn truncated_regions_section_does_not_break_load() {
    let mut model = YinModel::default();
    let geometry = yinhe_types::Region::swept_line((0.0, 60.0), (240.0, 62.0), 120.0);
    model.regions.insert(
        yinhe_types::RegionId(3),
        yinhe_types::MirinaeRegion::new(yinhe_types::RegionId(3), 0, geometry, 90),
    );
    let mut bytes = save_yin_bytes(&model).expect("save");
    bytes.extend_from_slice(&u32::MAX.to_le_bytes());
    let loaded = load_yin_bytes(&bytes).expect("区域段截断仍应读出工程");
    assert_eq!(loaded.regions.len(), 1);
}

#[test]
fn save_replaces_existing_file_atomically() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("project.yin");

    // 旧文件（内容无意义）应被完整替换，而不是被截断后留下半截。
    std::fs::write(&path, b"old contents").unwrap();

    let model = build_complex_model();
    save_yin(&model, &path).unwrap();

    let loaded = load_yin(&path).unwrap();
    assert_eq!(loaded.note_count, model.note_count);

    // 同目录不应残留临时文件。
    let leftovers: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".tmp"))
        .collect();
    assert!(leftovers.is_empty(), "残留临时文件: {leftovers:?}");
}

#[test]
fn folder_fields_roundtrip() {
    let mut model = YinModel::new_empty_with_16_tracks();
    {
        let t = Arc::make_mut(&mut model.tracks[1]);
        t.kind = yinhe_core::TrackKind::Folder;
        t.name = "Folder".into();
        t.folder_depth = 0;
        t.collapsed = true;
    }
    Arc::make_mut(&mut model.tracks[2]).folder_depth = 1;
    Arc::make_mut(&mut model.tracks[3]).folder_depth = 1;

    let bytes = save_yin_bytes(&model).expect("save");
    let loaded = load_yin_bytes(&bytes).expect("load");
    assert_eq!(loaded.tracks[1].kind, yinhe_core::TrackKind::Folder);
    assert!(loaded.tracks[1].collapsed);
    assert_eq!(loaded.tracks[2].folder_depth, 1);
    assert_eq!(loaded.tracks[3].folder_depth, 1);
    assert_eq!(loaded.tracks[0].kind, yinhe_core::TrackKind::Master);
}

#[test]
fn unknown_midi_param_lanes_roundtrip_with_typed_identity() {
    use yinhe_types::ParamKind;
    let mut track = TrackData::new(0, 0);
    track.name = "params".into();
    let targets = [
        AutomationTarget::from_midi_param(ParamKind::Cc, 7).unwrap(),
        AutomationTarget::from_midi_param(ParamKind::Rpn, 7).unwrap(),
        AutomationTarget::from_midi_param(ParamKind::Nrpn, 7).unwrap(),
        AutomationTarget::from_midi_param(ParamKind::Rpn, 160).unwrap(),
        AutomationTarget::from_midi_param(ParamKind::Nrpn, 160).unwrap(),
        AutomationTarget::from_midi_param(ParamKind::Nrpn, 12_345).unwrap(),
    ];
    track.automation_lanes = targets
        .iter()
        .enumerate()
        .map(|(i, target)| AutomationLane {
            target: target.clone(),
            track: 0,
            events: vec![AutomationEvent {
                id: 0,
                tick: i as u32 * 17,
                value: 0.25,
                shape: SegmentShape::Step,
            }],
        })
        .collect();
    let model = YinModel {
        tracks: vec![Arc::new(track)],
        ..Default::default()
    };
    let loaded = load_yin_bytes(&save_yin_bytes(&model).unwrap()).unwrap();
    assert_eq!(loaded.tracks.len(), 1);
    let lanes = &loaded.tracks[0].automation_lanes;
    assert_eq!(lanes.len(), targets.len());
    for (lane, target) in lanes.iter().zip(targets.iter()) {
        assert_eq!(
            &lane.target, target,
            "未知/同号不同类型 target 必须原样保留"
        );
    }
}

#[test]
fn tick_order_records_roundtrip_by_track_uuid() {
    use yinhe_core::{OrderAux, OrderedAux, TickOrder};
    let mut track = TrackData::new(0, 0);
    track.name = "ordered".into();
    track.tick_orders = vec![TickOrder {
        tick: 0,
        aux: vec![
            OrderedAux {
                notes_before: 0,
                event: OrderAux::ProgramChange { ordinal: 0 },
            },
            OrderedAux {
                notes_before: 1,
                event: OrderAux::Cc {
                    controller: 32,
                    ordinal: 0,
                },
            },
            OrderedAux {
                notes_before: 1,
                event: OrderAux::ProgramChange { ordinal: 1 },
            },
        ],
        notes: vec![31, 32],
    }];
    let uuid = track.uuid.clone();
    let model = YinModel {
        tracks: vec![Arc::new(track)],
        ..Default::default()
    };
    let loaded = load_yin_bytes(&save_yin_bytes(&model).unwrap()).unwrap();
    assert_eq!(loaded.tracks.len(), 1);
    assert_eq!(loaded.tracks[0].uuid, uuid);
    assert_eq!(loaded.tracks[0].tick_orders, model.tracks[0].tick_orders);

    // 模拟旧读取器只读前 8 段：截掉最后一段（第 9 段秩序段）仍可打开。
    let bytes = save_yin_bytes(&model).unwrap();
    let mut off = 6usize;
    for _ in 0..3 {
        let len = u32::from_le_bytes(bytes[off..off + 4].try_into().unwrap()) as usize;
        off += 4 + len;
    }
    let mut last_start = off;
    while off + 4 <= bytes.len() {
        let len = u32::from_le_bytes(bytes[off..off + 4].try_into().unwrap()) as usize;
        if off + 4 + len > bytes.len() {
            break;
        }
        last_start = off;
        off += 4 + len;
    }
    assert!(last_start < bytes.len(), "应存在最后一个可选段");
    let legacy = &bytes[..last_start];
    let legacy_loaded = load_yin_bytes(legacy).expect("旧版布局仍可加载");
    assert_eq!(legacy_loaded.tracks.len(), 1);
    assert!(legacy_loaded.tracks[0].tick_orders.is_empty());
}
