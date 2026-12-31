//! M2 可逆 PC / Bank 状态与稀疏同 tick 顺序播放回归。

use super::*;
use std::sync::{Arc, Mutex};
use yinhe_mixer::{InstrumentProcessor, PluginEvent};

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
            body.extend(vlq(*tick - last));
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

struct CaptureInstrument {
    seen: Arc<Mutex<Vec<PluginEvent>>>,
}

impl InstrumentProcessor for CaptureInstrument {
    fn process(
        &mut self,
        events: &[PluginEvent],
        _out_l: &mut [f32],
        _out_r: &mut [f32],
        _position_samples: u64,
    ) {
        self.seen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend_from_slice(events);
    }

    fn into_any(self: Box<Self>) -> Box<dyn std::any::Any + Send> {
        self
    }
}

fn engine_with_model(model: &Arc<YinModel>, channels: usize) -> AudioEngine {
    let layout = ChannelLayout::from_mask(vec![true; channels]);
    let mut engine = AudioEngine::new(48_000, layout);
    engine.load_model(model);
    engine.playback.playing = true;
    engine
}

fn install_capture(engine: &mut AudioEngine, dense: usize) -> Arc<Mutex<Vec<PluginEvent>>> {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let mut source = crate::instrument::InstrumentSource::new();
    source.chain.push(crate::instrument::InstrumentProc {
        slot_id: 1,
        params: Vec::new(),
        processor: Box::new(CaptureInstrument {
            seen: Arc::clone(&seen),
        }),
    });
    engine.plugins.instruments[dense] = Some(source);
    seen
}

fn flush_plugin(engine: &mut AudioEngine) {
    let mut block = vec![0.0f32; 512 * 2];
    engine.render(&mut block);
}

#[test]
fn cross_tick_bank_state_drives_successive_pcs() {
    // tick0 CC0=8, 10 PC=1, 20 CC0=1, 30 PC=2.
    let data = smf(&[vec![
        cc(0, 0, 8, 0),
        pc(10, 1, 0),
        cc(20, 0, 1, 0),
        pc(30, 2, 0),
        note_on(40, 60, 100, 0),
        note_off(100, 60, 0),
    ]]);
    let model = Arc::new(yinhe_midi::parse_bytes(&data).expect("parse"));
    let mut engine = engine_with_model(&model, 16);
    let dense = engine.channel_layout.dense_for(0);
    assert_ne!(dense, u32::MAX);
    let mut out = vec![0.0f32; 2];
    for tick in [0u32, 10, 20, 30] {
        engine.dispatch_and_find_next(tick, 10_000);
        engine.render(&mut out);
        let probe = engine
            .synth
            .cpu_synth
            .debug_channel_probe(dense)
            .expect("probe");
        match tick {
            0 => assert_eq!((probe.bank, probe.bank_lsb), (8, 0)),
            10 => assert_eq!((probe.bank, probe.program), (8, 1)),
            20 => assert_eq!((probe.bank, probe.bank_lsb), (1, 0)),
            30 => assert_eq!((probe.bank, probe.program), (1, 2)),
            _ => unreachable!(),
        }
    }
}

#[test]
fn same_tick_two_pcs_sandwiching_note_dispatches_in_recorded_order() {
    let data = smf(&[vec![
        pc(0, 1, 0),
        note_on(0, 60, 100, 0),
        pc(0, 2, 0),
        note_off(200, 60, 0),
    ]]);
    let model = Arc::new(yinhe_midi::parse_bytes(&data).expect("parse"));
    let mut engine = engine_with_model(&model, 16);
    let dense = engine.channel_layout.dense_for(0);
    let seen = install_capture(&mut engine, dense as usize);
    engine.dispatch_and_find_next(0, 10_000);
    flush_plugin(&mut engine);
    let events = seen.lock().unwrap().clone();
    let pc1 = events
        .iter()
        .position(|e| {
            matches!(
                e,
                PluginEvent::Midi {
                    data: [0xC0, 1, _],
                    ..
                }
            )
        })
        .expect("PC1");
    let note = events
        .iter()
        .position(|e| matches!(e, PluginEvent::NoteOn { key: 60, .. }))
        .expect("NoteOn");
    let pc2 = events
        .iter()
        .position(|e| {
            matches!(
                e,
                PluginEvent::Midi {
                    data: [0xC0, 2, _],
                    ..
                }
            )
        })
        .expect("PC2");
    assert!(
        pc1 < note && note < pc2,
        "PC1 → NoteOn → PC2 顺序必须保留，实际 {events:?}"
    );
}

