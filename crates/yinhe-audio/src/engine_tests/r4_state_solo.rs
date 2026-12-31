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

/// 读取本地波隙漂浮样本；ignored 样本用例缺文件必须失败，不得静默通过。
fn boxi_floating_model() -> Arc<YinModel> {
    let path = std::env::var("YINHE_TEST_BOXI_MIDI").unwrap_or_else(|_| {
        "/Users/jieneng/Downloads/波隙漂浮（MIDI）/JINGYAN&灵社幻声 - 波隙漂浮.mid".into()
    });
    let model = yinhe_midi::parse_path(&path)
        .unwrap_or_else(|e| panic!("缺少或无法解析波隙漂浮样本 {path}: {e}"));
    Arc::new(model)
}

/// 按 global channel + 源轨索引核对样本身份（A07=ch6/track9，A08=ch7/track10）。
fn boxi_channel_fixture(
    model: &Arc<YinModel>,
    global_ch: usize,
    expected_track: usize,
) -> (usize, u32) {
    let has_notes = |track_idx: usize| {
        model
            .notes
            .iter()
            .flat_map(|bucket| bucket.iter())
            .any(|n| n.track as usize == track_idx)
    };
    let track_idx = model
        .tracks
        .iter()
        .enumerate()
        .find(|(i, t)| {
            t.kind == yinhe_core::TrackKind::Midi
                && t.midi_target_channel() == Some(global_ch as u8)
                && has_notes(*i)
        })
        .map(|(i, _)| i)
        .unwrap_or_else(|| panic!("找不到 global_ch={global_ch} 的有音符轨"));
    assert_eq!(track_idx, expected_track, "源轨索引必须与界面标签一致");
    assert_eq!(
        model.tracks[track_idx].global_channel(),
        global_ch as u8,
        "global channel"
    );
    let first_tick = model
        .notes
        .iter()
        .flat_map(|bucket| bucket.iter())
        .filter(|n| n.track as usize == track_idx)
        .map(|n| n.start_tick)
        .min()
        .expect("有音符轨首音");
    assert_eq!(first_tick, 251_520, "首音 tick");
    (track_idx, first_tick)
}

/// 比较 A07 关键控制状态（全部 CC/cc_set、Program/Bank、PB/调音）。
fn assert_boxi_state_eq(
    got: &yinhe_synth::ChannelProbe,
    want: &yinhe_synth::ChannelProbe,
    ctx: &str,
) {
    assert_eq!(got.program, want.program, "{ctx}: program");
    assert_eq!(
        (got.bank, got.bank_lsb),
        (want.bank, want.bank_lsb),
        "{ctx}: bank"
    );
    assert_eq!(got.cc, want.cc, "{ctx}: cc[128]");
    assert_eq!(got.cc_set, want.cc_set, "{ctx}: cc_set");
    assert!(
        (got.pitch_bend - want.pitch_bend).abs() < 1e-4,
        "{ctx}: pitch_bend {} vs {}",
        got.pitch_bend,
        want.pitch_bend
    );
    assert!(
        (got.pitch_bend_sensitivity - want.pitch_bend_sensitivity).abs() < 1e-4,
        "{ctx}: pitch_bend_sensitivity {} vs {}",
        got.pitch_bend_sensitivity,
        want.pitch_bend_sensitivity
    );
    assert!(
        (got.fine_tune - want.fine_tune).abs() < 0.1,
        "{ctx}: fine_tune {} vs {}",
        got.fine_tune,
        want.fine_tune
    );
    assert!(
        (got.coarse_tune - want.coarse_tune).abs() < 1e-4,
        "{ctx}: coarse_tune {} vs {}",
        got.coarse_tune,
        want.coarse_tune
    );
}

/// 单台 AudioEngine 栈体积较大；测试里需要多台时用独立栈帧装箱，避免 debug
/// 测试线程 2MB 栈同时驻留多份引擎临时量导致栈溢出。
#[inline(never)]
fn boxed_engine(model: &Arc<YinModel>) -> Box<AudioEngine> {
    Box::new(engine_for(model))
}

