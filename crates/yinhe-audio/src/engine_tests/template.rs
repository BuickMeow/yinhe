//! Note template cache 普查（ignored）：模板数量、内存、命中率、拷贝成本。
//!
//! 目的：在实现缓存之前，先回答“一个 MIDI 到底需要多少个模板、占多少内存、
//! 命中率够不够摊薄预渲染成本”。
//!
//! 运行：
//! ```sh
//! YINHE_BENCH_MIDI=/path/to.mid YINHE_BENCH_SFZ=/path/to.sfz \
//!   cargo test --release -p yinhe-audio bench_note_template_census -- --ignored --nocapture
//! ```
//!
//! 环境变量：
//! - `YINHE_BENCH_MIDI`：MIDI 路径（默认 ReptilianDarkRitual）
//! - `YINHE_BENCH_SFZ`：音色库路径（默认 Starry）
//! - `YINHE_BENCH_SECS`：峰值窗口秒数（默认 1）
//! - `YINHE_BENCH_WHOLE=1`：扫全曲而不是峰值窗口（慢）
//!
//! 模板口径：一个模板 = 某个 `KeyInfo` + 门长（采样）+ 通道状态下的完整
//! voice 波形（attack + gate + release）。内存 = 帧数 × 声道 × 4B + 头开销。

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Instant;

use super::*;
use yinhe_core::YinModel;
use yinhe_synth::sf_parser::select_layers_multi;
use yinhe_synth::{KeyInfo, KeyMapEntry, LoopMode, build_key_maps};
use yinhe_types::KEY_COUNT;

const SR: u32 = 48_000;

const DEFAULT_MIDI: &str = "/Users/jieneng/Music/MIDIs/ReptilianDarkRitual.mid";
const DEFAULT_SFZ: &str = "/Users/jieneng/Music/Soundfonts/Starry Studio Grand v2.7~/Presets/A_Standard/Studio Grand - Standard (No Hammer).sfz";

#[derive(Hash, PartialEq, Eq)]
struct TemplateKey {
    sample: usize,
    offset: u32,
    stop: u32,
    speed: u32,
    interp: u8,
    stereo: u8,
    loop_code: u8,
    loop_start: u32,
    loop_end: u32,
    ampeg_delay: u32,
    ampeg_attack: u32,
    ampeg_hold: u32,
    ampeg_decay: u32,
    ampeg_sustain: u32,
    ampeg_release: u32,
    ampeg_start: u32,
    cutoff: u32,
    resonance: u32,
    pan_l: u32,
    pan_r: u32,
    gate: u32,
    state: u8,
}

fn loop_code(mode: LoopMode) -> u8 {
    match mode {
        LoopMode::NoLoop => 0,
        LoopMode::LoopContinuous => 1,
        LoopMode::LoopSustain => 2,
        LoopMode::OneShot => 3,
    }
}

fn template_key(info: &KeyInfo, gate: u32, state: u8) -> TemplateKey {
    TemplateKey {
        sample: info.sample_data.as_ptr() as usize,
        offset: info.offset,
        stop: info.stop,
        speed: info.speed_mult.to_bits(),
        interp: info.interp,
        stereo: info.is_stereo as u8,
        loop_code: loop_code(info.loop_mode),
        loop_start: info.loop_start,
        loop_end: info.loop_end,
        ampeg_delay: info.ampeg_delay.to_bits(),
        ampeg_attack: info.ampeg_attack.to_bits(),
        ampeg_hold: info.ampeg_hold.to_bits(),
        ampeg_decay: info.ampeg_decay.to_bits(),
        ampeg_sustain: info.ampeg_sustain.to_bits(),
        ampeg_release: info.ampeg_release.to_bits(),
        ampeg_start: info.ampeg_start.to_bits(),
        cutoff: info.cutoff.to_bits(),
        resonance: info.resonance.to_bits(),
        pan_l: info.pan_l.to_bits(),
        pan_r: info.pan_r.to_bits(),
        gate,
        state,
    }
}

