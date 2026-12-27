//! 端到端导出基准（ignored）：真实工程素材下的渲染/导出墙钟成本。
//!
//! 运行：
//! ```sh
//! cargo test --release -p yinhe-audio bench_export_matrix -- --ignored --nocapture
//! ```
//!
//! 环境变量：
//! - `YINHE_BENCH_FIXTURES`：逗号分隔，默认 `synth,tau,cyber`；可选 `bw`
//! - `YINHE_BENCH_SECS`：每个变体渲染秒数（默认 1）
//! - `YINHE_BENCH_ROUNDS`：重复轮数（默认 3，取最快一轮）
//! - `YINHE_BENCH_FRAMES`：每块帧数（默认 512）
//! - `YINHE_BENCH_DEADLINES=1`：只跑 render，逐轮报告块时限，关闭详细诊断计时
//! - `YINHE_BENCH_DEADLINES=adaptive`：同上，模拟满缓冲开始的实时预算反馈
//! - `YINHE_BENCH_SFZ`：音色库路径
//! - `YINHE_BENCH_START_SECS`：强制所有素材从同一秒开始
//! - `YINHE_BENCH_IGNORE_VEL`：忽略力度 ≤N 的音符
//! - `YINHE_BENCH_MAX_VOICES` / `YINHE_BENCH_LAYERS`：覆盖复音上限 / 每 key 层数
//! - `YINHE_BENCH_DUMP`：把 ExportCore 的 WAV 另存为 `<dump>.<fixture>.wav`
//!
//! 变体：
//! - `render`：只跑 `AudioEngine::render`，不含限幅/WAV/进度
//! - `export`：完整 `ExportJob::step`（渲染 + 限幅 + WAV + 进度锁）
//! - `export_sleep`：`export` 再加旧导出主循环的 1ms sleep（优化前对照）
//!
//! CSV：`fixture,variant,notes,start_s,peak_voices,blocks,p50_ms,p95_ms,max_ms,x_realtime,ns_per_voice_sample,peak,checksum,note_on_pct,par_of_render_pct,block_end_pct`

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::*;
use crate::export::{ExportError, ExportJob, ExportProgress, WavBitDepth};
use yinhe_core::YinModel;
use yinhe_synth::CpuSynth;
use yinhe_synth::cpu_synth::{
    PROF_BLOCK_END_NS, PROF_NOTE_ON_NS, PROF_PAR_NS, PROF_RENDER_NS, VoiceLifetimeStats,
    set_prof_timing,
};
use yinhe_types::KEY_COUNT;

const SR: u32 = 48_000;

fn bench_frames() -> usize {
    std::env::var("YINHE_BENCH_FRAMES")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(512)
}

const TAU: &str = "/Users/jieneng/Music/MIDIs/tau2.5.9.mid";
const CYBER: &str = "/Users/jieneng/Music/MIDIs/cyber-night.mid";
const BW_DIR: &str = "/Users/jieneng/Music/MIDIs/[LC](Original)Broken World 44,444,444 Notes =)";
const BW: &str = "[LC] (Original) Broken World 44,444,444 Notes =).mid";
/// `bitmap_bench` 里 Broken World 的固定测点（秒）。
const BW_START_SECS: f64 = 415.38;

fn env_f64(key: &str, default: f64) -> f64 {
    std::env::var(key)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

fn sfz_path() -> PathBuf {
    std::env::var_os("YINHE_BENCH_SFZ")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(
                "/Users/jieneng/Music/Soundfonts/Starry Studio Grand v2.7~/Presets/A_Standard/Studio Grand - Standard (No Hammer).sfz",
            )
        })
}

struct Fixture {
    name: String,
    model: Arc<YinModel>,
    start_sample: u64,
    notes: usize,
    active_notes: usize,
    parse_ms: f64,
}

fn note_count(model: &YinModel) -> usize {
    (0..KEY_COUNT).map(|k| model.notes[k].len()).sum()
}

