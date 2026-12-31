//! M5：RPN/NRPN 设备状态、CC96/97、CC121 与 SMF 往返接收端核对。

use std::collections::BTreeMap;

use yinhe_core::YinModel;
use yinhe_types::midi_interpret::{RpnCcOutcome, RpnDecoder, RpnMode};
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
fn pb(t: u32, raw: u16, ch: u8) -> (u32, Vec<u8>) {
    (
        t,
        vec![0xE0 | ch, (raw & 0x7F) as u8, ((raw >> 7) & 0x7F) as u8],
    )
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

#[derive(Clone, Debug)]
enum Msg {
    Cc(u8, u8),
    Pc(u8),
    Pb(u16),
}

#[derive(Clone, Debug)]
struct WireEvent {
    port: u8,
    channel: u8,
    msg: Msg,
}

fn wire_events(bytes: &[u8]) -> Vec<WireEvent> {
    let smf = midly::Smf::parse(bytes).expect("parse smf");
    let mut out = Vec::new();
    for (ti, track) in smf.tracks.iter().enumerate() {
        let mut tick = 0u32;
        let mut port = 0u8;
        for ev in track {
            tick += ev.delta.as_int();
            match ev.kind {
                midly::TrackEventKind::Meta(midly::MetaMessage::MidiPort(p)) => {
                    port = p.as_int();
                }
                midly::TrackEventKind::Midi { channel, message } => {
                    let msg = match message {
                        midly::MidiMessage::Controller { controller, value } => {
                            Some(Msg::Cc(controller.as_int(), value.as_int()))
                        }
                        midly::MidiMessage::ProgramChange { program } => {
                            Some(Msg::Pc(program.as_int()))
                        }
                        midly::MidiMessage::PitchBend { bend } => Some(Msg::Pb(bend.0.as_int())),
                        _ => None,
                    };
                    if let Some(msg) = msg {
                        let _ = (tick, ti);
                        out.push(WireEvent {
                            port,
                            channel: channel.as_int(),
                            msg,
                        });
                    }
                }
                _ => {}
            }
        }
    }
    out
}

#[derive(Clone, Debug, PartialEq)]
struct ReceiverChannel {
    decoder: RpnDecoder,
    sens: f32,
    fine: f32,
    coarse: f32,
    pb_norm: f64,
    bank_msb: u8,
    bank_lsb: u8,
    program: u8,
    cc: [u8; 128],
    nrpn: BTreeMap<u16, (u8, u8)>,
}

impl Default for ReceiverChannel {
    fn default() -> Self {
        Self {
            decoder: RpnDecoder::default(),
            sens: 2.0,
            fine: 0.0,
            coarse: 0.0,
            pb_norm: 0.0,
            bank_msb: 0,
            bank_lsb: 0,
            program: 0,
            cc: [0; 128],
            nrpn: BTreeMap::new(),
        }
    }
}

impl ReceiverChannel {
    fn apply_data_entry(&mut self, mode: RpnMode, parameter: u16, msb: u8, lsb: u8) {
        match mode {
            RpnMode::Rpn => match parameter {
                0 => self.sens = f32::from(msb) + f32::from(lsb) / 100.0,
                1 => {
                    let raw = (u16::from(msb) << 7) | u16::from(lsb);
                    self.fine = (f32::from(raw) - 8192.0) / 8192.0 * 100.0;
                }
                2 => self.coarse = f32::from(msb) - 64.0,
                _ => {}
            },
            RpnMode::Nrpn => {
                self.nrpn.insert(parameter, (msb, lsb));
            }
        }
    }

    fn apply(&mut self, msg: &Msg) {
        match msg {
            Msg::Cc(controller, value) => {
                if *controller == 121 {
                    // Reset All Controllers：清控制器与 RPN/NRPN 状态，保留 Vol/Bank/PC。
                    let vol = self.cc[7];
                    let (bank_msb, bank_lsb, program) =
                        (self.bank_msb, self.bank_lsb, self.program);
                    *self = Self {
                        bank_msb,
                        bank_lsb,
                        program,
                        ..Default::default()
                    };
                    self.cc[7] = vol;
                }
                self.cc[*controller as usize] = *value;
                let outcome = self.decoder.handle_cc(*controller, *value);
                match outcome {
                    RpnCcOutcome::DataEntry {
                        mode,
                        parameter,
                        data_msb,
                        data_lsb,
                        ..
                    } => self.apply_data_entry(mode, parameter, data_msb, data_lsb),
                    RpnCcOutcome::PlainCc { .. } | RpnCcOutcome::Selector => {}
                }
                match controller {
                    0 => self.bank_msb = *value,
                    32 => self.bank_lsb = *value,
                    _ => {}
                }
            }
            Msg::Pc(program) => self.program = *program,
            Msg::Pb(raw) => self.pb_norm = (f64::from(*raw) - 8192.0) / 8192.0,
        }
    }
}

fn receiver_states(bytes: &[u8]) -> [ReceiverChannel; 256] {
    let mut states: [ReceiverChannel; 256] = std::array::from_fn(|_| ReceiverChannel::default());
    for ev in wire_events(bytes) {
        let global = ((ev.port & 0x0F) << 4) | (ev.channel & 0x0F);
        states[global as usize].apply(&ev.msg);
    }
    states
}

fn assert_receiver_semantics_match(before: &[u8], after: &[u8], ctx: &str) {
    let a = receiver_states(before);
    let b = receiver_states(after);
    for ch in 0..256usize {
        let (x, y) = (&a[ch], &b[ch]);
        assert!(
            (x.sens - y.sens).abs() < 1e-4,
            "{ctx} ch{ch}: sens {} vs {}",
            x.sens,
            y.sens
        );
        assert!(
            (x.fine - y.fine).abs() < 0.01,
            "{ctx} ch{ch}: fine {} vs {}",
            x.fine,
            y.fine
        );
        assert!(
            (x.coarse - y.coarse).abs() < 1e-4,
            "{ctx} ch{ch}: coarse {} vs {}",
            x.coarse,
            y.coarse
        );
        assert!(
            (x.pb_norm - y.pb_norm).abs() < 1e-4,
            "{ctx} ch{ch}: pb {} vs {}",
            x.pb_norm,
            y.pb_norm
        );
        assert_eq!(x.bank_msb, y.bank_msb, "{ctx} ch{ch}: bank msb");
        assert_eq!(x.bank_lsb, y.bank_lsb, "{ctx} ch{ch}: bank lsb");
        assert_eq!(x.program, y.program, "{ctx} ch{ch}: program");
        assert_eq!(x.nrpn, y.nrpn, "{ctx} ch{ch}: nrpn map");
        for cc in 0..128usize {
            if matches!(cc, 6 | 38 | 96 | 97 | 98..=101 | 121) {
                continue;
            }
            assert_eq!(
                x.cc[cc], y.cc[cc],
                "{ctx} ch{ch}: 旁观 CC{cc} 值变化 {} -> {}",
                x.cc[cc], y.cc[cc]
            );
        }
    }
}

type LaneSummary = (u8, u8, String, Vec<(u32, u32)>);

#[derive(Debug, PartialEq)]
struct ModelSummary {
    notes: Vec<(u32, u32, u8, u8, u16, u32)>,
    pc: Vec<(u8, PcEvent)>,
    lanes: Vec<LaneSummary>,
}

fn model_summary(model: &YinModel) -> ModelSummary {
    let mut notes = Vec::new();
    for key in 0..128u8 {
        for n in model.notes[key as usize].iter() {
            notes.push((n.start_tick, n.end_tick, key, n.velocity, n.track, n.id));
        }
    }
    notes.sort_by_key(|n| (n.0, n.1, n.2, n.4, n.5));
    let mut pc = Vec::new();
    let mut lanes = Vec::new();
    for (ti, track) in model.tracks.iter().enumerate() {
        for p in &track.program_change {
            pc.push((ti as u8, *p));
        }
        for lane in &track.automation_lanes {
            let events = lane
                .events
                .iter()
                .map(|e| {
                    let raw = match &lane.target {
                        AutomationTarget::PitchBend => (e.value * 16383.0).round() as u32,
                        AutomationTarget::Rpn { parameter } if *parameter == 2 => {
                            (e.value * 127.0).round() as u32
                        }
                        AutomationTarget::Rpn { .. } | AutomationTarget::Nrpn { .. } => {
                            (e.value * 16383.0).round() as u32
                        }
                        AutomationTarget::CC { .. } => (e.value * 127.0).round() as u32,
                        _ => (e.value * 1_000_000.0).round() as u32,
                    };
                    (e.tick, raw)
                })
                .collect();
            lanes.push((
                track.port,
                track.channel,
                format!("{:?}", lane.target),
                events,
            ));
        }
    }
    lanes.sort();
    ModelSummary { notes, pc, lanes }
}

fn unedited_roundtrip(input: &[u8]) -> (YinModel, YinModel) {
    let model = yinhe_midi::parse_bytes(input).expect("parse input");
    let exported = yinhe_midi::write_with_options(
        &model,
        &yinhe_midi::MidiExportOptions {
            strip_empty_tracks: false,
            ..Default::default()
        },
    )
    .expect("export");
    assert_receiver_semantics_match(input, &exported, "unedited");
    let re = yinhe_midi::parse_bytes(&exported).expect("reimport");
    assert_eq!(
        model_summary(&model),
        model_summary(&re),
        "未编辑往返模型摘要不一致"
    );
    (model, re)
}

fn rpn_sequence(
    tick: u32,
    parameter: u16,
    msb: u8,
    lsb: Option<u8>,
    ch: u8,
) -> Vec<(u32, Vec<u8>)> {
    let mut out = vec![
        cc(tick, 101, ((parameter >> 7) & 0x7F) as u8, ch),
        cc(tick, 100, (parameter & 0x7F) as u8, ch),
        cc(tick, 6, msb, ch),
    ];
    if let Some(lsb) = lsb {
        out.push(cc(tick, 38, lsb, ch));
    }
    out
}

fn nrpn_sequence(
    tick: u32,
    parameter: u16,
    msb: u8,
    lsb: Option<u8>,
    ch: u8,
) -> Vec<(u32, Vec<u8>)> {
    let mut out = vec![
        cc(tick, 99, ((parameter >> 7) & 0x7F) as u8, ch),
        cc(tick, 98, (parameter & 0x7F) as u8, ch),
        cc(tick, 6, msb, ch),
    ];
    if let Some(lsb) = lsb {
        out.push(cc(tick, 38, lsb, ch));
    }
    out
}

/// PB Range 24/36/48/96/127 半音及 127+非零 LSB（含 128.27 既有结果）往返。
#[test]
fn rpn0_pitch_bend_range_values_roundtrip_without_24_clamp() {
    for (msb, lsb) in [
        (24u8, 0u8),
        (36, 0),
        (48, 0),
        (96, 0),
        (127, 0),
        (127, 50),
        (127, 127),
    ] {
        let input = smf(&[rpn_sequence(0, 0, msb, Some(lsb), 0)]);
        let (_model, re) = unedited_roundtrip(&input);
        let lane = re.tracks[1]
            .automation_lanes
            .iter()
            .find(|l| l.target == AutomationTarget::Rpn { parameter: 0 })
            .expect("RPN0 lane");
        assert_eq!(lane.events.len(), 1);
        let raw = (lane.events[0].value * 16383.0).round() as u16;
        assert_eq!(raw, (u16::from(msb) << 7) | u16::from(lsb));
        let state = &receiver_states(&yinhe_midi::write_to_bytes(&re).unwrap())[0];
        let expect = f32::from(msb) + f32::from(lsb) / 100.0;
        assert!(
            (state.sens - expect).abs() < 1e-3,
            "RPN0 {msb}+{lsb}: receiver {} expect {expect}",
            state.sens
        );
    }
}

/// RPN1/RPN2、相邻与未知 NRPN 参数往返及互不串值。
#[test]
fn rpn1_rpn2_adjacent_and_unknown_nrpn_roundtrip() {
    let mut events = Vec::new();
    events.extend(rpn_sequence(0, 1, 95, Some(127), 0)); // raw 12287 → +49.99 cent
    events.extend(rpn_sequence(10, 2, 70, None, 0)); // coarse +6
    events.push(pb(20, 12288, 0)); // 0.5 normalized
    events.extend(nrpn_sequence(30, 0x1234, 64, Some(0), 0));
    events.extend(nrpn_sequence(40, 0x1235, 80, Some(10), 0));
    let input = smf(&[events]);
    let (model, re) = unedited_roundtrip(&input);
    for parameter in [0x1234u16, 0x1235] {
        let target = AutomationTarget::Nrpn { parameter };
        let lane = model.tracks[1]
            .automation_lanes
            .iter()
            .find(|l| l.target == target)
            .unwrap_or_else(|| {
                panic!(
                    "缺少 NRPN {parameter:#x} lane: {:?}",
                    model.tracks[1].automation_lanes
                )
            });
        assert_eq!(lane.events.len(), 1);
        assert!(
            re.tracks[1]
                .automation_lanes
                .iter()
                .any(|l| l.target == target)
        );
    }
    let states = receiver_states(&yinhe_midi::write_to_bytes(&re).unwrap());
    assert_eq!(states[0].nrpn.get(&0x1234), Some(&(64, 0)));
    assert_eq!(states[0].nrpn.get(&0x1235), Some(&(80, 10)));
    assert!((states[0].coarse - 6.0).abs() < 1e-4);
    assert!((states[0].fine - ((12287.0f32 - 8192.0) / 8192.0 * 100.0)).abs() < 0.01);
    assert!((states[0].pb_norm - 0.5).abs() < 1e-4);
}

/// 两端口同通道隔离 + 跨轨共享选择器状态，事件仍保留来源轨。
#[test]
fn two_ports_same_channel_and_cross_track_selector_sharing_roundtrip() {
    let input = smf(&[
        vec![
            port(0, 0),
            cc(0, 101, 0, 0),
            cc(0, 100, 0, 0),
            note_on(10, 64, 90, 0),
            note_off(60, 64, 0),
        ],
        vec![
            port(0, 0),
            cc(10, 6, 12, 0), // 跨轨共享 port0 ch0 的 RPN0 选择
            note_on(20, 60, 100, 0),
            note_off(80, 60, 0),
        ],
        vec![
            port(0, 1),
            cc(5, 101, 0, 0),
            cc(5, 100, 0, 0),
            cc(15, 6, 36, 0), // port1 ch0 独立
        ],
    ]);
    let (model, re) = unedited_roundtrip(&input);
    let states = receiver_states(&yinhe_midi::write_to_bytes(&re).unwrap());
    assert!((states[0x00].sens - 12.0).abs() < 1e-4);
    assert!((states[0x10].sens - 36.0).abs() < 1e-4);
    // 来源轨保留：port0 ch0 的 RPN0 lane 在第二条内容轨（track index 2 in model?）
    let owner_tracks: Vec<(u8, u8, usize)> = model
        .tracks
        .iter()
        .enumerate()
        .flat_map(|(ti, t)| {
            t.automation_lanes
                .iter()
                .filter(|l| l.target == AutomationTarget::Rpn { parameter: 0 })
                .map(move |_| (t.port, t.channel, ti))
        })
        .collect();
    assert_eq!(
        owner_tracks.len(),
        2,
        "每个来源轨保留自己的 RPN lane: {owner_tracks:?}"
    );
    assert!(owner_tracks.iter().any(|(p, c, _)| *p == 0 && *c == 0));
    assert!(owner_tracks.iter().any(|(p, c, _)| *p == 1 && *c == 0));
    // 旁观音符不丢失
    assert_eq!(model_summary(&model).notes.len(), 2);
    assert_eq!(model_summary(&re).notes.len(), 2);
}

/// 同 tick 多次写入（后写覆盖）与 Null 后裸 CC6 往返，不得取 max/全局去重。
#[test]
fn same_tick_multiple_writes_and_bare_data_after_null_roundtrip() {
    // 同一 tick 连续写 RPN0：最终 20 + LSB 34。
    let mut events = vec![
        cc(0, 101, 0, 0),
        cc(0, 100, 0, 0),
        cc(0, 6, 12, 0),
        cc(0, 38, 34, 0),
        cc(0, 6, 20, 0),
        cc(0, 38, 34, 0),
    ];
    // Null 后裸 CC6 必须保持为普通 CC6，不改写 RPN0。
    events.extend([cc(10, 101, 127, 0), cc(10, 100, 127, 0), cc(10, 6, 50, 0)]);
    // 同 tick 参数切换：RPN2 后接 RPN1 不同目标均保留，按顺序影响最终状态。
    events.extend([
        cc(20, 101, 0, 0),
        cc(20, 100, 2, 0),
        cc(20, 6, 70, 0),
        cc(20, 101, 0, 0),
        cc(20, 100, 1, 0),
        cc(20, 6, 50, 0),
    ]);
    let input = smf(&[events]);
    let (model, re) = unedited_roundtrip(&input);
    let states = receiver_states(&yinhe_midi::write_to_bytes(&re).unwrap());
    let state = &states[0];
    let expect_raw = (20u16 << 7) | 34;
    let expect_sens = 20.0 + 34.0 / 100.0;
    assert!(
        (state.sens - expect_sens).abs() < 1e-4,
        "同 tick 后写 RPN0=20.34 未保留: sens={}",
        state.sens
    );
    assert_eq!(state.cc[6], 50, "Null 后裸 CC6=50 应作为普通 CC 保留");
    let rpn0_lane = model.tracks[1]
        .automation_lanes
        .iter()
        .find(|l| l.target == AutomationTarget::Rpn { parameter: 0 })
        .expect("RPN0");
    assert_eq!(rpn0_lane.events.len(), 1, "同 tick 同目标只保留后写值");
    assert_eq!(
        (rpn0_lane.events[0].value * 16383.0).round() as u16,
        expect_raw
    );
    assert!((state.coarse - 6.0).abs() < 1e-4, "RPN2 70 仍保留 +6");
    assert!(
        (state.fine - ((6400.0f32 - 8192.0) / 8192.0 * 100.0)).abs() < 0.01,
        "RPN1 50 无 LSB → raw 6400: {}",
        state.fine
    );
    // 裸 CC6 lane 仅值 50
    let cc6 = model.tracks[1]
        .automation_lanes
        .iter()
        .find(|l| l.target == AutomationTarget::CC { controller: 6 })
        .expect("裸 CC6 lane");
    assert_eq!((cc6.events[0].value * 127.0).round() as u8, 50);
}

/// CC91/97 对已知参数按约定域步进；未知 NRPN 保留原事件；CC121 清空选择器。
#[test]
fn cc96_97_and_reset_selector_roundtrip() {
    let mut events = Vec::new();
    // RPN0 12.34 → CC97 减 1 → 12.33
    events.extend(rpn_sequence(0, 0, 12, Some(34), 0));
    events.push(cc(10, 97, 99, 0));
    // RPN2 76 → CC96 77 → CC97 76 → CC97 75（忽略 data byte）
    events.extend(rpn_sequence(20, 2, 76, None, 0));
    events.push(cc(30, 96, 0, 0));
    events.push(cc(40, 97, 42, 0));
    events.push(cc(50, 97, 0, 0));
    // 已知 NRPN 别名 0x00A0 → CC6=64 → CC96 65
    events.extend(nrpn_sequence(60, 0x00A0, 64, Some(0), 0));
    events.push(cc(70, 96, 0, 0));
    // 未知 NRPN：CC96/97 保留为普通 CC，原参数值不虚构响应
    events.extend(nrpn_sequence(80, 0x1234, 32, Some(5), 0));
    events.push(cc(90, 96, 7, 0));
    events.push(cc(100, 97, 9, 0));
    // 边界：RPN2=0 减不环绕；127 加不溢出
    events.extend(rpn_sequence(110, 2, 0, None, 0));
    events.push(cc(115, 97, 0, 0));
    events.extend(rpn_sequence(120, 2, 127, None, 0));
    events.push(cc(125, 96, 0, 0));
    // CC121 重置选择器，之后裸 CC6=55 为普通 CC，且不重置已有 RPN1?
    events.extend(rpn_sequence(130, 1, 96, Some(0), 0));
    events.push(cc(140, 121, 0, 0));
    events.push(cc(150, 6, 55, 0));

    let input = smf(&[events.clone()]);
    let model = yinhe_midi::parse_bytes(&input).expect("parse");
    let exported = yinhe_midi::write_to_bytes(&model).expect("export");
    assert_receiver_semantics_match(&input, &exported, "cc96_97_reset");
    let re = yinhe_midi::parse_bytes(&exported).expect("reimport");
    let check_unknown_cc = |m: &YinModel| {
        let cc96 = m.tracks[1]
            .automation_lanes
            .iter()
            .find(|l| l.target == AutomationTarget::CC { controller: 96 })
            .expect("未知 CC96 lane 保留");
        assert_eq!((cc96.events[0].value * 127.0).round() as u8, 7);
        let cc97 = m.tracks[1]
            .automation_lanes
            .iter()
            .find(|l| l.target == AutomationTarget::CC { controller: 97 })
            .expect("未知 CC97 lane 保留");
        assert_eq!((cc97.events[0].value * 127.0).round() as u8, 9);
        let cc6 = m.tracks[1]
            .automation_lanes
            .iter()
            .find(|l| l.target == AutomationTarget::CC { controller: 6 })
            .expect("CC121 后裸 CC6 lane 保留");
        assert_eq!((cc6.events[0].value * 127.0).round() as u8, 55);
        // 已知 NRPN 别名值由 64 增至 65（MSB）
        let alias = m.tracks[1]
            .automation_lanes
            .iter()
            .find(|l| l.target == AutomationTarget::Nrpn { parameter: 0x00A0 })
            .expect("已知 NRPN lane");
        let last = alias.events.last().unwrap();
        assert_eq!((last.value * 16383.0).round() as u16, 65u16 << 7);
    };
    check_unknown_cc(&model);
    check_unknown_cc(&re);

    // 接收端最终状态：CC121 清空控制器（PB 回中、RPN1 回 0），CC6=55 普通。
    let states = receiver_states(&exported);
    let st = &states[0];
    assert!((st.sens - 2.0).abs() < 1e-4, "CC121 后 RPN0 回默认 2");
    assert!(st.fine.abs() < 1e-4, "CC121 后 RPN1 回 0");
    assert!(st.coarse.abs() < 1e-4, "CC121 后 RPN2 回 0");
    assert_eq!(st.cc[6], 55);
    assert!(
        st.nrpn.is_empty(),
        "CC121 重置设备状态后 NRPN 参数值随控制器状态清空: {:?}",
        st.nrpn
    );

    // 中途连续播放状态（非最终 CC121 后）：另造不含 CC121 的序列核对每一步。
    let mut mid_events = events[..events.iter().position(|e| e.0 == 140).unwrap()].to_vec();
    // 去掉边界后的裸 CC6，保留前面的已知/未知步进与边界。
    mid_events.retain(|e| e.0 != 150);
    let mid_input = smf(&[mid_events]);
    let mid_model = yinhe_midi::parse_bytes(&mid_input).expect("parse mid");
    let mid_out = yinhe_midi::write_to_bytes(&mid_model).expect("export mid");
    assert_receiver_semantics_match(&mid_input, &mid_out, "cc96_97_mid");
    let st = &receiver_states(&mid_out)[0];
    // 边界 RPN2 最后为 127；随后 CC121 前 RPN1=96 → +50；RPN0=12.33
    assert!((st.sens - 12.33).abs() < 1e-3, "sens {}", st.sens);
    assert!(
        (st.coarse - 63.0).abs() < 1e-4,
        "RPN2 边界最后 127 → +63: {}",
        st.coarse
    );
    assert!((st.fine - 50.0).abs() < 0.01);
    assert_eq!(st.nrpn.get(&0x00A0).map(|v| v.0), Some(65));
    assert_eq!(st.nrpn.get(&0x1234), Some(&(32, 5)));
}