/// 模板实际要渲染多少帧：门长 + release + 1ms 收尾；非循环样本截到样本尾。
fn template_frames(info: &KeyInfo, gate: u32) -> u32 {
    let release = (info.ampeg_release.max(0.0) * SR as f32).max(SR as f32 / 1000.0) as u32;
    let channels = 1 + info.is_stereo as usize;
    let sample_frames = (info.sample_data.len() / channels) as u32;
    let available = sample_frames.saturating_sub(info.offset).max(1);
    match info.loop_mode {
        LoopMode::OneShot => available,
        LoopMode::NoLoop => gate
            .saturating_add(release)
            .saturating_add(SR / 1000)
            .min(available),
        LoopMode::LoopContinuous | LoopMode::LoopSustain => {
            gate.saturating_add(release).saturating_add(SR / 1000)
        }
    }
}

/// 纯拷贝/混合成本：把一个 frame 长度的模板加到 512 帧立体声输出。
fn copy_cost(frames: u32, channels: usize, iters: usize) -> f64 {
    let frames = frames.max(1) as usize;
    let channels = channels.max(1);
    let tpl = vec![0.5f32; frames * channels];
    let mut out = vec![0.0f32; 512 * 2];
    let t0 = Instant::now();
    for _ in 0..iters {
        let n = frames.min(512);
        for i in 0..n {
            for c in 0..channels.min(2) {
                out[i * 2 + c] += tpl[i * channels + c] * 0.5;
            }
        }
        std::hint::black_box(&out);
    }
    t0.elapsed().as_secs_f64() * 1e9 / (iters * frames.min(512)) as f64
}

struct Census {
    notes: usize,
    instances: usize,
    unique: usize,
    bytes: u64,
    frames: Vec<(u32, usize)>,
}

fn run_census(
    model: &Arc<YinModel>,
    entries: &[KeyMapEntry],
    probe: &AudioEngine,
    tick_lo: u32,
    tick_hi: u32,
    per_channel: bool,
) -> Census {
    let track_channels: Vec<u8> = model.tracks.iter().map(|t| t.global_channel()).collect();
    let mut map: HashMap<TemplateKey, u32> = HashMap::new();
    let mut notes = 0usize;
    let mut instances = 0usize;
    let mut bytes = 0u64;
    let mut frames = Vec::new();
    for key in 0..KEY_COUNT {
        for n in model.notes[key].range(tick_lo, tick_hi) {
            notes += 1;
            let start = probe.tick_to_sample(n.start_tick);
            let end = probe.tick_to_sample(n.end_tick);
            let gate = end.saturating_sub(start).max(1) as u32;
            let Some(sel) = select_layers_multi(entries, 0, 0, 0, key as u8, n.velocity) else {
                continue;
            };
            let state = if per_channel {
                track_channels.get(n.track as usize).copied().unwrap_or(0)
            } else {
                0
            };
            for info in sel.infos {
                instances += 1;
                let k = template_key(info, gate, state);
                let frames_n = template_frames(info, gate);
                let channels = 1 + info.is_stereo as usize;
                let cost = u64::from(frames_n) * channels as u64 * 4 + 64;
                if let Some(hits) = map.get_mut(&k) {
                    *hits += 1;
                } else {
                    map.insert(k, 1);
                    bytes += cost;
                    frames.push((frames_n, channels));
                }
            }
        }
    }
    Census {
        notes,
        instances,
        unique: map.len(),
        bytes,
        frames,
    }
}

