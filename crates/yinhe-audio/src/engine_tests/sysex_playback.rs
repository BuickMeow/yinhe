//! SysEx 播放游标、seek 状态重放与 mute 跳过回归。

use super::*;
use yinhe_core::SysexEvent;

#[test]
fn sysex_playback_cursor_seek_and_mute() {
    let mut track = TrackData::new(0, 0);
    track.automation_lanes = Vec::new();
    let mut model = YinModel {
        tracks: vec![Arc::new(track)],
        meta: ProjectMeta {
            ppq: 480,
            default_bpm: 120.0,
            ..ProjectMeta::default()
        },
        ..Default::default()
    };
    model.load_track_notes(vec![vec![NoteEvent {
        start_tick: 0,
        end_tick: 2000,
        key: 60,
        velocity: 100,
        id: 0,
    }]]);
    // tick 0: GM System On；tick 240：GS Reset；tick 480：未知私有 SysEx
    model.sysex_events = vec![
        SysexEvent {
            tick: 0,
            track: 0,
            status: 0xF0,
            data: vec![0x7E, 0x7F, 0x09, 0x01, 0xF7],
            id: 0,
        },
        SysexEvent {
            tick: 240,
            track: 0,
            status: 0xF0,
            data: vec![0x41, 0x10, 0x42, 0x12, 0x40, 0x00, 0x7F, 0x00, 0x41, 0xF7],
            id: 0,
        },
        SysexEvent {
            tick: 480,
            track: 0,
            status: 0xF0,
            data: vec![0x55, 0x66, 0xF7],
            id: 0,
        },
    ];
    model.rebuild();

    let layout = crate::spawn::channels_for_model(&model);
    let model = Arc::new(model);
    let mut engine = AudioEngine::new(48_000, layout);
    engine.handle_command(AudioCommand::LoadModel {
        model: Arc::clone(&model),
    });
    engine.playback.playing = true;
    let mut out = vec![0.0f32; 512 * 2];

    // 播放到 tick 120（< 240）：只消费 tick 0 的 GM On
    let target_120 = engine.tick_to_sample(120);
    while engine.sample_position() < target_120 + 1024 {
        engine.render(&mut out);
    }
    assert_eq!(
        engine.playback.sysex_cursor, 1,
        "tick<240 应只消费 1 条 SysEx"
    );
    assert_eq!(
        engine.playback.device_state.mode(0),
        crate::midi_device::DeviceMode::Gm
    );

    // 播放到 tick 300（跨过 240 GS Reset）：模式切到 Gs，sysex_cursor=2
    let target_300 = engine.tick_to_sample(300);
    while engine.sample_position() < target_300 + 1024 {
        engine.render(&mut out);
    }
    assert_eq!(engine.playback.sysex_cursor, 2);
    assert_eq!(
        engine.playback.device_state.mode(0),
        crate::midi_device::DeviceMode::Gs
    );

    // seek 回 tick 120（Reset 之前）：游标回退且设备状态重放为 Gm
    engine.seek_to(engine.tick_to_sample(120));
    assert_eq!(engine.current_tick(), 120);
    assert_eq!(
        engine.playback.sysex_cursor, 1,
        "seek 后游标对齐到 tick<120 前缀"
    );
    assert_eq!(
        engine.playback.device_state.mode(0),
        crate::midi_device::DeviceMode::Gm,
        "seek 重放不得携带 seek 后的 GS Reset 状态"
    );

    // seek 到 tick 500（全部 SysEx 之后）：游标=3 且状态为 Gs，继续渲染不重复消费
    engine.seek_to(engine.tick_to_sample(500));
    assert_eq!(engine.playback.sysex_cursor, 3);
    assert_eq!(
        engine.playback.device_state.mode(0),
        crate::midi_device::DeviceMode::Gs
    );
    engine.render(&mut out);
    assert_eq!(engine.playback.sysex_cursor, 3);

    // mute 该轨：seek 回 0 再播过 240，被 mute 轨的 SysEx 不触发
    engine.playback.skip_track = vec![true];
    engine.seek_to(0);
    assert_eq!(engine.playback.sysex_cursor, 0);
    while engine.sample_position() < engine.tick_to_sample(300) + 512 {
        engine.render(&mut out);
    }
    assert_eq!(
        engine.playback.sysex_cursor, 2,
        "播放到 tick 300 时游标推进前 2 条（内容因 mute 跳过）"
    );
    assert_eq!(
        engine.playback.device_state.mode(0),
        crate::midi_device::DeviceMode::Gm,
        "mute 轨的 GS Reset 不应生效"
    );
}

fn make_roland_dt1(addr: [u8; 3], value: u8) -> Vec<u8> {
    let sum: u32 = addr.iter().map(|&b| u32::from(b)).sum::<u32>() + u32::from(value);
    let chk = (0x80u32.wrapping_sub(sum & 0x7F)) & 0x7F;
    vec![
        0x41, 0x10, 0x42, 0x12, addr[0], addr[1], addr[2], value, chk as u8, 0xF7,
    ]
}