fn render_to_sample(engine: &mut AudioEngine, target: u64) {
    let mut out = vec![0.0f32; 512 * 2];
    while engine.sample_position() < target {
        let frames = ((target - engine.sample_position()) as usize).min(512);
        engine.render(&mut out[..frames * 2]);
    }
}

/// 固定推进 `frames` 帧（允许跨越循环回绕，不要求绝对 sample 单调递增）。
fn render_frames(engine: &mut AudioEngine, mut frames: u64) {
    let mut out = vec![0.0f32; 512 * 2];
    while frames > 0 {
        let n = (frames as usize).min(512);
        engine.render(&mut out[..n * 2]);
        frames -= n as u64;
    }
}

/// Solo 恢复回归（A07/A08 分离）：global channel 与源轨索引参数化。
fn run_boxi_solo_restore(
    model: &Arc<YinModel>,
    global_ch: usize,
    expected_track: usize,
    expected_pb: f32,
    label: &str,
) {
    let (track_idx, first_tick) = boxi_channel_fixture(model, global_ch, expected_track);
    let dense = crate::spawn::channels_for_model(model).dense_for(global_ch);
    let mut engine = engine_for(model);
    let target_tick = first_tick + 32;
    let target_sample = engine.tick_to_sample(target_tick);
    engine.seek_to(target_sample);
    let chase = crate::spawn::compute_chase_states_for_test(
        model,
        engine.current_tick(),
        &engine.playback.skip_track,
    );
    engine.apply_chase_result(&chase, &[]);
    let mut out = vec![0.0f32; 512 * 2];
    for _ in 0..4 {
        engine.render(&mut out);
    }
    let before = engine
        .synth
        .cpu_synth
        .debug_channel_probe(dense)
        .expect("probe");
    assert_eq!(before.cc[74], 127, "{label}: 首音附近 CC74=127");
    assert_eq!(before.cc[91], 127, "{label}: 首音附近 CC91=127");
    assert_eq!(before.cc[73], 72, "{label}: 首音附近 CC73=72");
    assert_eq!(before.cc[11], 56, "{label}: 首音附近 CC11=56");
    assert!(
        (before.pitch_bend - expected_pb).abs() < 1e-4,
        "{label}: 首音同 tick 的 PB={} 应为 {expected_pb}",
        before.pitch_bend
    );

    let n = model.tracks.len();
    let control = vec![false; n];
    let notes_muted = vec![false; n];
    let mut solo_notes = vec![true; n];
    solo_notes[track_idx] = false;
    engine.apply_track_masks(&control, &notes_muted, &control, &solo_notes);
    engine.render(&mut out);
    let p = engine
        .synth
        .cpu_synth
        .debug_channel_probe(dense)
        .expect("probe");
    assert_boxi_state_eq(&p, &before, &format!("{label}: Solo 保持控制状态"));
    engine.apply_track_masks(&control, &solo_notes, &control, &notes_muted);
    engine.render(&mut out);
    let p = engine
        .synth
        .cpu_synth
        .debug_channel_probe(dense)
        .expect("probe");
    assert_boxi_state_eq(&p, &before, &format!("{label}: 退出 Solo 保持控制状态"));
}

/// A08（global ch7、源轨 10）首音附近 PB=max；保留原有回归。
#[test]
#[ignore = "需要本地波隙漂浮 MIDI 文件"]
fn boxi_floating_a08_solo_restore_keeps_automation_state() {
    let model = boxi_floating_model();
    run_boxi_solo_restore(&model, 7, 10, (16383.0 - 8192.0) / 8192.0, "A08");
}

/// A07（global ch6、源轨 9；界面标签 A07）首音附近 PB=center。
#[test]
#[ignore = "需要本地波隙漂浮 MIDI 文件"]
fn boxi_floating_a07_solo_restore_keeps_automation_state() {
    let model = boxi_floating_model();
    run_boxi_solo_restore(&model, 6, 9, 0.0, "A07");
}

