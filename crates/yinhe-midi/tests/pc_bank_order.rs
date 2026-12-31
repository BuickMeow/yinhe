//! M2: per-track Bank Select folding, reverse/duplicate banks and sparse
//! same-tick order roundtrip.

use yinhe_core::{OrderAux, TickOrder};
use yinhe_types::{AutomationTarget, PcEvent};

fn vlq(mut v: u32) -> Vec<u8> {
    let mut out = vec![(v & 0x7F) as u8];
    v >>= 7;
    while v > 0 {
        out.push(((v & 0x7F) | 0x80) as u8);
        v >>= 7;
    }
    out.reverse();
    out
}

fn smf(tracks: &[Vec<(u32, Vec<u8>)>]) -> Vec<u8> {
    let mut out = b"MThd".to_vec();
    out.extend(6u32.to_be_bytes());
    out.extend(1u16.to_be_bytes());
    out.extend((tracks.len() as u16).to_be_bytes());
    out.extend(480u16.to_be_bytes());
    for events in tracks {
        let mut body = Vec::new();
        let mut last = 0u32;
        for (tick, bytes) in events {
            assert!(*tick >= last, "test events must be tick-ordered");
            body.extend(vlq(tick - last));
            last = *tick;
            body.extend_from_slice(bytes);
        }
        body.extend_from_slice(&[0x00, 0xFF, 0x2F, 0x00]);
        out.extend(b"MTrk");
        out.extend((body.len() as u32).to_be_bytes());
        out.extend(body);
    }
    out
}

fn cc(t: u32, controller: u8, value: u8, ch: u8) -> (u32, Vec<u8>) {
    (t, vec![0xB0 | ch, controller, value])
}
fn pc(t: u32, program: u8, ch: u8) -> (u32, Vec<u8>) {
    (t, vec![0xC0 | ch, program])
}
fn note_on(t: u32, key: u8, vel: u8, ch: u8) -> (u32, Vec<u8>) {
    (t, vec![0x90 | ch, key, vel])
}
fn note_off(t: u32, key: u8, ch: u8) -> (u32, Vec<u8>) {
    (t, vec![0x80 | ch, key, 0])
}
fn port(t: u32, p: u8) -> (u32, Vec<u8>) {
    (t, vec![0xFF, 0x21, 0x01, p])
}

#[test]
fn per_channel_bank_is_not_overwritten_across_ticks() {
    // tick0 CC0=8, 10 PC=1, 20 CC0=1, 30 PC=2 → two PCs use Bank 8 and Bank 1.
    let data = smf(&[vec![
        cc(0, 0, 8, 0),
        pc(10, 1, 0),
        cc(20, 0, 1, 0),
        pc(30, 2, 0),
        note_on(40, 60, 100, 0),
        note_off(100, 60, 0),
    ]]);
    let model = yinhe_midi::parse_bytes(&data).expect("parse");
    let track = &model.tracks[1];
    // 跨 tick Bank 保留在原 tick 的 CC lane，PC 不凭空折叠/补 Bank。
    assert_eq!(
        track.program_change,
        vec![
            PcEvent {
                tick: 10,
                program: 1,
                bank_msb: 0xFF,
                bank_lsb: 0xFF,
            },
            PcEvent {
                tick: 30,
                program: 2,
                bank_msb: 0xFF,
                bank_lsb: 0xFF,
            },
        ]
    );
    let cc0 = track
        .automation_lanes
        .iter()
        .find(|l| l.target == AutomationTarget::CC { controller: 0 })
        .expect("cross-tick CC0 lane preserved");
    let vals: Vec<(u32, u8)> = cc0
        .events
        .iter()
        .map(|e| (e.tick, (e.value * 127.0).round() as u8))
        .collect();
    assert_eq!(vals, vec![(0, 8), (20, 1)]);
    // 无 CC32 残留。
    assert!(
        !track
            .automation_lanes
            .iter()
            .any(|l| matches!(l.target, AutomationTarget::CC { controller: 32 }))
    );

    let out = yinhe_midi::write_to_bytes(&model).expect("export");
    let re = yinhe_midi::parse_bytes(&out).expect("reimport");
    assert_eq!(re.tracks[1].program_change, track.program_change);
    let cc0_re = re.tracks[1]
        .automation_lanes
        .iter()
        .find(|l| l.target == AutomationTarget::CC { controller: 0 })
        .expect("reimport keeps cross-tick CC0 lane");
    let vals_re: Vec<(u32, u8)> = cc0_re
        .events
        .iter()
        .map(|e| (e.tick, (e.value * 127.0).round() as u8))
        .collect();
    assert_eq!(vals_re, vals);
}