/// 通用（非特定曲目）GS Rhythm Part 验证：任意通道（CH3）可设为鼓组、默认鼓组
/// CH10 可被显式关闭为旋律、CH11 可设为 Map 2；seek 前后状态随 SysEx 时间线正确重建，
/// GM System On 复位回默认。直接断言音源层各通道 bank 值。
#[test]
fn gs_rhythm_part_multi_channel_state_and_seek() {
    let tracks = vec![
        Arc::new(TrackData::new(0, 2)),  // CH3
        Arc::new(TrackData::new(0, 9)),  // CH10
        Arc::new(TrackData::new(0, 10)), // CH11
    ];
    let mut model = YinModel {
        tracks,
        meta: ProjectMeta {
            ppq: 480,
            default_bpm: 120.0,
            ..ProjectMeta::default()
        },
        ..Default::default()
    };
    model.load_track_notes(vec![
        vec![NoteEvent {
            start_tick: 0,
            end_tick: 4000,
            key: 60,
            velocity: 100,
            id: 0,
        }],
        vec![NoteEvent {
            start_tick: 0,
            end_tick: 4000,
            key: 36,
            velocity: 100,
            id: 0,
        }],
        vec![NoteEvent {
            start_tick: 0,
            end_tick: 4000,
            key: 38,
            velocity: 100,
            id: 0,
        }],
    ]);
    model.sysex_events = vec![
        SysexEvent {
            tick: 0,
            track: 0,
            status: 0xF0,
            data: vec![0x7E, 0x7F, 0x09, 0x01, 0xF7],
            id: 0,
        },
        // x=2 → CH3 (index 2) Map 1
        SysexEvent {
            tick: 10,
            track: 0,
            status: 0xF0,
            data: make_roland_dt1([0x40, 0x13, 0x15], 1),
            id: 0,
        },
        // x=0 → CH10 (index 9) Off（关闭默认鼓组）
        SysexEvent {
            tick: 20,
            track: 0,
            status: 0xF0,
            data: make_roland_dt1([0x40, 0x10, 0x15], 0),
            id: 0,
        },
        // x=A → CH11 (index 10) Map 2
        SysexEvent {
            tick: 30,
            track: 0,
            status: 0xF0,
            data: make_roland_dt1([0x40, 0x1A, 0x15], 2),
            id: 0,
        },
    ];
    model.rebuild();
    let model = Arc::new(model);
    let layout = crate::spawn::channels_for_model(&model);
    let mut engine = AudioEngine::new(48_000, layout.clone());
    engine.handle_command(AudioCommand::LoadModel {
        model: Arc::clone(&model),
    });
    engine.playback.playing = true;
    let mut out = vec![0.0f32; 512 * 2];

    let bank_of = |engine: &AudioEngine, ch: usize| -> Option<u8> {
        let dense = layout.dense_for(ch);
        if dense == u32::MAX {
            None
        } else {
            engine
                .synth
                .cpu_synth
                .debug_channel_probe(dense)
                .map(|p| p.bank)
        }
    };
    // 精确渲染到 tick 对应的 sample（不额外越过 tick，避免跨过相邻 SysEx 配置点）
    let mut advance_to_tick = |engine: &mut AudioEngine, tick: u32| {
        let target = engine.tick_to_sample(tick);
        while engine.sample_position() < target {
            let remain = (target - engine.sample_position()) as usize;
            let frames = remain.min(512);
            engine.render(&mut out[..frames * 2]);
        }
    };

    advance_to_tick(&mut engine, 40);
    assert_eq!(
        bank_of(&engine, 2),
        Some(128),
        "CH3 被 GS SysEx 设为 Map 1 后应为鼓组 bank 128"
    );
    assert_eq!(
        bank_of(&engine, 9),
        Some(0),
        "CH10 被显式 Off 后应退出默认鼓组回到旋律 bank"
    );
    assert_eq!(
        bank_of(&engine, 10),
        Some(128),
        "CH11 被设为 Map 2 后应为鼓组 bank 128"
    );

    // seek 到 tick 5（各声部声明之前）：回到 GM 默认
    engine.seek_to(engine.tick_to_sample(5));
    advance_to_tick(&mut engine, 6);
    assert_eq!(bank_of(&engine, 2), Some(0), "seek 回声明前 CH3 应恢复旋律");
    assert_eq!(
        bank_of(&engine, 9),
        Some(128),
        "seek 回 CH10 Off 之前应恢复默认鼓组"
    );
    assert_eq!(
        bank_of(&engine, 10),
        Some(0),
        "seek 回 CH11 声明前应恢复旋律"
    );

    // seek 回 tick 40 再补发 GM System On（经模型 lane 之外直接测 device_state 的 reset 效果）
    engine.seek_to(engine.tick_to_sample(40));
    let effects = engine
        .playback
        .device_state
        .handle_sysex(0, &[0x7E, 0x7F, 0x09, 0x01, 0xF7]);
    engine.apply_device_effects(effects, engine.sample_position());
    advance_to_tick(&mut engine, 42);
    assert_eq!(bank_of(&engine, 2), Some(0), "GM System On 后 CH3 恢复旋律");
    assert_eq!(
        bank_of(&engine, 9),
        Some(128),
        "GM System On 后 CH10 恢复默认鼓组"
    );
    assert_eq!(
        bank_of(&engine, 10),
        Some(0),
        "GM System On 后 CH11 恢复旋律"
    );
}

