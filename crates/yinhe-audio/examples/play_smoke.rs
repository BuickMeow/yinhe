//! 播放路径端到端冒烟（yinhe-synth CPU 后端）：spawn 完整音频系统 →
//! LoadModel + SetSoundFonts → Play → 轮询 sample_position 是否推进。
//!
//! 复现"切到 Yinhe CPU 后 Play 无响应"场景：若渲染线程 panic 或卡死，
//! `sample_position` 不会推进、`is_playing` 保持 false。
//!
//! 用法：
//! 设 YINHE_TEST_MIDI 指定真实工程，YINHE_TEST_START_SECS 指定峰值段起点。
//! 同时设置起点时，执行连续跳转和一秒循环，分别报告实际设备欠载。
//! ```sh
//! cargo run --release -p yinhe-audio --example play_smoke
//! YINHE_TEST_SFZ=/path/to.sfz cargo run ...   # 指定音色库（否则内置静音）
//! ```

use std::sync::Arc;

use yinhe_audio::{AudioCommand, spawn_cpal_audio};
use yinhe_core::{ConductorData, NoteEvent, ProjectMeta, TrackData, YinModel};
use yinhe_types::Interpolation;
use yinhe_types::{AutomationEvent, AutomationLane, AutomationTarget, SegmentShape};

/// 4 拍、一个 C 大调和弦的模型（120 BPM / PPQ 480 → 2 秒）。
fn demo_model() -> Arc<YinModel> {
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
    let mut model = YinModel {
        conductor: Arc::new(conductor),
        tracks: vec![Arc::new(TrackData::new(0, 0))],
        meta: ProjectMeta {
            ppq: 480,
            ..ProjectMeta::default()
        },
        ..Default::default()
    };
    model.load_track_notes(vec![vec![
        NoteEvent {
            start_tick: 0,
            end_tick: 1920,
            key: 60,
            velocity: 100,
            id: 0,
        },
        NoteEvent {
            start_tick: 0,
            end_tick: 1920,
            key: 64,
            velocity: 100,
            id: 1,
        },
        NoteEvent {
            start_tick: 0,
            end_tick: 1920,
            key: 67,
            velocity: 100,
            id: 2,
        },
    ]]);
    model.rebuild();
    Arc::new(model)
}

