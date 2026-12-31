//! Chase 状态同步回归：以连续播放为基准，覆盖跳转边界、延迟返回、
//! 队列压缩与静音恢复。

use super::*;

/// 120 BPM / PPQ480 / 48kHz：1 tick = 50 sample，便于精确构造边界。
const SR: u32 = 48_000;

/// 覆盖一次跳转所需关注的事件 tick：RPN0/RPN2/PB/CC7/PC 都在 480 与 960。
const EVENT_TICKS: [u32; 2] = [480, 960];

fn sync_model(pad_notes: usize) -> YinModel {
    let conductor = ConductorData {
        tempo: AutomationLane {
            target: AutomationTarget::Tempo,
            track: 0,
            events: vec![AutomationEvent {
                id: 0,
                tick: 0,
                value: 120.0,
                shape: SegmentShape::Step,
            }],
        },
        time_sig: Vec::new(),
        key_sig: Vec::new(),
        markers: Vec::new(),
        lyrics: Vec::new(),
        chord: Vec::new(),
    };
    let lane = |target: AutomationTarget, events: Vec<(u32, f32)>| AutomationLane {
        target,
        track: 0,
        events: events
            .into_iter()
            .map(|(tick, value)| AutomationEvent {
                id: 0,
                tick,
                value,
                shape: SegmentShape::Step,
            })
            .collect(),
    };
    let mut t = TrackData::new(0, 0);
    t.automation_lanes = vec![
        lane(
            AutomationTarget::CC { controller: 7 },
            vec![(0, 100.0 / 127.0), (480, 80.0 / 127.0), (960, 40.0 / 127.0)],
        ),
        lane(
            AutomationTarget::CC { controller: 10 },
            vec![(0, 64.0 / 127.0), (480, 32.0 / 127.0)],
        ),
        lane(
            AutomationTarget::Rpn { parameter: 0 },
            vec![
                (0, 256.0 / 16383.0),
                (480, (12u16 << 7) as f32 / 16383.0),
                (960, (24u16 << 7) as f32 / 16383.0),
            ],
        ),
        lane(
            AutomationTarget::Rpn { parameter: 1 },
            vec![(480, 0.5), (960, 0.5)],
        ),
        lane(
            AutomationTarget::Rpn { parameter: 2 },
            vec![(0, 64.0 / 127.0), (480, 88.0 / 127.0), (960, 60.0 / 127.0)],
        ),
        lane(
            AutomationTarget::PitchBend,
            vec![
                (0, 8192.0 / 16383.0),
                (480, 12288.0 / 16383.0),
                (960, 4096.0 / 16383.0),
            ],
        ),
    ];
    t.program_change = vec![
        PcEvent {
            tick: 0,
            program: 1,
            bank_msb: 0,
            bank_lsb: 0,
        },
        PcEvent {
            tick: 480,
            program: 37,
            bank_msb: 5,
            bank_lsb: 1,
        },
        PcEvent {
            tick: 960,
            program: 42,
            bank_msb: 8,
            bank_lsb: 0,
        },
    ];
    let mut notes = vec![NoteEvent {
        start_tick: 0,
        end_tick: 10_000,
        key: 60,
        velocity: 100,
        id: 0,
    }];
    // 队列压缩触发：同一 tick 放入超过 CpuSynth 4096 事件压缩阈值的 NoteOn。
    for i in 0..pad_notes {
        notes.push(NoteEvent {
            start_tick: 480,
            end_tick: 10_000,
            key: 60,
            velocity: 1 + (i % 126) as u8,
            id: 0,
        });
    }
    let mut model = YinModel {
        conductor: Arc::new(conductor),
        tracks: vec![Arc::new(t)],
        meta: ProjectMeta {
            ppq: 480,
            ..ProjectMeta::default()
        },
        ..Default::default()
    };
    model.load_track_notes(vec![notes]);
    model.rebuild();
    model
}

fn new_engine(model: &Arc<YinModel>) -> AudioEngine {
    let layout = crate::spawn::channels_for_model(model);
    let mut engine = AudioEngine::new(SR, layout);
    engine.handle_command(AudioCommand::LoadModel {
        model: Arc::clone(model),
    });
    engine.playback.playing = true;
    engine
}

fn advance_continuous(engine: &mut AudioEngine, sample: u64) {
    let mut out = vec![0.0f32; 512 * 2];
    while engine.sample_position() < sample {
        let frames = ((sample - engine.sample_position()) as usize).min(512);
        engine.render(&mut out[..frames * 2]);
    }
}

fn probe_channel(engine: &AudioEngine, ch: usize) -> Option<yinhe_synth::ChannelProbe> {
    let dense = engine.channel_layout.dense_for(ch);
    if dense == u32::MAX {
        return None;
    }
    engine.synth.cpu_synth.debug_channel_probe(dense)
}