/// 峰值拍前两拍作为固定起点（与 `prof_blackmidi_cost_breakdown` 同口径）。
pub(super) fn peak_start_sample(model: &Arc<YinModel>, sr: u32) -> u64 {
    let ppq = model.meta.ppq.max(1);
    let mut per_beat: HashMap<u32, usize> = HashMap::new();
    for key in 0..KEY_COUNT {
        for note in model.notes[key].iter() {
            *per_beat.entry(note.start_tick / ppq).or_default() += 1;
        }
    }
    let Some(peak_beat) = per_beat
        .iter()
        .max_by_key(|(_, count)| **count)
        .map(|(beat, _)| *beat)
    else {
        return 0;
    };
    let layout = crate::spawn::channels_for_model(model);
    let mut probe = AudioEngine::new(sr, layout);
    probe.handle_command(AudioCommand::LoadModel {
        model: Arc::clone(model),
    });
    let tick = peak_beat
        .saturating_mul(ppq)
        .saturating_sub(ppq.saturating_mul(2));
    probe.tick_to_sample(tick)
}

fn parse_fixture(path: &str) -> Option<Arc<YinModel>> {
    if !Path::new(path).exists() {
        eprintln!("跳过：文件不存在：{path}");
        return None;
    }
    yinhe_midi::parse_path(path).ok().map(Arc::new)
}

