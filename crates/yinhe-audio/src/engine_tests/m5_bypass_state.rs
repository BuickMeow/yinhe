//! M5 P0：播放中轨道/自动化 lane 旁通的状态恢复回归。
//!
//! 覆盖整轨 M/S、单 lane M/S、显式零值、默认值、PB/RPN/NRPN/PC/踏板、
//! 插件桥、暂停恢复、循环与 dispatched_skip 清理。

use super::*;
use std::sync::{Arc, Mutex};
use yinhe_mixer::{InstrumentProcessor, PluginEvent};

fn add_note(mut track: TrackData, key: u8, start: u32, end: u32) -> TrackData {
    track.notes.push(yinhe_core::NoteEvent {
        id: 0,
        start_tick: start,
        end_tick: end,
        key,
        velocity: 100,
    });
    track
}

fn build_model_with_track_notes(
    tracks: Vec<(TrackData, Vec<yinhe_core::NoteEvent>)>,
) -> Arc<YinModel> {
    let conductor = ConductorData {
        tempo: AutomationLane {
            target: AutomationTarget::Tempo,
            track: 0,
            events: vec![ev(0, 120.0)],
        },
        time_sig: Vec::new(),
        key_sig: Vec::new(),
        markers: Vec::new(),
        lyrics: Vec::new(),
        chord: Vec::new(),
    };
    let per_track_notes: Vec<Vec<yinhe_core::NoteEvent>> =
        tracks.iter().map(|(_, notes)| notes.clone()).collect();
    let track_data: Vec<Arc<TrackData>> = tracks.into_iter().map(|(t, _)| Arc::new(t)).collect();
    let mut model = YinModel {
        conductor: Arc::new(conductor),
        tracks: track_data,
        meta: ProjectMeta {
            ppq: 480,
            ..ProjectMeta::default()
        },
        ..Default::default()
    };
    model.load_track_notes(per_track_notes);
    model.rebuild();
    Arc::new(model)
}

const SR: u32 = 48_000;

fn ev(tick: u32, value: f32) -> AutomationEvent {
    AutomationEvent {
        id: 0,
        tick,
        value,
        shape: SegmentShape::Step,
    }
}

fn cc_lane(track: u16, cc: u8, events: Vec<(u32, u8)>) -> AutomationLane {
    AutomationLane {
        target: cc_target(cc),
        track,
        events: events
            .into_iter()
            .map(|(tick, v)| ev(tick, f32::from(v) / 127.0))
            .collect(),
    }
}

fn pb_lane(track: u16, events: Vec<(u32, i16)>) -> AutomationLane {
    AutomationLane {
        target: AutomationTarget::PitchBend,
        track,
        events: events
            .into_iter()
            .map(|(tick, v)| {
                let raw = (i32::from(v) + 8192).clamp(0, 16383) as u16;
                ev(tick, f32::from(raw) / 16383.0)
            })
            .collect(),
    }
}

fn rpn_lane(track: u16, parameter: u16, events: Vec<(u32, u16)>) -> AutomationLane {
    let max = if parameter == 2 { 127.0 } else { 16383.0 };
    AutomationLane {
        target: AutomationTarget::Rpn { parameter },
        track,
        events: events
            .into_iter()
            .map(|(tick, raw)| ev(tick, f32::from(raw) / max))
            .collect(),
    }
}

fn nrpn_lane(track: u16, parameter: u16, events: Vec<(u32, f32)>) -> AutomationLane {
    AutomationLane {
        target: AutomationTarget::Nrpn { parameter },
        track,
        events: events.into_iter().map(|(tick, v)| ev(tick, v)).collect(),
    }
}

fn pc(tick: u32, program: u8, bank_msb: u8, bank_lsb: u8) -> PcEvent {
    PcEvent {
        tick,
        program,
        bank_msb,
        bank_lsb,
    }
}

fn build_model(tracks: Vec<TrackData>) -> Arc<YinModel> {
    let conductor = ConductorData {
        tempo: AutomationLane {
            target: AutomationTarget::Tempo,
            track: 0,
            events: vec![ev(0, 120.0)],
        },
        time_sig: Vec::new(),
        key_sig: Vec::new(),
        markers: Vec::new(),
        lyrics: Vec::new(),
        chord: Vec::new(),
    };
    let mut model = YinModel {
        conductor: Arc::new(conductor),
        tracks: tracks.into_iter().map(Arc::new).collect(),
        meta: ProjectMeta {
            ppq: 480,
            ..ProjectMeta::default()
        },
        ..Default::default()
    };
    model.rebuild();
    Arc::new(model)
}