fn assert_probe_matches(
    got: &yinhe_synth::ChannelProbe,
    want: &yinhe_synth::ChannelProbe,
    ctx: &str,
) {
    assert!(
        (got.pitch_bend - want.pitch_bend).abs() < 1e-4,
        "{ctx}: pitch_bend {} vs {}",
        got.pitch_bend,
        want.pitch_bend
    );
    assert!(
        (got.pitch_bend_sensitivity - want.pitch_bend_sensitivity).abs() < 1e-4,
        "{ctx}: pbs {} vs {}",
        got.pitch_bend_sensitivity,
        want.pitch_bend_sensitivity
    );
    assert!(
        (got.fine_tune - want.fine_tune).abs() < 0.1,
        "{ctx}: fine {} vs {}",
        got.fine_tune,
        want.fine_tune
    );
    assert!(
        (got.coarse_tune - want.coarse_tune).abs() < 1e-4,
        "{ctx}: coarse {} vs {}",
        got.coarse_tune,
        want.coarse_tune
    );
    assert!(
        (got.pitch_multiplier - want.pitch_multiplier).abs() < 1e-4,
        "{ctx}: pitch_multiplier {} vs {}",
        got.pitch_multiplier,
        want.pitch_multiplier
    );
    assert_eq!(got.program, want.program, "{ctx}: program");
    assert_eq!(
        (got.bank, got.bank_lsb),
        (want.bank, want.bank_lsb),
        "{ctx}: bank"
    );
    // 线协议暂存寄存器（Data Entry CC6/38 与选择器 CC98..101）允许因默认 RPN 不重发而不同：
    // 调音参数已在上方按精确数值断言，裸 CC6/38 发送前也有 RPN Null 保护，不依赖这些暂存值。
    for cc in 0..128usize {
        if matches!(cc, 6 | 38 | 98..=101) {
            continue;
        }
        assert_eq!(got.cc[cc], want.cc[cc], "{ctx}: cc{cc}");
    }
}

fn assert_engines_match(got: &AudioEngine, want: &AudioEngine, ctx: &str) {
    for ch in 0..256usize {
        if got.channel_layout.dense_for(ch) == u32::MAX {
            continue;
        }
        match (probe_channel(got, ch), probe_channel(want, ch)) {
            (Some(g), Some(w)) => assert_probe_matches(&g, &w, &format!("{ctx} CH{}", ch + 1)),
            (None, None) => {}
            _ => panic!("{ctx} CH{}: 通道存在性不一致", ch + 1),
        }
    }
}

/// 跳转边界 × 异步延迟 × 队列压缩：跳转并完成状态恢复后的 CpuSynth
/// 通道状态（CC/PB/RPN0-2/Bank/Program/选择器/最终音高倍率）必须与连续
/// 播放到同一样本位置一致。
#[test]
fn chase_seek_matches_continuous_playback_across_boundaries() {
    let block = 512usize;
    for pad_notes in [0usize, 4200] {
        let model = Arc::new(sync_model(pad_notes));
        for event_tick in EVENT_TICKS {
            for target_tick in [event_tick - 1, event_tick, event_tick + 1] {
                for delay_blocks in [0usize, 1, 16] {
                    let ctx =
                        format!("pad={pad_notes} target={target_tick} delay_blocks={delay_blocks}");
                    let mut seek = new_engine(&model);
                    let target_sample = seek.tick_to_sample(target_tick);
                    seek.seek_to(target_sample);
                    assert_eq!(seek.current_tick(), target_tick, "{ctx}: seek 反查 tick");
                    // worker 异步 chase：在延迟期间继续渲染实时事件。
                    let chase = crate::spawn::compute_chase_states_for_test(
                        &model,
                        seek.current_tick(),
                        &seek.playback.skip_track,
                    );
                    let mut out = vec![0.0f32; block * 2];
                    for _ in 0..delay_blocks {
                        seek.render(&mut out);
                    }
                    seek.apply_chase_result(&chase, &[]);
                    // delay=0 时 seek 位置恰为事件 sample：连续播放要再推进 1 帧
                    // 才消费该 sample 的事件（seek 的 chase 已按 tick 目标包含它）。
                    let ref_sample = seek.sample_position().max(target_sample + 1);

                    let mut reference = new_engine(&model);
                    advance_continuous(&mut reference, ref_sample);
                    assert_engines_match(&seek, &reference, &ctx);
                }
            }
        }
    }
}

