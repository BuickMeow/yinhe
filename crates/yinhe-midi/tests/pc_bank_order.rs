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