fn load_fixture(name: &str, sr: u32) -> Option<Fixture> {
    let forced_start = std::env::var("YINHE_BENCH_START_SECS")
        .ok()
        .and_then(|v| v.parse::<f64>().ok());
    let display = {
        let path = Path::new(name);
        if path.exists() {
            path.file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("midi")
                .to_string()
        } else {
            name.to_string()
        }
    };
    let (model, start_sample, parse_ms) = match name {
        "synth" => {
            // 64k 音符压在同一 tick（128 键 × 500），gate 半拍。
            let mut notes = Vec::with_capacity(128 * 500);
            for key in 0..128u8 {
                for i in 0..500usize {
                    let velocity = 1 + ((i * 37) % 126) as u8;
                    notes.push((key, 0u32, 240u32, velocity, 0u8));
                }
            }
            let t = Instant::now();
            let model = Arc::new(super::make_model_with_notes(notes));
            (model, 0, t.elapsed().as_secs_f64() * 1000.0)
        }
        "tau" => {
            let t = Instant::now();
            let model = parse_fixture(TAU)?;
            let parse_ms = t.elapsed().as_secs_f64() * 1000.0;
            let start = peak_start_sample(&model, sr);
            (model, start, parse_ms)
        }
        "cyber" => {
            let t = Instant::now();
            let model = parse_fixture(CYBER)?;
            let parse_ms = t.elapsed().as_secs_f64() * 1000.0;
            let start = peak_start_sample(&model, sr);
            (model, start, parse_ms)
        }
        "bw" => {
            let path = format!("{BW_DIR}/{BW}");
            let t = Instant::now();
            let model = parse_fixture(&path)?;
            let parse_ms = t.elapsed().as_secs_f64() * 1000.0;
            (model, (BW_START_SECS * sr as f64) as u64, parse_ms)
        }
        other => {
            if Path::new(other).exists() {
                let t = Instant::now();
                let model = parse_fixture(other)?;
                let parse_ms = t.elapsed().as_secs_f64() * 1000.0;
                let start = peak_start_sample(&model, sr);
                (model, start, parse_ms)
            } else {
                eprintln!("跳过：未知素材 {other}");
                return None;
            }
        }
    };
    let notes = note_count(&model);
    let start_sample = forced_start
        .map(|s| (s * sr as f64) as u64)
        .unwrap_or(start_sample);
    // 起点那一刻仍在门内的音符数（不含 release 尾音）。voice 峰值减去它，
    // 就是尾音/叠层带来的额外 voice。
    let active_notes = {
        let layout = crate::spawn::channels_for_model(&model);
        let mut probe = AudioEngine::new(sr, layout);
        probe.handle_command(AudioCommand::LoadModel {
            model: Arc::clone(&model),
        });
        let tick = probe.sample_to_tick(start_sample);
        (0..KEY_COUNT)
            .map(|k| {
                model.notes[k]
                    .range_including_long(tick, tick + 1)
                    .filter(|n| n.start_tick <= tick && n.end_tick > tick)
                    .count()
            })
            .sum()
    };
    Some(Fixture {
        name: display,
        model,
        start_sample,
        notes,
        active_notes,
        parse_ms,
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Variant {
    Render,
    Export,
    ExportSleep,
}

impl Variant {
    fn name(self) -> &'static str {
        match self {
            Variant::Render => "render",
            Variant::Export => "export",
            Variant::ExportSleep => "export_sleep",
        }
    }
}

struct Stats {
    peak_voices: u64,
    blocks: usize,
    p50_ms: f64,
    p95_ms: f64,
    p99_ms: f64,
    misses: usize,
    streak: usize,
    max_ms: f64,
    x_realtime: f64,
    ns_per_voice_sample: f64,
    checksum: u64,
    peak: f32,
    note_on_pct: f64,
    par_pct: f64,
    block_end_pct: f64,
    lifetime: Option<VoiceLifetimeStats>,
}

fn fnv_update(mut hash: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    hash
}

fn hash_f32(hash: u64, samples: &[f32]) -> u64 {
    let mut h = hash;
    for &s in samples {
        h ^= u64::from(s.to_bits());
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    h
}

fn hash_file(path: &Path) -> u64 {
    std::fs::read(path)
        .map(|bytes| fnv_update(0xcbf2_9ce4_8422_2325, &bytes))
        .unwrap_or(0)
}

/// WAV 校验和 + 峰值。峰值是全零时说明测量链路没出声，结果不可信。
fn wav_stats(path: &Path) -> (u64, f32) {
    let samples = read_wav_f32(path);
    let peak = samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    (hash_file(path), peak)
}

fn build_engine(fixture: &Fixture, layout: &crate::channel_layout::ChannelLayout) -> AudioEngine {
    let mut engine = AudioEngine::new(SR, layout.clone());
    engine.handle_command(AudioCommand::LoadModel {
        model: Arc::clone(&fixture.model),
    });
    let mut synth = CpuSynth::new(SR);
    let denses: Vec<u32> = (0..layout.num_channels()).collect();
    synth
        .load_dense_soundfonts_many(&denses, &[sfz_path()])
        .expect("加载音色库失败");
    if let Ok(v) = std::env::var("YINHE_BENCH_MAX_VOICES")
        && let Ok(v) = v.parse::<usize>()
    {
        synth.set_max_voices(v);
    }
    if let Ok(v) = std::env::var("YINHE_BENCH_LAYERS")
        && let Ok(v) = v.parse::<usize>()
    {
        synth.set_key_voice_limit(Some(v));
    }
    engine.synth.cpu_synth = synth;
    // 替换合成器会丢掉 LoadModel 时写入的 track→dense 映射，必须重推。
    engine.sync_track_lc_routing();
    // 方案 C：每个源通道要有 AP 节点和默认 Master send，否则混音台会按
    // 空闲通道跳过（输出全零）。真实 App 在加轨时做这一步。
    for ch in 0..256u16 {
        if layout.is_active(ch as usize) {
            engine.mix.mixer_params.ensure_ap(ch as u8);
        }
    }
    let params = engine.mix.mixer_params.clone();
    engine.set_mixer_params(params);
    if let Ok(v) = std::env::var("YINHE_BENCH_IGNORE_VEL")
        && let Ok(v) = v.parse::<u8>()
    {
        engine.synth.ignore_velocity = v;
    }
    engine.handle_command(AudioCommand::Play {
        from_sample: fixture.start_sample,
    });
    engine
}

fn make_export_job(path: &Path, main_duration: u64, frames: usize) -> ExportJob {
    ExportJob::new(
        path,
        WavBitDepth::Bit32Float,
        SR,
        main_duration,
        frames,
        ExportProgress::new(),
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
    )
    .expect("创建导出任务失败")
}

fn run_round(
    fixture: &Fixture,
    variant: Variant,
    blocks: usize,
    wav_path: &Path,
    adaptive: bool,
) -> Result<Stats, ExportError> {
    let frames = bench_frames();
    let layout = crate::spawn::channels_for_model(&fixture.model);
    let mut engine = build_engine(fixture, &layout);
    let mut job = match variant {
        Variant::Render => None,
        Variant::Export | Variant::ExportSleep => {
            Some(make_export_job(wav_path, (blocks * frames) as u64, frames))
        }
    };
    let mut buf = vec![0.0f32; frames * 2];
    let capacity = crate::audio_renderer::TARGET_BUFFER_FRAMES as f64;
    let mut buffered = capacity;
    let mut durs = Vec::with_capacity(blocks);
    let mut peak_voices = 0u64;
    let mut voice_samples = 0u64;
    let mut checksum = 0xcbf2_9ce4_8422_2325u64;
    let mut peak = 0.0f32;
    let base_on = PROF_NOTE_ON_NS.load(Ordering::Relaxed);
    let base_render = PROF_RENDER_NS.load(Ordering::Relaxed);
    let base_par = PROF_PAR_NS.load(Ordering::Relaxed);
    let base_end = PROF_BLOCK_END_NS.load(Ordering::Relaxed);
    engine.synth.cpu_synth.reset_voice_lifetime_stats();
    let start = Instant::now();
    for _ in 0..blocks {
        let voices = engine.voice_count();
        peak_voices = peak_voices.max(voices);
        voice_samples += voices * frames as u64;
        let t = Instant::now();
        match variant {
            Variant::Render => {
                engine.render(&mut buf);
            }
            Variant::Export => {
                if let Some(job) = job.as_mut() {
                    job.step(&mut engine)?;
                }
            }
            Variant::ExportSleep => {
                if let Some(job) = job.as_mut() {
                    job.step(&mut engine)?;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        let elapsed = t.elapsed();
        durs.push(elapsed.as_secs_f64() * 1000.);
        if adaptive {
            // 仅模拟引擎耗时与连续消费，不模拟回调抖动、限幅器或系统调度。
            engine.adapt_voice_budget(
                elapsed,
                Duration::from_secs_f64(frames as f64 / SR as f64),
                (buffered / capacity) as f32,
                engine.voice_stats().active,
            );
            buffered = ((buffered - elapsed.as_secs_f64() * SR as f64).max(0.) + frames as f64)
                .min(capacity);
        }
        if variant == Variant::Render {
            peak = buf.iter().fold(peak, |m, s| m.max(s.abs()));
            checksum = hash_f32(checksum, &buf);
        }
    }
    let elapsed = start.elapsed().as_secs_f64();
    let total_ns = elapsed * 1e9;
    let d_on = PROF_NOTE_ON_NS.load(Ordering::Relaxed) - base_on;
    let d_render = PROF_RENDER_NS.load(Ordering::Relaxed) - base_render;
    let d_par = PROF_PAR_NS.load(Ordering::Relaxed) - base_par;
    let d_end = PROF_BLOCK_END_NS.load(Ordering::Relaxed) - base_end;
    let lifetime = if std::env::var("YINHE_BENCH_LIFETIME").is_ok() {
        Some(engine.synth.cpu_synth.voice_lifetime_stats().clone())
    } else {
        None
    };
    if let Some(job) = job {
        job.finalize()?;
        let (ck, pk) = wav_stats(wav_path);
        checksum = ck;
        peak = pk;
    }
    let (misses, streak) = deadline_counts(&durs, 1000.0 * frames as f64 / SR as f64);
    durs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let p50 = durs[durs.len() / 2];
    let p95 = durs[(durs.len() as f64 * 0.95) as usize % durs.len()];
    let max = *durs.last().unwrap_or(&0.0);
    Ok(Stats {
        peak_voices,
        blocks,
        p50_ms: p50,
        p95_ms: p95,
        p99_ms: durs[(99 * durs.len()).div_ceil(100) - 1],
        misses,
        streak,
        max_ms: max,
        x_realtime: (blocks * frames) as f64 / SR as f64 / elapsed.max(1e-9),
        ns_per_voice_sample: elapsed * 1e9 / voice_samples.max(1) as f64,
        checksum,
        peak,
        note_on_pct: 100.0 * d_on as f64 / total_ns.max(1.0),
        par_pct: 100.0 * d_par as f64 / d_render.max(1) as f64,
        block_end_pct: 100.0 * d_end as f64 / total_ns.max(1.0),
        lifetime,
    })
}

fn deadline_counts(durs: &[f64], budget: f64) -> (usize, usize) {
    let (mut total, mut streak, mut longest) = (0, 0, 0);
    for &d in durs {
        if d > budget {
            total += 1;
            streak += 1;
            longest = longest.max(streak);
        } else {
            streak = 0;
        }
    }
    (total, longest)
}

#[test]
fn deadline_streak_uses_playback_order() {
    assert_eq!(deadline_counts(&[11., 12., 10., 13., 9., 14.], 10.), (4, 2));
    assert_eq!(deadline_counts(&[], 10.), (0, 0));
}

fn run_variant(fixture: &Fixture, variant: Variant, secs: f64, rounds: usize) {
    let frames = bench_frames();
    let blocks = (secs * SR as f64 / frames as f64).ceil() as usize;
    let dump = std::env::var_os("YINHE_BENCH_DUMP").map(PathBuf::from);
    let dir = tempfile::tempdir().expect("临时目录");
    let wav_path = dir.path().join("round.wav");
    let mut best: Option<Stats> = None;
    for _ in 0..rounds.max(1) {
        match run_round(fixture, variant, blocks, &wav_path, false) {
            Ok(stats) => {
                if best
                    .as_ref()
                    .is_none_or(|b| stats.x_realtime > b.x_realtime)
                {
                    best = Some(stats);
                }
                if let Some(dump) = &dump
                    && variant == Variant::Export
                {
                    let out = dump.with_extension(format!("{}.wav", fixture.name));
                    let _ = std::fs::copy(&wav_path, &out);
                }
            }
            Err(e) => {
                eprintln!("  {} {} 失败：{e:?}", fixture.name, variant.name());
                return;
            }
        }
    }
    let Some(s) = best else { return };
    println!(
        "{},{},{},{:.3},{},{},{:.3},{:.3},{:.3},{:.2},{:.1},{:.4},{:016x},{:.1},{:.1},{:.1}",
        fixture.name,
        variant.name(),
        fixture.notes,
        fixture.start_sample as f64 / SR as f64,
        s.peak_voices,
        s.blocks,
        s.p50_ms,
        s.p95_ms,
        s.max_ms,
        s.x_realtime,
        s.ns_per_voice_sample,
        s.peak,
        s.checksum,
        s.note_on_pct,
        s.par_pct,
        s.block_end_pct,
    );
    if let Some(lifetime) = &s.lifetime {
        print_lifetime(lifetime);
    }
}

fn print_lifetime(s: &VoiceLifetimeStats) {
    const LABELS: [&str; 12] = [
        "<1", "1-2", "2-5", "5-10", "10-20", "20-50", "50-100", "100-200", "200-500", "500-1k",
        "1k-2k", ">=2k",
    ];
    eprintln!(
        "  voice lifetime ms (n={} killed={:.1}%):",
        s.total,
        100.0 * s.killed_total as f64 / s.total.max(1) as f64,
    );
    for (i, label) in LABELS.iter().enumerate() {
        let n = s.buckets[i];
        if n == 0 {
            continue;
        }
        eprintln!(
            "    {label:>7}: {n:>8} ({:>5.1}%) killed={:>5.1}%",
            n as f64 * 100.0 / s.total.max(1) as f64,
            s.killed[i] as f64 * 100.0 / n.max(1) as f64,
        );
    }
    let cum = |k: usize| s.buckets[..=k].iter().sum::<u64>() as f64 * 100.0 / s.total.max(1) as f64;
    eprintln!(
        "    累计 <10ms {:.1}%  <20ms {:.1}%  <50ms {:.1}%  <100ms {:.1}%",
        cum(3),
        cum(4),
        cum(5),
        cum(6),
    );
}

#[test]
#[ignore = "release 性能基准，需要本地 MIDI + SoundFont"]
fn bench_export_matrix() {
    if !sfz_path().exists() {
        eprintln!("跳过：音色库不存在：{}", sfz_path().display());
        return;
    }
    let fixtures =
        std::env::var("YINHE_BENCH_FIXTURES").unwrap_or_else(|_| "synth,tau,cyber".into());
    let secs = env_f64("YINHE_BENCH_SECS", 1.0);
    let rounds = env_f64("YINHE_BENCH_ROUNDS", 3.0) as usize;
    // 基准读取 PROF_* 诊断计数，需显式开启详细计时（生产默认关闭）。
    let mode = std::env::var("YINHE_BENCH_DEADLINES");
    let adaptive = mode.as_deref() == Ok("adaptive");
    let deadlines = adaptive || mode.as_deref() == Ok("1");
    set_prof_timing(!deadlines);
    if deadlines {
        println!(
            "fixture,round,blocks,p50_ms,p95_ms,p99_ms,max_ms,misses,longest_streak,peak,checksum"
        );
    } else {
        println!(
            "fixture,variant,notes,start_s,peak_voices,blocks,p50_ms,p95_ms,max_ms,x_realtime,ns_per_voice_sample,peak,checksum,note_on_pct,par_of_render_pct,block_end_pct"
        );
    }
    for name in fixtures.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let Some(fixture) = load_fixture(name, SR) else {
            continue;
        };
        eprintln!(
            "=== {} notes={} active_at_start={} start={:.2}s parse={:.0}ms",
            fixture.name,
            fixture.notes,
            fixture.active_notes,
            fixture.start_sample as f64 / SR as f64,
            fixture.parse_ms,
        );
        if deadlines {
            let frames = bench_frames();
            let blocks = (secs * SR as f64 / frames as f64).ceil() as usize;
            assert!(blocks > 0);
            for round in 1..=rounds.max(1) {
                let s = run_round(&fixture, Variant::Render, blocks, Path::new(""), adaptive)
                    .expect("渲染失败");
                println!(
                    "{},{round},{blocks},{:.3},{:.3},{:.3},{:.3},{},{},{:.4},{:016x}",
                    fixture.name,
                    s.p50_ms,
                    s.p95_ms,
                    s.p99_ms,
                    s.max_ms,
                    s.misses,
                    s.streak,
                    s.peak,
                    s.checksum
                );
            }
            continue;
        }
        for variant in [Variant::Render, Variant::Export, Variant::ExportSleep] {
            run_variant(&fixture, variant, secs, rounds);
        }
    }
}

fn read_wav_f32(path: &Path) -> Vec<f32> {
    let mut reader = hound::WavReader::open(path).expect("打开 WAV");
    let spec = reader.spec();
    match spec.sample_format {
        hound::SampleFormat::Float => reader.samples::<f32>().map(|s| s.expect("样本")).collect(),
        hound::SampleFormat::Int => {
            let scale = (1i64 << (spec.bits_per_sample - 1)) as f32;
            reader
                .samples::<i32>()
                .map(|s| s.expect("样本") as f32 / scale)
                .collect()
        }
    }
}

/// A/B 正确性闸门：比较两份 32-bit float WAV。
///
/// 同一台机器、同一线程数下，无损优化要求 `max_abs_diff == 0`；
/// 改了求和顺序时用 `YINHE_BENCH_TOL` 放宽容差（默认 1e-6 ≈ -120dBFS）。
#[test]
#[ignore = "手动 A/B：设置 YINHE_BENCH_REF 与 YINHE_BENCH_NEW 指向两份 WAV"]
fn bench_compare_wav() {
    let Some(ref_path) = std::env::var_os("YINHE_BENCH_REF") else {
        eprintln!("跳过：未设置 YINHE_BENCH_REF");
        return;
    };
    let Some(new_path) = std::env::var_os("YINHE_BENCH_NEW") else {
        eprintln!("跳过：未设置 YINHE_BENCH_NEW");
        return;
    };
    let a = read_wav_f32(Path::new(&ref_path));
    let b = read_wav_f32(Path::new(&new_path));
    assert_eq!(a.len(), b.len(), "样本数不同");
    let mut max_abs = 0.0f32;
    let mut sum_sq = 0.0f64;
    let mut ref_sq = 0.0f64;
    for (x, y) in a.iter().zip(&b) {
        let d = (x - y).abs();
        max_abs = max_abs.max(d);
        sum_sq += f64::from(d) * f64::from(d);
        ref_sq += f64::from(*x) * f64::from(*x);
    }
    let rms = (sum_sq / a.len().max(1) as f64).sqrt();
    let ref_rms = (ref_sq / a.len().max(1) as f64).sqrt();
    let dbfs = if rms > 0.0 {
        20.0 * rms.log10()
    } else {
        f64::NEG_INFINITY
    };
    let rel_db = if rms > 0.0 && ref_rms > 0.0 {
        20.0 * (rms / ref_rms).log10()
    } else {
        f64::NEG_INFINITY
    };
    let tol = env_f64("YINHE_BENCH_TOL", 1e-6);
    println!(
        "samples={} max_abs_diff={max_abs:.3e} rms_diff={rms:.3e} ({dbfs:.1} dBFS) ref_rms={ref_rms:.3e} diff_rel={rel_db:.1} dB tol={tol:.1e}",
        a.len()
    );
    assert!(
        f64::from(max_abs) <= tol,
        "max_abs_diff {max_abs:.3e} 超过容差 {tol:.1e}"
    );
}