fn build_smf_with_cc_pc_note(channel: u8, program: u8, include_cc0: bool) -> Vec<u8> {
    // tick 0: [CC0=0]；tick 960: PC=program + NoteOn key=36；tick 1680: NoteOff
    let mut body: Vec<u8> = vec![0x00, 0xFF, 0x51, 0x03, 0x07, 0xA1, 0x20]; // tempo 120
    if include_cc0 {
        body.extend([0x00, 0xB0 | channel, 0, 0]);
    }
    // delta 960 = 0x87 0x40
    body.extend([0x87, 0x40, 0xC0 | channel, program]);
    body.extend([0x00, 0x90 | channel, 36, 100]);
    // delta 720 = 0x85 0x50
    body.extend([0x85, 0x50, 0x80 | channel, 36, 0]);
    body.extend([0x00, 0xFF, 0x2F, 0x00]);
    let mut smf = b"MThd".to_vec();
    smf.extend(6u32.to_be_bytes());
    smf.extend(0u16.to_be_bytes());
    smf.extend(1u16.to_be_bytes());
    smf.extend(480u16.to_be_bytes());
    smf.extend(b"MTrk");
    smf.extend((body.len() as u32).to_be_bytes());
    smf.extend(body);
    smf
}

fn render_single_drum_candidate(
    ch: u8,
    declare_gs_rhythm: bool,
    program: u8,
    sf2: &str,
) -> Vec<f32> {
    let mut model = yinhe_midi::parse_bytes(&build_smf_with_cc_pc_note(
        ch,
        program,
        ch != 9 || declare_gs_rhythm,
    ))
    .expect("parse smf");
    if declare_gs_rhythm {
        // 通用按 GS 通道 → 地址 x 反算：ch 10 (CH11) → x=10 (0xA)
        let x = if ch == 9 {
            0
        } else if ch < 9 {
            ch + 1
        } else {
            ch
        };
        model.sysex_events = vec![
            SysexEvent {
                tick: 0,
                track: 0,
                status: 0xF0,
                data: vec![0x7E, 0x7F, 0x09, 0x01, 0xF7],
                id: 0,
            },
            SysexEvent {
                tick: 10,
                track: 0,
                status: 0xF0,
                data: make_roland_dt1([0x40, 0x00, 0x7F], 0),
                id: 0,
            },
            SysexEvent {
                tick: 20,
                track: 0,
                status: 0xF0,
                data: make_roland_dt1([0x40, 0x10 | x, 0x15], 2),
                id: 0,
            },
        ];
    }
    model.rebuild();
    let layout = crate::spawn::channels_for_model(&model);
    let mut engine = AudioEngine::new(48_000, layout.clone());
    engine.handle_command(AudioCommand::LoadModel {
        model: std::sync::Arc::new(model),
    });
    let mut cs = yinhe_synth::CpuSynth::new(48_000);
    for src in 0..16usize {
        let dense = layout.dense_for(src);
        if dense != u32::MAX {
            cs.load_dense_soundfonts(dense, &[std::path::PathBuf::from(sf2)])
                .expect("load sf2");
        }
    }
    engine.synth.cpu_synth = cs;
    engine.sync_track_lc_routing();
    let mut params = engine.mix.mixer_params.clone();
    for global in 0..16u8 {
        params.ensure_ap(global);
    }
    engine.set_mixer_params(params);
    engine.handle_command(AudioCommand::Play { from_sample: 0 });

    let end_sample = engine.tick_to_sample(2400);
    let mut pcm = Vec::with_capacity(end_sample as usize * 2);
    let mut buf = vec![0.0f32; 512 * 2];
    while engine.sample_position() < end_sample {
        engine.render(&mut buf);
        pcm.extend_from_slice(&buf);
    }
    // 检查目标通道音源 bank/program 状态
    let dense = layout.dense_for(usize::from(ch));
    let probe = engine
        .synth
        .cpu_synth
        .debug_channel_probe(dense)
        .expect("channel probe");
    assert_eq!(probe.program, program, "program 应为 {program}");
    pcm
}