fn engine_for(model: &Arc<YinModel>) -> AudioEngine {
    let layout = crate::spawn::channels_for_model(model);
    let mut engine = AudioEngine::new(SR, layout);
    engine.handle_command(AudioCommand::LoadModel {
        model: Arc::clone(model),
    });
    engine.playback.playing = true;
    engine
}

fn probe(engine: &AudioEngine, ch: usize) -> yinhe_synth::ChannelProbe {
    let dense = engine.channel_layout.dense_for(ch);
    assert_ne!(dense, u32::MAX);
    engine
        .synth
        .cpu_synth
        .debug_channel_probe(dense)
        .expect("channel probe")
}

fn advance_to_tick(engine: &mut AudioEngine, tick: u32) {
    let target = engine.tick_to_sample(tick);
    let mut out = vec![0.0f32; 512 * 2];
    while engine.sample_position() < target {
        let n = ((target - engine.sample_position()) as usize).min(512);
        engine.render(&mut out[..n * 2]);
    }
}

fn cc_track(port: u8, ch: u8, lanes: Vec<AutomationLane>) -> TrackData {
    let mut t = TrackData::new(port, ch);
    t.automation_lanes = lanes;
    t
}

#[test]
fn bypass_later_cc_track_restores_previous_source_immediately() {
    // A 轨 CC11=100（tick0），B 轨随后 CC11=20（tick480），同通道。
    let model = build_model(vec![
        cc_track(0, 0, vec![cc_lane(0, 11, vec![(0, 100)])]),
        cc_track(0, 0, vec![cc_lane(1, 11, vec![(480, 20)])]),
    ]);
    let mut engine = engine_for(&model);
    advance_to_tick(&mut engine, 600);
    assert_eq!(probe(&engine, 0).cc[11], 20, "连续播放到 B 后为 20");
    assert_ne!(
        engine.chase_skip().cc_mask[0] & (1u128 << 11),
        0,
        "旁通前 B 已派发并打点"
    );

    engine.apply_skip_mask(&[false, false], &[false, true]);
    assert_eq!(probe(&engine, 0).cc[11], 100, "旁通 B 立即恢复 A 的 100");
    assert_eq!(
        engine.chase_skip().cc_mask[0] & (1u128 << 11),
        0,
        "旁通必须清理该通道旧的 dispatched_skip，不能阻止恢复"
    );

    // 取消旁通立即恢复 B 的 20；快速切换不累积错误。
    engine.apply_skip_mask(&[false, true], &[false, false]);
    assert_eq!(probe(&engine, 0).cc[11], 20);
    engine.apply_skip_mask(&[false, false], &[false, true]);
    assert_eq!(probe(&engine, 0).cc[11], 100);
    engine.apply_skip_mask(&[false, true], &[false, false]);
    assert_eq!(probe(&engine, 0).cc[11], 20);
}

#[test]
fn bypass_only_explicit_zero_source_restores_default_and_explicit_zero() {
    // 仅 B CC11=0：旁通后无来源，必须恢复默认表情 127。
    let model = build_model(vec![cc_track(0, 0, vec![cc_lane(0, 11, vec![(0, 0)])])]);
    let mut engine = engine_for(&model);
    advance_to_tick(&mut engine, 100);
    assert_eq!(probe(&engine, 0).cc[11], 0);
    engine.apply_skip_mask(&[false], &[true]);
    assert_eq!(probe(&engine, 0).cc[11], 127, "无来源恢复默认表情 127");
    engine.apply_skip_mask(&[true], &[false]);
    assert_eq!(probe(&engine, 0).cc[11], 0, "取消旁通恢复显式 0");

    // A CC1=0，B CC1=127：旁通 B 后显式零必须真正发 0，不能因 val==0 被过滤。
    let model = build_model(vec![
        cc_track(0, 0, vec![cc_lane(0, 1, vec![(0, 0)])]),
        cc_track(0, 0, vec![cc_lane(1, 1, vec![(480, 127)])]),
    ]);
    let mut engine = engine_for(&model);
    advance_to_tick(&mut engine, 600);
    assert_eq!(probe(&engine, 0).cc[1], 127);
    engine.apply_skip_mask(&[false, false], &[false, true]);
    assert_eq!(probe(&engine, 0).cc[1], 0, "A 的显式 CC1=0 必须恢复");
    engine.apply_skip_mask(&[false, true], &[false, false]);
    assert_eq!(probe(&engine, 0).cc[1], 127);
}

