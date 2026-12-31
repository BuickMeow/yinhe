//! M5：SMF → 编辑 → .yin 重开 → SMF 重读 的控制器与同 tick 顺序往返。

use yinhe_core::YinModel;
use yinhe_editor_core::document::Document;
use yinhe_editor_core::quantize::QuantizePreset;
use yinhe_types::{AutomationEvent, AutomationTarget, SegmentShape};
use yinhe_yin::{MappingFile, ProjectFile};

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
            assert!(*tick >= last);
            body.extend(vlq(tick - last));
            last = *tick;
            body.extend_from_slice(bytes);
        }
        body.extend([0x00, 0xFF, 0x2F, 0x00]);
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
fn port(t: u32, p: u8) -> (u32, Vec<u8>) {
    (t, vec![0xFF, 0x21, 0x01, p])
}
fn note_on(t: u32, key: u8, vel: u8, ch: u8) -> (u32, Vec<u8>) {
    (t, vec![0x90 | ch, key, vel])
}
fn note_off(t: u32, key: u8, ch: u8) -> (u32, Vec<u8>) {
    (t, vec![0x80 | ch, key, 0])
}

fn doc_from_model(model: YinModel) -> Document {
    Document::from_model(
        "m5.mid",
        model,
        QuantizePreset::Fraction(1, 4),
        QuantizePreset::Fraction(1, 16),
        ProjectFile::default(),
        MappingFile::default(),
        None,
    )
    .expect("document")
}

type LaneSummary = (u8, u8, String, Vec<(u32, u32)>);

#[derive(Debug, PartialEq)]
struct Summary {
    notes: Vec<(u32, u32, u8, u8, u16)>,
    pc: Vec<(u8, u32, u8, u8, u8)>,
    lanes: Vec<LaneSummary>,
}

fn raw_value(target: &AutomationTarget, value: f32) -> u32 {
    match target {
        AutomationTarget::Rpn { parameter } if *parameter == 2 => (value * 127.0).round() as u32,
        AutomationTarget::Rpn { .. } | AutomationTarget::Nrpn { .. } => {
            (value * 16383.0).round() as u32
        }
        AutomationTarget::CC { .. } => (value * 127.0).round() as u32,
        _ => (value * 1_000_000.0).round() as u32,
    }
}

fn summarize(model: &YinModel) -> Summary {
    let mut notes = Vec::new();
    for key in 0..128u8 {
        for n in model.notes[key as usize].iter() {
            notes.push((n.start_tick, n.end_tick, key, n.velocity, n.track));
        }
    }
    notes.sort();
    let mut pc = Vec::new();
    let mut lanes = Vec::new();
    for (ti, track) in model.tracks.iter().enumerate() {
        for p in &track.program_change {
            pc.push((ti as u8, p.tick, p.program, p.bank_msb, p.bank_lsb));
        }
        for lane in &track.automation_lanes {
            lanes.push((
                track.port,
                track.channel,
                format!("{:?}", lane.target),
                lane.events
                    .iter()
                    .map(|e| (e.tick, raw_value(&lane.target, e.value)))
                    .collect(),
            ));
        }
    }
    lanes.sort();
    Summary { notes, pc, lanes }
}

fn m5_model_smf() -> Vec<u8> {
    smf(&[
        vec![
            port(0, 0),
            cc(0, 101, 0, 0),
            cc(0, 100, 0, 0),
            cc(0, 6, 24, 0),
            cc(0, 38, 0, 0),
            pc(0, 37, 0),
            cc(0, 11, 100, 0),
            note_on(0, 60, 100, 0),
            note_off(240, 60, 0),
        ],
        vec![
            port(0, 0),
            // tick 10：跨轨共享 RPN0 选择，CC96 已知步进 24 → 24.01
            cc(10, 96, 0, 0),
            // tick 20：未知 NRPN 0x1234 = 64/0
            cc(20, 99, 0x24, 0),
            cc(20, 98, 0x34, 0),
            cc(20, 6, 64, 0),
            cc(20, 38, 0, 0),
            note_on(20, 64, 90, 0),
            note_off(200, 64, 0),
        ],
        vec![
            port(0, 1),
            cc(0, 101, 0, 0),
            cc(0, 100, 0, 0),
            cc(0, 6, 48, 0),
            cc(0, 38, 127, 0),
            pc(0, 41, 0),
            note_on(0, 67, 80, 0),
            note_off(200, 67, 0),
        ],
    ])
}

fn find_lane(doc: &Document, target: &AutomationTarget, tick: u32) -> (usize, usize) {
    for (ti, track) in doc.data.model.tracks.iter().enumerate() {
        for (li, lane) in track.automation_lanes.iter().enumerate() {
            if &lane.target == target && lane.events.iter().any(|e| e.tick == tick) {
                return (ti, li);
            }
        }
    }
    panic!("lane not found: {target:?} tick={tick}");
}