/// 静音恢复：seek 时轨道被 mute → 事件不 dispatch 也不打点；unmute 后
/// 重新 chase 必须恢复 CC/RPN/Bank/Program，且不依赖任何强制 M/S 模拟。
#[test]
fn chase_unmute_restores_automation_state() {
    let model = Arc::new(sync_model(0));
    let block = 512usize;
    let mut seek = new_engine(&model);
    seek.playback.skip_track = vec![true];
    let target_tick = EVENT_TICKS[0];
    seek.seek_to(seek.tick_to_sample(target_tick));
    let mut out = vec![0.0f32; block * 2];
    seek.render(&mut out);
    // mute 期间被越过的事件未 dispatch，不应打点。
    assert!(
        seek.chase_skip().cc_mask[0] == 0,
        "mute 期间不得打点已跳过的控制器"
    );
    let muted = crate::spawn::compute_chase_states_for_test(
        &model,
        seek.current_tick(),
        &seek.playback.skip_track,
    );
    let muted_state = muted[0].as_ref().expect("整轨 mute 时通道有效状态为默认值");
    assert_eq!(muted_state.volume, 127, "无剩余来源时恢复默认音量");
    assert_eq!(muted_state.expression, 127, "无剩余来源时恢复默认表情");
    seek.apply_chase_result(&muted, &[]);

    // unmute：与 renderer 的 apply_skip_tracks 同路径，再发一次 chase。
    let old = seek.playback.skip_track.clone();
    let new = vec![false];
    seek.apply_skip_mask(&old, &new);
    let chase = crate::spawn::compute_chase_states_for_test(
        &model,
        seek.current_tick(),
        &seek.playback.skip_track,
    );
    seek.apply_chase_result(&chase, &[]);
    let end_sample = seek.sample_position();

    let mut reference = new_engine(&model);
    advance_continuous(&mut reference, end_sample);
    assert_engines_match(&seek, &reference, "unmute restore");
    let probe = probe_channel(&seek, 0).expect("CH1 probe");
    assert_eq!(probe.program, 37, "unmute 后应恢复 tick480 的 Program");
    assert_eq!((probe.bank, probe.bank_lsb), (5, 1), "unmute 后应恢复 Bank");
    assert!(
        (probe.coarse_tune - 24.0).abs() < 1e-4,
        "unmute 后应恢复 RPN2 粗调 +24: {}",
        probe.coarse_tune
    );
}

/// 真实文件回归（本地 MIDI）：第 123/124 小节关键 tick 的跳转+延迟返回
/// 必须与连续播放一致。旧实现（队列压缩丢 ChaseSkip 记录 + 异步覆盖实时
/// RPN）会在此失败。
#[test]
#[ignore = "需要本地 MIDI 文件"]
fn real_midi_bar124_chase_matches_continuous_playback() {
    let path = "/Users/jieneng/Downloads/BotB 60184 Kot and A64 - ~ GENERAL SERUM ~.mid";
    let parsed = yinhe_midi::parse_path(path)
        .unwrap_or_else(|e| panic!("缺少或无法解析 GENERAL SERUM 样本 {path}: {e}"));
    let model = Arc::new(parsed);
    let layout = crate::spawn::channels_for_model(&model);
    let mut continuous = AudioEngine::new(SR, layout.clone());
    continuous.handle_command(AudioCommand::LoadModel {
        model: Arc::clone(&model),
    });
    continuous.playback.playing = true;

    let targets = [234_479u32, 234_480, 234_481, 235_920, 235_921, 236_400];
    let delays = [1usize, 16];
    let block = 512usize;
    let mut cases: Vec<(u32, usize, u64)> = Vec::new();
    for tick in targets {
        for delay in delays {
            let sample = continuous.tick_to_sample(tick) + (delay * block) as u64;
            cases.push((tick, delay, sample));
        }
    }
    cases.sort_by_key(|c| c.2);
    let mut reference_probes: Vec<Vec<Option<yinhe_synth::ChannelProbe>>> =
        Vec::with_capacity(cases.len());
    for &(_, _, sample) in &cases {
        advance_continuous(&mut continuous, sample);
        reference_probes.push((0..16).map(|ch| probe_channel(&continuous, ch)).collect());
    }
    for (i, &(tick, delay, _sample)) in cases.iter().enumerate() {
        let mut seek = AudioEngine::new(SR, layout.clone());
        seek.handle_command(AudioCommand::LoadModel {
            model: Arc::clone(&model),
        });
        seek.playback.playing = true;
        seek.seek_to(seek.tick_to_sample(tick));
        assert_eq!(seek.current_tick(), tick, "seek tick {tick}");
        let chase = crate::spawn::compute_chase_states_for_test(
            &model,
            seek.current_tick(),
            &seek.playback.skip_track,
        );
        let mut out = vec![0.0f32; block * 2];
        for _ in 0..delay {
            seek.render(&mut out);
        }
        seek.apply_chase_result(&chase, &[]);
        for (ch, want) in reference_probes[i].iter().enumerate() {
            let got = probe_channel(&seek, ch);
            match (&got, want) {
                (Some(g), Some(w)) => assert_probe_matches(
                    g,
                    w,
                    &format!("real tick={tick} delay={delay} CH{}", ch + 1),
                ),
                (None, None) => {}
                _ => panic!(
                    "real tick={tick} delay={delay} CH{} 通道存在性不一致",
                    ch + 1
                ),
            }
        }
    }
}