#[test]
fn single_lane_bypass_restores_other_lane_and_default() {
    let am_ms_with = |track: u16, target: AutomationTarget| {
        let mut map = crate::spawn::AmMuteMap::new();
        map.insert((track, target), yinhe_types::AmMuteState { mute: true });
        Arc::new(map)
    };
    let model = build_model(vec![
        cc_track(0, 0, vec![cc_lane(0, 11, vec![(0, 100)])]),
        cc_track(0, 0, vec![cc_lane(1, 11, vec![(480, 20)])]),
    ]);
    let mut engine = engine_for(&model);
    advance_to_tick(&mut engine, 600);
    assert_eq!(probe(&engine, 0).cc[11], 20);

    // 旁通 B 轨的 CC11 单 lane：恢复到 A 的 100。
    engine.set_am_ms(am_ms_with(1, cc_target(11)));
    assert_eq!(probe(&engine, 0).cc[11], 100, "单 lane 旁通恢复其他来源");
    // 取消旁通立即恢复 20。
    engine.set_am_ms(Arc::new(crate::spawn::AmMuteMap::new()));
    assert_eq!(probe(&engine, 0).cc[11], 20);

    // 只有 B 一个 lane，旁通后无来源恢复默认 127。
    let model = build_model(vec![cc_track(0, 0, vec![cc_lane(0, 11, vec![(0, 20)])])]);
    let mut engine = engine_for(&model);
    advance_to_tick(&mut engine, 100);
    assert_eq!(probe(&engine, 0).cc[11], 20);
    engine.set_am_ms(am_ms_with(0, cc_target(11)));
    assert_eq!(probe(&engine, 0).cc[11], 127);
    engine.set_am_ms(Arc::new(crate::spawn::AmMuteMap::new()));
    assert_eq!(probe(&engine, 0).cc[11], 20);
}

#[test]
fn bypass_restores_pb_rpn_pc_and_pedal_states() {
    let mut a = cc_track(
        0,
        0,
        vec![
            pb_lane(0, vec![(0, 4096)]),
            rpn_lane(0, 0, vec![(0, 12 * 128)]),
            cc_lane(0, 64, vec![(0, 0)]),
        ],
    );
    a.program_change = vec![pc(0, 1, 0, 0)];
    let mut b = cc_track(
        0,
        0,
        vec![
            pb_lane(1, vec![(480, -4096)]),
            rpn_lane(1, 0, vec![(480, 24 * 128)]),
            cc_lane(1, 64, vec![(480, 127)]),
        ],
    );
    b.program_change = vec![pc(480, 37, 5, 1)];
    let model = build_model(vec![a, b]);
    let mut engine = engine_for(&model);
    advance_to_tick(&mut engine, 600);
    let p = probe(&engine, 0);
    assert!(
        (p.pitch_bend + 0.5).abs() < 1e-3,
        "B 的 PB=-4096 应为 -0.5: {}",
        p.pitch_bend
    );
    assert!((p.pitch_bend_sensitivity - 24.0).abs() < 1e-3);
    assert_eq!(p.program, 37);
    assert_eq!((p.bank, p.bank_lsb), (5, 1));
    assert_eq!(p.cc[64], 127);

    engine.apply_skip_mask(&[false, false], &[false, true]);
    let p = probe(&engine, 0);
    assert!((p.pitch_bend - 0.5).abs() < 1e-3, "PB 恢复 A");
    assert!(
        (p.pitch_bend_sensitivity - 12.0).abs() < 1e-3,
        "RPN0 恢复 A 的 12 半音: {}",
        p.pitch_bend_sensitivity
    );
    assert_eq!(p.program, 1, "PC 恢复 A");
    assert_eq!((p.bank, p.bank_lsb), (0, 0), "Bank 恢复 A");
    assert_eq!(p.cc[64], 0, "踏板恢复 A 的显式 0");

    // 仅 B 一个来源：旁通后 PB 回中、RPN0 默认 2 半音、PC 0、踏板 0。
    let mut only = cc_track(
        0,
        0,
        vec![
            pb_lane(0, vec![(0, -4096)]),
            rpn_lane(0, 0, vec![(0, 24 * 128)]),
            cc_lane(0, 64, vec![(0, 127)]),
        ],
    );
    only.program_change = vec![pc(0, 37, 5, 1)];
    let model = build_model(vec![only]);
    let mut engine = engine_for(&model);
    advance_to_tick(&mut engine, 100);
    assert_eq!(probe(&engine, 0).program, 37);
    engine.apply_skip_mask(&[false], &[true]);
    let p = probe(&engine, 0);
    assert!(p.pitch_bend.abs() < 1e-3, "无来源 PB 回中心");
    assert!(
        (p.pitch_bend_sensitivity - 2.0).abs() < 1e-3,
        "无来源 RPN0 回默认 2 半音: {}",
        p.pitch_bend_sensitivity
    );
    assert_eq!(p.program, 0, "无来源 PC 回默认 0");
    assert_eq!((p.bank, p.bank_lsb), (0, 0));
    assert_eq!(p.cc[64], 0, "无来源踏板回默认 0");
}