fn print_census(label: &str, c: &Census) {
    let mut frames: Vec<u32> = c.frames.iter().map(|&(f, _)| f).collect();
    frames.sort_unstable();
    let avg = if frames.is_empty() {
        0
    } else {
        frames.iter().map(|&f| u64::from(f)).sum::<u64>() / frames.len() as u64
    };
    let p95 = frames
        .get((frames.len() as f64 * 0.95) as usize % frames.len().max(1))
        .copied()
        .unwrap_or(0);
    let max = frames.last().copied().unwrap_or(0);
    let hit_rate = c.instances as f64 / c.unique.max(1) as f64;
    eprintln!(
        "  {label}: notes={} instances={} unique={} 命中率={hit_rate:.1}x",
        c.notes, c.instances, c.unique
    );
    eprintln!(
        "    全量内存={:.2}MB 每模板平均={:.1}KB 帧数 avg={avg} p95={p95} max={max}",
        c.bytes as f64 / (1024.0 * 1024.0),
        c.bytes as f64 / c.unique.max(1) as f64 / 1024.0,
    );
    let cap_bytes = |cap: u32| -> f64 {
        c.frames
            .iter()
            .map(|&(f, ch)| u64::from(f.min(cap)) * ch as u64 * 4 + 64)
            .sum::<u64>() as f64
            / (1024.0 * 1024.0)
    };
    eprintln!(
        "    截断内存：10ms={:.1}MB 20ms={:.1}MB 50ms={:.1}MB 100ms={:.1}MB",
        cap_bytes(SR / 100),
        cap_bytes(SR / 50),
        cap_bytes(SR / 20),
        cap_bytes(SR / 10),
    );
}

#[test]
#[ignore = "模板普查：需要本地 MIDI + SoundFont"]
fn bench_note_template_census() {
    let midi = std::env::var("YINHE_BENCH_MIDI").unwrap_or_else(|_| DEFAULT_MIDI.into());
    let sfz = std::env::var("YINHE_BENCH_SFZ").unwrap_or_else(|_| DEFAULT_SFZ.into());
    if !std::path::Path::new(&midi).exists() || !std::path::Path::new(&sfz).exists() {
        eprintln!("跳过：MIDI 或音色库不存在");
        return;
    }
    let secs: f64 = std::env::var("YINHE_BENCH_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(1.0);
    let whole = std::env::var("YINHE_BENCH_WHOLE").is_ok_and(|v| v == "1");

    let t0 = Instant::now();
    let model: Arc<YinModel> = Arc::new(yinhe_midi::parse_path(&midi).expect("parse"));
    let parsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let t1 = Instant::now();
    let entries = build_key_maps(&PathBuf::from(&sfz), SR, 1).expect("加载音色库");
    let sf_ms = t1.elapsed().as_secs_f64() * 1000.0;
    let total: usize = (0..KEY_COUNT).map(|k| model.notes[k].len()).sum();

    let layout = crate::spawn::channels_for_model(&model);
    let mut probe = AudioEngine::new(SR, layout);
    probe.handle_command(AudioCommand::LoadModel {
        model: Arc::clone(&model),
    });
    let start_sample = super::perf::peak_start_sample(&model, SR);
    let start_tick = probe.sample_to_tick(start_sample);
    let end_tick = if whole {
        u32::MAX
    } else {
        probe.sample_to_tick(start_sample + (secs * SR as f64) as u64)
    };

    let (tick_lo, tick_hi) = if whole {
        (0, u32::MAX)
    } else {
        (start_tick, end_tick)
    };

    eprintln!(
        "\n=== {}\n  parse={parsed_ms:.0}ms sf={sf_ms:.0}ms notes={total} 窗口=[{tick_lo},{tick_hi}) 起点={:.2}s",
        midi.rsplit('/').next().unwrap_or(&midi),
        start_sample as f64 / SR as f64,
    );

    let global = run_census(&model, &entries, &probe, tick_lo, tick_hi, false);
    print_census("全局模板", &global);
    if !whole {
        let per_ch = run_census(&model, &entries, &probe, tick_lo, tick_hi, true);
        print_census("按通道状态", &per_ch);
    }

    // 拷贝成本：用固定 256 帧模板估算（覆盖绝大多数短音符的有效生命周期）。
    let copy_frames = 256u32;
    let ns_per_sample = copy_cost(copy_frames, 2, 200_000);
    let copy_ns = ns_per_sample * f64::from(copy_frames);
    let voice_ns = 9.3 * f64::from(copy_frames);
    eprintln!(
        "  拷贝成本：{copy_frames} 帧 × 2 声道 ≈ {copy_ns:.0}ns/音符（{ns_per_sample:.3}ns/样本）"
    );
    eprintln!(
        "  参考：short 内核 9.3ns/voice-sample × {copy_frames} ≈ {voice_ns:.0}ns → 约 {:.1}x",
        voice_ns / copy_ns.max(1e-9),
    );
}