/// 真实音色库合成正确性验收：CH11 经 GS SysEx 声明 Map 2 后，Program 16/25/56 的实际
/// 发声必须与同音色库在标准鼓组通道（CH10，bank 128）播同 program 一致，且与未声明时
/// 的旋律音色（Bank 0）不同。覆盖原曲报告指出的 Power / TR-808 / SFX 三套鼓组。
#[test]
#[ignore = "需要本地 MSGS.sf2 音色库"]
fn gs_ch11_drum_presets_match_bank128_reference() {
    let sf2 = std::env::var("YINHE_TEST_MSGS_SF2")
        .unwrap_or_else(|_| "/Users/jieneng/Music/Soundfonts/MSGS.sf2".into());
    assert!(
        std::path::Path::new(&sf2).exists(),
        "MSGS.sf2 不存在: {sf2}"
    );

    for &program in &[16u8, 25, 56] {
        let with_gs = render_single_drum_candidate(10, true, program, &sf2);
        let ch10_default_drum = render_single_drum_candidate(9, false, program, &sf2);
        let ch11_melodic = render_single_drum_candidate(10, false, program, &sf2);

        let probe =
            |pcm: &[f32]| -> f64 { pcm.iter().map(|s| f64::from(*s) * f64::from(*s)).sum() };
        let max_diff = with_gs
            .iter()
            .zip(ch10_default_drum.iter())
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f32, f32::max);
        let energy = probe(&with_gs);
        assert!(
            energy > 1.0,
            "鼓组渲染必须有可听输出 (program={program}, energy={energy})"
        );
        assert!(
            max_diff < 1e-3,
            "program={program}：CH11 GS Map 2 发声与 CH10 bank128 参考不一致 (max_diff={max_diff}, energy={energy:.2})"
        );
        let melodic_max_diff = with_gs
            .iter()
            .zip(ch11_melodic.iter())
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f32, f32::max);
        assert!(
            melodic_max_diff > 0.05,
            "program={program}：修复后应与非鼓组旋律 Bank 0 明显不同（否则说明仍在选 Bank 0 音色）"
        );
    }
}

/// 真实文件验收：GENERAL SERUM 导入保留 19 条 SysEx；CH11 在 tick 164 声明 Map 2 之后
/// 进入鼓组 bank 128 并保持 PC 切换，声明之前 seek 则仍为旋律 bank。
#[test]
#[ignore = "需要本地 GENERAL SERUM MIDI 文件"]
fn general_serum_real_file_ch11_rhythm_part_restored() {
    let path = std::env::var("YINHE_TEST_GENERAL_SERUM").unwrap_or_else(|_| {
        "/Users/jieneng/Downloads/BotB 60184 Kot and A64 - ~ GENERAL SERUM ~.mid".into()
    });
    let parsed = yinhe_midi::parse_path(&path)
        .unwrap_or_else(|e| panic!("缺少或无法解析 GENERAL SERUM 样本 {path}: {e}"));
    let model = Arc::new(parsed);
    assert_eq!(model.sysex_events.len(), 19, "原曲 19 条 SysEx 应全部导入");
    let layout = crate::spawn::channels_for_model(&model);
    let dense_ch11 = layout.dense_for(10);
    assert_ne!(dense_ch11, u32::MAX);
    let mut engine = AudioEngine::new(48_000, layout.clone());
    engine.handle_command(AudioCommand::LoadModel {
        model: Arc::clone(&model),
    });
    engine.playback.playing = true;
    let mut out = vec![0.0f32; 512 * 2];

    // seek 到 tick 120（164 之前）：CH11 仍是旋律 bank
    engine.seek_to(engine.tick_to_sample(120));
    let chase_before = crate::spawn::compute_chase_states_for_test(
        &model,
        engine.current_tick(),
        &engine.playback.skip_track,
    );
    for _ in 0..8 {
        engine.render(&mut out);
    }
    engine.apply_chase_result(&chase_before, &[]);
    let p = engine
        .synth
        .cpu_synth
        .debug_channel_probe(dense_ch11)
        .unwrap();
    assert_eq!(
        p.bank, 0,
        "tick 164 声明前 CH11 应为旋律 bank 0，实际 {}",
        p.bank
    );

    // seek 到 tick 165（164 之后）：CH11 进入鼓组 bank 128
    engine.seek_to(engine.tick_to_sample(165));
    let chase_after = crate::spawn::compute_chase_states_for_test(
        &model,
        engine.current_tick(),
        &engine.playback.skip_track,
    );
    for _ in 0..8 {
        engine.render(&mut out);
    }
    engine.apply_chase_result(&chase_after, &[]);
    let p = engine
        .synth
        .cpu_synth
        .debug_channel_probe(dense_ch11)
        .unwrap();
    assert_eq!(
        p.bank, 128,
        "GS Map 2 声明后 CH11 应为鼓组 bank 128，实际 {}",
        p.bank
    );

    // 原曲 CH11 首次 PC=16、后续 program 25/56 切换处全部保持鼓组 bank 128
    let ch11_programs: Vec<(u32, u8)> = model
        .tracks
        .iter()
        .filter(|t| t.midi_target_channel() == Some(10))
        .flat_map(|t| t.program_change.iter())
        .map(|pc| (pc.tick, pc.program))
        .collect();
    for want_prog in [16u8, 25, 56] {
        let Some(&(tick, _)) = ch11_programs.iter().find(|&&(_, p)| p == want_prog) else {
            continue;
        };
        engine.seek_to(engine.tick_to_sample(tick));
        let chase = crate::spawn::compute_chase_states_for_test(
            &model,
            engine.current_tick(),
            &engine.playback.skip_track,
        );
        let target_sample = engine.tick_to_sample(tick + 32);
        while engine.sample_position() < target_sample {
            engine.render(&mut out);
        }
        engine.apply_chase_result(&chase, &[]);
        let p = engine
            .synth
            .cpu_synth
            .debug_channel_probe(dense_ch11)
            .unwrap();
        assert_eq!(p.bank, 128, "CH11 PC={want_prog} 段 bank 应仍为 128");
        assert_eq!(p.program, want_prog, "CH11 在该段 program 应为 {want_prog}");
    }

    // CH10（tick160 Map1）与 CH11（tick164 Map2）声明均在导入列表中，摘要可共享识别。
    let is_rhythm = |e: &SysexEvent, tick: u32, ch: u8, map: u8| {
        e.tick == tick
            && matches!(
                yinhe_types::interpret_sysex(e.status, &e.data).kind,
                yinhe_types::SysexKind::GsRhythmPart { channel, map: m, .. }
                    if channel == ch && m == map
            )
    };
    assert!(model.sysex_events.iter().any(|e| is_rhythm(e, 160, 9, 1)));
    assert!(model.sysex_events.iter().any(|e| is_rhythm(e, 164, 10, 2)));

    // 移除 tick164 的 CH11 Rhythm Part 声明并重载：CH11 回到旋律 bank 0；恢复事件后回到 bank128。
    let mut edited = (*model).clone();
    let idx = edited
        .sysex_events
        .iter()
        .position(|e| is_rhythm(e, 164, 10, 2))
        .expect("CH11 declaration");
    let removed = edited.sysex_events.remove(idx);
    edited.rebuild();
    let prepared = crate::prepare_model::prepare_model(&Arc::new(edited.clone()), 48_000, 1, false);
    engine.apply_prepared_model(prepared, engine.tick_to_sample(165));
    for _ in 0..4 {
        engine.render(&mut out);
    }
    let p = engine
        .synth
        .cpu_synth
        .debug_channel_probe(dense_ch11)
        .unwrap();
    assert_eq!(p.bank, 0, "移除 CH11 Rhythm Part 后应回到旋律 bank 0");
    let dense_ch10 = layout.dense_for(9);
    assert_ne!(dense_ch10, u32::MAX);
    let p10 = engine
        .synth
        .cpu_synth
        .debug_channel_probe(dense_ch10)
        .unwrap();
    assert_eq!(p10.bank, 128, "CH10 的独立 Map1 声明不受影响");

    edited.sysex_events.push(removed);
    edited.sysex_events.sort_by_key(|e| (e.tick, e.track));
    edited.rebuild();
    let restored = Arc::new(edited);
    let prepared = crate::prepare_model::prepare_model(&restored, 48_000, 1, false);
    engine.apply_prepared_model(prepared, engine.tick_to_sample(165));
    for _ in 0..4 {
        engine.render(&mut out);
    }
    let p = engine
        .synth
        .cpu_synth
        .debug_channel_probe(dense_ch11)
        .unwrap();
    assert_eq!(p.bank, 128, "恢复 CH11 Rhythm Part 后应回到鼓组 bank 128");
}