/// 连续播放/跳转 chase/Solo 进入与取消/手动静音组合/循环回绕/离线导出模式
/// 对同一通道控制状态的一致性回归（A07/A08 参数化）。
fn run_boxi_channel_modes(
    model: &Arc<YinModel>,
    global_ch: usize,
    expected_track: usize,
    expected_pb: f32,
    label: &str,
) {
    let (track_idx, first_tick) = boxi_channel_fixture(model, global_ch, expected_track);
    let tick_to_sample = |tick: u32| {
        crate::audio_model::tick_to_sample(
            tick,
            &model.tempo_map.tempo_segments,
            model.tempo_map.ticks_per_beat,
            SR as f64,
        )
    };
    let t_before = first_tick - 120;
    let t_onset = first_tick + 32;
    let t_sustain = first_tick + 120;
    let t_later = first_tick + 480;
    let sect = |tick: u32| tick_to_sample(tick) + 2048;
    let a07_count = |engine: &AudioEngine| {
        engine
            .playback
            .active_notes
            .iter()
            .filter(|n| n.0.track as usize == track_idx)
            .count()
    };

    // 1) 连续播放基准：首音前、首音后、持续发声、后一段。
    // 每台 AudioEngine 体积较大：按块创建并及时释放，避免测试线程栈同时驻留多台引擎。
    let (
        ref_before,
        ref_onset,
        ref_onset_active,
        ref_onset_track,
        ref_sustain,
        ref_sustain_active,
        ref_sustain_track,
        ref_later,
        ref_later_active,
    ) = {
        let mut reference = boxed_engine(model);
        render_to_sample(&mut reference, sect(t_before));
        let ref_before = probe(&reference, global_ch);
        render_to_sample(&mut reference, sect(t_onset));
        let ref_onset = probe(&reference, global_ch);
        let ref_onset_active = reference.playback.active_notes.len();
        let ref_onset_track = a07_count(&reference);
        assert!(ref_onset_track > 0, "{label}: 首音后目标轨应在响");
        assert_eq!(ref_onset.cc[74], 127, "{label}: 首音附近 CC74=127");
        assert_eq!(ref_onset.cc[91], 127, "{label}: 首音附近 CC91=127");
        assert_eq!(ref_onset.cc[73], 72, "{label}: 首音附近 CC73=72");
        assert_eq!(ref_onset.cc[11], 56, "{label}: 首音附近 CC11=56");
        assert!(
            (ref_onset.pitch_bend - expected_pb).abs() < 1e-4,
            "{label}: PB={} 应为 {expected_pb}",
            ref_onset.pitch_bend
        );
        render_to_sample(&mut reference, sect(t_sustain));
        let ref_sustain = probe(&reference, global_ch);
        let ref_sustain_active = reference.playback.active_notes.len();
        let ref_sustain_track = a07_count(&reference);
        assert!(ref_sustain_track > 0, "{label}: 持续段目标轨应在响");
        render_to_sample(&mut reference, sect(t_later));
        let ref_later = probe(&reference, global_ch);
        let ref_later_active = reference.playback.active_notes.len();
        (
            ref_before,
            ref_onset,
            ref_onset_active,
            ref_onset_track,
            ref_sustain,
            ref_sustain_active,
            ref_sustain_track,
            ref_later,
            ref_later_active,
        )
    };

    // 2) 跳转 + chase（模拟 worker 异步返回后应用）。
    for (where_, tick, want) in [
        ("before", t_before, &ref_before),
        ("onset", t_onset, &ref_onset),
        ("sustain", t_sustain, &ref_sustain),
        ("later", t_later, &ref_later),
    ] {
        let mut seek = engine_for(model);
        let sample = tick_to_sample(tick);
        seek.seek_to(sample);
        let chase = crate::spawn::compute_chase_states_for_test(
            model,
            seek.current_tick(),
            &seek.playback.skip_track,
        );
        seek.apply_chase_result(&chase, &[]);
        render_to_sample(&mut seek, sect(tick));
        let got = probe(&seek, global_ch);
        assert_boxi_state_eq(&got, want, &format!("{label}: seek {where_}"));
    }

    let n = model.tracks.len();
    let control = vec![false; n];
    let notes_muted = vec![false; n];
    let mut solo_notes = vec![true; n];
    solo_notes[track_idx] = false;

    // 3) 开头即 Solo：整段只保留目标轨音符，控制时间线/状态与连续播放一致；
    //    持续段取消 Solo 后其他轨跨点音符恢复，后续状态仍一致。
    {
        let mut from_start = boxed_engine(model);
        from_start.apply_track_masks(&control, &notes_muted, &control, &solo_notes);
        render_to_sample(&mut from_start, sect(t_onset));
        assert_boxi_state_eq(
            &probe(&from_start, global_ch),
            &ref_onset,
            &format!("{label}: solo from start onset"),
        );
        assert_eq!(
            from_start.playback.active_notes.len(),
            ref_onset_track,
            "{label}: 开头 Solo 仅目标轨音符"
        );
        assert!(
            from_start
                .playback
                .active_notes
                .iter()
                .all(|n| n.0.track as usize == track_idx)
        );
        render_to_sample(&mut from_start, sect(t_sustain));
        assert_boxi_state_eq(
            &probe(&from_start, global_ch),
            &ref_sustain,
            &format!("{label}: solo from start sustain"),
        );
        assert_eq!(
            from_start.playback.active_notes.len(),
            ref_sustain_track,
            "{label}: 持续段 Solo 目标轨音符数不变"
        );
        // 取消独奏：恢复所有轨音符与跨点音符。
        from_start.apply_track_masks(&control, &solo_notes, &control, &notes_muted);
        render_to_sample(&mut from_start, sect(t_later));
        assert_boxi_state_eq(
            &probe(&from_start, global_ch),
            &ref_later,
            &format!("{label}: cancel solo later"),
        );
        assert_eq!(
            from_start.playback.active_notes.len(),
            ref_later_active,
            "{label}: 取消独奏后跨点音符集合恢复"
        );
    }

    // 4) 首音前 Solo、首音后退出：目标轨持续发声，控制状态不变，退出恢复。
    {
        let mut around_onset = boxed_engine(model);
        render_to_sample(&mut around_onset, tick_to_sample(t_before));
        around_onset.apply_track_masks(&control, &notes_muted, &control, &solo_notes);
        let solo_until = tick_to_sample(first_tick + 16);
        render_to_sample(&mut around_onset, solo_until);
        assert!(
            around_onset
                .playback
                .active_notes
                .iter()
                .all(|n| n.0.track as usize == track_idx),
            "{label}: 首音附近 Solo 播放中只应保留目标轨"
        );
        assert!(a07_count(&around_onset) > 0, "{label}: 首音后目标轨应发声");
        around_onset.apply_track_masks(&control, &solo_notes, &control, &notes_muted);
        render_to_sample(&mut around_onset, sect(t_onset));
        assert_boxi_state_eq(
            &probe(&around_onset, global_ch),
            &ref_onset,
            &format!("{label}: solo before onset restore"),
        );
        assert_eq!(
            around_onset.playback.active_notes.len(),
            ref_onset_active,
            "{label}: 首音后退出 Solo 恢复跨点音符集合"
        );
    }

    // 5) 持续发声时 Solo 进入/取消：目标轨在响音符不中断，控制状态不变。
    {
        let mut sustained = boxed_engine(model);
        render_to_sample(&mut sustained, sect(t_sustain));
        let before_toggle_track = a07_count(&sustained);
        assert_eq!(before_toggle_track, ref_sustain_track);
        sustained.apply_track_masks(&control, &notes_muted, &control, &solo_notes);
        assert_eq!(
            a07_count(&sustained),
            before_toggle_track,
            "{label}: 持续段 Solo 不得杀目标轨在响音符"
        );
        assert_boxi_state_eq(
            &probe(&sustained, global_ch),
            &ref_sustain,
            &format!("{label}: sustained solo"),
        );
        sustained.apply_track_masks(&control, &solo_notes, &control, &notes_muted);
        assert_eq!(
            sustained.playback.active_notes.len(),
            ref_sustain_active,
            "{label}: 持续段取消 Solo 恢复音符集合"
        );
        assert_boxi_state_eq(
            &probe(&sustained, global_ch),
            &ref_sustain,
            &format!("{label}: sustained cancel solo"),
        );
    }

    // 6) 手动静音组合：另一轨手动静音 + Solo 目标轨，退出 Solo 保留手动静音。
    let other_track = (0..n)
        .find(|&i| i != track_idx && model.tracks[i].kind == yinhe_core::TrackKind::Midi)
        .expect("另一 MIDI 轨");
    let mut manual_control = vec![false; n];
    let mut manual_notes = vec![false; n];
    manual_control[other_track] = true;
    manual_notes[other_track] = true;
    let mut manual_soloed = boxed_engine(model);
    manual_soloed.apply_track_masks(&control, &notes_muted, &manual_control, &manual_notes);
    render_to_sample(&mut manual_soloed, tick_to_sample(t_before));
    manual_soloed.apply_track_masks(&manual_control, &manual_notes, &manual_control, &solo_notes);
    render_to_sample(&mut manual_soloed, sect(t_onset));
    assert_boxi_state_eq(
        &probe(&manual_soloed, global_ch),
        &ref_onset,
        &format!("{label}: manual mute + solo"),
    );
    assert!(
        manual_soloed
            .playback
            .active_notes
            .iter()
            .all(|n| n.0.track as usize == track_idx)
    );
    manual_soloed.apply_track_masks(&manual_control, &solo_notes, &manual_control, &manual_notes);
    render_to_sample(&mut manual_soloed, sect(t_sustain));
    assert!(
        manual_soloed
            .playback
            .active_notes
            .iter()
            .all(|n| n.0.track as usize != other_track),
        "{label}: 退出 Solo 后手动静音轨仍不应发声"
    );
    assert_boxi_state_eq(
        &probe(&manual_soloed, global_ch),
        &ref_sustain,
        &format!("{label}: manual mute restored after solo"),
    );
    drop(manual_soloed);

    // 7) 循环回绕：第一圈 Solo 再退出，第二圈到首音附近状态仍一致。
    let loop_start_tick = first_tick - 120;
    let loop_end_tick = first_tick + 240;
    {
        let loop_start_sample = tick_to_sample(loop_start_tick);
        let loop_end_sample = tick_to_sample(loop_end_tick);
        let loop_states =
            crate::spawn::compute_chase_states_for_test(model, loop_start_tick, &control);
        let mut looped = boxed_engine(model);
        looped.seek_to(loop_start_sample);
        looped.apply_chase_result(&loop_states, &[]);
        looped.set_loop(true, loop_start_tick, loop_end_tick);
        looped.playback.loop_chase = Some(crate::engine::LoopChase {
            generation: looped.playback.chase_generation,
            start_tick: loop_start_tick,
            states: loop_states,
            plugin_params: Vec::new(),
        });
        render_to_sample(&mut looped, tick_to_sample(first_tick + 16));
        looped.apply_track_masks(&control, &notes_muted, &control, &solo_notes);
        render_to_sample(&mut looped, tick_to_sample(first_tick + 64));
        looped.apply_track_masks(&control, &solo_notes, &control, &notes_muted);
        let to_wrap = loop_end_sample + 1 - looped.sample_position();
        render_frames(&mut looped, to_wrap);
        assert!(
            looped.sample_position() > loop_start_sample
                && looped.sample_position() < loop_start_sample + 2048,
            "{label}: 循环回绕后应位于第二圈起点附近：pos={} start={loop_start_sample}",
            looped.sample_position()
        );
        render_to_sample(&mut looped, sect(t_onset));
        assert_boxi_state_eq(
            &probe(&looped, global_ch),
            &ref_onset,
            &format!("{label}: loop second lap after solo restore"),
        );
    }
    // 8) 离线导出模式忽略走带循环，连续渲染到同一位置状态一致。
    {
        let mut offline = boxed_engine(model);
        offline.export.export_mode = true;
        offline.playback.playing = false;
        offline.set_loop(true, loop_start_tick, loop_end_tick);
        offline.seek_to(0);
        offline.playback.playing = true;
        render_to_sample(&mut offline, sect(t_onset));
        assert_boxi_state_eq(
            &probe(&offline, global_ch),
            &ref_onset,
            &format!("{label}: offline export mode"),
        );
    }

    eprintln!(
        "[boxi-modes] {label} track={track_idx} global_ch={global_ch} first_tick={first_tick} pb={:.4} cc74={} cc91={} cc73={} cc11={} ok",
        ref_onset.pitch_bend,
        ref_onset.cc[74],
        ref_onset.cc[91],
        ref_onset.cc[73],
        ref_onset.cc[11]
    );
}