/// 编辑 RPN0/未知 NRPN/新增 RPN2 → 保存 .yin → 重开 → 导出 SMF 重读，
/// 数据与轨道/端口归属保持一致；未编辑往返同样稳定。
#[test]
fn m5_controller_edit_save_reopen_and_smf_roundtrip() {
    let smf_bytes = m5_model_smf();
    let model = yinhe_midi::parse_bytes(&smf_bytes).expect("parse");
    let mut doc = doc_from_model(model);
    let rpn0 = AutomationTarget::Rpn { parameter: 0 };
    let nrpn = AutomationTarget::Nrpn { parameter: 0x1234 };
    let rpn2 = AutomationTarget::Rpn { parameter: 2 };

    // 编辑已知 RPN0 事件（由 CC96 解析出的绝对事件）到 36 半音。
    let (ti, li) = find_lane(&doc, &rpn0, 10);
    let _ = li;
    let before = doc.capture_snapshot();
    let action = doc
        .set_automation_event_value(ti, rpn0.clone(), 10, (36u16 << 7) as f32 / 16383.0)
        .expect("编辑 RPN0");
    doc.push_undo(action, "edit rpn0", before);
    // 编辑未知 NRPN 值为 80/0。
    let (ti_n, _) = find_lane(&doc, &nrpn, 20);
    let before = doc.capture_snapshot();
    let action = doc
        .set_automation_event_value(ti_n, nrpn.clone(), 20, ((80u16 << 7) as f32) / 16383.0)
        .expect("编辑未知 NRPN");
    doc.push_undo(action, "edit nrpn", before);
    // 新增 RPN2=70 锚点。
    let ti0 = doc
        .data
        .model
        .tracks
        .iter()
        .position(|t| {
            t.port == 0 && t.channel == 0 && !matches!(t.kind, yinhe_core::TrackKind::Master)
        })
        .expect("track");
    doc.add_automation_event(
        ti0,
        rpn2.clone(),
        AutomationEvent {
            id: 0,
            tick: 30,
            value: 70.0 / 127.0,
            shape: SegmentShape::Step,
        },
    )
    .expect("add RPN2");

    // 撤销一次再重做：最终状态仍包含编辑。
    let rev = doc.data.revision;
    assert!(doc.undo());
    assert!(doc.redo());
    assert!(doc.data.revision > rev);

    let edited = summarize(&doc.data.model);
    let yin_bytes = yinhe_yin::save_yin_bytes(&doc.data.model).expect("save yin");
    let loaded = yinhe_yin::load_yin_bytes(&yin_bytes).expect("load yin");
    assert_eq!(summarize(&loaded), edited, ".yin 重开后模型不一致");

    let exported = yinhe_midi::write_with_options(
        &loaded,
        &yinhe_midi::MidiExportOptions {
            strip_empty_tracks: false,
            ..Default::default()
        },
    )
    .expect("export smf");
    let re = yinhe_midi::parse_bytes(&exported).expect("reparse smf");
    assert_eq!(summarize(&re), edited, "SMF 重读后模型不一致");
    // 抽查编辑后的值与端口隔离。
    let mut found_36 = false;
    let mut found_nrpn = false;
    for t in &re.tracks {
        for lane in &t.automation_lanes {
            if lane.target == rpn0
                && t.port == 0
                && lane
                    .events
                    .iter()
                    .any(|e| e.tick == 10 && raw_value(&rpn0, e.value) == u32::from(36u16 << 7))
            {
                found_36 = true;
            }
            if lane.target == nrpn
                && t.port == 0
                && lane
                    .events
                    .iter()
                    .any(|e| e.tick == 20 && raw_value(&nrpn, e.value) == u32::from(80u16 << 7))
            {
                found_nrpn = true;
            }
        }
    }
    assert!(found_36, "RPN0=36 编辑未保留");
    assert!(found_nrpn, "未知 NRPN 编辑未保留");
    // port1 ch0 的 RPN0=48.127 不受 port0 编辑影响。
    let p1 = re
        .tracks
        .iter()
        .find(|t| t.port == 1 && t.channel == 0)
        .expect("port1 track");
    let p1_lane = p1
        .automation_lanes
        .iter()
        .find(|l| l.target == rpn0)
        .expect("port1 RPN0");
    assert!(
        p1_lane
            .events
            .iter()
            .any(|e| raw_value(&rpn0, e.value) == u32::from((48u16 << 7) | 127))
    );
    assert_eq!(summarize(&re).notes.len(), 3, "旁观音符不丢失");

    // 未编辑往返：原始 SMF 直接 .yin + SMF 重读。
    let original = yinhe_midi::parse_bytes(&smf_bytes).expect("parse raw");
    let raw_summary = summarize(&original);
    let raw_yin = yinhe_yin::save_yin_bytes(&original).expect("save raw yin");
    let raw_loaded = yinhe_yin::load_yin_bytes(&raw_yin).expect("load raw yin");
    assert_eq!(
        summarize(&raw_loaded),
        raw_summary,
        "未编辑 .yin 往返不一致"
    );
    let raw_exported = yinhe_midi::write_with_options(
        &raw_loaded,
        &yinhe_midi::MidiExportOptions {
            strip_empty_tracks: false,
            ..Default::default()
        },
    )
    .expect("export raw");
    let raw_re = yinhe_midi::parse_bytes(&raw_exported).expect("reparse raw");
    assert_eq!(summarize(&raw_re), raw_summary, "未编辑 SMF 往返不一致");
}