#[test]
fn bypass_nrpn_and_plugin_bridge_restore_consistently() {
    struct Capture {
        seen: Arc<Mutex<Vec<PluginEvent>>>,
    }
    impl InstrumentProcessor for Capture {
        fn process(&mut self, events: &[PluginEvent], _l: &mut [f32], _r: &mut [f32], _pos: u64) {
            self.seen
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .extend_from_slice(events);
        }
        fn into_any(self: Box<Self>) -> Box<dyn std::any::Any + Send> {
            self
        }
    }

    let model = build_model(vec![
        cc_track(
            0,
            0,
            vec![
                cc_lane(0, 11, vec![(0, 100)]),
                nrpn_lane(0, 0x1234, vec![(0, 0.25)]),
            ],
        ),
        cc_track(
            0,
            0,
            vec![
                cc_lane(1, 11, vec![(480, 20)]),
                nrpn_lane(1, 0x1234, vec![(480, 0.75)]),
            ],
        ),
    ]);
    let mut engine = engine_for(&model);
    let dense = engine.channel_layout.dense_for(0) as usize;
    let seen = Arc::new(Mutex::new(Vec::new()));
    let mut source = crate::instrument::InstrumentSource::new();
    source.chain.push(crate::instrument::InstrumentProc {
        slot_id: 1,
        params: Vec::new(),
        processor: Box::new(Capture {
            seen: Arc::clone(&seen),
        }),
    });
    engine.plugins.instruments[dense] = Some(source);
    advance_to_tick(&mut engine, 600);
    seen.lock().unwrap().clear();

    engine.apply_skip_mask(&[false, false], &[false, true]);
    let mut block = vec![0.0f32; 512 * 2];
    engine.render(&mut block);
    let events = seen.lock().unwrap().clone();
    let midi_bytes: Vec<[u8; 3]> = events
        .iter()
        .filter_map(|e| match e {
            PluginEvent::Midi { data, .. } => Some(*data),
            _ => None,
        })
        .collect();
    assert!(
        midi_bytes
            .iter()
            .any(|m| m[0] & 0xF0 == 0xB0 && m[1] == 11 && m[2] == 100),
        "插件乐器应立即收到恢复的 CC11=100: {midi_bytes:?}"
    );
    // NRPN 0x1234 value 0.25 -> CC99=0x24, CC98=0x34, CC6=32, CC38=0。
    assert!(
        midi_bytes
            .iter()
            .any(|m| m[0] & 0xF0 == 0xB0 && m[1] == 99 && m[2] == 0x24)
            && midi_bytes
                .iter()
                .any(|m| m[0] & 0xF0 == 0xB0 && m[1] == 98 && m[2] == 0x34)
            && midi_bytes
                .iter()
                .any(|m| m[0] & 0xF0 == 0xB0 && m[1] == 6 && m[2] == 32),
        "插件桥应立即恢复 NRPN A 的值: {midi_bytes:?}"
    );
    assert!(
        !midi_bytes
            .iter()
            .any(|m| m[0] & 0xF0 == 0xB0 && m[1] == 6 && m[2] == 96),
        "不应残留 B 的 NRPN 0.75（CC6=96）"
    );
}