/// RPN/NRPN 线协议解释统一后：同一串原始 CC 直接喂音源，与导入成 RPN lane 再
/// 经 chase 快照恢复进音源，最终调音参数（PBS/Fine/Coarse）必须完全一致。
#[test]
fn raw_cc_direct_vs_lane_roundtrip_tuning_equivalence() {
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
    // (tick, cc, value) 序列：覆盖无选择器 CC6、RPN0 LSB、RPN2 7-bit 后 CC38、
    // CC38 先于 CC6、Null 选择后的普通 CC6、NRPN 切换后回到 RPN0。
    let seq: [(u32, u8, u8); 20] = [
        (0, 6, 99),
        (120, 101, 0),
        (120, 100, 0),
        (120, 6, 5),
        (120, 38, 50),
        (240, 101, 0),
        (240, 100, 2),
        (240, 6, 76),
        (240, 38, 90),
        (360, 101, 0),
        (360, 100, 1),
        (360, 38, 10),
        (360, 6, 96),
        (480, 101, 127),
        (480, 100, 127),
        (480, 6, 20),
        (600, 99, 0),
        (600, 98, 0),
        (600, 6, 10),
        (720, 101, 0),
    ];
    let mut seq_full: Vec<(u32, u8, u8)> = seq.to_vec();
    seq_full.extend([(720, 100, 0), (720, 6, 24), (720, 38, 0)]);
    // 再补一组原始 CC 以覆盖完整序列长度
    let seq_final = seq_full;

    let mut body = vec![0x00, 0xFF, 0x51, 0x03, 0x07, 0xA1, 0x20];
    let mut last_tick = 0u32;
    for &(tick, cc, val) in &seq_final {
        body.extend(vlq(tick - last_tick));
        body.extend([0xB0, cc, val]);
        last_tick = tick;
    }
    body.extend([0x00, 0xFF, 0x2F, 0x00]);
    let mut smf = b"MThd".to_vec();
    smf.extend(6u32.to_be_bytes());
    smf.extend(0u16.to_be_bytes());
    smf.extend(1u16.to_be_bytes());
    smf.extend(480u16.to_be_bytes());
    smf.extend(b"MTrk");
    smf.extend((body.len() as u32).to_be_bytes());
    smf.extend(body);

    // 路径 A：原始 CC 直播音源状态机。
    let mut direct_synth = yinhe_synth::CpuSynth::new(SR);
    let direct_ccs: Vec<yinhe_synth::ControlEvent> = seq_final
        .iter()
        .map(|&(_, cc, v)| yinhe_synth::ControlEvent::Raw(cc, f32::from(v)))
        .collect();
    direct_synth.apply_chase(0, &direct_ccs);
    let direct = direct_synth.debug_channel_probe(0).expect("direct probe");

    // 路径 B：导入成工程 lane，再经 chase 快照恢复到 AudioEngine 的音源。
    let model = std::sync::Arc::new(yinhe_midi::parse_bytes(&smf).expect("parse synthetic smf"));
    let layout = crate::spawn::channels_for_model(&model);
    let dense = layout.dense_for(0);
    let mut engine = AudioEngine::new(SR, layout);
    engine.handle_command(AudioCommand::LoadModel {
        model: std::sync::Arc::clone(&model),
    });
    let chase =
        crate::spawn::compute_chase_states_for_test(&model, 800, &engine.playback.skip_track);
    engine.apply_chase_result(&chase, &[]);
    let via_lane = engine
        .synth
        .cpu_synth
        .debug_channel_probe(dense)
        .expect("lane probe");

    assert!((direct.pitch_bend_sensitivity - 24.0).abs() < 1e-4);
    assert!((direct.coarse_tune - 12.0).abs() < 1e-4);
    assert!(
        (via_lane.pitch_bend_sensitivity - direct.pitch_bend_sensitivity).abs() < 1e-4,
        "lane chase PBS {} vs direct CC PBS {}",
        via_lane.pitch_bend_sensitivity,
        direct.pitch_bend_sensitivity
    );
    assert!(
        (via_lane.coarse_tune - direct.coarse_tune).abs() < 1e-4,
        "lane chase coarse {} vs direct coarse {}",
        via_lane.coarse_tune,
        direct.coarse_tune
    );
    assert!(
        (via_lane.fine_tune - direct.fine_tune).abs() < 0.05,
        "lane chase fine {} vs direct fine {}",
        via_lane.fine_tune,
        direct.fine_tune
    );
}