#[test]
fn reverse_bank_same_tick_dispatches_in_original_order() {
    let data = smf(&[vec![
        cc(0, 32, 3, 0),
        cc(0, 0, 8, 0),
        pc(0, 5, 0),
        note_on(40, 60, 100, 0),
        note_off(80, 60, 0),
    ]]);
    let model = Arc::new(yinhe_midi::parse_bytes(&data).expect("parse"));
    let mut engine = engine_with_model(&model, 16);
    let dense = engine.channel_layout.dense_for(0);
    let seen = install_capture(&mut engine, dense as usize);
    engine.dispatch_and_find_next(0, 10_000);
    flush_plugin(&mut engine);
    let events = seen.lock().unwrap().clone();
    let pos_cc32 = events.iter().position(|e| {
        matches!(
            e,
            PluginEvent::Midi {
                data: [0xB0, 32, 3],
                ..
            }
        )
    });
    let pos_cc0 = events.iter().position(|e| {
        matches!(
            e,
            PluginEvent::Midi {
                data: [0xB0, 0, 8],
                ..
            }
        )
    });
    let pos_pc = events.iter().position(|e| {
        matches!(
            e,
            PluginEvent::Midi {
                data: [0xC0, 5, _],
                ..
            }
        )
    });
    assert!(
        pos_cc32.is_some()
            && pos_cc0.is_some()
            && pos_pc.is_some()
            && pos_cc32 < pos_cc0
            && pos_cc0 < pos_pc,
        "CC32 → CC0 → PC 顺序必须保留，实际 {events:?}"
    );
}

#[test]
fn shared_channel_multi_track_pc_order_is_deterministic_and_ports_isolated() {
    let data = smf(&[
        vec![
            port(0, 0),
            pc(0, 1, 0),
            note_on(480, 60, 100, 0),
            note_off(600, 60, 0),
        ],
        vec![
            port(0, 0),
            pc(0, 2, 0),
            note_on(480, 64, 100, 0),
            note_off(600, 64, 0),
        ],
        vec![
            port(0, 1),
            pc(0, 7, 0),
            note_on(480, 67, 100, 0),
            note_off(600, 67, 0),
        ],
    ]);
    let model = Arc::new(yinhe_midi::parse_bytes(&data).expect("parse"));
    let mut engine = engine_with_model(&model, 32);
    let dense0 = engine.channel_layout.dense_for(0) as usize;
    let dense1 = engine.channel_layout.dense_for(16) as usize;
    engine.dispatch_and_find_next(0, 10_000);
    let mut out = vec![0.0f32; 2];
    engine.render(&mut out);
    // 同一通道多轨：轨序升序（轨 1 program 1 先，轨 2 program 2 后，最终为 2）。
    let probe0 = engine
        .synth
        .cpu_synth
        .debug_channel_probe(dense0 as u32)
        .unwrap();
    assert_eq!(probe0.program, 2, "共享通道按轨序确定性合并");
    // 另一端口同本地通道 0 使用独立全局通道，不受 port0 的 PC 影响。
    let probe1 = engine
        .synth
        .cpu_synth
        .debug_channel_probe(dense1 as u32)
        .unwrap();
    assert_eq!(probe1.program, 7);
}

