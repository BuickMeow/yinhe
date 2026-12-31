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
        },
        SysexEvent {
            tick: 240,
            track: 0,
            status: 0xF0,
            data: vec![0x41, 0x10, 0x42, 0x12, 0x40, 0x00, 0x7F, 0x00, 0x41, 0xF7],
        },
        SysexEvent {
            tick: 480,
            track: 0,
            status: 0xF0,
            data: vec![0x55, 0x66, 0xF7],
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
        engine.playback.device_state.mode,
        crate::midi_device::DeviceMode::Gm
    );

    // 播放到 tick 300（跨过 240 GS Reset）：模式切到 Gs，sysex_cursor=2
    let target_300 = engine.tick_to_sample(300);
    while engine.sample_position() < target_300 + 1024 {
        engine.render(&mut out);
    }
    assert_eq!(engine.playback.sysex_cursor, 2);
    assert_eq!(
        engine.playback.device_state.mode,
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
        engine.playback.device_state.mode,
        crate::midi_device::DeviceMode::Gm,
        "seek 重放不得携带 seek 后的 GS Reset 状态"
    );

    // seek 到 tick 500（全部 SysEx 之后）：游标=3 且状态为 Gs，继续渲染不重复消费
    engine.seek_to(engine.tick_to_sample(500));
    assert_eq!(engine.playback.sysex_cursor, 3);
    assert_eq!(
        engine.playback.device_state.mode,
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
        engine.playback.device_state.mode,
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
        },
        // x=2 → CH3 (index 2) Map 1
        SysexEvent {
            tick: 10,
            track: 0,
            status: 0xF0,
            data: make_roland_dt1([0x40, 0x13, 0x15], 1),
        },
        // x=0 → CH10 (index 9) Off（关闭默认鼓组）
        SysexEvent {
            tick: 20,
            track: 0,
            status: 0xF0,
            data: make_roland_dt1([0x40, 0x10, 0x15], 0),
        },
        // x=A → CH11 (index 10) Map 2
        SysexEvent {
            tick: 30,
            track: 0,
            status: 0xF0,
            data: make_roland_dt1([0x40, 0x1A, 0x15], 2),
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
            },
            SysexEvent {
                tick: 10,
                track: 0,
                status: 0xF0,
                data: make_roland_dt1([0x40, 0x00, 0x7F], 0),
            },
            SysexEvent {
                tick: 20,
                track: 0,
                status: 0xF0,
                data: make_roland_dt1([0x40, 0x10 | x, 0x15], 2),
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
    let Ok(parsed) = yinhe_midi::parse_path(&path) else {
        return;
    };
    let model = Arc::new(parsed);
    assert_eq!(model.sysex_events.len(), 19, "原曲 19 条 SysEx 应全部导入");
    let layout = crate::spawn::channels_for_model(&model);
    let dense_ch11 = layout.dense_for(10);
    assert_ne!(dense_ch11, u32::MAX);
    let mut engine = AudioEngine::new(48_000, layout);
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
}