#[test]
fn bypass_restores_rpn1_rpn2_and_defaults() {
    let fine = |raw: u16| f32::from(raw) / 16383.0;
    let coarse = |raw: u8| f32::from(raw) / 127.0;
    let model = build_model(vec![
        cc_track(
            0,
            0,
            vec![
                rpn_lane(0, 1, vec![(0, 12288)]),
                AutomationLane {
                    target: AutomationTarget::Rpn { parameter: 2 },
                    track: 0,
                    events: vec![ev(0, coarse(70))],
                },
            ],
        ),
        cc_track(
            0,
            0,
            vec![
                rpn_lane(1, 1, vec![(480, 4096)]),
                AutomationLane {
                    target: AutomationTarget::Rpn { parameter: 2 },
                    track: 1,
                    events: vec![ev(480, coarse(60))],
                },
            ],
        ),
    ]);
    let mut engine = engine_for(&model);
    advance_to_tick(&mut engine, 600);
    let p = probe(&engine, 0);
    assert!(
        (p.fine_tune + 50.0).abs() < 1e-3,
        "B fine -50: {}",
        p.fine_tune
    );
    assert!(
        (p.coarse_tune + 4.0).abs() < 1e-3,
        "B coarse -4: {}",
        p.coarse_tune
    );
    engine.apply_skip_mask(&[false, false], &[false, true]);
    let p = probe(&engine, 0);
    assert!(
        (p.fine_tune - 50.0).abs() < 1e-3,
        "A fine +50: {}",
        p.fine_tune
    );
    assert!(
        (p.coarse_tune - 6.0).abs() < 1e-3,
        "A coarse +6: {}",
        p.coarse_tune
    );
    engine.apply_skip_mask(&[false, true], &[false, false]);
    let p = probe(&engine, 0);
    assert!((p.fine_tune + 50.0).abs() < 1e-3);
    assert!((p.coarse_tune + 4.0).abs() < 1e-3);

    // 只有 B：旁通后 RPN1/2 回到默认中心。
    let model = build_model(vec![cc_track(
        0,
        0,
        vec![
            rpn_lane(0, 1, vec![(0, 4096)]),
            AutomationLane {
                target: AutomationTarget::Rpn { parameter: 2 },
                track: 0,
                events: vec![ev(0, coarse(70))],
            },
        ],
    )]);
    let mut engine = engine_for(&model);
    advance_to_tick(&mut engine, 100);
    engine.apply_skip_mask(&[false], &[true]);
    let p = probe(&engine, 0);
    assert!(
        p.fine_tune.abs() < 1e-3,
        "无来源 RPN1 回 0: {}",
        p.fine_tune
    );
    assert!(
        p.coarse_tune.abs() < 1e-3,
        "无来源 RPN2 回 0: {}",
        p.coarse_tune
    );
    let _ = fine;
}

#[test]
fn bypass_does_not_reset_unrelated_state_retrigger_notes_or_clear_other_channel_skip() {
    let a = add_note(
        cc_track(0, 0, vec![cc_lane(0, 11, vec![(0, 100)])]),
        60,
        0,
        960,
    );
    let b = cc_track(0, 0, vec![cc_lane(1, 11, vec![(480, 20)])]);
    let model = build_model_with_track_notes(vec![
        (
            a,
            vec![yinhe_core::NoteEvent {
                id: 0,
                start_tick: 0,
                end_tick: 960,
                key: 60,
                velocity: 100,
            }],
        ),
        (b, Vec::new()),
    ]);
    let mut engine = engine_for(&model);
    advance_to_tick(&mut engine, 600);
    assert_eq!(probe(&engine, 0).cc[11], 20);
    assert_eq!(engine.playback.active_notes.len(), 1, "跨点音符在响");
    // 手工写入一个与旁通无关的 CC1=55，并打点端口 1 的跳过信息。
    let dense = engine.channel_layout.dense_for(0);
    engine
        .synth
        .cpu_synth
        .apply_chase(dense, &[yinhe_synth::ControlEvent::Raw(1, 55.0)]);
    engine.playback.dispatched_skip.cc_mask[16] |= 1u128 << 11;
    engine.playback.dispatched_skip.mark(
        &AudioEvent::Nrpn {
            parameter: 0x1234,
            value: 0.5,
        },
        16,
    );
    engine.playback.dispatched_skip.mark(
        &AudioEvent::Nrpn {
            parameter: 0x5678,
            value: 0.5,
        },
        0,
    );

    let queued_before = engine.synth.cpu_synth.debug_first_event_sample();
    engine.apply_skip_mask(&[false, false], &[false, true]);
    let p = probe(&engine, 0);
    assert_eq!(p.cc[11], 100);
    assert_eq!(p.cc[1], 55, "无关控制器不得被全通道重置");
    assert_eq!(
        engine.playback.active_notes.len(),
        1,
        "lane 旁通不得重触发在响音符"
    );
    assert_eq!(
        engine.synth.cpu_synth.debug_first_event_sample(),
        queued_before,
        "lane 旁通不投递新的 NoteOn 事件"
    );
    assert_eq!(
        engine.playback.dispatched_skip.cc_mask[0] & (1u128 << 11),
        0,
        "受影响通道清理旧 skip"
    );
    assert!(
        !engine.playback.dispatched_skip.nrpn_dispatched(0, 0x5678),
        "受影响通道 NRPN skip 清理"
    );
    assert_ne!(
        engine.playback.dispatched_skip.cc_mask[16] & (1u128 << 11),
        0,
        "其他端口/通道 skip 必须保留"
    );
    assert!(engine.playback.dispatched_skip.nrpn_dispatched(16, 0x1234));
}