#[test]
fn channel_default_instrument_adds_no_model_event_and_explicit_timeline_pc_wins() {
    let data = smf(&[vec![
        cc(0, 0, 8, 0),
        cc(0, 32, 3, 0),
        pc(10, 1, 0),
        note_on(20, 60, 100, 0),
        note_off(60, 60, 0),
    ]]);
    let mut model = yinhe_midi::parse_bytes(&data).expect("parse");
    let before_pcs = model.tracks[1].program_change.clone();
    let before_lanes = model.tracks[1].automation_lanes.clone();
    model.channel_instruments[0] = Some(yinhe_core::ChannelInstrument {
        bank_msb: 12,
        bank_lsb: 5,
        program: 20,
        is_drum: false,
    });
    // 改通道默认乐器不修改轨内 PC/lane，也不插入 tick0 模型事件。
    assert_eq!(model.tracks[1].program_change, before_pcs);
    assert_eq!(model.tracks[1].automation_lanes, before_lanes);
    let model = Arc::new(model);
    let mut engine = engine_with_model(&model, 16);
    let dense = engine.channel_layout.dense_for(0);
    engine.dispatch_and_find_next(0, 10_000);
    let mut out = vec![0.0f32; 2];
    engine.render(&mut out);
    let probe = engine.synth.cpu_synth.debug_channel_probe(dense).unwrap();
    assert_eq!(
        (probe.bank, probe.bank_lsb, probe.program),
        (8, 3, 20),
        "tick0 显式 Bank lane 覆盖默认 Bank，默认 Program 生效"
    );
    engine.dispatch_and_find_next(10, 10_000);
    engine.render(&mut out);
    let probe = engine.synth.cpu_synth.debug_channel_probe(dense).unwrap();
    assert_eq!(
        (probe.bank, probe.bank_lsb, probe.program),
        (8, 3, 1),
        "时间线 PC 及其前置 Bank 优先于通道默认值"
    );

    // 显式时间线 PC 无 Bank 时，不应被默认 PC 的 Program 覆盖。
    let data = smf(&[vec![
        pc(0, 2, 0),
        note_on(20, 60, 100, 0),
        note_off(60, 60, 0),
    ]]);
    let mut model = yinhe_midi::parse_bytes(&data).expect("parse");
    model.channel_instruments[0] = Some(yinhe_core::ChannelInstrument {
        bank_msb: 0,
        bank_lsb: 0,
        program: 0,
        is_drum: false,
    });
    let model = Arc::new(model);
    let mut engine = engine_with_model(&model, 16);
    let dense = engine.channel_layout.dense_for(0);
    engine.dispatch_and_find_next(0, 10_000);
    let mut out = vec![0.0f32; 2];
    engine.render(&mut out);
    let probe = engine.synth.cpu_synth.debug_channel_probe(dense).unwrap();
    assert_eq!(probe.program, 2, "同一 tick 的时间线 PC 必须覆盖默认 PC");
}

#[test]
fn chase_state_restores_bank_and_program_for_cross_tick_and_reverse_bank() {
    let data = smf(&[vec![
        cc(0, 32, 3, 0),
        cc(0, 0, 8, 0),
        pc(0, 5, 0),
        note_on(20, 60, 100, 0),
        note_off(60, 60, 0),
    ]]);
    let model = Arc::new(yinhe_midi::parse_bytes(&data).expect("parse"));
    let states =
        crate::spawn::compute_chase_states_filtered_for_test(&model, 0, &[false, false], false);
    let ch0 = states[0].as_ref().expect("chase ch0");
    assert_eq!((ch0.bank_msb, ch0.bank_lsb, ch0.program), (8, 3, 5));

    let data = smf(&[vec![
        cc(0, 0, 8, 0),
        pc(10, 1, 0),
        cc(20, 0, 1, 0),
        pc(30, 2, 0),
        note_on(40, 60, 100, 0),
        note_off(60, 60, 0),
    ]]);
    let model = Arc::new(yinhe_midi::parse_bytes(&data).expect("parse"));
    let states =
        crate::spawn::compute_chase_states_filtered_for_test(&model, 15, &[false, false], false);
    let ch0 = states[0].as_ref().expect("chase ch0 @15");
    assert_eq!((ch0.bank_msb, ch0.bank_lsb, ch0.program), (8, 0, 1));
    let states =
        crate::spawn::compute_chase_states_filtered_for_test(&model, 35, &[false, false], false);
    let ch0 = states[0].as_ref().expect("chase ch0 @35");
    assert_eq!((ch0.bank_msb, ch0.bank_lsb, ch0.program), (1, 0, 2));
}

/// 按插件实际收到的事件顺序还原每个 NoteOn 生效的 Program。
fn program_per_note(events: &[PluginEvent]) -> Vec<(u8, u8, u8)> {
    let mut program = 0u8;
    let mut out = Vec::new();
    for ev in events {
        match ev {
            PluginEvent::Midi { data, .. } if data[0] & 0xF0 == 0xC0 => {
                program = data[1] & 0x7F;
            }
            PluginEvent::NoteOn { key, velocity, .. } => {
                out.push((*key, (velocity * 127.0).round() as u8, program));
            }
            _ => {}
        }
    }
    out
}