#[test]
fn cc32_only_explicit_zero_and_absent_bank_stay_distinct() {
    let data = smf(&[vec![
        // CC32 only → MSB absent (0xFF), LSB explicit 3
        cc(0, 32, 3, 0),
        pc(0, 1, 0),
        // explicit zero MSB → bank_msb=0, LSB absent
        cc(10, 0, 0, 0),
        pc(10, 2, 0),
        // no bank → both absent
        pc(20, 3, 0),
        note_on(30, 60, 100, 0),
        note_off(80, 60, 0),
    ]]);
    let model = yinhe_midi::parse_bytes(&data).expect("parse");
    let pcs = &model.tracks[1].program_change;
    assert_eq!(
        pcs,
        &[
            PcEvent {
                tick: 0,
                program: 1,
                bank_msb: 0xFF,
                bank_lsb: 3,
            },
            PcEvent {
                tick: 10,
                program: 2,
                bank_msb: 0,
                bank_lsb: 0xFF,
            },
            PcEvent {
                tick: 20,
                program: 3,
                bank_msb: 0xFF,
                bank_lsb: 0xFF,
            },
        ]
    );
    let out = yinhe_midi::write_to_bytes(&model).expect("export");
    let re = yinhe_midi::parse_bytes(&out).expect("reimport");
    assert_eq!(re.tracks[1].program_change, *pcs);
}

#[test]
fn reverse_bank_order_roundtrips_without_reordering() {
    // CC32=3 then CC0=8 then PC=5 at same tick: output must keep CC32 before CC0.
    let data = smf(&[vec![
        cc(0, 32, 3, 0),
        cc(0, 0, 8, 0),
        pc(0, 5, 0),
        note_on(40, 60, 100, 0),
        note_off(80, 60, 0),
    ]]);
    let model = yinhe_midi::parse_bytes(&data).expect("parse");
    let track = &model.tracks[1];
    let lsb_lane = track
        .automation_lanes
        .iter()
        .find(|l| l.target == AutomationTarget::CC { controller: 32 })
        .expect("CC32 kept as independent lane");
    assert_eq!(lsb_lane.events.len(), 1);
    assert!((lsb_lane.events[0].value * 127.0 - 3.0).abs() < 1e-4);
    assert_eq!(track.program_change[0].bank_msb, 8);
    assert_eq!(track.program_change[0].bank_lsb, 0xFF);

    let out = yinhe_midi::write_to_bytes(&model).expect("export");
    // 原始导出字节顺序：CC32、CC0、PC（不能变成 CC0、CC32、PC）。
    let re = yinhe_midi::parse_bytes(&out).expect("reimport");
    let rt = &re.tracks[1];
    let lsb = rt
        .automation_lanes
        .iter()
        .find(|l| l.target == AutomationTarget::CC { controller: 32 })
        .expect("reimport keeps CC32 lane (would fold if order lost)");
    assert!((lsb.events[0].value * 127.0 - 3.0).abs() < 1e-4);
    assert_eq!(rt.program_change[0].program, 5);
    assert_eq!(rt.program_change[0].bank_msb, 8);
}