/// M6：F0/F7 Escape 边界、事件编辑后 PreparedModel 重载按锚点重放前缀、
/// 目标 tick 正常派发且不重复、双端口 Rhythm Part 状态互不污染。
#[test]
fn sysex_status_edit_reload_replay_and_dual_port_isolation() {
    let mut t0 = TrackData::new(0, 0);
    t0.name = "P0".into();
    let mut t1 = TrackData::new(1, 0);
    t1.name = "P1".into();
    let mut model = YinModel {
        tracks: vec![Arc::new(t0), Arc::new(t1)],
        meta: ProjectMeta {
            ppq: 480,
            default_bpm: 120.0,
            ..ProjectMeta::default()
        },
        ..Default::default()
    };
    model.load_track_notes(vec![
        vec![NoteEvent {
            start_tick: 0,
            end_tick: 4000,
            key: 60,
            velocity: 100,
            id: 0,
        }],
        vec![NoteEvent {
            start_tick: 0,
            end_tick: 4000,
            key: 64,
            velocity: 100,
            id: 0,
        }],
    ]);
    // F7 载荷伪装成 XG System On，绝不能被当作设备状态解释。
    let xg_on = vec![0x43, 0x10, 0x4C, 0x00, 0x00, 0x7E, 0x00, 0xF7];
    model.sysex_events = vec![
        SysexEvent {
            tick: 0,
            track: 0,
            status: 0xF0,
            data: vec![0x7E, 0x7F, 0x09, 0x01, 0xF7],
            id: 0,
        },
        SysexEvent {
            tick: 40,
            track: 0,
            status: 0xF7,
            data: xg_on.clone(),
            id: 0,
        },
        // 端口 1 的 CH11（x=A）声明 Map 2。
        SysexEvent {
            tick: 80,
            track: 1,
            status: 0xF0,
            data: make_roland_dt1([0x40, 0x1A, 0x15], 2),
            id: 0,
        },
        // 端口 0 的 CH11 先声明 Map 1，待编辑删除。
        SysexEvent {
            tick: 120,
            track: 0,
            status: 0xF0,
            data: make_roland_dt1([0x40, 0x1A, 0x15], 1),
            id: 0,
        },
        SysexEvent {
            tick: 200,
            track: 0,
            status: 0xF0,
            data: make_roland_dt1([0x40, 0x1A, 0x15], 0),
            id: 0,
        },
    ];
    model.ensure_sysex_ids();
    model.rebuild();
    let layout = crate::spawn::channels_for_model(&model);
    let model = Arc::new(model);
    let mut engine = AudioEngine::new(48_000, layout);
    engine.handle_command(AudioCommand::LoadModel {
        model: Arc::clone(&model),
    });
    let mut out = vec![0.0f32; 512 * 2];

    engine.seek_to(engine.tick_to_sample(150));
    assert_eq!(engine.playback.sysex_cursor, 4);
    assert_eq!(
        engine.playback.device_state.mode(0),
        crate::midi_device::DeviceMode::Gm,
        "F7 Escape 载荷不得触发 XG System On"
    );
    assert_eq!(
        engine.playback.device_state.rhythm_map[10], 1,
        "端口 0 CH11"
    );
    assert_eq!(
        engine.playback.device_state.rhythm_map[16 + 10],
        2,
        "端口 1 CH11 独立 Map 2"
    );
    assert_eq!(
        engine.playback.device_state.rhythm_map[16 + 9],
        1,
        "端口 1 默认 CH10 不受端口 0 影响"
    );

    // 编辑：移除端口 0 tick 120 的声明；worker 构建 PreparedModel 后音频线程仅安装 Arc。
    let mut edited = (*model).clone();
    let removed_idx = 3;
    let removed = edited.sysex_events.remove(removed_idx);
    edited.rebuild();
    let prepared = crate::prepare_model::prepare_model(&Arc::new(edited.clone()), 48_000, 1, false);
    assert_eq!(
        prepared.sysex_timeline[1].status, 0xF7,
        "时间线保留 F7 状态"
    );
    assert_eq!(prepared.sysex_timeline[1].data.as_ref(), xg_on.as_slice());
    assert_eq!(prepared.sysex_timeline[2].port, 1, "端口归属在时间线预解析");
    engine.apply_prepared_model(prepared, engine.tick_to_sample(150));
    assert_eq!(engine.playback.sysex_cursor, 3, "前缀只剩 3 条消息");
    assert_eq!(
        engine.playback.device_state.rhythm_map[10], 0,
        "删除端口 0 的旧声明后必须回到默认旋律"
    );
    assert_eq!(
        engine.playback.device_state.rhythm_map[16 + 10],
        2,
        "端口 1 声明保留"
    );

    // seek 到目标 tick=80 正好：前缀只重放 tick<80；tick=80 由正常派发消费一次。
    engine.playback.playing = true;
    let target = engine.tick_to_sample(80);
    engine.seek_to(target);
    assert_eq!(engine.playback.sysex_cursor, 2);
    assert_eq!(
        engine.playback.device_state.rhythm_map[16 + 10],
        0,
        "目标 tick 尚未派发前不提前生效"
    );
    engine.render(&mut out);
    let mut processed_at_target = false;
    for _ in 0..20 {
        engine.render(&mut out);
        if engine.playback.sysex_cursor >= 3 {
            processed_at_target = true;
            break;
        }
    }
    assert!(processed_at_target, "目标 tick 的 SysEx 应由正常派发消费");
    assert_eq!(engine.playback.device_state.rhythm_map[16 + 10], 2);
    let cursor_after = engine.playback.sysex_cursor;
    engine.render(&mut out);
    assert_eq!(engine.playback.sysex_cursor, cursor_after, "不得重复派发");

    // 恢复被删除事件后重载：重放前缀重新生效。
    edited.sysex_events.push(removed);
    edited.sysex_events.sort_by_key(|e| (e.tick, e.track, e.id));
    edited.rebuild();
    let restored = Arc::new(edited);
    let prepared = crate::prepare_model::prepare_model(&restored, 48_000, 1, false);
    engine.apply_prepared_model(prepared, engine.tick_to_sample(150));
    assert_eq!(engine.playback.device_state.rhythm_map[10], 1);
    assert_eq!(engine.playback.device_state.rhythm_map[16 + 10], 2);
}