#[test]
fn descending_notes_around_pc_keep_actual_playback_program_attribution() {
    let data = smf(&[vec![
        pc(0, 0, 0),
        note_on(0, 72, 100, 0),
        pc(0, 40, 0),
        note_on(0, 60, 80, 0),
        note_off(120, 72, 0),
        note_off(140, 60, 0),
    ]]);
    let model = Arc::new(yinhe_midi::parse_bytes(&data).expect("parse"));
    let mut engine = engine_with_model(&model, 16);
    let dense = engine.channel_layout.dense_for(0) as usize;
    let seen = install_capture(&mut engine, dense);
    engine.dispatch_and_find_next(0, 10_000);
    flush_plugin(&mut engine);
    let events = seen.lock().unwrap().clone();
    let assigned = program_per_note(&events);
    assert!(
        assigned.contains(&(72, 100, 0)) && assigned.contains(&(60, 80, 40)),
        "降序音高实际播放归属对调：{assigned:?}"
    );
}

#[test]
fn same_key_different_velocity_around_pc_keep_playback_attribution() {
    let data = smf(&[vec![
        pc(0, 0, 0),
        note_on(0, 60, 100, 0),
        pc(0, 40, 0),
        note_on(0, 60, 50, 0),
        note_off(100, 60, 0),
        note_off(200, 60, 0),
    ]]);
    let model = Arc::new(yinhe_midi::parse_bytes(&data).expect("parse"));
    let mut engine = engine_with_model(&model, 16);
    let dense = engine.channel_layout.dense_for(0) as usize;
    let seen = install_capture(&mut engine, dense);
    engine.dispatch_and_find_next(0, 10_000);
    flush_plugin(&mut engine);
    let assigned = program_per_note(&seen.lock().unwrap().clone());
    assert!(
        assigned.contains(&(60, 100, 0)) && assigned.contains(&(60, 50, 40)),
        "同键不同力度实际播放归属对调：{assigned:?}"
    );
}

#[test]
fn duplicate_notes_delete_first_keeps_remaining_playback_attribution() {
    let data = smf(&[vec![
        pc(0, 0, 0),
        note_on(0, 60, 100, 0),
        pc(0, 40, 0),
        note_on(0, 60, 100, 0),
        note_off(120, 60, 0),
        note_off(120, 60, 0),
    ]]);
    let mut model = yinhe_midi::parse_bytes(&data).expect("parse");
    let id_first = model.notes[60][0].id;
    assert!(model.remove_note_at(60, 0, 1, id_first).is_some());
    let model = Arc::new(model);
    let mut engine = engine_with_model(&model, 16);
    let dense = engine.channel_layout.dense_for(0) as usize;
    let seen = install_capture(&mut engine, dense);
    engine.dispatch_and_find_next(0, 10_000);
    flush_plugin(&mut engine);
    let assigned = program_per_note(&seen.lock().unwrap().clone());
    assert_eq!(
        assigned,
        vec![(60, 100, 40)],
        "删除前一个重复音符后，剩余音符在播放中应归 PC=40"
    );
}

#[test]
fn ordered_tick_scratch_reused_without_reallocation_between_ticks() {
    let mut events = vec![
        pc(0, 0, 0),
        note_on(0, 72, 100, 0),
        pc(0, 40, 0),
        note_on(0, 60, 80, 0),
        note_off(120, 72, 0),
        note_off(140, 60, 0),
    ];
    events.extend([
        pc(480, 1, 0),
        note_on(480, 74, 100, 0),
        pc(480, 41, 0),
        note_on(480, 62, 80, 0),
        note_off(600, 74, 0),
        note_off(620, 62, 0),
    ]);
    let data = smf(&[events]);
    let model = Arc::new(yinhe_midi::parse_bytes(&data).expect("parse"));
    assert_eq!(model.tracks[1].tick_orders.len(), 2);
    let mut engine = engine_with_model(&model, 16);
    engine.dispatch_and_find_next(0, 10_000);
    let first = engine.debug_order_scratch_signature();
    engine.dispatch_and_find_next(480, 10_000);
    let second = engine.debug_order_scratch_signature();
    assert_eq!(
        first, second,
        "相同规模的稀疏有序 tick 应复用临时 Vec，不在音频线程重分配"
    );
}