#[test]
fn duplicate_bank_cc_keeps_both_writes_in_order() {
    let data = smf(&[vec![
        cc(0, 0, 1, 0),
        cc(0, 0, 2, 0),
        pc(0, 7, 0),
        note_on(10, 60, 100, 0),
        note_off(50, 60, 0),
    ]]);
    let model = yinhe_midi::parse_bytes(&data).expect("parse");
    let track = &model.tracks[1];
    let lane = track
        .automation_lanes
        .iter()
        .find(|l| l.target == AutomationTarget::CC { controller: 0 })
        .expect("first CC0 preserved as lane");
    assert_eq!(lane.events.len(), 1);
    assert_eq!(track.program_change[0].bank_msb, 2);

    let out = yinhe_midi::write_to_bytes(&model).expect("export");
    let re = yinhe_midi::parse_bytes(&out).expect("reimport");
    let lane2 = re.tracks[1]
        .automation_lanes
        .iter()
        .find(|l| l.target == AutomationTarget::CC { controller: 0 })
        .expect("reimport keeps first CC0");
    assert_eq!(lane2.events.len(), 1);
    assert_eq!(re.tracks[1].program_change[0].bank_msb, 2);
}

#[test]
fn same_tick_two_pcs_sandwiching_note_on_roundtrips_order() {
    let data = smf(&[vec![
        pc(0, 1, 0),
        note_on(0, 60, 100, 0),
        pc(0, 2, 0),
        note_off(120, 60, 0),
    ]]);
    let model = yinhe_midi::parse_bytes(&data).expect("parse");
    let track = &model.tracks[1];
    assert_eq!(
        track.tick_orders,
        vec![TickOrder {
            tick: 0,
            aux: vec![
                yinhe_core::OrderedAux {
                    notes_before: 0,
                    event: OrderAux::ProgramChange { ordinal: 0 },
                },
                yinhe_core::OrderedAux {
                    notes_before: 1,
                    event: OrderAux::ProgramChange { ordinal: 1 },
                },
            ],
            notes: Vec::new(),
        }]
    );

    let out = yinhe_midi::write_to_bytes(&model).expect("export");
    let re = yinhe_midi::parse_bytes(&out).expect("reimport");
    assert_eq!(
        re.tracks[1].tick_orders, track.tick_orders,
        "导出必须保留 PC→Note→PC 的相对顺序（否则重读无记录或 notes_before=0）"
    );
    assert_eq!(re.tracks[1].program_change.len(), 2);
}

#[test]
fn same_tick_controller_before_pc_order_roundtrips() {
    let data = smf(&[vec![
        pc(0, 3, 0),
        cc(0, 7, 100, 0),
        note_on(20, 60, 100, 0),
        note_off(60, 60, 0),
    ]]);
    let model = yinhe_midi::parse_bytes(&data).expect("parse");
    let track = &model.tracks[1];
    assert_eq!(
        track.tick_orders,
        vec![TickOrder {
            tick: 0,
            aux: vec![
                yinhe_core::OrderedAux {
                    notes_before: 0,
                    event: OrderAux::ProgramChange { ordinal: 0 },
                },
                yinhe_core::OrderedAux {
                    notes_before: 0,
                    event: OrderAux::Cc {
                        controller: 7,
                        ordinal: 0,
                    },
                },
            ],
            notes: Vec::new(),
        }]
    );
    let out = yinhe_midi::write_to_bytes(&model).expect("export");
    let re = yinhe_midi::parse_bytes(&out).expect("reimport");
    assert_eq!(re.tracks[1].tick_orders, track.tick_orders);
}

#[test]
fn canonical_order_import_produces_no_sparse_order_records() {
    // 默认顺序：CC/PC 在音符前且 lane 目标有序 → 不存任何记录。
    let data = smf(&[vec![
        cc(0, 7, 100, 0),
        cc(0, 10, 64, 0),
        pc(0, 1, 0),
        note_on(0, 60, 100, 0),
        note_off(120, 60, 0),
    ]]);
    let model = yinhe_midi::parse_bytes(&data).expect("parse");
    assert!(
        model.tracks[1].tick_orders.is_empty(),
        "规范顺序不应产生持久化稀疏记录"
    );
    let out = yinhe_midi::write_to_bytes(&model).expect("export");
    let re = yinhe_midi::parse_bytes(&out).expect("reimport");
    assert!(re.tracks[1].tick_orders.is_empty());
}