/// 本地样本：波隙漂浮 6 条 SysEx 分属端口 0/1，导入/播放后两个端口状态互不污染。
#[test]
#[ignore = "需要本地波隙漂浮 MIDI 文件"]
fn boxi_floating_real_file_dual_port_sysex_isolated() {
    let path = std::env::var("YINHE_TEST_BOXI_MIDI").unwrap_or_else(|_| {
        "/Users/jieneng/Downloads/波隙漂浮（MIDI）/JINGYAN&灵社幻声 - 波隙漂浮.mid".into()
    });
    let model = yinhe_midi::parse_path(&path)
        .unwrap_or_else(|e| panic!("缺少或无法解析波隙漂浮样本 {path}: {e}"));
    assert_eq!(model.sysex_events.len(), 6, "原曲 6 条 SysEx 全部保留");
    let ports: Vec<u8> = model
        .sysex_events
        .iter()
        .map(|e| model.tracks[e.track as usize].port)
        .collect();
    assert_eq!(ports, vec![0, 0, 0, 1, 1, 1]);
    let model = Arc::new(model);
    let layout = crate::spawn::channels_for_model(&model);
    let mut engine = AudioEngine::new(48_000, layout);
    engine.handle_command(AudioCommand::LoadModel {
        model: Arc::clone(&model),
    });
    engine.seek_to(engine.tick_to_sample(1));
    assert_eq!(engine.playback.sysex_cursor, 6);
    assert_eq!(
        engine.playback.device_state.mode(0),
        crate::midi_device::DeviceMode::Gs
    );
    assert_eq!(
        engine.playback.device_state.mode(1),
        crate::midi_device::DeviceMode::Gs
    );
    for port in [0usize, 1] {
        assert_eq!(engine.playback.device_state.rhythm_map[port * 16 + 9], 1);
        for ch in 0..16usize {
            if ch != 9 {
                assert_eq!(
                    engine.playback.device_state.rhythm_map[port * 16 + ch],
                    0,
                    "端口 {port} 通道 {ch} 不应被另一端口污染"
                );
            }
        }
    }
}