#[test]
fn late_async_chase_after_bypass_cannot_overwrite_newer_event() {
    let model = build_model(vec![
        cc_track(0, 0, vec![cc_lane(0, 11, vec![(0, 100)])]),
        cc_track(0, 0, vec![cc_lane(1, 11, vec![(480, 20)])]),
    ]);
    let mut engine = engine_for(&model);
    advance_to_tick(&mut engine, 600);
    let stale = crate::spawn::compute_chase_states_for_test(&model, 600, &[false, false]);
    let before_gen = engine.playback.chase_generation;
    engine.apply_skip_mask(&[false, false], &[false, true]);
    assert_eq!(probe(&engine, 0).cc[11], 100);
    assert_eq!(
        engine.playback.chase_generation,
        before_gen.wrapping_add(1),
        "旁通必须推进 chase 代次，作废旧异步结果"
    );
    // 若旧结果仍被误应用：旁通后的新事件已重新打点，必须挡住旧值 20。
    engine.apply_control_events_to_channel(
        0,
        &[AudioEvent::Cc {
            controller: 11,
            value: 50.0,
        }],
    );
    engine.playback.dispatched_skip.mark(
        &AudioEvent::Cc {
            controller: 11,
            value: 50.0,
        },
        0,
    );
    engine.apply_chase_result(&stale, &[]);
    assert_eq!(probe(&engine, 0).cc[11], 50, "新事件不被旧 chase 覆盖");
}

#[test]
fn bypass_restores_during_pause_and_patches_loop_chase() {
    let model = build_model(vec![
        cc_track(0, 0, vec![cc_lane(0, 11, vec![(0, 100)])]),
        cc_track(0, 0, vec![cc_lane(1, 11, vec![(480, 20)])]),
    ]);
    let mut engine = engine_for(&model);
    // 循环起点 480（B 生效点）；先建立 loop_chase 快照。
    engine.set_loop(true, 480, 960);
    advance_to_tick(&mut engine, 600);
    let loop_states = crate::spawn::compute_chase_states_for_test(
        &model,
        engine.playback.loop_start_tick,
        &engine.playback.skip_track,
    );
    engine.playback.loop_chase = Some(crate::engine::LoopChase {
        generation: engine.playback.chase_generation,
        start_tick: 480,
        states: loop_states,
        plugin_params: Vec::new(),
    });
    assert_eq!(probe(&engine, 0).cc[11], 20);

    // 暂停中旁通 B：立即恢复，恢复播放后保持。
    engine.handle_command(AudioCommand::Pause);
    let before_gen = engine.playback.chase_generation;
    engine.apply_skip_mask(&[false, false], &[false, true]);
    assert_eq!(probe(&engine, 0).cc[11], 100);
    assert_eq!(engine.playback.chase_generation, before_gen.wrapping_add(1));
    assert_eq!(
        engine.playback.loop_chase.as_ref().unwrap().generation,
        engine.playback.chase_generation,
        "同步修补的 loop_chase 继承新代次"
    );
    engine.handle_command(AudioCommand::Resume);
    assert_eq!(probe(&engine, 0).cc[11], 100);

    // 循环回绕立即应用修补后的 loop_chase，而不是旧 B 值。
    engine.rewind_to_loop_start();
    assert_eq!(
        probe(&engine, 0).cc[11],
        100,
        "循环回绕应恢复当前掩码下 A 的 100"
    );

    // 直接 handle_command 也应同步恢复并推进 chase 代次。
    let before = engine.playback.chase_generation;
    engine.handle_command(AudioCommand::SkipTracks {
        skip: vec![false, false],
    });
    assert_eq!(probe(&engine, 0).cc[11], 20);
    assert_ne!(engine.playback.chase_generation, before);
    if let Some(loop_chase) = engine.playback.loop_chase.as_ref() {
        assert_eq!(loop_chase.generation, engine.playback.chase_generation);
    }
}