#[test]
fn same_channel_different_ports_keep_independent_bank_blocks() {
    let data = smf(&[
        vec![
            port(0, 0),
            cc(0, 0, 8, 0),
            pc(10, 1, 0),
            note_on(20, 60, 100, 0),
            note_off(60, 60, 0),
        ],
        vec![
            port(0, 1),
            cc(0, 0, 2, 0),
            pc(10, 3, 0),
            note_on(20, 64, 100, 0),
            note_off(60, 64, 0),
        ],
    ]);
    let model = yinhe_midi::parse_bytes(&data).expect("parse");
    assert_eq!(model.tracks[1].port, 0);
    assert_eq!(model.tracks[2].port, 1);
    for (ti, bank) in [(1usize, 8u8), (2usize, 2u8)] {
        let track = &model.tracks[ti];
        assert_eq!(track.program_change[0].bank_msb, 0xFF);
        let lane = track
            .automation_lanes
            .iter()
            .find(|l| l.target == AutomationTarget::CC { controller: 0 })
            .expect("per-port CC0 lane");
        assert_eq!(lane.events[0].tick, 0);
        assert_eq!((lane.events[0].value * 127.0).round() as u8, bank);
    }
    let out = yinhe_midi::write_to_bytes(&model).expect("export");
    let re = yinhe_midi::parse_bytes(&out).expect("reimport");
    let mut banks: Vec<(u8, u8, u8)> = re.tracks[1..]
        .iter()
        .map(|t| {
            let lane = t
                .automation_lanes
                .iter()
                .find(|l| l.target == AutomationTarget::CC { controller: 0 })
                .expect("reimport CC0 lane");
            (
                t.port,
                t.program_change[0].program,
                (lane.events[0].value * 127.0).round() as u8,
            )
        })
        .collect();
    banks.sort();
    assert_eq!(banks, vec![(0, 1, 8), (1, 3, 2)]);
}

fn raw_tick0_events(bytes: &[u8]) -> Vec<String> {
    let smf = midly::Smf::parse(bytes).expect("parse smf");
    let mut out = Vec::new();
    for track in &smf.tracks {
        let mut tick = 0u32;
        for ev in track {
            tick += ev.delta.as_int();
            if tick != 0 {
                continue;
            }
            if let midly::TrackEventKind::Midi { channel, message } = ev.kind
                && channel.as_int() == 0
            {
                match message {
                    midly::MidiMessage::ProgramChange { program } => {
                        out.push(format!("pc:{}", program.as_int()))
                    }
                    midly::MidiMessage::NoteOn { key, vel } if vel.as_int() > 0 => {
                        out.push(format!("on:{}:{}", key.as_int(), vel.as_int()))
                    }
                    midly::MidiMessage::NoteOff { key, .. } => {
                        out.push(format!("off:{}", key.as_int()))
                    }
                    midly::MidiMessage::Controller { controller, value } => {
                        out.push(format!("cc:{}:{}", controller.as_int(), value.as_int()))
                    }
                    _ => {}
                }
            }
        }
    }
    out
}