/// 本地样本：Cyberhexad 的 Setup 轨（源轨 1/23）先于源轨 11/15 的通道控制，
/// 播放到 tick 0 后两通道应保留源文件晚写的 CC74=80 与 CC72=0。
#[test]
#[ignore = "需要本地 Cyberhexad MIDI 文件"]
fn cyberhexad_real_file_setup_precedes_tick0_channel_controls() {
    let path = std::env::var("YINHE_TEST_CYBERHEXAD_MIDI")
        .unwrap_or_else(|_| "/Users/jieneng/Music/MIDIs/Cyberhexad.mid".into());
    let model = yinhe_midi::parse_path(&path)
        .unwrap_or_else(|e| panic!("缺少或无法解析 Cyberhexad 样本 {path}: {e}"));
    assert_eq!(model.tracks.len(), 41, "Master 承载源轨 0 + 40 条内容轨");
    assert_eq!(model.sysex_events.len(), 6);
    let model = Arc::new(model);
    let layout = crate::spawn::channels_for_model(&model);
    let mut engine = AudioEngine::new(48_000, layout);
    engine.handle_command(AudioCommand::LoadModel {
        model: Arc::clone(&model),
    });
    engine.handle_command(AudioCommand::Play { from_sample: 0 });
    let mut out = vec![0.0f32; 512 * 2];
    engine.render(&mut out);
    for (global, cc91_expected) in [(7usize, 0u8), (10, 40)] {
        let dense = engine.channel_layout.dense_for(global);
        let probe = engine
            .synth
            .cpu_synth
            .debug_channel_probe(dense)
            .expect("probe");
        assert_eq!(probe.cc[74], 80, "ch{global} tick0 CC74=80 应保留");
        assert_eq!(probe.cc[72], 0, "ch{global} tick0 CC72=0 应保留");
        assert_eq!(probe.cc[71], 64, "ch{global} CC71=64");
        assert_eq!(probe.cc[73], 64, "ch{global} CC73=64");
        assert_eq!(probe.cc[75], 64, "ch{global} CC75=64");
        assert_eq!(probe.cc[7], 100, "ch{global} CC7=100");
        assert_eq!(probe.cc[10], 64, "ch{global} CC10=64");
        assert_eq!(probe.cc[11], 127, "ch{global} CC11=127");
        assert_eq!(probe.cc[91], cc91_expected, "ch{global} CC91 源值");
        assert_eq!(probe.cc[93], 0, "ch{global} CC93=0");
        assert_eq!(probe.cc[94], 0, "ch{global} CC94=0");
        assert!(
            (probe.pitch_bend_sensitivity - 12.0).abs() < 1e-4,
            "ch{global} tick0 RPN0=12 应保留：{}",
            probe.pitch_bend_sensitivity
        );
        assert!(
            probe.pitch_bend > 0.99,
            "ch{global} tick0 PB=max 应保留：{}",
            probe.pitch_bend
        );
        assert_eq!(probe.program, 0, "ch{global} program 0");
        assert_eq!(probe.bank, 0, "ch{global} bank 0");
        for cc in [7u32, 10, 11, 71, 72, 73, 74, 75, 76, 77, 78, 91, 93, 94] {
            assert!(
                probe.cc_set & (1u128 << cc) != 0,
                "ch{global} CC{cc} 应记录为显式设置"
            );
        }
        eprintln!(
            "[cyberhexad-tick0] ch={global} cc7={} cc10={} cc11={} cc71={} cc72={} cc73={} cc74={} cc75={} cc91={} pbs={} pb={:.4} program={}",
            probe.cc[7],
            probe.cc[10],
            probe.cc[11],
            probe.cc[71],
            probe.cc[72],
            probe.cc[73],
            probe.cc[74],
            probe.cc[75],
            probe.cc[91],
            probe.pitch_bend_sensitivity,
            probe.pitch_bend,
            probe.program
        );
    }
}