#[test]
fn bypass_leaves_other_port_untouched_and_clears_only_affected_skip() {
    // 端口 0 与端口 1 同本地通道 0：两个独立全局通道。
    let model = build_model(vec![
        cc_track(0, 0, vec![cc_lane(0, 11, vec![(0, 100)])]),
        cc_track(1, 0, vec![cc_lane(1, 11, vec![(0, 30)])]),
    ]);
    let mut engine = engine_for(&model);
    advance_to_tick(&mut engine, 100);
    assert_eq!(probe(&engine, 0).cc[11], 100);
    assert_eq!(probe(&engine, 16).cc[11], 30);
    // 旁通端口 0：端口 1 同通道状态不受影响。
    engine.apply_skip_mask(&[false, false], &[true, false]);
    assert_eq!(probe(&engine, 0).cc[11], 127, "端口0无来源恢复默认");
    assert_eq!(probe(&engine, 16).cc[11], 30, "端口1不受端口0旁通影响");
    engine.apply_skip_mask(&[true, false], &[false, false]);
    assert_eq!(probe(&engine, 0).cc[11], 100);
}

#[test]
fn bypass_last_timeline_pc_restores_channel_default_instrument() {
    let mut track = cc_track(0, 0, Vec::new());
    track.program_change = vec![pc(480, 56, 5, 1)];
    let mut model = build_model(vec![track]);
    Arc::get_mut(&mut model)
        .expect("unique model")
        .channel_instruments[0] = Some(yinhe_core::ChannelInstrument {
        bank_msb: 3,
        bank_lsb: 2,
        program: 40,
        is_drum: false,
    });
    let mut engine = engine_for(&model);
    advance_to_tick(&mut engine, 600);
    let p = probe(&engine, 0);
    assert_eq!(p.program, 56);
    assert_eq!((p.bank, p.bank_lsb), (5, 1));

    engine.apply_skip_mask(&[false], &[true]);
    let p = probe(&engine, 0);
    assert_eq!(
        p.program, 40,
        "旁通最后一个时间线 PC 后恢复通道默认 Program 40"
    );
    assert_eq!(
        (p.bank, p.bank_lsb),
        (3, 2),
        "旁通最后一个时间线 PC 后恢复通道默认 Bank 3/2"
    );

    engine.apply_skip_mask(&[true], &[false]);
    let p = probe(&engine, 0);
    assert_eq!(p.program, 56, "取消旁通恢复时间线 PC 56");
    assert_eq!((p.bank, p.bank_lsb), (5, 1));
}

#[test]
fn historical_all_notes_or_sound_off_do_not_kill_sustained_note_on_chase() {
    let dir = tempfile::tempdir().expect("tempdir");
    let sf2 = super::audio_correctness::write_test_sf2(dir.path());
    let track = cc_track(
        0,
        0,
        vec![
            cc_lane(0, 120, vec![(100, 0)]),
            cc_lane(0, 123, vec![(110, 0)]),
        ],
    );
    let notes = vec![yinhe_core::NoteEvent {
        id: 0,
        start_tick: 0,
        end_tick: 960,
        key: 60,
        velocity: 100,
    }];
    let model = build_model_with_track_notes(vec![(track, notes)]);
    let mut engine = engine_for(&model);
    engine
        .synth
        .cpu_synth
        .load_dense_soundfonts(0, std::slice::from_ref(&sf2))
        .expect("load test soundfont");
    engine.seek_to(engine.tick_to_sample(480));
    let mut out = vec![0.0f32; 512 * 2];
    engine.render(&mut out);
    assert!(
        engine.synth.cpu_synth.voice_count() > 0,
        "跨点音符应在 seek 后起音"
    );
    let states = crate::spawn::compute_chase_states_for_test(
        &model,
        engine.current_tick(),
        &engine.playback.skip_track,
    );
    let events = states[0]
        .as_ref()
        .expect("state")
        .events_to_send(0, &ChaseSkip::default());
    assert!(
        !events.iter().any(|e| matches!(
            e,
            AudioEvent::Cc { controller, .. }
                if matches!(controller, 120 | 121 | 123 | 96 | 97)
        )),
        "历史瞬时命令不得进入 chase 快照: {events:?}"
    );
    engine.apply_chase_result(&states, &[]);
    engine.render(&mut out);
    assert!(
        engine.synth.cpu_synth.voice_count() > 0,
        "历史 CC120/CC123 不得被 chase 重放误杀在响音符"
    );
}