#[test]
fn descending_notes_around_pc_keep_each_pitch_attribution_and_roundtrip() {
    let data = smf(&[vec![
        pc(0, 0, 0),
        note_on(0, 72, 100, 0),
        pc(0, 40, 0),
        note_on(0, 60, 80, 0),
        note_off(120, 72, 0),
        note_off(140, 60, 0),
    ]]);
    let model = yinhe_midi::parse_bytes(&data).expect("parse");
    let track = &model.tracks[1];
    let id_of = |key: usize, vel: u8| {
        model.notes[key]
            .iter()
            .find(|n| n.start_tick == 0 && n.velocity == vel && n.track == 1)
            .map(|n| n.id)
            .expect("note")
    };
    let id72 = id_of(72, 100);
    let id60 = id_of(60, 80);
    assert_eq!(
        track.tick_orders[0].notes,
        vec![id72, id60],
        "需按原始 NoteOn 顺序记录降序音高的身份"
    );

    let out = yinhe_midi::write_to_bytes(&model).expect("export");
    let tags = raw_tick0_events(&out);
    let i_pc0 = tags.iter().position(|t| t == "pc:0").unwrap();
    let i_72 = tags.iter().position(|t| t == "on:72:100").unwrap();
    let i_pc40 = tags.iter().position(|t| t == "pc:40").unwrap();
    let i_60 = tags.iter().position(|t| t == "on:60:80").unwrap();
    assert!(
        i_pc0 < i_72 && i_72 < i_pc40 && i_pc40 < i_60,
        "降序音符不能因按 key 排序而对调音色：{tags:?}"
    );

    // 未编辑往返后每个 (key, velocity) 的实际归属音色保持不变。
    let re = yinhe_midi::parse_bytes(&out).expect("reimport");
    let re_track = &re.tracks[1];
    assert_eq!(re_track.tick_orders.len(), 1);
    let re_out = yinhe_midi::write_to_bytes(&re).expect("re-export");
    let re_tags = raw_tick0_events(&re_out);
    let mut program = 0u8;
    let mut seen = Vec::new();
    for tag in &re_tags {
        if let Some(p) = tag.strip_prefix("pc:") {
            program = p.parse().unwrap();
        } else if let Some(rest) = tag.strip_prefix("on:") {
            let mut it = rest.split(':');
            let key: u8 = it.next().unwrap().parse().unwrap();
            let vel: u8 = it.next().unwrap().parse().unwrap();
            seen.push((key, vel, program));
        }
    }
    assert!(seen.contains(&(72, 100, 0)), "{seen:?}");
    assert!(seen.contains(&(60, 80, 40)), "{seen:?}");
}

#[test]
fn same_key_different_velocity_around_pc_keeps_note_identity() {
    let data = smf(&[vec![
        pc(0, 0, 0),
        note_on(0, 60, 100, 0),
        pc(0, 40, 0),
        note_on(0, 60, 50, 0),
        note_off(100, 60, 0),
        note_off(200, 60, 0),
    ]]);
    let model = yinhe_midi::parse_bytes(&data).expect("parse");
    let out = yinhe_midi::write_to_bytes(&model).expect("export");
    let tags = raw_tick0_events(&out);
    let i_pc0 = tags.iter().position(|t| t == "pc:0").unwrap();
    let i_100 = tags.iter().position(|t| t == "on:60:100").unwrap();
    let i_pc40 = tags.iter().position(|t| t == "pc:40").unwrap();
    let i_50 = tags.iter().position(|t| t == "on:60:50").unwrap();
    assert!(
        i_pc0 < i_100 && i_100 < i_pc40 && i_pc40 < i_50,
        "同键不同力度不能对调归属：{tags:?}"
    );
    let re = yinhe_midi::parse_bytes(&out).expect("reimport");
    let notes: Vec<(u8, u32, u32)> = re.notes[60]
        .iter()
        .filter(|n| n.track == 1 && n.start_tick == 0)
        .map(|n| (n.velocity, n.end_tick, n.id))
        .collect();
    assert!(
        notes.iter().any(|&(v, end, _)| v == 100 && end == 200),
        "{notes:?}"
    );
    assert!(
        notes.iter().any(|&(v, end, _)| v == 50 && end == 100),
        "{notes:?}"
    );
}