fn interleaved_smf() -> Vec<u8> {
    smf(&[vec![
        cc(0, 0, 8, 0),
        pc(0, 40, 0),
        note_on(0, 72, 100, 0),
        cc(0, 0, 1, 0),
        pc(0, 41, 0),
        note_on(0, 60, 100, 0),
        note_off(240, 72, 0),
        note_off(240, 60, 0),
    ]])
}

fn read_vlq(bytes: &[u8]) -> (u32, usize) {
    let mut value = 0u32;
    let mut i = 0usize;
    loop {
        let b = bytes[i];
        i += 1;
        value = (value << 7) | u32::from(b & 0x7F);
        if b & 0x80 == 0 {
            return (value, i);
        }
    }
}

fn raw_tick0_messages(bytes: &[u8]) -> Vec<String> {
    let tracks = u16::from_be_bytes([bytes[10], bytes[11]]) as usize;
    let mut pos = 14usize;
    let mut out = Vec::new();
    for _ in 0..tracks {
        assert_eq!(&bytes[pos..pos + 4], b"MTrk");
        let len = u32::from_be_bytes(bytes[pos + 4..pos + 8].try_into().unwrap()) as usize;
        let end = pos + 8 + len;
        let mut p = pos + 8;
        let mut tick = 0u32;
        let mut running = 0u8;
        while p < end {
            let (delta, used) = read_vlq(&bytes[p..]);
            p += used;
            tick += delta;
            let first = bytes[p];
            let status = if first < 0x80 {
                running
            } else {
                p += 1;
                first
            };
            if status < 0xF0 {
                running = status;
            }
            match status {
                0xFF => {
                    let kind = bytes[p];
                    p += 1;
                    let (l, used) = read_vlq(&bytes[p..]);
                    p += used + l as usize;
                    if kind == 0x2F {
                        break;
                    }
                    continue;
                }
                0xF0 | 0xF7 => {
                    let (l, used) = read_vlq(&bytes[p..]);
                    p += used + l as usize;
                    continue;
                }
                _ => {}
            }
            let hi = status & 0xF0;
            let ch = status & 0x0F;
            let d1 = bytes[p];
            p += 1;
            let d2 = if matches!(hi, 0xC0 | 0xD0) {
                None
            } else {
                let v = bytes[p];
                p += 1;
                Some(v)
            };
            if tick != 0 || ch != 0 {
                continue;
            }
            match hi {
                0xC0 => out.push(format!("pc:{d1}")),
                0x90 if d2.unwrap_or(0) > 0 => out.push(format!("on:{d1}:{}", d2.unwrap())),
                0xB0 => out.push(format!("cc:{d1}:{}", d2.unwrap())),
                _ => {}
            }
        }
        pos = end;
    }
    out
}

/// 同 tick Bank/PC/NoteOn 交错顺序经过 .yin 保存重开与 SMF 导出仍保持
/// CC0=8 → PC40 → NoteOn72 → CC0=1 → PC41 → NoteOn60。
#[test]
fn same_tick_interleaved_bank_pc_order_survives_yin_and_smf_roundtrip() {
    let bytes = interleaved_smf();
    let expected = vec![
        "cc:0:8".to_string(),
        "pc:40".to_string(),
        "on:72:100".to_string(),
        "cc:0:1".to_string(),
        "pc:41".to_string(),
        "on:60:100".to_string(),
    ];
    let model = yinhe_midi::parse_bytes(&bytes).expect("parse");
    assert_eq!(
        raw_tick0_messages(&yinhe_midi::write_to_bytes(&model).unwrap()),
        expected
    );
    let doc = doc_from_model(model);
    let yin = yinhe_yin::save_yin_bytes(&doc.data.model).expect("save yin");
    let loaded = yinhe_yin::load_yin_bytes(&yin).expect("load yin");
    let doc2 = doc_from_model(loaded);
    assert_eq!(
        summarize(&doc2.data.model),
        summarize(&doc.data.model),
        ".yin 重开顺序/归属模型不一致"
    );
    let exported = yinhe_midi::write_to_bytes(&doc2.data.model).expect("export");
    assert_eq!(raw_tick0_messages(&exported), expected);
    let re = yinhe_midi::parse_bytes(&exported).expect("reparse");
    assert_eq!(summarize(&re), summarize(&doc.data.model));
}
