//! CpuSynth 单元测试（原 cpu_synth.rs 内测试模块；文件过长拆出）。
//!
//! 本文件即 `cpu_synth::tests` 模块体（`#[cfg(test)] mod tests;` 引入）。

use super::*;

fn buffers(frames: usize) -> Vec<ChannelBuffers> {
    (0..2)
        .map(|_| ChannelBuffers {
            left: vec![0.0; frames],
            right: vec![0.0; frames],
        })
        .collect()
}

/// 无音色库时 note_on 不 panic、输出静音（select 落空静默）。
#[test]
fn note_on_without_soundfont_is_silent() {
    let mut synth = CpuSynth::new(48_000);
    synth.load_events(vec![SynthEvent::NoteOn {
        track: 0,
        sample: 0,
        channel: 0,
        key: 60,
        velocity: 100,
        end_sample: 4800,
    }]);
    let mut bufs = buffers(512);
    synth.render_to_mixer(&mut bufs);
    assert_eq!(synth.voice_count(), 0);
    assert!(bufs.iter().all(|b| b.left.iter().all(|&v| v == 0.0)));
}

/// 详细计时默认关闭：生产渲染不创建 Instant、不写 PROF_*；显式开启后
/// 计数增长，且音频输出逐样本一致（诊断不影响声音）。
#[test]
fn prof_timing_is_opt_in_and_does_not_change_audio() {
    use std::sync::atomic::Ordering;

    fn run() -> (CpuSynth, Vec<ChannelBuffers>) {
        let mut synth = two_hat_layers(0);
        synth.send_event(SynthEvent::NoteOn {
            track: 0,
            sample: 0,
            channel: 0,
            key: 42,
            velocity: 100,
            end_sample: 400,
        });
        synth.send_event(SynthEvent::NoteOff {
            sample: 128,
            channel: 0,
            key: 42,
        });
        let mut bufs = buffers(512);
        synth.render_to_mixer(&mut bufs);
        (synth, bufs)
    }

    let snapshot = || {
        (
            PROF_NOTE_ON_NS.load(Ordering::Relaxed),
            PROF_NOTE_OFF_NS.load(Ordering::Relaxed),
            PROF_RENDER_NS.load(Ordering::Relaxed),
            PROF_ON_SELECT_NS.load(Ordering::Relaxed),
            PROF_ON_NEW_NS.load(Ordering::Relaxed),
        )
    };

    set_prof_timing(false);
    assert!(!prof_timing_enabled(), "生产默认必须关闭详细计时");
    let base = snapshot();
    let (_off_synth, off_bufs) = run();
    assert_eq!(snapshot(), base, "关闭时生产路径不得写诊断计数");

    set_prof_timing(true);
    assert!(prof_timing_enabled());
    assert_eq!(prof_mode(), 0, "计时位不得污染成本分解模式");
    let on_base = snapshot();
    let (_on_synth, on_bufs) = run();
    let on = snapshot();
    assert!(on.0 > on_base.0, "开启后应累计 note_on 耗时");
    assert!(on.1 > on_base.1, "开启后应累计 note_off 耗时");
    assert!(on.2 > on_base.2, "开启后应累计渲染耗时");
    assert!(on.3 > on_base.3 || on.4 > on_base.4);
    set_prof_timing(false);

    for (a, b) in off_bufs.iter().zip(on_bufs.iter()) {
        assert_eq!(a.left, b.left, "计时开关不得改变左声道输出");
        assert_eq!(a.right, b.right, "计时开关不得改变右声道输出");
    }
}

/// 立体声采样起始 offset 以**帧**为单位：索引必须乘 2 转成交错下标。
/// 旧实现把 offset 当成交错下标，offset 为奇数时会把右声道当左声道读，
/// 表现为某个乐器只剩一边。
#[test]
fn stereo_sample_offset_is_frame_based() {
    let mut synth = CpuSynth::new(48_000);
    let mut map = vec![Vec::new(); 128];
    // 帧 0：L=1,R=0；帧 1..：L=0.5,R=0.25。offset=1 应跳过帧 0。
    let mut interleaved = Vec::with_capacity(4_800 * 2);
    interleaved.push(1.0);
    interleaved.push(0.0);
    for _ in 1..4_800 {
        interleaved.push(0.5);
        interleaved.push(0.25);
    }
    map[60] = vec![crate::sf_parser::KeyInfo {
        sample_data: Arc::from(interleaved),
        is_stereo: true,
        offset: 1,
        lovel: 0,
        hivel: 127,
        ..Default::default()
    }];
    synth.port_key_maps[0] = Arc::new(vec![KeyMapEntry::expanded(0, 0, map)]);
    synth.send_event(SynthEvent::NoteOn {
        track: 0,
        sample: 0,
        channel: 0,
        key: 60,
        velocity: 100,
        end_sample: 96_000,
    });
    let mut bufs = buffers(1024);
    synth.render_to_mixer(&mut bufs);
    let left: f32 = bufs[0].left.iter().map(|v| v.abs()).sum();
    let right: f32 = bufs[0].right.iter().map(|v| v.abs()).sum();
    assert!(
        left > right * 1.5,
        "左声道应约为右声道 2 倍: {left} vs {right}"
    );
}

/// 立体声常数包络快路径必须与通用循环逐样本一致（含 per-voice 滤波）。
/// 用同一份采样、同一参数对比：A 无循环走快路径；B 设置一个在测试长度之后
/// 才到达的循环区间，使 `loop_active` 为真而回绕尚未发生，走通用循环。
#[test]
fn stereo_constant_fast_path_matches_generic_loop_path() {
    fn render(cutoff: f32, looped: bool) -> (Vec<f32>, Vec<f32>) {
        let sr = 48_000u32;
        let frames = 4_800usize;
        let mut interleaved = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            let l = (2.0 * std::f32::consts::PI * 220.0 * i as f32 / sr as f32).sin() * 0.4;
            let r = (2.0 * std::f32::consts::PI * 330.0 * i as f32 / sr as f32).sin() * 0.3;
            interleaved.push(l);
            interleaved.push(r);
        }
        let mut map = vec![Vec::new(); 128];
        map[60] = vec![crate::sf_parser::KeyInfo {
            sample_data: Arc::from(interleaved),
            is_stereo: true,
            interp: 1,
            cutoff,
            loop_mode: if looped {
                crate::sf_parser::LoopMode::LoopContinuous
            } else {
                crate::sf_parser::LoopMode::NoLoop
            },
            loop_start: if looped { 1_800 } else { 0 },
            loop_end: if looped { 1_999 } else { 0 },
            ampeg_attack: 0.001,
            ampeg_hold: 0.2,
            ampeg_decay: 0.001,
            ampeg_sustain: 1.0,
            ampeg_release: 0.01,
            lovel: 0,
            hivel: 127,
            ..Default::default()
        }];
        let mut synth = CpuSynth::new(sr);
        synth.set_interpolation(1);
        synth.port_key_maps[0] = Arc::new(vec![KeyMapEntry::expanded(0, 0, map)]);
        synth.send_event(SynthEvent::NoteOn {
            track: 0,
            sample: 0,
            channel: 0,
            key: 60,
            velocity: 100,
            end_sample: u64::MAX,
        });
        let mut left = Vec::new();
        let mut right = Vec::new();
        for _ in 0..3 {
            let mut bufs = buffers(500);
            synth.render_to_mixer(&mut bufs);
            left.extend_from_slice(&bufs[0].left);
            right.extend_from_slice(&bufs[0].right);
        }
        (left, right)
    }
    for cutoff in [8_000.0f32, 0.0] {
        let (fl, fr) = render(cutoff, false);
        let (gl, gr) = render(cutoff, true);
        assert_eq!(fl, gl, "cutoff={cutoff}: 左声道快路径必须逐样本一致");
        assert_eq!(fr, gr, "cutoff={cutoff}: 右声道快路径必须逐样本一致");
    }
}

/// 循环采样进入 Sustain 常数段后，插值必须使用回绕后的循环内位置。
///
/// 回归：常数段快路径先回绕 `idx`、再算 `frac = t - idx`，得到从循环起点
/// 累计的巨大小数；Linear/Cubic 会把样本放大成爆炸值（长音听起来像爆音/
/// 怪叫）。这里用 100 帧循环跑 1 秒，峰值必须保持在样本幅度附近。
#[test]
fn looped_sustain_interpolation_stays_bounded() {
    for interp in [1u32, 2] {
        let mut synth = CpuSynth::new(48_000);
        synth.set_interpolation(interp);
        let frames = 100usize;
        let data: Vec<f32> = (0..frames)
            .map(|i| (2.0 * std::f32::consts::PI * i as f32 / frames as f32).sin() * 0.5)
            .collect();
        let mut map = vec![Vec::new(); 128];
        map[60] = vec![crate::sf_parser::KeyInfo {
            sample_data: Arc::from(data),
            interp: interp as u8,
            loop_mode: crate::sf_parser::LoopMode::LoopSustain,
            loop_start: 0,
            loop_end: frames as u32 - 1,
            stop: frames as u32,
            ampeg_attack: 0.001,
            ampeg_decay: 0.001,
            ampeg_sustain: 1.0,
            ampeg_release: 0.01,
            lovel: 0,
            hivel: 127,
            ..Default::default()
        }];
        synth.port_key_maps[0] = Arc::new(vec![KeyMapEntry::expanded(0, 0, map)]);
        synth.send_event(SynthEvent::NoteOn {
            track: 0,
            sample: 0,
            channel: 0,
            key: 60,
            velocity: 100,
            end_sample: u64::MAX,
        });
        let mut bufs = buffers(48_000);
        synth.render_to_mixer(&mut bufs);
        let peak = bufs[0]
            .left
            .iter()
            .chain(bufs[0].right.iter())
            .fold(0.0f32, |m, &v| m.max(v.abs()));
        assert!(
            peak.is_finite() && peak < 1.0,
            "interp={interp}: 循环 Sustain 峰值应保持在样本幅度内，实际 {peak}"
        );
    }
}