#[test]
fn bypass_with_nonzero_historical_channel_mode_cc_does_not_kill_sustained_note() {
    let dir = tempfile::tempdir().expect("tempdir");
    let sf2 = super::audio_correctness::write_test_sf2(dir.path());
    // A 轨：CC11=100，且历史上有非零数据字节的 CC120/123（瞬时命令）。
    let a = cc_track(
        0,
        0,
        vec![
            cc_lane(0, 11, vec![(0, 100)]),
            cc_lane(0, 120, vec![(0, 5)]),
            cc_lane(0, 123, vec![(0, 7)]),
        ],
    );
    let a = add_note(a, 60, 10, 960);
    let b = cc_track(0, 0, vec![cc_lane(1, 11, vec![(480, 20)])]);
    let notes_a = a.notes.clone();
    let model = build_model_with_track_notes(vec![(a, notes_a), (b, Vec::new())]);
    let mut engine = engine_for(&model);
    engine
        .synth
        .cpu_synth
        .load_dense_soundfonts(0, std::slice::from_ref(&sf2))
        .expect("load sf2");
    advance_to_tick(&mut engine, 600);
    let mut out = vec![0.0f32; 512 * 2];
    engine.render(&mut out);
    assert!(engine.synth.cpu_synth.voice_count() > 0, "跨点音符在响");
    assert_eq!(probe(&engine, 0).cc[11], 20);
    engine.apply_skip_mask(&[false, false], &[false, true]);
    assert_eq!(probe(&engine, 0).cc[11], 100);
    engine.render(&mut out);
    assert!(
        engine.synth.cpu_synth.voice_count() > 0,
        "旁通差量恢复不得重放历史 CC120/CC123 误杀持续音符"
    );
}

#[test]
fn bypass_plugin_param_lane_restores_remaining_source_synchronously() {
    struct Capture {
        seen: Arc<Mutex<Vec<PluginEvent>>>,
    }
    impl InstrumentProcessor for Capture {
        fn process(&mut self, events: &[PluginEvent], _l: &mut [f32], _r: &mut [f32], _pos: u64) {
            self.seen
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .extend_from_slice(events);
        }
        fn into_any(self: Box<Self>) -> Box<dyn std::any::Any + Send> {
            self
        }
    }
    let param_lane = |track: u16, tick: u32, value: f32| AutomationLane {
        target: AutomationTarget::Param {
            device: yinhe_types::automation::ParamDevice::PluginInstrument { channel: 0, uid: 1 },
            id: 2,
            name: "gain".into(),
        },
        track,
        events: vec![ev(tick, value)],
    };
    let model = build_model(vec![
        cc_track(0, 0, vec![param_lane(0, 0, 0.25)]),
        cc_track(0, 0, vec![param_lane(1, 480, 0.75)]),
    ]);
    let mut engine = engine_for(&model);
    let dense = engine.channel_layout.dense_for(0) as usize;
    let seen = Arc::new(Mutex::new(Vec::new()));
    let mut source = crate::instrument::InstrumentSource::new();
    source.chain.push(crate::instrument::InstrumentProc {
        slot_id: 1,
        params: Vec::new(),
        processor: Box::new(Capture {
            seen: Arc::clone(&seen),
        }),
    });
    engine.plugins.instruments[dense] = Some(source);
    advance_to_tick(&mut engine, 600);
    let mut block = vec![0.0f32; 512 * 2];
    engine.render(&mut block);
    seen.lock().unwrap().clear();

    engine.apply_skip_mask(&[false, false], &[false, true]);
    engine.render(&mut block);
    let events = seen.lock().unwrap().clone();
    assert!(
        events.iter().any(|e| matches!(
            e,
            PluginEvent::ParamValue { param_id: 2, value, .. }
                if (value - 0.25).abs() < 1e-6
        )),
        "旁通后应同步恢复剩余插件参数来源 0.25: {events:?}"
    );
}