/// R3 最小反例：Setup SysEx 与 CC74/CC72 同 tick 时按源轨顺序执行；
/// 在别轨增加交错音符不得改变 Setup 与普通通道控制的先后。
#[test]
fn same_tick_sysex_and_cc_follow_source_track_order() {
    use yinhe_types::{AutomationEvent, AutomationLane, SegmentShape};
    fn make_model(setup_first: bool) -> Arc<YinModel> {
        let mut setup = TrackData::new(0, 0);
        setup.name = "Setup".into();
        let mut lead = TrackData::new(0, 0);
        lead.name = "Lead".into();
        lead.automation_lanes = vec![
            AutomationLane {
                target: AutomationTarget::CC { controller: 74 },
                track: 0,
                events: vec![AutomationEvent {
                    id: 0,
                    tick: 0,
                    value: 80.0 / 127.0,
                    shape: SegmentShape::Step,
                }],
            },
            AutomationLane {
                target: AutomationTarget::CC { controller: 72 },
                track: 0,
                events: vec![AutomationEvent {
                    id: 0,
                    tick: 0,
                    value: 0.0,
                    shape: SegmentShape::Step,
                }],
            },
        ];
        let (tracks, lead_idx) = if setup_first {
            (vec![Arc::new(setup), Arc::new(lead)], 1usize)
        } else {
            (vec![Arc::new(lead), Arc::new(setup)], 0usize)
        };
        // 在另一轨加同 tick 交错音符，验证不再因为别轨特殊 tick 改变本通道顺序。
        let mut other = TrackData::new(0, 1);
        other.name = "Other".into();
        let mut model = YinModel {
            tracks: tracks
                .into_iter()
                .chain(std::iter::once(Arc::new(other)))
                .collect(),
            meta: ProjectMeta {
                ppq: 480,
                default_bpm: 120.0,
                ..ProjectMeta::default()
            },
            ..Default::default()
        };
        let other_idx = model.tracks.len() - 1;
        let mut notes = vec![vec![]; model.tracks.len()];
        notes[lead_idx].push(NoteEvent {
            start_tick: 20,
            end_tick: 40,
            key: 60,
            velocity: 100,
            id: 0,
        });
        // 别轨同 tick 加“音符 - PC - 音符”交错（旧实现会把整 tick 切到特殊
        // 路径并把 SysEx 拖到最后，导致本通道 Setup 与 CC74 顺序被别轨改变）。
        notes[other_idx].push(NoteEvent {
            start_tick: 0,
            end_tick: 30,
            key: 72,
            velocity: 100,
            id: 0,
        });
        notes[other_idx].push(NoteEvent {
            start_tick: 0,
            end_tick: 30,
            key: 60,
            velocity: 100,
            id: 0,
        });
        model.load_track_notes(notes);
        let other_note_ids: Vec<u32> = model
            .notes
            .iter()
            .flat_map(|bucket| bucket.iter())
            .filter(|n| n.track as usize == other_idx)
            .filter(|n| n.start_tick == 0)
            .map(|n| n.id)
            .collect();
        assert_eq!(other_note_ids.len(), 2);
        let mut other_track = (*model.tracks[other_idx]).clone();
        other_track.tick_orders = vec![yinhe_core::TickOrder {
            tick: 0,
            aux: vec![yinhe_core::OrderedAux {
                notes_before: 1,
                event: yinhe_core::OrderAux::ProgramChange { ordinal: 0 },
            }],
            notes: other_note_ids,
        }];
        let mut tracks: Vec<Arc<TrackData>> = model.tracks.clone();
        tracks[other_idx] = Arc::new(other_track);
        model.tracks = tracks;
        let mut sysex = SysexEvent {
            tick: 0,
            track: if setup_first { 0 } else { 1 },
            status: 0xF0,
            data: vec![0x7E, 0x7F, 0x09, 0x01, 0xF7],
            id: 0,
        };
        if !setup_first {
            // lead track index 0, setup index1
            sysex.track = 1;
        }
        model.sysex_events = vec![sysex];
        model.ensure_sysex_ids();
        model.rebuild();
        Arc::new(model)
    }
    for setup_first in [true, false] {
        let model = make_model(setup_first);
        let layout = crate::spawn::channels_for_model(&model);
        let dense0 = layout.dense_for(0);
        let mut engine = AudioEngine::new(48_000, layout);
        engine.handle_command(AudioCommand::LoadModel {
            model: Arc::clone(&model),
        });
        engine.handle_command(AudioCommand::Play { from_sample: 0 });
        let mut out = vec![0.0f32; 512 * 2];
        engine.render(&mut out);
        let probe = engine
            .synth
            .cpu_synth
            .debug_channel_probe(dense0)
            .expect("probe");
        if setup_first {
            assert_eq!(
                probe.cc[74], 80,
                "源顺序 Setup SysEx → CC74=80：Reset 后 CC74 必须保留 80"
            );
            assert!(probe.cc_set & (1u128 << 74) != 0);
            assert_eq!(probe.cc[72], 0, "源顺序 Setup SysEx → CC72=0 必须保留 0");
            assert!(probe.cc_set & (1u128 << 72) != 0, "显式零仍应保留写入标记");
        } else {
            assert_eq!(
                probe.cc[74], 0,
                "源顺序 CC74=80 → Setup SysEx：Reset 后显式写入状态被清除"
            );
            assert_eq!(probe.cc_set & (1u128 << 74), 0);
            assert_eq!(probe.cc_set & (1u128 << 72), 0);
        }
    }
}