fn main() {
    let model = match std::env::var("YINHE_TEST_MIDI") {
        Ok(path) => Arc::new(yinhe_midi::parse_path(&path).expect("解析测试 MIDI")),
        Err(_) => demo_model(),
    };
    let layout = yinhe_audio::channels_for_model(&model);
    let mut params = yinhe_mixer::MixerParams::default();
    let mut channels = Vec::new();
    for channel in 0..=u8::MAX {
        if layout.is_active(channel as usize) {
            channels.push(channel);
            params.ensure_ap(channel);
        }
    }
    // 仅降低测试工程的主输出，避免黑乐谱峰值过响。
    params.master.strip.gain = 0.001;
    let handle = spawn_cpal_audio(
        48_000,
        layout,
        yinhe_audio::BufferSize::Default,
        None,
        Interpolation::default(),
    )
    .expect("spawn 音频系统失败");

    handle.handle.send(AudioCommand::LoadModel {
        model: Arc::clone(&model),
    });
    handle.handle.send(AudioCommand::SetMixerParams {
        params: Box::new(params),
    });
    if let Some(sfz) = std::env::var_os("YINHE_TEST_SFZ") {
        handle.handle.send(AudioCommand::SetSoundFonts {
            configs: Box::new(
                channels
                    .into_iter()
                    .map(|ch| (ch, vec![sfz.to_string_lossy().into_owned()]))
                    .collect(),
            ),
        });
    }
    // 等模型/音色库加载（首次音色库解析在 worker 里可达 4s；音频线程只查缓存）
    std::thread::sleep(std::time::Duration::from_secs(5));

    if let Ok(seconds) = std::env::var("YINHE_TEST_START_SECS") {
        let start: f64 = seconds.parse().expect("起点应为秒数");
        assert!(start.is_finite() && start >= 0.);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let audio = &handle.handle;
        let needs_sf = std::env::var_os("YINHE_TEST_SFZ").is_some();
        while !audio.audio_ready() || (needs_sf && audio.sf_loaded_count() == 0) {
            assert!(std::time::Instant::now() < deadline, "音频未就绪");
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let start_tick = model.tempo_map.tick_at_time(start).round() as u32;
        let end_tick = model.tempo_map.tick_at_time(start + 1.).round() as u32;
        assert!(end_tick > start_tick);
        let sr = u64::from(handle.sample_rate);
        let from_sample =
            (model.tempo_map.tick_to_seconds(u64::from(start_tick)) * sr as f64).round() as u64;
        if let Ok(cap) = std::env::var("YINHE_BENCH_MAX_VOICES") {
            let max = cap.parse::<usize>().expect("复音数必须是正整数");
            assert!(max > 0);
            audio.send(AudioCommand::SetPolyphony {
                limits: yinhe_types::PolyphonyLimits::new(
                    Some(yinhe_types::DEFAULT_KEY_VOICE_LIMIT),
                    max,
                ),
            });
            println!("max_voices={max}");
        }
        let before = audio.underrun_samples();
        audio.send(AudioCommand::Play { from_sample });
        let mut peak = 0.0f32;
        for _ in 0..40 {
            std::thread::sleep(std::time::Duration::from_millis(50));
            let (l, r) = audio.master_meter_read();
            peak = peak.max(l.abs()).max(r.abs());
        }
        println!("master_peak={peak}");
        assert!(!needs_sf || peak > 0.0, "指定音色库后主输出持续静音");
        let played = audio.underrun_samples();
        println!(
            "sr={sr} ready={} start={start_tick} end={end_tick} play_underrun={}",
            audio.audio_ready(),
            played.saturating_sub(before)
        );
        assert!(
            audio.is_playing() && audio.sample_position() > from_sample,
            "起播未推进"
        );
        for step in [1, 0, 1, 0] {
            audio.send(AudioCommand::Seek {
                sample: from_sample + step * sr / 2,
            });
            std::thread::sleep(std::time::Duration::from_millis(500));
            println!(
                "seek={step} pos={} underrun={}",
                audio.sample_position(),
                audio.underrun_samples()
            );
        }
        let jumped = audio.underrun_samples();
        audio.send(AudioCommand::SetLoop {
            enabled: true,
            start_tick,
            end_tick,
        });
        audio.send(AudioCommand::Seek {
            sample: from_sample,
        });
        std::thread::sleep(std::time::Duration::from_secs(4));
        let wraps = audio.loop_wrap_offset();
        println!(
            "seek_underrun={} loop_underrun={} wrap_offset={wraps}",
            jumped.saturating_sub(played),
            audio.underrun_samples().saturating_sub(jumped)
        );
        audio.send(AudioCommand::StopTransport);
        assert!(wraps > 0, "没有发生回绕");
        return;
    }

    println!("-- Play --");
    handle.handle.send(AudioCommand::Play { from_sample: 0 });

    let t0 = std::time::Instant::now();
    let mut last = 0u64;
    let mut stalled_reported = false;
    while t0.elapsed() < std::time::Duration::from_secs(4) {
        std::thread::sleep(std::time::Duration::from_millis(100));
        let pos = handle.handle.sample_position();
        let playing = handle.handle.is_playing();
        if pos != last {
            println!(
                "  t={:>4.1}s pos={pos:>7} playing={playing}",
                t0.elapsed().as_secs_f32()
            );
            last = pos;
        }
        if !stalled_reported && t0.elapsed() > std::time::Duration::from_secs(2) && pos == 0 {
            println!("  !! 2 秒内 sample_position 未推进（Play 无响应）");
            stalled_reported = true;
        }
    }

    println!("== 结束：最终 pos={} ==", handle.handle.sample_position());
    assert!(last > 0, "Play 后 sample_position 应推进");
}