#[test]
#[ignore = "需要本地波隙漂浮 MIDI 文件"]
fn boxi_floating_a08_play_solo_seek_loop_modes_agree() {
    let model = boxi_floating_model();
    run_boxi_channel_modes(&model, 7, 10, (16383.0 - 8192.0) / 8192.0, "A08");
}

#[test]
#[ignore = "需要本地波隙漂浮 MIDI 文件"]
fn boxi_floating_a07_play_solo_seek_loop_modes_agree() {
    let model = boxi_floating_model();
    run_boxi_channel_modes(&model, 6, 9, 0.0, "A07");
}

/// 本地样本：从真实 A07 Document 的 GUI 独奏/取消（solo_track_overrides +
/// compute_*_skip_mask）生成 TrackMasks 交界给 AudioEngine，验证与连续播放一致。
#[test]
#[ignore = "需要本地波隙漂浮 MIDI 文件"]
fn boxi_floating_a07_ui_document_masks_handoff_to_engine() {
    let path = std::env::var("YINHE_TEST_BOXI_MIDI").unwrap_or_else(|_| {
        "/Users/jieneng/Downloads/波隙漂浮（MIDI）/JINGYAN&灵社幻声 - 波隙漂浮.mid".into()
    });
    let parsed = yinhe_midi::parse_path(&path)
        .unwrap_or_else(|e| panic!("缺少或无法解析波隙漂浮样本 {path}: {e}"));
    let mut doc = Document::from_model(
        "boxi.mid",
        parsed,
        yinhe_editor_core::QuantizePreset::Fraction(1, 4),
        yinhe_editor_core::QuantizePreset::Fraction(1, 16),
        Default::default(),
        Default::default(),
        None,
    )
    .expect("construct A07 document");
    let model = Arc::clone(&doc.data.model);
    let (track_idx, first_tick) = boxi_channel_fixture(&model, 6, 9);
    let ui_label = format!("A{:02}", (6 & 0x0F) + 1);
    assert_eq!(ui_label, "A07", "界面标签 A07 应与 global channel 6 一致");
    assert_eq!(model.tracks[track_idx].port, 0);
    assert_eq!(model.tracks[track_idx].channel, 6);
    let tick_to_sample = |tick: u32| {
        crate::audio_model::tick_to_sample(
            tick,
            &model.tempo_map.tempo_segments,
            model.tempo_map.ticks_per_beat,
            SR as f64,
        )
    };
    let t_before = first_tick - 120;
    let t_onset = first_tick + 32;
    let t_sustain = first_tick + 120;
    let sect = |tick: u32| tick_to_sample(tick) + 2048;

    // 连续播放基准（无独奏/无静音）。
    let (ref_onset, ref_active) = {
        let mut reference = engine_for(&model);
        render_to_sample(&mut reference, sect(t_onset));
        let ref_onset = probe(&reference, 6);
        let ref_active = reference.playback.active_notes.len();
        (ref_onset, ref_active)
    };

    // 模拟图层面板右键 A07 喇叭：只改 Document overrides，再按 UI→音频
    // 交接路径计算 TrackMasks 并送入引擎（与 audio_sync::sync_skip_tracks 同源）。
    let mut engine = engine_for(&model);
    render_to_sample(&mut engine, tick_to_sample(t_before));
    assert!(yinhe_editor_core::document::solo_track_overrides(
        &mut doc.edit.track_overrides,
        &model.tracks,
        track_idx
    ));
    let masks = crate::spawn::TrackMasks {
        control_skip: doc.compute_control_skip_mask(),
        note_skip: doc.compute_note_skip_mask(),
    };
    assert!(masks.control_skip.iter().all(|&s| !s), "独奏不旁通控制");
    assert!(!masks.note_skip[track_idx], "A07 音符可听");
    assert!(
        masks
            .note_skip
            .iter()
            .enumerate()
            .all(|(i, &skip)| i == track_idx || skip),
        "其他轨音符应隔离"
    );
    let n = masks.control_skip.len();
    let zero = vec![false; n];
    engine.apply_track_masks(&zero, &zero, &masks.control_skip, &masks.note_skip);
    render_to_sample(&mut engine, tick_to_sample(first_tick + 16));
    assert!(!engine.playback.active_notes.is_empty());
    assert!(
        engine
            .playback
            .active_notes
            .iter()
            .all(|n| n.0.track as usize == track_idx)
    );
    assert_boxi_state_eq(&probe(&engine, 6), &ref_onset, "A07 UI solo state");

    // 再次右键取消独奏：退出后控制/音符掩码回到共同基础，状态与连续播放一致。
    assert!(yinhe_editor_core::document::solo_track_overrides(
        &mut doc.edit.track_overrides,
        &model.tracks,
        track_idx
    ));
    let restored = crate::spawn::TrackMasks {
        control_skip: doc.compute_control_skip_mask(),
        note_skip: doc.compute_note_skip_mask(),
    };
    assert!(restored.control_skip.iter().all(|&s| !s));
    assert!(restored.note_skip.iter().all(|&s| !s));
    engine.apply_track_masks(
        &masks.control_skip,
        &masks.note_skip,
        &restored.control_skip,
        &restored.note_skip,
    );
    render_to_sample(&mut engine, sect(t_onset));
    assert_boxi_state_eq(&probe(&engine, 6), &ref_onset, "A07 UI cancel solo");
    assert_eq!(engine.playback.active_notes.len(), ref_active);

    // 手动静音 + 独奏组合：静音另一轨后 Solo A07，退出 Solo 仍保留手动静音。
    let other = (0..n)
        .find(|&i| i != track_idx && model.tracks[i].kind == yinhe_core::TrackKind::Midi)
        .expect("another MIDI track");
    doc.edit.track_overrides[other].muted = true;
    let manual = crate::spawn::TrackMasks {
        control_skip: doc.compute_control_skip_mask(),
        note_skip: doc.compute_note_skip_mask(),
    };
    assert!(manual.control_skip[other] && manual.note_skip[other]);
    engine.apply_track_masks(
        &restored.control_skip,
        &restored.note_skip,
        &manual.control_skip,
        &manual.note_skip,
    );
    assert!(yinhe_editor_core::document::solo_track_overrides(
        &mut doc.edit.track_overrides,
        &model.tracks,
        track_idx
    ));
    let mute_solo = crate::spawn::TrackMasks {
        control_skip: doc.compute_control_skip_mask(),
        note_skip: doc.compute_note_skip_mask(),
    };
    assert!(mute_solo.control_skip[other], "手动静音仍旁通其控制");
    assert!(!mute_solo.note_skip[track_idx]);
    assert!(mute_solo.note_skip[other]);
    engine.apply_track_masks(
        &manual.control_skip,
        &manual.note_skip,
        &mute_solo.control_skip,
        &mute_solo.note_skip,
    );
    render_to_sample(&mut engine, sect(t_sustain));
    assert!(
        engine
            .playback
            .active_notes
            .iter()
            .all(|n| n.0.track as usize == track_idx),
        "手动静音 + Solo 只应保留 A07"
    );
    assert!(yinhe_editor_core::document::solo_track_overrides(
        &mut doc.edit.track_overrides,
        &model.tracks,
        track_idx
    ));
    let after_mute_exit = crate::spawn::TrackMasks {
        control_skip: doc.compute_control_skip_mask(),
        note_skip: doc.compute_note_skip_mask(),
    };
    assert!(
        after_mute_exit.control_skip[other],
        "退出 Solo 保留手动静音控制掩码"
    );
    assert!(
        after_mute_exit.note_skip[other],
        "退出 Solo 保留手动静音音符掩码"
    );
    assert!(!after_mute_exit.note_skip[track_idx]);
    engine.apply_track_masks(
        &mute_solo.control_skip,
        &mute_solo.note_skip,
        &after_mute_exit.control_skip,
        &after_mute_exit.note_skip,
    );
    assert!(
        engine
            .playback
            .active_notes
            .iter()
            .all(|n| n.0.track as usize != other),
        "退出 Solo 后被手动静音的轨不发声"
    );
    eprintln!("[a07-ui-handoff] doc_track={track_idx} global_ch=6 label=A07 masks_ok");
}