#[test]
fn duplicate_identical_notes_keep_pc_split_and_remaining_attribution_after_delete() {
    let data = smf(&[vec![
        pc(0, 0, 0),
        note_on(0, 60, 100, 0),
        pc(0, 40, 0),
        note_on(0, 60, 100, 0),
        note_off(120, 60, 0),
        note_off(120, 60, 0),
    ]]);
    let model = yinhe_midi::parse_bytes(&data).expect("parse");
    assert_eq!(model.tracks[1].tick_orders[0].notes.len(), 2);
    let ids: Vec<u32> = model.notes[60]
        .iter()
        .filter(|n| n.track == 1 && n.start_tick == 0)
        .map(|n| n.id)
        .collect();
    assert_eq!(ids.len(), 2);
    let first = ids[0];
    let second = ids[1];
    assert_eq!(model.tracks[1].tick_orders[0].notes, ids);

    let out = yinhe_midi::write_to_bytes(&model).expect("export");
    let tags = raw_tick0_events(&out);
    let pcs: Vec<usize> = tags
        .iter()
        .enumerate()
        .filter(|(_, t)| t.starts_with("pc:"))
        .map(|(i, _)| i)
        .collect();
    let notes: Vec<usize> = tags
        .iter()
        .enumerate()
        .filter(|(_, t)| t.starts_with("on:60:100"))
        .map(|(i, _)| i)
        .collect();
    assert_eq!(pcs.len(), 2);
    assert_eq!(notes.len(), 2);
    assert!(
        pcs[0] < notes[0] && notes[0] < pcs[1] && pcs[1] < notes[1],
        "两个重复音符应分别位于两个 PC 两侧：{tags:?}"
    );

    // 删除第一个音符：剩下的第二个音符仍归 PC=40（不能因计数前移误归 PC=0）。
    let mut remove_first = yinhe_midi::parse_bytes(&data).expect("parse2");
    let id = remove_first.notes[60][0].id;
    assert!(remove_first.remove_note_at(60, 0, 1, id).is_some());
    let out1 = yinhe_midi::write_to_bytes(&remove_first).expect("export after delete first");
    let tags1 = raw_tick0_events(&out1);
    let mut program = 0u8;
    let mut assigned = Vec::new();
    for tag in &tags1 {
        if let Some(p) = tag.strip_prefix("pc:") {
            program = p.parse().unwrap();
        } else if tag.starts_with("on:") {
            assigned.push(program);
        }
    }
    assert_eq!(
        assigned,
        vec![40],
        "删除前一个音符后剩余音符归后一个 PC：{tags1:?}"
    );
    let _ = (remove_first, second);

    // 删除第二个音符：剩下的第一个音符仍归 PC=0。
    let mut remove_second = yinhe_midi::parse_bytes(&data).expect("parse3");
    let id_second = remove_second.notes[60][1].id;
    assert!(remove_second.remove_note_at(60, 0, 1, id_second).is_some());
    let out2 = yinhe_midi::write_to_bytes(&remove_second).expect("export after delete second");
    let tags2 = raw_tick0_events(&out2);
    let mut program = 0u8;
    let mut assigned = Vec::new();
    for tag in &tags2 {
        if let Some(p) = tag.strip_prefix("pc:") {
            program = p.parse().unwrap();
        } else if tag.starts_with("on:") {
            assigned.push(program);
        }
    }
    assert_eq!(
        assigned,
        vec![0],
        "删除后一个音符后剩余音符仍归前一个 PC：{tags2:?}"
    );
    let _ = first;
}

#[test]
fn unpaired_note_inside_ordered_tick_does_not_shift_remaining_identity() {
    let data = smf(&[vec![
        pc(0, 0, 0),
        note_on(0, 72, 100, 0),
        note_on(0, 48, 90, 0), // 未配对，解析后被丢弃
        pc(0, 40, 0),
        note_on(0, 60, 80, 0),
        note_off(120, 72, 0),
        note_off(140, 60, 0),
    ]]);
    let model = yinhe_midi::parse_bytes(&data).expect("parse");
    assert!(model.notes[48].is_empty());
    let out = yinhe_midi::write_to_bytes(&model).expect("export");
    let tags = raw_tick0_events(&out);
    let i_72 = tags.iter().position(|t| t == "on:72:100").unwrap();
    let i_pc40 = tags.iter().position(|t| t == "pc:40").unwrap();
    let i_60 = tags.iter().position(|t| t == "on:60:80").unwrap();
    assert!(i_72 < i_pc40 && i_pc40 < i_60, "{tags:?}");
}
