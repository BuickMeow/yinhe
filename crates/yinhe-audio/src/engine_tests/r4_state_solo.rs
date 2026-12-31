//! R4：位置重建（Reset/别名/GS SysEx）与 Solo 分离回归。

use super::*;
use yinhe_core::SysexEvent;
use yinhe_types::{AutomationEvent, AutomationLane, AutomationTarget, SegmentShape};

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
        target: AutomationTarget::CC { controller: cc },
        track,
        events: events
            .into_iter()
            .map(|(tick, v)| ev(tick, f32::from(v) / 127.0))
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

fn cc_track(port: u8, ch: u8) -> TrackData {
    TrackData::new(port, ch)
}

fn build_model(tracks: Vec<TrackData>, sysex: Vec<SysexEvent>) -> Arc<YinModel> {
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
    let per_track_notes: Vec<Vec<NoteEvent>> = tracks.iter().map(|t| t.notes.clone()).collect();
    let mut model = YinModel {
        conductor: Arc::new(conductor),
        tracks: tracks.into_iter().map(Arc::new).collect(),
        meta: ProjectMeta {
            ppq: 480,
            ..ProjectMeta::default()
        },
        sysex_events: sysex,
        ..Default::default()
    };
    model.load_track_notes(per_track_notes);
    model.ensure_sysex_ids();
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
    assert_ne!(dense, u32::MAX, "channel {ch} dense");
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

fn roland_dt1(addr: [u8; 3], value: u8) -> Vec<u8> {
    let sum: u32 = addr.iter().map(|&b| u32::from(b)).sum::<u32>() + u32::from(value);
    let chk = (0x80u32.wrapping_sub(sum & 0x7F)) & 0x7F;
    vec![
        0x41, 0x10, 0x42, 0x12, addr[0], addr[1], addr[2], value, chk as u8, 0xF7,
    ]
}

fn gs_reset() -> Vec<u8> {
    roland_dt1([0x40, 0x00, 0x7F], 0)
}

fn add_note(mut track: TrackData, key: u8, start: u32, end: u32) -> TrackData {
    track.notes.push(NoteEvent {
        id: 0,
        start_tick: start,
        end_tick: end,
        key,
        velocity: 100,
    });
    track
}

#[test]
fn solo_masks_preserve_control_timeline_and_restore_notes() {
    let mut a = add_note(cc_track(0, 0), 60, 0, 4000);
    a.automation_lanes = vec![cc_lane(0, 11, vec![(0, 100)])];
    let mut b = add_note(cc_track(0, 0), 64, 0, 4000);
    b.automation_lanes = vec![cc_lane(1, 11, vec![(100, 20)])];
    let model = build_model(vec![a, b], Vec::new());
    let mut engine = engine_for(&model);
    advance_to_tick(&mut engine, 200);
    assert_eq!(probe(&engine, 0).cc[11], 20, "B 后写生效");
    assert_eq!(engine.playback.active_notes.len(), 2, "两轨跨点音符在响");
    let generation = engine.playback.chase_generation;

    // Solo A：control_skip 不变，只把 B 的音符隔离；控制时间线继续执行。
    engine.apply_track_masks(
        &[false, false],
        &[false, false],
        &[false, false],
        &[false, true],
    );
    assert_eq!(engine.playback.active_notes.len(), 1, "B 被隔离立即停音");
    assert_eq!(
        probe(&engine, 0).cc[11],
        20,
        "Solo 不撤销其他轨对共享通道的控制"
    );
    advance_to_tick(&mut engine, 400);
    assert_eq!(probe(&engine, 0).cc[11], 20);
    assert!(engine.playback.active_notes.iter().all(|n| n.0.track == 0));
    assert_eq!(
        engine.playback.chase_generation, generation,
        "只改音符掩码不失效控制状态"
    );

    // 退出 Solo：B 的跨点音符恢复，控制状态不重置。
    engine.apply_track_masks(
        &[false, false],
        &[false, true],
        &[false, false],
        &[false, false],
    );
    assert_eq!(
        engine.playback.active_notes.len(),
        2,
        "退出 Solo 恢复 B 跨点音符"
    );
    assert_eq!(
        probe(&engine, 0).cc[11],
        20,
        "退出 Solo 后控制值仍为 B 的 20"
    );
    assert_eq!(engine.playback.chase_generation, generation);
}

#[test]
fn solo_exit_restores_manual_mute_combination() {
    let mut a = add_note(cc_track(0, 0), 60, 0, 4000);
    a.automation_lanes = vec![cc_lane(0, 11, vec![(0, 100)])];
    let mut b = add_note(cc_track(0, 0), 64, 0, 4000);
    b.automation_lanes = vec![cc_lane(1, 11, vec![(100, 20)])];
    let mut c = add_note(cc_track(0, 1), 67, 0, 4000);
    c.automation_lanes = vec![cc_lane(2, 74, vec![(0, 50)])];
    let model = build_model(vec![a, b, c], Vec::new());
    let mut engine = engine_for(&model);
    let muted = [false, true, false];
    engine.apply_track_masks(&[false; 3], &[false; 3], &muted, &muted);
    advance_to_tick(&mut engine, 200);
    assert_eq!(probe(&engine, 0).cc[11], 100, "手动静音 B 后控制停在 A");
    assert_eq!(engine.playback.active_notes.len(), 2, "A/C 发声，B 静音");

    // 手动静音 B 的同时 Solo A：控制掩码保持 muted，只隔离其他轨音符。
    let solo_notes = [false, true, true];
    engine.apply_track_masks(&muted, &muted, &muted, &solo_notes);
    assert_eq!(engine.playback.active_notes.len(), 1, "Solo 只留 A");
    assert!(engine.playback.active_notes.iter().all(|n| n.0.track == 0));
    assert_eq!(probe(&engine, 0).cc[11], 100);

    // 退出 Solo：恢复手动静音 B（A/C 可听，B 仍静音），不把 B 的手动静音清掉。
    engine.apply_track_masks(&muted, &solo_notes, &muted, &muted);
    assert_eq!(engine.playback.active_notes.len(), 2);
    assert!(engine.playback.active_notes.iter().all(|n| n.0.track != 1));
}

#[test]
fn reset_boundary_and_cc121_scope_drives_bypass_restore() {
    for (name, reset_event) in [
        (
            "gs_reset",
            SysexEvent {
                tick: 50,
                track: 0,
                status: 0xF0,
                data: gs_reset(),
                id: 0,
            },
        ),
        (
            "cc121",
            SysexEvent {
                tick: u32::MAX,
                track: 0,
                status: 0xF0,
                data: Vec::new(),
                id: 0,
            },
        ),
    ] {
        let mut setup = cc_track(0, 0);
        let mut events = Vec::new();
        if name == "cc121" {
            setup.automation_lanes = vec![cc_lane(0, 121, vec![(50, 0)])];
            events = Vec::new();
        } else {
            events.push(reset_event);
        }
        let mut a = cc_track(0, 0);
        a.automation_lanes = vec![cc_lane(1, 74, vec![(0, 90)])];
        let mut b = cc_track(0, 0);
        b.automation_lanes = vec![cc_lane(2, 74, vec![(100, 20)])];
        let model = build_model(vec![setup, a, b], events);
        let mut engine = engine_for(&model);
        advance_to_tick(&mut engine, 200);
        assert_eq!(probe(&engine, 0).cc[74], 20, "{name}: B 后写 20");
        // 旁通 B：有效状态为 reset 之后、B 之前 → 默认 64，绝不能越过 Reset 取 A 的 90。
        engine.apply_skip_mask(&[false, false, false], &[false, false, true]);
        assert_eq!(
            probe(&engine, 0).cc[74],
            64,
            "{name}: 旁通 B 应恢复 Reset 后的有效初值 64 而不是 90"
        );
        engine.apply_skip_mask(&[false, false, true], &[false, false, false]);
        assert_eq!(probe(&engine, 0).cc[74], 20, "{name}: 取消旁通恢复 B=20");
        // 只旁通 A：reset 已清掉 A，B 仍 20，状态不应变化。
        engine.apply_skip_mask(&[false, false, false], &[false, true, false]);
        assert_eq!(
            probe(&engine, 0).cc[74],
            20,
            "{name}: 旁通 reset 前的 A 不影响结果"
        );
    }
}

#[test]
fn cc74_and_nrpn_alias_share_effective_target_in_both_orders() {
    let alias_value = (20u16 * 128) as f32 / 16383.0;
    for (name, first, second) in [
        (
            "cc_then_nrpn",
            cc_lane(0, 74, vec![(0, 90)]),
            nrpn_lane(1, 0x00A0, vec![(100, alias_value)]),
        ),
        (
            "nrpn_then_cc",
            nrpn_lane(0, 0x00A0, vec![(0, alias_value)]),
            cc_lane(1, 74, vec![(100, 90)]),
        ),
    ] {
        let mut a = cc_track(0, 0);
        a.automation_lanes = vec![first];
        let mut b = cc_track(0, 0);
        b.automation_lanes = vec![second];
        let model = build_model(vec![a, b], Vec::new());
        let mut engine = engine_for(&model);
        advance_to_tick(&mut engine, 200);
        let expect_both = if name == "cc_then_nrpn" { 20 } else { 90 };
        assert_eq!(probe(&engine, 0).cc[74], expect_both, "{name}: 后写生效");
        engine.apply_skip_mask(&[false, false], &[false, true]);
        let expect_first = if name == "cc_then_nrpn" { 90 } else { 20 };
        assert_eq!(
            probe(&engine, 0).cc[74],
            expect_first,
            "{name}: 旁通乙应恢复甲的有效目标值"
        );
        engine.apply_skip_mask(&[false, true], &[false, false]);
        assert_eq!(
            probe(&engine, 0).cc[74],
            expect_both,
            "{name}: 取消旁通恢复后写"
        );
    }

    // 只有 NRPN 别名来源：消失时恢复 CC74 的有效初值 64，不能盲发 NRPN 0。
    let mut only = cc_track(0, 0);
    only.automation_lanes = vec![nrpn_lane(0, 0x00A0, vec![(0, alias_value)])];
    let model = build_model(vec![only], Vec::new());
    let mut engine = engine_for(&model);
    advance_to_tick(&mut engine, 100);
    assert_eq!(probe(&engine, 0).cc[74], 20);
    engine.apply_skip_mask(&[false], &[true]);
    assert_eq!(probe(&engine, 0).cc[74], 64, "别名消失恢复 CC74 默认 64");
}

#[test]
fn device_reset_port_isolation_and_bypass_recompute() {
    let setup = {
        let mut t = cc_track(0, 0);
        t.name = "Setup".into();
        t
    };
    let mut a = cc_track(0, 0);
    a.automation_lanes = vec![cc_lane(1, 74, vec![(0, 90)])];
    let mut b = cc_track(0, 0);
    b.automation_lanes = vec![cc_lane(2, 74, vec![(100, 20)])];
    let mut p1 = cc_track(1, 0);
    p1.automation_lanes = vec![cc_lane(3, 74, vec![(0, 30)])];
    let sysex = vec![SysexEvent {
        tick: 50,
        track: 0,
        status: 0xF0,
        data: gs_reset(),
        id: 0,
    }];
    let model = build_model(vec![setup, a, b, p1], sysex);
    let mut engine = engine_for(&model);
    advance_to_tick(&mut engine, 200);
    assert_eq!(probe(&engine, 0).cc[74], 20, "端口0 after reset+B");
    assert_eq!(
        probe(&engine, 16).cc[74],
        30,
        "端口1 同号通道不受端口0 Reset 影响"
    );
    engine.apply_skip_mask(&[false, false, false, false], &[false, false, true, false]);
    assert_eq!(
        probe(&engine, 0).cc[74],
        64,
        "端口0 B 旁通恢复 reset 后初值"
    );
    assert_eq!(probe(&engine, 16).cc[74], 30, "端口1 不受端口0 旁通影响");
    engine.apply_skip_mask(&[false, false, true, false], &[false, false, false, false]);
    assert_eq!(probe(&engine, 0).cc[74], 20);
}

#[test]
fn chase_with_device_reset_and_gs_program_matches_continuous_playback() {
    let setup = cc_track(0, 0);
    let mut lead = cc_track(0, 0);
    lead.automation_lanes = vec![cc_lane(1, 74, vec![(0, 90), (100, 20)])];
    lead.program_change = vec![PcEvent {
        tick: 0,
        program: 5,
        bank_msb: 0,
        bank_lsb: 0,
    }];
    let sysex = vec![
        SysexEvent {
            tick: 50,
            track: 0,
            status: 0xF0,
            data: gs_reset(),
            id: 0,
        },
        SysexEvent {
            tick: 80,
            track: 0,
            status: 0xF0,
            // GS Part Program on CH1 (x=1) → global ch0 program 16
            data: roland_dt1([0x40, 0x11, 0x02], 16),
            id: 0,
        },
    ];
    let model = build_model(vec![setup, lead], sysex);
    let reference = engine_for(&model);
    let mut out = vec![0.0f32; 512 * 2];

    for target_tick in [0u32, 49, 50, 51, 79, 80, 81, 99, 100, 101, 150] {
        let target_sample = reference.tick_to_sample(target_tick);
        let mut probe_engine = engine_for(&model);
        probe_engine.seek_to(target_sample);
        assert_eq!(probe_engine.current_tick(), target_tick);
        let chase = crate::spawn::compute_chase_states_for_test(
            &model,
            probe_engine.current_tick(),
            &probe_engine.playback.skip_track,
        );
        probe_engine.apply_chase_result(&chase, &[]);
        // 连续播放到同一样本之后（target_sample 至少再推进 1 帧消费同 tick 事件）。
        let mut cont = engine_for(&model);
        let ref_sample = target_sample.max(1) + 1;
        while cont.sample_position() < ref_sample {
            let n = ((ref_sample - cont.sample_position()) as usize).min(512);
            cont.render(&mut out[..n * 2]);
        }
        let want = probe(&cont, 0);
        let got = probe(&probe_engine, 0);
        assert_eq!(got.program, want.program, "tick {target_tick}: program");
        assert_eq!(got.cc[74], want.cc[74], "tick {target_tick}: cc74");
        assert_eq!(
            (got.bank, got.bank_lsb),
            (want.bank, want.bank_lsb),
            "tick {target_tick}: bank"
        );
    }
}

/// 本地样本：波隙漂浮 A07（port0→global ch7，模型轨 index10）首音前后的
/// 控制状态在 Solo 切换/退出后保持不变，且与连续播放/跳转 chase 一致。
#[test]
#[ignore = "需要本地波隙漂浮 MIDI 文件"]
fn boxi_floating_a07_solo_restore_keeps_automation_state() {
    let path = std::env::var("YINHE_TEST_BOXI_MIDI").unwrap_or_else(|_| {
        "/Users/jieneng/Downloads/波隙漂浮（MIDI）/JINGYAN&灵社幻声 - 波隙漂浮.mid".into()
    });
    let Ok(model) = yinhe_midi::parse_path(&path) else {
        return;
    };
    let model = Arc::new(model);
    // 按真实路由找 A07：port0、源通道7（global 7）且有音符。
    let track_idx = model
        .tracks
        .iter()
        .position(|t| t.kind == yinhe_core::TrackKind::Midi && t.midi_target_channel() == Some(7))
        .expect("A07 track");
    let global_ch = 7usize;
    let dense = crate::spawn::channels_for_model(&model).dense_for(global_ch);
    let first_tick = model
        .notes
        .iter()
        .flat_map(|bucket| bucket.iter())
        .filter(|n| n.track as usize == track_idx)
        .map(|n| n.start_tick)
        .min()
        .expect("A07 notes");
    assert_eq!(first_tick, 251_520, "A07 首音 tick");

    let mut engine = engine_for(&model);
    let target_tick = first_tick + 32;
    let target_sample = engine.tick_to_sample(target_tick);
    engine.seek_to(target_sample);
    let chase = crate::spawn::compute_chase_states_for_test(
        &model,
        engine.current_tick(),
        &engine.playback.skip_track,
    );
    engine.apply_chase_result(&chase, &[]);
    let mut out = vec![0.0f32; 512 * 2];
    for _ in 0..4 {
        engine.render(&mut out);
    }
    let probed = engine
        .synth
        .cpu_synth
        .debug_channel_probe(dense)
        .expect("probe");
    let before = (
        probed.cc[74],
        probed.cc[91],
        probed.cc[73],
        probed.cc[11],
        probed.program,
    );

    // Solo A07：只隔离其他轨音符，A07 所在通道控制状态不变。
    let n = model.tracks.len();
    let mut control = vec![false; n];
    let notes_muted = vec![false; n];
    control[track_idx] = false;
    let mut solo_notes = vec![true; n];
    solo_notes[track_idx] = false;
    engine.apply_track_masks(&control, &notes_muted, &control, &solo_notes);
    engine.render(&mut out);
    let p = engine
        .synth
        .cpu_synth
        .debug_channel_probe(dense)
        .expect("probe");
    assert_eq!(
        (p.cc[74], p.cc[91], p.cc[73], p.cc[11], p.program),
        before,
        "Solo A07 不得丢失自动化/设备控制状态"
    );
    // 退出 Solo：恢复所有轨音符；控制时间线从未被跳过，状态仍一致。
    engine.apply_track_masks(&control, &solo_notes, &control, &notes_muted);
    engine.render(&mut out);
    let p = engine
        .synth
        .cpu_synth
        .debug_channel_probe(dense)
        .expect("probe");
    assert_eq!(
        (p.cc[74], p.cc[91], p.cc[73], p.cc[11], p.program),
        before,
        "退出 Solo 后 A07 控制状态应保持不变"
    );
    assert_eq!(probed.cc[74], 127, "A07 首音附近 CC74=127");
    assert_eq!(probed.cc[91], 127);
    assert_eq!(probed.cc[73], 72);
    assert_eq!(probed.cc[11], 56);
}