/// 整块快速路径（仅 NoteOn/NoteOff）与按事件切段路径必须逐样本一致：
/// 覆盖延迟 NoteOff 释放、有限 end_sample、每键上限的延迟 kill、同键重音、
/// 同帧合批、LFO 网格跨块缓存。强制切段路径：每块加一条无副作用的 CC20。
#[test]
fn note_only_fast_path_matches_segmented_path() {
    use std::path::Path;

    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("tone.wav");
    let sfz = dir.path().join("lfo.sfz");
    let sr = 48_000u32;
    let mut w = hound::WavWriter::create(
        &wav,
        hound::WavSpec {
            channels: 1,
            sample_rate: sr,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )
    .unwrap();
    for i in 0..48_000 {
        let s = (2.0 * std::f32::consts::PI * 440.0 * i as f32 / sr as f32).sin() * 0.5;
        w.write_sample((s * i16::MAX as f32) as i16).unwrap();
    }
    w.finalize().unwrap();
    std::fs::write(
        &sfz,
        "<region>\nsample=tone.wav key=60 amplfo_depth=1 amplfo_freq=3 ampeg_release=0.05\n\
         <region>\nsample=tone.wav key=64 ampeg_release=0.05\n\
         <region>\nsample=tone.wav key=67 ampeg_release=0.05\n\
         <region>\nsample=tone.wav key=60 trigger=release ampeg_release=0.05\n",
    )
    .unwrap();
    assert!(Path::new(&sfz).exists());

    let note_on = |sample: u64, ch: u8, key: u8, vel: u8, end_sample: u64| SynthEvent::NoteOn {
        track: u16::from(ch),
        sample,
        channel: ch,
        key,
        velocity: vel,
        end_sample,
    };
    let note_off = |sample: u64, ch: u8, key: u8| SynthEvent::NoteOff {
        sample,
        channel: ch,
        key,
    };
    let events = vec![
        note_on(0, 0, 60, 100, u64::MAX),
        note_on(0, 0, 64, 90, u64::MAX),
        note_off(10, 0, 60),
        note_on(37, 1, 60, 80, u64::MAX),
        note_on(60, 0, 60, 70, u64::MAX),
        note_on(120, 0, 60, 110, u64::MAX),
        note_off(130, 1, 60),
        note_off(200, 0, 60),
        note_on(256, 0, 67, 100, 256 + 400),
        note_off(300, 0, 64),
        note_on(512, 1, 60, 95, u64::MAX),
        note_on(512, 1, 60, 95, u64::MAX),
        note_off(520, 1, 60),
        note_on(600, 0, 64, 70, u64::MAX),
        note_off(700, 0, 60),
        note_on(800, 1, 67, 90, u64::MAX),
        note_off(820, 1, 67),
        note_off(900, 1, 60),
        note_off(950, 0, 64),
    ];

    let make = || {
        let mut synth = CpuSynth::new(sr);
        synth
            .load_dense_soundfonts_many(&[0, 1], std::slice::from_ref(&sfz))
            .unwrap();
        synth.set_key_voice_limit(Some(2));
        synth
    };
    let mut fast = make();
    let mut segmented = make();
    const BLOCK: usize = 256;
    const BLOCKS: usize = 5;
    let mut cursor = 0usize;
    let mut max_diff = 0.0f32;
    for b in 0..BLOCKS {
        let start = (b * BLOCK) as u64;
        let end = start + BLOCK as u64;
        // 分段路径：每块开头注入无副作用的 CC20，强制走按事件切段分支。
        segmented.send_event(SynthEvent::Control {
            sample: start,
            channel: 0,
            event: ControlEvent::Raw(20, 0.0),
        });
        while cursor < events.len() && events[cursor].sample() < end {
            let ev = events[cursor];
            cursor += 1;
            fast.send_event(ev);
            segmented.send_event(ev);
        }
        let mut out_fast = buffers(BLOCK);
        let mut out_seg = buffers(BLOCK);
        fast.render_range(&mut out_fast, 0, BLOCK);
        segmented.render_range(&mut out_seg, 0, BLOCK);
        for (a, b) in out_fast.iter().zip(out_seg.iter()) {
            for (x, y) in a
                .left
                .iter()
                .zip(b.left.iter())
                .chain(a.right.iter().zip(b.right.iter()))
            {
                max_diff = max_diff.max((*x - *y).abs());
            }
        }
    }
    assert!(
        max_diff <= 1e-6,
        "整块快速路径与分段路径输出不一致：max_diff={max_diff}"
    );
    assert_eq!(
        fast.voice_count(),
        segmented.voice_count(),
        "两条路径块末存活声部数应一致"
    );
    assert_eq!(
        fast.voice_stats().evicted_per_key,
        segmented.voice_stats().evicted_per_key
    );
}

/// LFO 网格锚定在 voice 起音：不同块长/分段边界（含非 64 倍数）应逐样本一致。
#[test]
fn lfo_grid_output_is_independent_of_block_size() {
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("tone.wav");
    let sfz = dir.path().join("lfo.sfz");
    let sr = 48_000u32;
    let mut w = hound::WavWriter::create(
        &wav,
        hound::WavSpec {
            channels: 1,
            sample_rate: sr,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )
    .unwrap();
    for i in 0..48_000 {
        let s = (2.0 * std::f32::consts::PI * 440.0 * i as f32 / sr as f32).sin() * 0.5;
        w.write_sample((s * i16::MAX as f32) as i16).unwrap();
    }
    w.finalize().unwrap();
    std::fs::write(
        &sfz,
        "<region>\nsample=tone.wav key=60 amplfo_depth=1 amplfo_freq=3 ampeg_release=0.05\n",
    )
    .unwrap();

    let render_with_block = |block: usize| -> (Vec<f32>, Vec<f32>) {
        let mut synth = CpuSynth::new(sr);
        synth
            .load_dense_soundfonts(0, std::slice::from_ref(&sfz))
            .unwrap();
        synth.send_event(SynthEvent::NoteOn {
            track: 0,
            sample: 0,
            channel: 0,
            key: 60,
            velocity: 100,
            end_sample: 2048,
        });
        let mut left = Vec::new();
        let mut right = Vec::new();
        let mut done = 0usize;
        while done < 1536 {
            let n = block.min(1536 - done);
            let mut bufs = buffers(n);
            synth.render_range(&mut bufs, 0, n);
            left.extend_from_slice(&bufs[0].left);
            right.extend_from_slice(&bufs[0].right);
            done += n;
        }
        (left, right)
    };
    let (l64, r64) = render_with_block(64);
    let (l100, r100) = render_with_block(100);
    let (l256, r256) = render_with_block(256);
    assert_eq!(l64, l100, "LFO 输出不得随块长 64/100 改变");
    assert_eq!(l64, l256, "LFO 输出不得随块长 64/256 改变");
    assert_eq!(r64, r100);
    assert_eq!(r64, r256);
}

/// SF2 Mod/Vib LFO 接音高 + 块内起音 + 弯音换速：输出必须与块长无关。
///
/// 回归：SF2 分支曾在每个事件分段/块边界重复 `refresh_lfo` 并误用段首坐标，
/// 导致同一事件序列按 64/128/256/1024 块长渲染与 512 参考波形分叉。
#[test]
fn sf2_lfo_output_is_independent_of_block_size() {
    use crate::sf_parser::sf2_runtime::Sf2Runtime;
    let sr = 48_000u32;
    let sample: Vec<f32> = (0..2_048)
        .map(|i| (2.0 * std::f32::consts::PI * 40.0 * i as f32 / 2_048.0).sin() * 0.35)
        .collect();
    let sf2 = Arc::new(Sf2Runtime {
        mods: Box::new([]),
        key_fixed: -1,
        vel_fixed: -1,
        mod_env: [0.0, 0.01, 0.0, 0.01, 1.0, 0.01],
        mod_env_tc: [0.0; 6],
        mod_env_key_hold: 0.0,
        mod_env_key_decay: 0.0,
        mod_env_has_mod: false,
        lfo_has_mod: false,
        mod_lfo_delay: 0.001,
        mod_lfo_freq: 8.176,
        mod_lfo_delay_tc: -12_000.0,
        mod_lfo_freq_tc: 0.0,
        vib_lfo_delay: 0.001,
        vib_lfo_freq: 8.176,
        vib_lfo_delay_tc: -12_000.0,
        vib_lfo_freq_tc: 0.0,
        mod_lfo_to_pitch: 600.0,
        vib_lfo_to_pitch: 300.0,
        mod_env_to_pitch: 0.0,
        mod_lfo_to_filter: 0.0,
        mod_env_to_filter: 0.0,
        mod_lfo_to_volume: 0.0,
        chorus_send: 0.0,
        reverb_send: 0.0,
        cc_mask: 0,
        uses_key_pressure: false,
        uses_channel_pressure: false,
        uses_pitch_wheel: false,
    });
    let events = vec![
        SynthEvent::NoteOn {
            track: 0,
            sample: 0,
            channel: 0,
            key: 60,
            velocity: 100,
            end_sample: 48_000,
        },
        SynthEvent::Control {
            sample: 64,
            channel: 0,
            event: ControlEvent::PitchBend(0.6),
        },
        SynthEvent::NoteOn {
            track: 0,
            sample: 137,
            channel: 0,
            key: 67,
            velocity: 90,
            end_sample: 48_000,
        },
        SynthEvent::Control {
            sample: 300,
            channel: 0,
            event: ControlEvent::PitchBend(-0.5),
        },
        SynthEvent::Control {
            sample: 700,
            channel: 0,
            event: ControlEvent::PitchBend(0.0),
        },
    ];
    let render = |block: usize| -> (Vec<f32>, Vec<f32>) {
        let mut synth = CpuSynth::new(sr);
        synth.set_interpolation(1);
        let mut map = vec![Vec::new(); 128];
        let key_info = || crate::sf_parser::KeyInfo {
            sample_data: Arc::from(sample.clone()),
            interp: 1,
            loop_mode: crate::sf_parser::LoopMode::LoopContinuous,
            loop_start: 0,
            loop_end: 2_047,
            ampeg_attack: 0.001,
            ampeg_decay: 0.001,
            ampeg_sustain: 1.0,
            ampeg_release: 0.01,
            lovel: 0,
            hivel: 127,
            sf2: Some(Arc::clone(&sf2)),
            ..Default::default()
        };
        for key in [60u8, 67] {
            map[key as usize] = vec![key_info()];
        }
        synth.port_key_maps[0] = Arc::new(vec![KeyMapEntry::expanded(0, 0, map)]);
        synth.load_events(events.clone());
        let mut left = Vec::new();
        let mut right = Vec::new();
        let mut done = 0usize;
        while done < 8_192 {
            let n = block.min(8_192 - done);
            let mut bufs = buffers(n);
            synth.render_range(&mut bufs, 0, n);
            left.extend_from_slice(&bufs[0].left);
            right.extend_from_slice(&bufs[0].right);
            done += n;
        }
        (left, right)
    };
    let (ref_l, ref_r) = render(512);
    assert!(ref_l.iter().chain(&ref_r).all(|v| v.is_finite()));
    let peak = ref_l
        .iter()
        .chain(&ref_r)
        .fold(0.0f32, |m, v| m.max(v.abs()));
    assert!(
        peak > 1e-3 && peak < 4.0,
        "SF2 LFO/换速应输出有界音频，peak={peak}"
    );
    for block in [64usize, 128, 256, 1024] {
        let (l, r) = render(block);
        assert_eq!(l, ref_l, "SF2 LFO 输出不得随块长 {block} 改变");
        assert_eq!(r, ref_r, "SF2 LFO 右声道不得随块长 {block} 改变");
    }
}

/// 单层同帧 NoteOn 在创建前预测每键淘汰：与关闭预测的参考路径逐样本/状态一致。
#[test]
fn early_key_reject_matches_reference_state_and_audio() {
    use std::path::Path;

    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("tone.wav");
    let sfz = dir.path().join("tone.sfz");
    let sr = 48_000u32;
    let mut w = hound::WavWriter::create(
        &wav,
        hound::WavSpec {
            channels: 1,
            sample_rate: sr,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )
    .unwrap();
    for i in 0..4800 {
        let s = (2.0 * std::f32::consts::PI * 440.0 * i as f32 / sr as f32).sin() * 0.5;
        w.write_sample((s * i16::MAX as f32) as i16).unwrap();
    }
    w.finalize().unwrap();
    std::fs::write(&sfz, "<region>\nsample=tone.wav key=60\n").unwrap();
    assert!(Path::new(&sfz).exists());

    // 同帧大量同键事件：降序（后到更弱，触发提前拒绝）与升序（新音更强，淘汰旧音）
    // 混合，覆盖 pending 同帧竞争与 dup/释放状态。
    let mut events = Vec::new();
    for i in 0..300u32 {
        let vel = match i % 3 {
            0 => 1 + (i % 127) as u8,
            1 => 127 - (i % 127) as u8,
            _ => 64 + (i % 32) as u8,
        };
        events.push(SynthEvent::NoteOn {
            track: 0,
            sample: 0,
            channel: 0,
            key: 60,
            velocity: vel,
            end_sample: u64::MAX,
        });
    }
    let make = |early: bool| {
        let mut synth = CpuSynth::new(sr);
        synth
            .load_dense_soundfonts(0, std::slice::from_ref(&sfz))
            .unwrap();
        synth.set_key_voice_limit(Some(4));
        synth.set_early_key_reject(early);
        synth
    };
    let mut reference = make(false);
    let mut early = make(true);
    reference.load_events(events.clone());
    early.load_events(events);
    let mut ref_bufs = buffers(512);
    let mut early_bufs = buffers(512);
    reference.render_range(&mut ref_bufs, 0, 512);
    early.render_range(&mut early_bufs, 0, 512);
    let mut max_diff = 0.0f32;
    for (a, b) in ref_bufs.iter().zip(early_bufs.iter()) {
        for (x, y) in a
            .left
            .iter()
            .zip(b.left.iter())
            .chain(a.right.iter().zip(b.right.iter()))
        {
            max_diff = max_diff.max((*x - *y).abs());
        }
    }
    assert!(
        max_diff <= 1e-6,
        "提前拒绝不得改变音频输出（只允许并行分片归约的舍入差）: {max_diff}"
    );
    assert_eq!(
        reference.voice_stats(),
        early.voice_stats(),
        "声部统计必须一致"
    );
    assert_eq!(early.voices.len(), reference.voices.len(), "存活声部数一致");
    assert_eq!(
        early.voices.iter().map(|v| v.velocity).collect::<Vec<_>>(),
        reference
            .voices
            .iter()
            .map(|v| v.velocity)
            .collect::<Vec<_>>(),
        "存活声部力度/顺序一致"
    );
    let slot = CpuSynth::key_slot(0, 60);
    assert_eq!(
        early.key_indices[slot].len(),
        reference.key_indices[slot].len(),
        "按键索引长度一致"
    );
    let (r, e) = (
        reference.voice_lifetime_stats(),
        early.voice_lifetime_stats(),
    );
    assert_eq!(e.total, r.total, "存活时长样本总数一致");
    assert_eq!(e.killed_total, r.killed_total, "淘汰时长样本数一致");
    assert_eq!(e.buckets, r.buckets, "存活时长分桶一致");
    assert_eq!(e.killed, r.killed, "淘汰时长分桶一致");
}

/// 块内结束的 voice 仍要标记"本块出过声"：混音台空闲通道跳过否则会
/// 把整颗短音符（或 release 尾音）当静音丢掉。
#[test]
fn channel_mask_keeps_voices_that_finish_in_block() {
    let Some(sfz) = std::env::var_os("YINHE_TEST_SFZ") else {
        eprintln!("GUARD_SKIP: 缺少 YINHE_TEST_SFZ 音色库");
        return; // 无测试音色库时跳过（CI）
    };
    let mut synth = CpuSynth::new(48_000);
    synth
        .load_dense_soundfonts(1, &[PathBuf::from(sfz)])
        .expect("load soundfont");
    synth.load_events(vec![SynthEvent::NoteOn {
        track: 0,
        sample: 0,
        channel: 1,
        key: 60,
        velocity: 100,
        end_sample: 240,
    }]);
    // 一块足够长，保证整颗音符（含 release）在块内结束。
    let mut bufs = buffers(48_000 * 3);
    synth.render_to_mixer(&mut bufs);
    assert_eq!(synth.voice_count(), 0, "音符应已在块内结束");
    synth.refresh_channel_mask();
    assert!(
        synth.channel_mask()[0] & (1 << 1) != 0,
        "块内结束的通道必须标记为出过声"
    );
    synth.clear_channel_mask();
    assert_eq!(synth.channel_mask(), &[0; 4]);
}

/// OwnLc 轨的实际输出在 home LC dense，而非源 MIDI 通道 dense：
/// 块末存活与块内结束两条路径都必须按 `track_output_dense` 标记活跃位图。
#[test]
fn channel_mask_uses_own_lc_routed_dense() {
    let make = || {
        let mut synth = CpuSynth::new(48_000);
        let mut map = vec![Vec::new(); 128];
        map[60] = vec![crate::sf_parser::KeyInfo {
            sample_data: Arc::from(vec![0.25f32; 4_800]),
            offset: 0,
            lovel: 0,
            hivel: 127,
            ..Default::default()
        }];
        synth.port_key_maps[0] = Arc::new(vec![KeyMapEntry::expanded(0, 0, map)]);
        // 源 MIDI 通道 0（dense 0）的 track 1 走 OwnLc → home LC dense 1。
        synth.set_track_output_dense(vec![u32::MAX, 1]);
        synth
    };
    let on = |end_sample: u64| SynthEvent::NoteOn {
        track: 1,
        sample: 0,
        channel: 0,
        key: 60,
        velocity: 100,
        end_sample,
    };

    // 块末仍存活：refresh_channel_mask 走输出路由。
    let mut alive = make();
    alive.send_event(on(u64::MAX));
    let mut bufs = buffers(512);
    alive.render_to_mixer(&mut bufs);
    assert_eq!(alive.voice_count(), 1);
    alive.refresh_channel_mask();
    assert_eq!(
        alive.channel_mask()[0] & ((1 << 0) | (1 << 1)),
        1 << 1,
        "存活 voice 必须标记 routed dense 1，而非源通道 dense 0"
    );
    alive.clear_channel_mask();

    // 块内结束：retain 里的 died 掩码同样走输出路由，音频落 dense 1。
    let mut short = make();
    short.send_event(on(100));
    let mut long_bufs = buffers(4_800);
    short.render_to_mixer(&mut long_bufs);
    assert_eq!(short.voice_count(), 0, "音符应在块内结束");
    short.refresh_channel_mask();
    assert_eq!(
        short.channel_mask()[0] & ((1 << 0) | (1 << 1)),
        1 << 1,
        "块内结束的 voice 必须标记 routed dense 1"
    );
    assert!(
        long_bufs[1].left.iter().any(|&v| v != 0.0),
        "音频应落 dense 1"
    );
    assert!(
        long_bufs[0].left.iter().all(|&v| v == 0.0),
        "源 MIDI dense 0 不应出声"
    );
}

/// 每轨峰值按输出块累积：后续事件段没有 voice 时不能把整块读数清零。
#[test]
fn track_peak_accumulates_across_segments() {
    let Some(sfz) = std::env::var_os("YINHE_TEST_SFZ") else {
        eprintln!("GUARD_SKIP: 缺少 YINHE_TEST_SFZ 音色库");
        return; // 无测试音色库时跳过（CI）
    };
    let mut synth = CpuSynth::new(48_000);
    synth
        .load_dense_soundfonts(0, &[PathBuf::from(sfz)])
        .expect("load soundfont");
    synth.load_events(vec![SynthEvent::NoteOn {
        track: 0,
        sample: 0,
        channel: 0,
        key: 60,
        velocity: 100,
        end_sample: 240,
    }]);
    let mut bufs = buffers(48_000 + 512);
    // 第一段：整颗音符（含 release）渲染完。
    synth.render_range(&mut bufs, 0, 48_000);
    let first = synth.track_peak(0);
    assert!(first.0 > 0.0 || first.1 > 0.0, "音符应有峰值");
    assert_eq!(synth.voice_count(), 0, "音符应已结束");
    // 第二段：本块已无 voice，峰值必须保留第一段的结果。
    synth.render_range(&mut bufs, 48_000, 512);
    assert_eq!(synth.track_peak(0), first, "段末无 voice 不得清零峰值");
    // 新块开始才清零。
    synth.reset_track_peaks();
    assert_eq!(synth.track_peak(0), (0.0, 0.0));
}

/// 事件在正确帧生效：NoteOn 在块中间（sample 256）时前半块静音。
#[test]
fn note_on_starts_at_event_frame() {
    let Some(sfz) = std::env::var_os("YINHE_TEST_SFZ") else {
        eprintln!("GUARD_SKIP: 缺少 YINHE_TEST_SFZ 音色库");
        return; // 无测试音色库时跳过（CI）
    };
    let mut synth = CpuSynth::new(48_000);
    synth
        .load_dense_soundfonts(0, &[PathBuf::from(sfz)])
        .expect("load soundfont");
    synth.load_events(vec![SynthEvent::NoteOn {
        track: 0,
        sample: 256,
        channel: 0,
        key: 60,
        velocity: 100,
        end_sample: 48_000,
    }]);
    let mut bufs = buffers(512);
    synth.render_to_mixer(&mut bufs);
    let head_energy: f32 = bufs[0].left[..256].iter().map(|v| v.abs()).sum();
    let tail_energy: f32 = bufs[0].left[256..].iter().map(|v| v.abs()).sum();
    assert_eq!(head_energy, 0.0, "起始帧前不得发声");
    assert!(tail_energy > 0.0, "起始帧后应有输出");
}
/// 重叠音符精确释放（回归：显式 NoteOff 的 FIFO 错位——短音符的结束会
/// 释放长音符——是「音符被截断」的根因；NoteOn 自带 end_sample 后消除）。
#[test]
fn overlapping_notes_end_precisely() {
    let Some(sfz) = std::env::var_os("YINHE_TEST_SFZ") else {
        eprintln!("GUARD_SKIP: 缺少 YINHE_TEST_SFZ 音色库");
        return;
    };
    let mut synth = CpuSynth::new(48_000);
    synth
        .load_dense_soundfonts(0, &[PathBuf::from(sfz)])
        .expect("load soundfont");
    synth.load_events(vec![
        SynthEvent::NoteOn {
            track: 0,
            sample: 0,
            channel: 0,
            key: 60,
            velocity: 100,
            end_sample: 48_000,
        },
        SynthEvent::NoteOn {
            track: 0,
            sample: 0,
            channel: 0,
            key: 60,
            velocity: 60,
            end_sample: 4_800,
        },
    ]);
    let mut bufs = buffers(4_800);
    synth.render_to_mixer(&mut bufs);
    let long = synth
        .voices
        .iter()
        .find(|v| v.velocity == 100)
        .expect("长音符应在响");
    assert!(!long.released, "短音符结束不得释放长音符（FIFO 错位回归）");
    let short = synth.voices.iter().find(|v| v.velocity == 60);
    assert!(
        short.is_none_or(|v| v.released || v.finished()),
        "短音符到期应已释放"
    );
}

/// 完全重复合批（黑乐谱重复 NoteOn）：同参数 NoteOn 合成一个 voice，
/// 输出 = 单个 × 2（线性等价）；不同参数不得误合并。
#[test]
fn duplicate_note_on_batches_into_one_voice() {
    let Some(sfz) = std::env::var_os("YINHE_TEST_SFZ") else {
        eprintln!("GUARD_SKIP: 缺少 YINHE_TEST_SFZ 音色库");
        return;
    };
    let load = || {
        let mut synth = CpuSynth::new(48_000);
        synth
            .load_dense_soundfonts(0, &[PathBuf::from(&sfz)])
            .expect("load soundfont");
        synth
    };
    let on = |velocity: u8, end_sample: u64| SynthEvent::NoteOn {
        track: 0,
        sample: 0,
        channel: 0,
        key: 60,
        velocity,
        end_sample,
    };

    let mut single = load();
    single.load_events(vec![on(100, 48_000)]);
    let mut bufs1 = buffers(512);
    single.render_to_mixer(&mut bufs1);

    let mut dup = load();
    dup.load_events(vec![on(100, 48_000), on(100, 48_000)]);
    let mut bufs2 = buffers(512);
    dup.render_to_mixer(&mut bufs2);
    assert_eq!(dup.voices.len(), 1, "完全重复 NoteOn 应合批为一个 voice");
    assert_eq!(dup.voices[0].dup, 2);
    for i in 0..512 {
        assert!(
            (bufs2[0].left[i] - 2.0 * bufs1[0].left[i]).abs() < 1e-4,
            "合批输出应等于 2 倍单音（样本 {i}）"
        );
    }

    let mut diff = load();
    diff.load_events(vec![on(100, 48_000), on(100, 24_000), on(60, 48_000)]);
    let mut bufs3 = buffers(512);
    diff.render_to_mixer(&mut bufs3);
    assert_eq!(diff.voices.len(), 3, "参数不同不得合并");
}

/// 合批 voice 的 NoteOff 引用消耗：逐个递减，归 1 才释放。
#[test]
fn batched_voice_needs_all_note_offs_to_release() {
    let Some(sfz) = std::env::var_os("YINHE_TEST_SFZ") else {
        eprintln!("GUARD_SKIP: 缺少 YINHE_TEST_SFZ 音色库");
        return;
    };
    let load = || {
        let mut synth = CpuSynth::new(48_000);
        synth
            .load_dense_soundfonts(0, &[PathBuf::from(&sfz)])
            .expect("load soundfont");
        synth
    };
    let on = SynthEvent::NoteOn {
        track: 0,
        sample: 0,
        channel: 0,
        key: 60,
        velocity: 100,
        end_sample: 192_000,
    };
    let off = |sample: u64| SynthEvent::NoteOff {
        sample,
        channel: 0,
        key: 60,
    };

    let mut one_off = load();
    one_off.load_events(vec![on, on, off(256)]);
    let mut bufs1 = buffers(512);
    one_off.render_to_mixer(&mut bufs1);
    assert_eq!(one_off.voices.len(), 1);
    assert_eq!(one_off.voices[0].dup, 1, "第一个 NoteOff 只消耗引用");
    assert!(!one_off.voices[0].released, "尚有一个引用，不得释放");

    let mut two_off = load();
    two_off.load_events(vec![on, off(256), off(512)]);
    let mut bufs2 = buffers(1024);
    two_off.render_to_mixer(&mut bufs2);
    assert_eq!(two_off.voices[0].dup, 1);
    assert!(two_off.voices[0].released, "最后一个 NoteOff 应释放");
}

/// 每键（channel+key）活跃 voice 上限：同一 key 5 个递增力度音符 +
/// key_voice_limit=4 → 保留 4 个最强 voice（杀 velocity 最低的 20）。
#[test]
fn key_voice_limit_kills_quietest() {
    let mut synth = two_hat_layers(0);
    synth.set_key_voice_limit(Some(4));
    let events = (0..5u8)
        .map(|i| SynthEvent::NoteOn {
            track: 0,
            sample: 0,
            channel: 0,
            key: 42,
            velocity: 20 + i * 20,
            end_sample: 48_000,
        })
        .collect();
    synth.load_events(events);
    let mut bufs = buffers(512);
    synth.render_to_mixer(&mut bufs);
    assert_eq!(
        synth.voice_count(),
        4,
        "每键上限 4 应限制同 key 活跃 voice 数"
    );
    let mut vels: Vec<u8> = synth.voices.iter().map(|v| v.velocity).collect();
    vels.sort_unstable();
    assert_eq!(vels, vec![40, 60, 80, 100], "应淘汰力度最低的旧 voice");
}

/// 每键上限同样约束 release 触发层：limit=1 时 NoteOff 产生释放层后，
/// 旧主音组被淘汰，不能出现主音 + 释放层同时占两个名额。
#[test]
fn key_voice_limit_counts_release_layers() {
    let mut synth = CpuSynth::new(48_000);
    let mut map = vec![Vec::new(); 128];
    map[60] = vec![crate::sf_parser::KeyInfo {
        sample_data: Arc::from(vec![0.5f32; 4_800]),
        ..Default::default()
    }];
    let mut release = vec![Vec::new(); 128];
    release[60] = vec![crate::sf_parser::KeyInfo {
        sample_data: Arc::from(vec![0.25f32; 4_800]),
        ..Default::default()
    }];
    synth.port_key_maps[0] = Arc::new(vec![KeyMapEntry::expanded_full(
        0,
        0,
        map,
        release,
        Vec::new(),
        Vec::new(),
    )]);
    synth.set_key_voice_limit(Some(1));

    synth.dispatch_event(
        &SynthEvent::NoteOn {
            track: 0,
            sample: 0,
            channel: 0,
            key: 60,
            velocity: 100,
            end_sample: 48_000,
        },
        0,
        0,
    );
    synth.dispatch_event(
        &SynthEvent::NoteOff {
            sample: 64,
            channel: 0,
            key: 60,
        },
        64,
        0,
    );
    let slot = CpuSynth::key_slot(0, 60);
    assert_eq!(
        synth.key_indices[slot].len(),
        1,
        "release 层也计入每键上限，应淘汰旧主音组"
    );
    let alive: Vec<&CpuVoice> = synth
        .voices
        .iter()
        .filter(|v| !v.finished() && !v.is_killed())
        .collect();
    assert_eq!(alive.len(), 1);
    assert!(alive[0].is_release_trigger, "留下的是 release 触发层");
}

/// 回归：切换音色库后 key map 必须替换为新库（否则表现为"换库无效"）。
#[test]
fn loading_new_soundfont_replaces_key_map() {
    use std::path::Path;

    fn write_tone(dir: &Path, name: &str, freq: f32) -> std::path::PathBuf {
        let wav = dir.join(format!("{name}.wav"));
        let sfz = dir.join(format!("{name}.sfz"));
        let sr = 48_000u32;
        let mut w = hound::WavWriter::create(
            &wav,
            hound::WavSpec {
                channels: 1,
                sample_rate: sr,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )
        .unwrap();
        for i in 0..4800 {
            let s = (2.0 * std::f32::consts::PI * freq * i as f32 / sr as f32).sin() * 0.5;
            w.write_sample((s * i16::MAX as f32) as i16).unwrap();
        }
        w.finalize().unwrap();
        std::fs::write(&sfz, format!("<region>\nsample={name}.wav key=60\n")).unwrap();
        sfz
    }

    let dir = tempfile::tempdir().unwrap();
    let a = write_tone(dir.path(), "a", 220.0);
    let b = write_tone(dir.path(), "b", 880.0);

    let mut synth = CpuSynth::new(48_000);
    synth.load_dense_soundfonts_many(&[0], &[a]).unwrap();
    let pa = synth.port_key_maps[0][0].map()[60][0].sample_data.as_ptr() as usize;
    synth.load_dense_soundfonts_many(&[0], &[b]).unwrap();
    let pb = synth.port_key_maps[0][0].map()[60][0].sample_data.as_ptr() as usize;
    assert_ne!(pa, pb, "切换音色库后 key map 必须替换为新库的采样");
}

/// 多层 region（同一 key/vel 有多个 region）：NoteOn 为每层建 voice，
/// NoteOff 整组释放——不能只播最强一层（鼓偏侧/旋律丢泛音的根因）。
#[test]
fn multi_layer_note_on_spawns_one_voice_per_region_and_off_releases_group() {
    use std::path::Path;

    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("tone.wav");
    let sfz = dir.path().join("multi.sfz");
    let sr = 48_000u32;
    let mut w = hound::WavWriter::create(
        &wav,
        hound::WavSpec {
            channels: 1,
            sample_rate: sr,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )
    .unwrap();
    for i in 0..4800 {
        let s = (2.0 * std::f32::consts::PI * 440.0 * i as f32 / sr as f32).sin() * 0.5;
        w.write_sample((s * i16::MAX as f32) as i16).unwrap();
    }
    w.finalize().unwrap();
    // 两层同 key/vel、中心声像、不同音量 → 不会被 merge_stereo_pairs 合并。
    std::fs::write(
        &sfz,
        "<region>\nsample=tone.wav key=60 volume=0\n<region>\nsample=tone.wav key=60 volume=-6\n",
    )
    .unwrap();
    assert!(Path::new(&sfz).exists());

    let mut synth = CpuSynth::new(sr);
    synth.load_dense_soundfonts_many(&[0], &[sfz]).unwrap();
    let map = synth.port_key_maps[0][0].map();
    assert_eq!(
        crate::sf_parser::select_key_infos(map, 60, 100)
            .expect("key60")
            .len(),
        2,
        "两个 region 同一 vel 应保留两层"
    );

    synth.load_events(vec![
        SynthEvent::NoteOn {
            track: 0,
            sample: 0,
            channel: 0,
            key: 60,
            velocity: 100,
            end_sample: 9600,
        },
        SynthEvent::NoteOff {
            sample: 2400,
            channel: 0,
            key: 60,
        },
    ]);
    // 渲染到 NoteOff 之后（512×5 = 2560 > 2400）
    let mut bufs = buffers(512);
    for _ in 0..5 {
        synth.render_to_mixer(&mut bufs);
    }
    assert_eq!(synth.voice_count(), 2, "每个 region 层一个 voice");
    assert!(
        synth.voices.iter().all(|v| v.released),
        "NoteOff 必须整组释放，不能只释放一层"
    );
}

/// 全局 voice 超限淘汰必须按层组进行：两层音色只能整组消失，
/// 不能只杀一层（否则鼓只剩左声道）。
#[test]
fn global_evict_kills_whole_layer_group() {
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("tone.wav");
    let sfz = dir.path().join("multi.sfz");
    let sr = 48_000u32;
    let mut w = hound::WavWriter::create(
        &wav,
        hound::WavSpec {
            channels: 1,
            sample_rate: sr,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )
    .unwrap();
    for i in 0..4800 {
        let s = (2.0 * std::f32::consts::PI * 440.0 * i as f32 / sr as f32).sin() * 0.5;
        w.write_sample((s * i16::MAX as f32) as i16).unwrap();
    }
    w.finalize().unwrap();
    std::fs::write(
        &sfz,
        "<region>\nsample=tone.wav key=60 volume=0\n<region>\nsample=tone.wav key=60 volume=-6\n",
    )
    .unwrap();

    let mut synth = CpuSynth::new(sr);
    synth.load_dense_soundfonts_many(&[0], &[sfz]).unwrap();
    synth.set_max_voices(1);
    synth.load_events(vec![SynthEvent::NoteOn {
        track: 0,
        sample: 0,
        channel: 0,
        key: 60,
        velocity: 100,
        end_sample: 9600,
    }]);
    let mut bufs = buffers(512);
    synth.render_to_mixer(&mut bufs);

    assert_eq!(synth.voices.len(), 2, "两层 voice 都应创建");
    assert!(
        synth.voices.iter().all(|v| v.is_killed()),
        "全局超限必须整组淘汰，不能只杀一层"
    );
    let stats = synth.voice_stats();
    assert_eq!(stats.evicted_global, 2, "全局淘汰应单独计数");
    assert_eq!(stats.evicted_per_key, 0, "不得混入每键计数");
    assert_eq!(stats.active, 0, "被淘汰声部不再算活跃");
    assert_eq!(stats.fading, 2, "淡出中的整组仍计入 fading");
    assert_eq!(stats.alive(), 2);
}

/// dense 通道 40（第 3 个 MIDI port 起）必须能发声：MAX_CHANNELS 是 256，
/// 不能按 2 端口截断（回归：>32 通道静默丢弃）。
#[test]
fn channel_above_32_sounds() {
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("tone.wav");
    let sfz = dir.path().join("one.sfz");
    let sr = 48_000u32;
    let mut w = hound::WavWriter::create(
        &wav,
        hound::WavSpec {
            channels: 1,
            sample_rate: sr,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )
    .unwrap();
    for i in 0..4800 {
        let s = (2.0 * std::f32::consts::PI * 440.0 * i as f32 / sr as f32).sin() * 0.5;
        w.write_sample((s * i16::MAX as f32) as i16).unwrap();
    }
    w.finalize().unwrap();
    std::fs::write(&sfz, "<region>\nsample=tone.wav key=60\n").unwrap();

    let mut synth = CpuSynth::new(sr);
    synth.load_dense_soundfonts(40, &[sfz]).unwrap();
    synth.load_events(vec![SynthEvent::NoteOn {
        track: 0,
        sample: 0,
        channel: 40,
        key: 60,
        velocity: 100,
        end_sample: 9600,
    }]);
    let mut bufs: Vec<ChannelBuffers> = (0..41)
        .map(|_| ChannelBuffers {
            left: vec![0.0; 512],
            right: vec![0.0; 512],
        })
        .collect();
    synth.render_to_mixer(&mut bufs);

    let energy: f32 = bufs[40].left.iter().map(|v| v.abs()).sum();
    assert!(energy > 0.0, "通道 40 应有输出");
    assert!(bufs[0].left.iter().all(|&v| v == 0.0), "通道 0 不应被串音");
}

/// 三小节：合成 voice 的最小音色（单层、常量样本）。
fn two_hat_layers(exclusive: u8) -> CpuSynth {
    let mut synth = CpuSynth::new(48_000);
    let mut map = vec![Vec::new(); 128];
    for key in [42u8, 46u8] {
        map[key as usize] = vec![crate::sf_parser::KeyInfo {
            sample_data: Arc::from(vec![0.5f32; 4_800]),
            lovel: 0,
            hivel: 127,
            exclusive_class: exclusive,
            ..Default::default()
        }];
    }
    synth.port_key_maps[0] = Arc::new(vec![KeyMapEntry::expanded(0, 0, map)]);
    synth
}

/// SF2 exclusiveClass：同通道同类新音符掐掉旧 voice（闭镲/开镲互斥）。
#[test]
fn exclusive_class_chokes_previous_voice() {
    let mut synth = two_hat_layers(1);
    synth.send_event(SynthEvent::NoteOn {
        track: 0,
        sample: 0,
        channel: 0,
        key: 42,
        velocity: 100,
        end_sample: 48_000,
    });
    synth.send_event(SynthEvent::NoteOn {
        track: 0,
        sample: 512,
        channel: 0,
        key: 46,
        velocity: 100,
        end_sample: 48_000,
    });
    let mut bufs = buffers(1024);
    synth.render_to_mixer(&mut bufs);
    assert_eq!(synth.voice_count(), 1, "先前的闭镲应被开镲掐掉");
    assert_eq!(synth.voices[0].key, 46, "留下的是新音符");
}

/// exclusiveClass == 0（或不同 class）不互相掐音。
#[test]
fn no_exclusive_class_keeps_both_voices() {
    let mut synth = two_hat_layers(0);
    synth.send_event(SynthEvent::NoteOn {
        track: 0,
        sample: 0,
        channel: 0,
        key: 42,
        velocity: 100,
        end_sample: 48_000,
    });
    synth.send_event(SynthEvent::NoteOn {
        track: 0,
        sample: 512,
        channel: 0,
        key: 46,
        velocity: 100,
        end_sample: 48_000,
    });
    let mut bufs = buffers(1024);
    synth.render_to_mixer(&mut bufs);
    assert_eq!(synth.voice_count(), 2);
}

/// CC74 对**正在发声**的 voice 生效（per-voice 相对偏移，不是新建音符才生效）。
#[test]
fn cc74_updates_sounding_voice_cutoff() {
    let mut synth = CpuSynth::new(48_000);
    let mut map = vec![Vec::new(); 128];
    map[60] = vec![crate::sf_parser::KeyInfo {
        sample_data: Arc::from(vec![0.5f32; 48_000]),
        lovel: 0,
        hivel: 127,
        cutoff: 8_000.0,
        ..Default::default()
    }];
    synth.port_key_maps[0] = Arc::new(vec![KeyMapEntry::expanded(0, 0, map)]);
    synth.send_event(SynthEvent::NoteOn {
        track: 0,
        sample: 0,
        channel: 0,
        key: 60,
        velocity: 100,
        end_sample: 96_000,
    });
    synth.send_event(SynthEvent::Control {
        sample: 512,
        channel: 0,
        event: ControlEvent::Raw(74, 0.0),
    });
    let mut bufs = buffers(1024);
    synth.render_to_mixer(&mut bufs);
    let cutoff = synth.voices[0].cutoff;
    assert!(
        (cutoff - 8_000.0 / 16.0).abs() < 0.5,
        "CC74=0 应把 8kHz 压到 1/16（实际 {cutoff}）"
    );
}

/// CC120 All Sound Off 立即结束该通道全部 voice。
#[test]
fn cc120_all_sound_off_kills_voices() {
    let mut synth = two_hat_layers(0);
    synth.send_event(SynthEvent::NoteOn {
        track: 0,
        sample: 0,
        channel: 0,
        key: 42,
        velocity: 100,
        end_sample: 48_000,
    });
    synth.send_event(SynthEvent::Control {
        sample: 256,
        channel: 0,
        event: ControlEvent::Raw(120, 0.0),
    });
    let mut bufs = buffers(1024);
    synth.render_to_mixer(&mut bufs);
    assert_eq!(synth.voice_count(), 0);
}

/// CC123 All Notes Off：释放（而非立即杀掉）非踏板保持的 voice。
#[test]
fn cc123_releases_voices() {
    let mut synth = two_hat_layers(0);
    synth.send_event(SynthEvent::NoteOn {
        track: 0,
        sample: 0,
        channel: 0,
        key: 42,
        velocity: 100,
        end_sample: 48_000,
    });
    synth.send_event(SynthEvent::Control {
        sample: 256,
        channel: 0,
        event: ControlEvent::Raw(123, 0.0),
    });
    let mut bufs = buffers(2048);
    synth.render_to_mixer(&mut bufs);
    assert_eq!(synth.voice_count(), 0, "All Notes Off 后尾音应结束");
}

/// 工程级音源参数必须在 load_events / seek 的通道重置中保留。
#[test]
fn synth_params_survive_channel_reset() {
    let mut synth = CpuSynth::new(48_000);
    let params = yinhe_types::SynthParams {
        brightness_cents: 1200.0,
        volume_db: -6.0,
        ..Default::default()
    };
    synth.set_synth_params(0, params);
    synth.load_events(Vec::new());
    assert_eq!(synth.channels[0].synth, params);
    synth.seek(0);
    assert_eq!(synth.channels[0].synth, params);
}

/// 每轨 LC：两条 Track 的声音必须进入不同 dense 缓冲，而不是共享 MIDI 通道。
#[test]
fn per_track_output_routes_to_separate_buffers() {
    let mut synth = CpuSynth::new(48_000);
    let mut map = vec![Vec::new(); 128];
    let mut interleaved = Vec::with_capacity(4_800 * 2);
    for _ in 0..4_800 {
        interleaved.push(0.25);
        interleaved.push(0.25);
    }
    for key in [60u8, 62u8] {
        map[key as usize] = vec![crate::sf_parser::KeyInfo {
            sample_data: Arc::from(interleaved.clone()),
            is_stereo: true,
            offset: 0,
            lovel: 0,
            hivel: 127,
            ..Default::default()
        }];
    }
    synth.port_key_maps[0] = Arc::new(vec![KeyMapEntry::expanded(0, 0, map)]);
    synth.set_track_output_dense(vec![0, 1]);
    synth.send_event(SynthEvent::NoteOn {
        track: 0,
        sample: 0,
        channel: 0,
        key: 60,
        velocity: 100,
        end_sample: 48_000,
    });
    synth.send_event(SynthEvent::NoteOn {
        track: 1,
        sample: 0,
        channel: 0,
        key: 62,
        velocity: 100,
        end_sample: 48_000,
    });

    let mut bufs = buffers(512);
    synth.render_to_mixer(&mut bufs);
    let sum0: f32 = bufs[0].left.iter().map(|v| v.abs()).sum();
    let sum1: f32 = bufs[1].left.iter().map(|v| v.abs()).sum();
    assert!(sum0 > 0.0, "track 0 应写入 buffer 0");
    assert!(sum1 > 0.0, "track 1 应写入 buffer 1");
}

/// CC121 Reset All Controllers 必须保留 SFZ `<control> set_ccN=v` 默认值。
///
/// Starry Studio Grand 用 `set_cc14=127` + `xfin_locc14=0` 把 CC14 当音量开关；
/// MIDI 开头的 CC121 若把 CC14 清零，xfin 门控会让整层静音——表现为
/// 「播放头在走但完全没声音」。GM 默认控制器仍照常重置。
#[test]
fn cc121_reset_keeps_sfz_cc_defaults() {
    let mut synth = CpuSynth::new(48_000);
    synth.channel_cc_defaults[0] = vec![(14, 127)];
    synth.channels[0].set_cc_default(14, 127);
    synth.process_control_channel(0, ControlEvent::Raw(0x79, 127.0), 0, 0);
    assert_eq!(synth.channels[0].cc[14], 127, "SFZ set_cc14 必须保留");
    assert_eq!(synth.channels[0].cc[7], 0, "非 SFZ 控制器按 CC121 重置");
}

/// 块内非零位置起音后立即弯音换速：采样锚点时间差必须保留负号，
/// 不能让 `block_start_abs < anchor_abs` 触发 u64 下溢产生巨大采样。
#[test]
fn mid_block_note_on_pitch_bend_does_not_underflow_sample_time() {
    let mut synth = CpuSynth::new(48_000);
    let mut map = vec![Vec::new(); 128];
    let sample: Vec<f32> = (0..4_800)
        .map(|i| if i % 2 == 0 { 0.5 } else { -0.5 })
        .collect();
    map[60] = vec![crate::sf_parser::KeyInfo {
        sample_data: Arc::from(sample),
        interp: 1,
        speed_mult: 1.0,
        lovel: 0,
        hivel: 127,
        loop_mode: crate::sf_parser::LoopMode::LoopContinuous,
        loop_start: 0,
        loop_end: 4_000,
        ..Default::default()
    }];
    synth.port_key_maps[0] = Arc::new(vec![KeyMapEntry::expanded(0, 0, map)]);

    synth.seek(10_000);
    synth.send_event(SynthEvent::NoteOn {
        track: 0,
        sample: 10_100,
        channel: 0,
        key: 60,
        velocity: 100,
        end_sample: 20_000,
    });
    synth.send_event(SynthEvent::Control {
        sample: 10_200,
        channel: 0,
        event: ControlEvent::PitchBend(0.5),
    });
    let mut bufs = buffers(1_024);
    synth.render_range(&mut bufs, 0, 1_024);
    let peak = bufs[0]
        .left
        .iter()
        .chain(bufs[0].right.iter())
        .fold(0.0f32, |m, &v| m.max(v.abs()));
    assert!(
        peak.is_finite() && peak <= 4.0,
        "块内起音后换速不得下溢产生异常采样，peak={peak}"
    );
    assert!(
        bufs[0].left[300..600].iter().any(|v| v.abs() > 1e-4),
        "换速后应继续输出正常音频"
    );
}

/// 不同块长渲染同一组“块内起音 + 弯音换速”事件应逐样本一致。
#[test]
fn mid_block_pitch_bend_output_is_block_size_independent() {
    let render = |block: usize| -> (Vec<f32>, Vec<f32>) {
        let mut synth = CpuSynth::new(48_000);
        let mut map = vec![Vec::new(); 128];
        let sample: Vec<f32> = (0..4_800).map(|i| (i as f32 * 0.013).sin() * 0.5).collect();
        map[60] = vec![crate::sf_parser::KeyInfo {
            sample_data: Arc::from(sample),
            interp: 1,
            speed_mult: 1.0,
            lovel: 0,
            hivel: 127,
            loop_mode: crate::sf_parser::LoopMode::LoopContinuous,
            loop_start: 0,
            loop_end: 4_000,
            ..Default::default()
        }];
        synth.port_key_maps[0] = Arc::new(vec![KeyMapEntry::expanded(0, 0, map)]);
        synth.seek(10_000);
        synth.send_event(SynthEvent::NoteOn {
            track: 0,
            sample: 10_100,
            channel: 0,
            key: 60,
            velocity: 100,
            end_sample: 20_000,
        });
        synth.send_event(SynthEvent::Control {
            sample: 10_200,
            channel: 0,
            event: ControlEvent::PitchBend(0.5),
        });
        let mut left = Vec::new();
        let mut right = Vec::new();
        let mut done = 0usize;
        while done < 1_024 {
            let n = block.min(1_024 - done);
            let mut bufs = buffers(n);
            synth.render_range(&mut bufs, 0, n);
            left.extend_from_slice(&bufs[0].left);
            right.extend_from_slice(&bufs[0].right);
            done += n;
        }
        (left, right)
    };
    let (l128, r128) = render(128);
    let (l256, r256) = render(256);
    let (l1024, r1024) = render(1_024);
    for (a, b) in [(&l128, &l256), (&l128, &l1024)] {
        let diff = a
            .iter()
            .zip(b.iter())
            .fold(0.0f32, |m, (x, y)| m.max((x - y).abs()));
        assert!(diff <= 1e-6, "不同块长输出不一致：max_diff={diff}");
    }
    assert_eq!(r128, r256);
    assert_eq!(r128, r1024);
}

#[test]
fn fading_voice_does_not_evict_survivor_in_next_short_block() {
    let mut synth = two_hat_layers(0);
    synth.set_max_voices(1);
    synth.load_events(
        [42, 46]
            .into_iter()
            .map(|key| SynthEvent::NoteOn {
                track: 0,
                sample: 0,
                channel: 0,
                key,
                velocity: if key == 42 { 20 } else { 120 },
                end_sample: 9600,
            })
            .collect(),
    );
    let mut bufs = buffers(8);
    for _ in 0..2 {
        synth.render_to_mixer(&mut bufs);
        assert_eq!(synth.voices.len(), 2);
        assert!(synth.voices[0].is_killed());
        assert!(!synth.voices[1].is_killed());
        let stats = synth.voice_stats();
        assert_eq!(stats.active, 1, "淡出声部不能算入活跃数");
        assert_eq!(stats.fading, 1);
        assert_eq!(stats.alive(), 2);
    }
}

fn priority_note(key: u8, velocity: u8, sample: u64) -> SynthEvent {
    SynthEvent::NoteOn {
        track: 0,
        sample,
        channel: 0,
        key,
        velocity,
        end_sample: 9600,
    }
}

#[test]
fn same_frame_layer_priority_is_independent_of_order() {
    for velocities in [[120, 8], [8, 120]] {
        let mut synth = two_hat_layers(0);
        synth.set_key_voice_limit(Some(1));
        synth.load_events(
            velocities
                .into_iter()
                .map(|v| priority_note(42, v, 0))
                .collect(),
        );
        synth.render_to_mixer(&mut buffers(128));
        assert_eq!(synth.voices.len(), 1);
        assert_eq!(synth.voices[0].velocity, 120);
    }
}

#[test]
fn later_retrigger_can_replace_stronger_note() {
    let mut synth = two_hat_layers(0);
    synth.set_key_voice_limit(Some(1));
    synth.load_events(vec![priority_note(42, 120, 0), priority_note(42, 8, 32)]);
    synth.render_to_mixer(&mut buffers(128));
    assert_eq!(synth.voices.len(), 1);
    assert_eq!(synth.voices[0].velocity, 8);
    let stats = synth.voice_stats();
    assert!(stats.evicted_per_key >= 1, "每键限声淘汰应计数");
    assert_eq!(stats.evicted_global, 0, "不得混入全局计数");
    assert_eq!(stats.evicted_total(), stats.evicted_per_key);
}

/// 非限声的 SF2 互斥掐音（exclusiveClass）不应当被算作“限声淘汰”。
#[test]
fn eviction_counter_ignores_non_limit_chokes() {
    let mut synth = two_hat_layers(1);
    synth.send_event(SynthEvent::NoteOn {
        track: 0,
        sample: 0,
        channel: 0,
        key: 42,
        velocity: 100,
        end_sample: 48_000,
    });
    synth.send_event(SynthEvent::NoteOn {
        track: 0,
        sample: 512,
        channel: 0,
        key: 46,
        velocity: 100,
        end_sample: 48_000,
    });
    synth.render_to_mixer(&mut buffers(1024));
    let stats = synth.voice_stats();
    assert_eq!(stats.evicted_total(), 0);
    assert_eq!(stats.rejected_onsets, 0);
}

#[test]
fn attack_peak_protects_strong_note_under_global_pressure() {
    let mut synth = two_hat_layers(0);
    synth.load_events(vec![priority_note(42, 8, 0), priority_note(46, 120, 0)]);
    synth.render_to_mixer(&mut buffers(128));
    synth.voices[0].env_stage = 4;
    synth.voices[0].envelope = 1.0;
    synth.voices[1].env_stage = 1;
    synth.voices[1].envelope = 0.001;
    synth.evict_excess(1);
    assert!(synth.voices[0].is_killed());
    assert!(!synth.voices[1].is_killed());
}

#[test]
fn dry_track_does_not_start_effect_tail() {
    let mut synth = two_hat_layers(0);
    synth.load_events(vec![priority_note(42, 120, 0)]);
    let mut bufs = buffers(128);
    synth.render_to_mixer(&mut bufs);
    assert!(bufs[0].left[1..].iter().any(|v| v.abs() > 1e-7));
    assert!(synth.fx.iter().all(Option::is_none));
    assert!(synth.fx_tail.iter().all(|&t| t == 0));
}

#[test]
fn sends_are_detected_in_each_stereo_pair_and_frame() {
    for i in 0..18 {
        let mut block = [0.0; 18];
        block[i] = -0.1;
        assert_eq!(has_effect_send(&block), i % 6 >= 2);
    }
}

#[test]
fn unison_tracks_keep_separate_outputs_while_same_track_batches() {
    let mut synth = two_hat_layers(0);
    synth.set_track_output_dense(vec![0, 1]);
    for track in [0, 1, 0] {
        synth.send_event(SynthEvent::NoteOn {
            track,
            sample: 0,
            channel: 0,
            key: 42,
            velocity: 100,
            end_sample: 9600,
        });
    }
    let mut bufs = buffers(128);
    synth.render_to_mixer(&mut bufs);
    assert_eq!(synth.voices.len(), 2);
    assert_eq!(synth.voices[0].dup, 2);
    for buf in &bufs[..2] {
        assert!(buf.left.iter().any(|s| s.abs() > 1e-7));
    }
}

#[test]
fn reclaim_clears_empty_keys_and_reindexes_survivors() {
    let mut synth = two_hat_layers(0);
    synth.load_events(vec![priority_note(42, 120, 0), priority_note(46, 80, 0)]);
    let mut bufs = buffers(128);
    synth.render_to_mixer(&mut bufs);
    synth.voices[0].signal_kill(48000);
    synth.render_to_mixer(&mut bufs);
    assert!(synth.key_indices[CpuSynth::key_slot(0, 42)].is_empty());
    assert_eq!(synth.key_indices[CpuSynth::key_slot(0, 46)], [0]);
    assert_eq!(synth.voices[0].key, 46);
}

#[test]
fn dense_same_frame_keeps_only_live_candidates_in_key_index() {
    let mut synth = two_hat_layers(0);
    synth.set_key_voice_limit(Some(4));
    let start = std::time::Instant::now();
    for i in 0..4096 {
        let note = SynthEvent::NoteOn {
            track: 0,
            channel: 0,
            key: 42,
            sample: 0,
            velocity: if i == 0 { 127 } else { 8 },
            end_sample: 9600 + i,
        };
        synth.dispatch_event(&note, 0, 0);
    }
    let indices = &synth.key_indices[CpuSynth::key_slot(0, 42)];
    eprintln!(
        "4096 同键派发 {:?}，索引数 {}",
        start.elapsed(),
        indices.len()
    );
    assert_eq!(indices.len(), 4);
    assert!(indices.contains(&0));
    assert_eq!(synth.voices.len(), 4096, "淡出仍交给渲染器");
}

#[test]
fn release_and_one_shot_layers_do_not_consume_next_note_off() {
    let mut synth = two_hat_layers(0);
    for velocity in [20, 40, 80] {
        synth.dispatch_event(&priority_note(42, velocity, 0), 0, 0);
    }
    synth.voices[0].is_release_trigger = true;
    synth.voices[1].one_shot = true;
    synth.dispatch_event(
        &SynthEvent::NoteOff {
            sample: 8,
            channel: 0,
            key: 42,
        },
        8,
        0,
    );
    assert!(!synth.voices[0].released);
    assert!(!synth.voices[1].released);
    assert!(synth.voices[2].released);
}

/// 多轨效果器（活跃轨并行 + 无声部后的尾音并行）与逐轨串行结果一致。
#[test]
fn parallel_track_fx_and_tails_match_single_track_runs() {
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("fx_tone.wav");
    let sfz = dir.path().join("fx_tone.sfz");
    let sr = 48_000u32;
    let mut w = hound::WavWriter::create(
        &wav,
        hound::WavSpec {
            channels: 1,
            sample_rate: sr,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )
    .unwrap();
    for i in 0..1200 {
        let s = (2.0 * std::f32::consts::PI * 440.0 * i as f32 / sr as f32).sin() * 0.5;
        w.write_sample((s * i16::MAX as f32) as i16).unwrap();
    }
    w.finalize().unwrap();
    std::fs::write(
        &sfz,
        "<region>\nsample=fx_tone.wav key=60 loop_mode=no_loop\n",
    )
    .unwrap();

    let frames = 128usize;
    let blocks = 10;
    // 双轨并行运行：活跃段走并行 fx，声部结束后走并行尾音。
    let mut both = CpuSynth::new(sr);
    both.load_dense_soundfonts_many(&[0, 1], std::slice::from_ref(&sfz))
        .unwrap();
    both.set_track_output_dense(vec![0, 1]);
    for track in [0u8, 1] {
        let event = SynthEvent::NoteOn {
            track: u16::from(track),
            sample: 0,
            channel: track,
            key: 60,
            velocity: 100,
            end_sample: 300,
        };
        both.dispatch_event(&event, 0, 0);
    }
    for (i, v) in both.voices.iter_mut().enumerate() {
        v.test_sends = if i == 0 { (0.4, 0.5) } else { (0.7, 0.25) };
    }
    // 逐轨单独跑：每块只有一条轨有 voice/fx（串行路径）。
    let run_single = |track: u8| {
        let mut synth = CpuSynth::new(sr);
        synth
            .load_dense_soundfonts_many(&[0, 1], std::slice::from_ref(&sfz))
            .unwrap();
        synth.set_track_output_dense(vec![0, 1]);
        let event = SynthEvent::NoteOn {
            track: u16::from(track),
            sample: 0,
            channel: track,
            key: 60,
            velocity: 100,
            end_sample: 300,
        };
        synth.dispatch_event(&event, 0, 0);
        synth.voices[0].test_sends = if track == 0 { (0.4, 0.5) } else { (0.7, 0.25) };
        let mut out = vec![vec![0.0f32; frames]; blocks];
        let mut bufs = buffers(frames);
        for block in out.iter_mut() {
            synth.render_to_mixer(&mut bufs);
            block.copy_from_slice(&bufs[track as usize].left);
        }
        out
    };
    let single0 = run_single(0);
    let single1 = run_single(1);
    let mut both_bufs = buffers(frames);
    let mut max_diff = 0.0f32;
    for block in 0..blocks {
        both.render_to_mixer(&mut both_bufs);
        for i in 0..frames {
            max_diff = max_diff.max((both_bufs[0].left[i] - single0[block][i]).abs());
            max_diff = max_diff.max((both_bufs[1].left[i] - single1[block][i]).abs());
        }
    }
    assert!(
        max_diff <= 1e-6,
        "多轨并行效果器与逐轨串行不一致: max_diff={max_diff}"
    );
    assert!(both.voices.is_empty(), "末尾应进入无声部的尾音阶段");
    assert!(
        both.fx_tail.iter().any(|&t| t > 0),
        "尾音必须走 process_fx_tails 并行路径"
    );
    assert!(
        both_bufs.iter().all(|b| b.left.iter().any(|&v| v != 0.0)),
        "尾音阶段仍应输出湿声"
    );
}

#[test]
fn late_chase_updates_existing_voice_pitch() {
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("tone.wav");
    let sfz = dir.path().join("tone.sfz");
    let sr = 48_000u32;
    let mut w = hound::WavWriter::create(
        &wav,
        hound::WavSpec {
            channels: 1,
            sample_rate: sr,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )
    .unwrap();
    for i in 0..4800 {
        let s = (2.0 * std::f32::consts::PI * 440.0 * i as f32 / sr as f32).sin() * 0.5;
        w.write_sample((s * i16::MAX as f32) as i16).unwrap();
    }
    w.finalize().unwrap();
    std::fs::write(&sfz, "<region>\nsample=tone.wav key=60\n").unwrap();
    let mut synth = CpuSynth::new(sr);
    synth.load_dense_soundfonts(0, &[sfz]).unwrap();
    synth.load_events(vec![SynthEvent::NoteOn {
        track: 0,
        sample: 0,
        channel: 0,
        key: 60,
        velocity: 100,
        end_sample: 100_000,
    }]);
    let mut bufs = buffers(512);
    synth.render_range(&mut bufs, 0, 512);
    assert_eq!(synth.voices.len(), 1);
    let (pm0, sp0) = synth.voices[0].debug_pitch_mult_and_speed();
    assert!((pm0 - 1.0).abs() < 1e-6);
    // 异步 chase 在 NoteOn 之后到达：RPN2 = +12 半音（CC101=0,100=2,6=76）
    synth.apply_chase(
        0,
        &[
            ControlEvent::Raw(101, 0.0),
            ControlEvent::Raw(100, 2.0),
            ControlEvent::Raw(6, 76.0),
        ],
    );
    let (pm1, sp1) = synth.voices[0].debug_pitch_mult_and_speed();
    assert!(
        (pm1 - 2.0).abs() < 1e-5,
        "existing voice pitch multiplier must follow chase tuning"
    );
    assert!(
        (sp1 / sp0 - 2.0).abs() < 1e-4,
        "existing voice playback speed must double"
    );
}

// ── M4：活跃 Voice 包络更新（BASSMIDI 对照回归）──────────────────────────
fn env_test_synth(attack_s: f32, release_s: f32) -> CpuSynth {
    let mut synth = CpuSynth::new(48_000);
    let mut map = vec![Vec::new(); 128];
    map[60] = vec![crate::sf_parser::KeyInfo {
        sample_data: Arc::from(vec![1.0f32; 48_000 * 8]),
        lovel: 0,
        hivel: 127,
        ampeg_attack: attack_s,
        ampeg_sustain: 1.0,
        ampeg_release: release_s,
        ..Default::default()
    }];
    synth.port_key_maps[0] = Arc::new(vec![KeyMapEntry::expanded(0, 0, map)]);
    synth
}

fn start_env_test_note(synth: &mut CpuSynth) {
    synth.send_event(SynthEvent::NoteOn {
        track: 0,
        sample: 0,
        channel: 0,
        key: 60,
        velocity: 100,
        end_sample: 48_000 * 10,
    });
}

#[test]
fn env_cc73_change_during_attack_preserves_progress_fraction() {
    let mut synth = env_test_synth(2.0, 1.0);
    start_env_test_note(&mut synth);
    synth.render_to_mixer(&mut buffers(24_000));
    let v = &synth.voices[0];
    assert_eq!(v.env_stage, 1);
    assert!(
        (v.envelope - 0.25).abs() < 1e-3,
        "0.5s/2.0s 攻击进度: {}",
        v.envelope
    );
    let old_frames = v.attack_frames;
    assert!((old_frames - 96_000.0).abs() < 1.0);

    // 起音中改 CC73=80：BASSMIDI 保留归一化进度、只按新时长继续。
    synth.send_event(SynthEvent::Control {
        sample: 24_000,
        channel: 0,
        event: ControlEvent::Raw(73, 80.0),
    });
    synth.render_to_mixer(&mut buffers(24_000));
    let expected_added = (16.0f32 / 63.0).powi(3) * 15.0;
    let new_frames = (2.0 + expected_added) * 48_000.0;
    let expected_env = 0.25 + 24_000.0 / new_frames;
    let v = &synth.voices[0];
    assert_eq!(v.env_stage, 1);
    assert!((v.attack_frames - new_frames).abs() < 2.0);
    assert!(
        (v.envelope - expected_env).abs() < 2e-3,
        "应保留 25% 进度并按新时长继续: got {} expected {}（旧实现从当前幅度重走会得到 ~0.417）",
        v.envelope,
        expected_env
    );
}

#[test]
fn env_unrelated_or_same_value_cc_does_not_restart_attack() {
    for (cc, val) in [(72u8, 127.0f32), (73, 64.0), (75, 0.0)] {
        let mut synth = env_test_synth(2.0, 1.0);
        start_env_test_note(&mut synth);
        synth.render_to_mixer(&mut buffers(24_000));
        synth.send_event(SynthEvent::Control {
            sample: 24_000,
            channel: 0,
            event: ControlEvent::Raw(cc, val),
        });
        synth.render_to_mixer(&mut buffers(24_000));
        let v = &synth.voices[0];
        assert_eq!(v.env_stage, 1, "cc={cc}");
        assert!(
            (v.envelope - 0.5).abs() < 2e-3,
            "cc={cc} 不应重启无关/同值起音，应继续到 0.5，实际 {}",
            v.envelope
        );
    }
}

#[test]
fn env_cc73_during_release_does_not_restart_release() {
    let run = |send_cc73: bool| -> f32 {
        let mut synth = env_test_synth(0.005, 1.0);
        start_env_test_note(&mut synth);
        synth.render_to_mixer(&mut buffers(6_000));
        synth.send_event(SynthEvent::NoteOff {
            sample: 6_000,
            channel: 0,
            key: 60,
        });
        synth.render_to_mixer(&mut buffers(14_400)); // release 进度 30%
        if send_cc73 {
            synth.send_event(SynthEvent::Control {
                sample: 20_400,
                channel: 0,
                event: ControlEvent::Raw(73, 80.0),
            });
        }
        synth.render_to_mixer(&mut buffers(4_800));
        let v = &synth.voices[0];
        assert_eq!(v.env_stage, 5);
        assert!((v.stage_progress / v.release_frames - 0.4).abs() < 1e-3);
        v.envelope
    };
    let without = run(false);
    let with = run(true);
    assert!(
        (with - without).abs() < 1e-5,
        "释放中改 CC73 不应重启释放: {with} vs {without}"
    );
}

#[test]
fn env_cc72_during_release_rescales_progress_probationally() {
    let mut synth = env_test_synth(0.005, 1.0);
    start_env_test_note(&mut synth);
    synth.render_to_mixer(&mut buffers(6_000));
    synth.send_event(SynthEvent::NoteOff {
        sample: 6_000,
        channel: 0,
        key: 60,
    });
    synth.render_to_mixer(&mut buffers(14_400)); // 30%
    synth.send_event(SynthEvent::Control {
        sample: 20_400,
        channel: 0,
        event: ControlEvent::Raw(72, 127.0),
    });
    synth.render_to_mixer(&mut buffers(48_000)); // 再走 1s
    let v = &synth.voices[0];
    let expected_frames = (1.0 + 15.0) * 48_000.0;
    let expected_ratio = 0.3 + 48_000.0 / expected_frames;
    assert!((v.release_frames - expected_frames).abs() < 2.0);
    assert!(
        (v.stage_progress / v.release_frames - expected_ratio).abs() < 2e-3,
        "应保留 30% 进度并按 16s 新时长推进: ratio={} expected={}",
        v.stage_progress / v.release_frames,
        expected_ratio
    );
}

#[test]
fn env_cc123_while_damper_held_waits_for_pedal_release() {
    let mut synth = env_test_synth(0.005, 0.2);
    start_env_test_note(&mut synth);
    synth.render_to_mixer(&mut buffers(48_000));
    let level_before = synth.voices[0].envelope;
    assert!((level_before - 1.0).abs() < 1e-3);
    synth.send_event(SynthEvent::Control {
        sample: 48_000,
        channel: 0,
        event: ControlEvent::Raw(64, 127.0),
    });
    synth.send_event(SynthEvent::Control {
        sample: 48_000,
        channel: 0,
        event: ControlEvent::Raw(123, 0.0),
    });
    synth.render_to_mixer(&mut buffers(9_600));
    let v = &synth.voices[0];
    assert!(v.held_by_damper, "踏板按住时 CC123 应等待松踏板");
    assert_eq!(v.env_stage, 4, "踏板保持期间不得进入释放");
    assert!((v.envelope - level_before).abs() < 1e-3);
    synth.send_event(SynthEvent::Control {
        sample: 57_600,
        channel: 0,
        event: ControlEvent::Raw(64, 0.0),
    });
    synth.render_to_mixer(&mut buffers(4_800));
    let v = &synth.voices[0];
    assert!(!v.held_by_damper);
    assert!(v.released, "松踏板后进入释放");
    assert!(v.envelope < level_before);
}

#[test]
fn env_cc73_audio_sweep_matches_bass_curve() {
    let added80 = (16.0f32 / 63.0).powi(3) * 15.0;
    let cases = [
        (None, 2.0f32),
        (Some(0u8), 2.0 / 256.0),
        (Some(32), 2.0 / 16.0),
        (Some(48), 2.0 / 4.0),
        (Some(64), 2.0),
        (Some(80), 2.0 + added80),
    ];
    for (cc73, expected_s) in cases {
        let mut synth = env_test_synth(2.0, 1.0);
        if let Some(v) = cc73 {
            synth.send_event(SynthEvent::Control {
                sample: 0,
                channel: 0,
                event: ControlEvent::Raw(73, f32::from(v)),
            });
        }
        start_env_test_note(&mut synth);
        let frames = ((expected_s + 0.1) * 48_000.0).ceil() as usize;
        let mut bufs = buffers(frames);
        synth.render_to_mixer(&mut bufs);
        let left = &bufs[0].left;
        let peak = left.iter().copied().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(peak > 1e-3, "cc73={cc73:?} 应有音频");
        let half = left
            .iter()
            .position(|&v| v.abs() >= peak * 0.5)
            .expect("应达到半幅");
        let expected_half = expected_s * 0.5 * 48_000.0;
        assert!(
            (half as f32 - expected_half).abs() <= (expected_half * 0.02).max(3.0),
            "cc73={cc73:?} 半幅时间 {half} 帧与 BASS 校准值 {expected_half:.1} 不符"
        );
    }
}
