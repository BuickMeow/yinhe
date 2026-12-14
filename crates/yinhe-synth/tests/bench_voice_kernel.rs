//! 内核微基准（ignored）：不同高密度形态下的 voice 渲染成本。
//!
//! 运行：
//! ```sh
//! cargo test --release -p yinhe-synth --test bench_voice_kernel -- --ignored --nocapture
//! ```
//!
//! 环境变量：
//! - `YINHE_BENCH_SFZ`：音色库路径（默认 Starry Studio Grand）
//! - `YINHE_BENCH_SECS`：每个场景渲染秒数（默认 1）
//! - `YINHE_BENCH_ROUNDS`：重复轮数（默认 3，取最快一轮）
//! - `YINHE_BENCH_PROF_TIMING`：设为 `0` 关闭详细计时（默认开启，用于
//!   对比诊断开销；生产默认关闭）
//!
//! 输出一行一个场景，CSV：
//! `scenario,peak_voices,blocks,p50_ms,p95_ms,max_ms,x_realtime,ns_per_voice_sample,checksum,note_on_pct,par_of_render_pct,block_end_pct`
//!
//! 四个场景分别对应：
//! - `sustain`：88 键 × 4 层长音，测常数包络快路径；
//! - `short`：88 键 × 4 层逐 tick 重触发（音符画），测 Attack/Decay/Release；
//! - `funnel`：128 键 × N 个音符压在同一采样（漏斗），测 note_on/淘汰；
//! - `dup`：同一音符重复 N 次，测完全重复合批上限。

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::Instant;

use yinhe_mixer::ChannelBuffers;
use yinhe_synth::cpu_synth::{
    PROF_BLOCK_END_NS, PROF_NOTE_ON_NS, PROF_PAR_NS, PROF_RENDER_NS, set_prof_timing,
};
use yinhe_synth::{CpuSynth, SynthEvent};

const SR: u32 = 48_000;
const FRAMES: usize = 512;
/// 120 BPM / 480 PPQ @48k：1 tick = 50 采样。
const TICK_SAMPLES: u64 = 50;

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

fn make_buffers() -> Vec<ChannelBuffers> {
    (0..2)
        .map(|_| ChannelBuffers {
            left: vec![0.0; FRAMES],
            right: vec![0.0; FRAMES],
        })
        .collect()
}

fn note_on(sample: u64, key: u8, velocity: u8, end_sample: u64) -> SynthEvent {
    SynthEvent::NoteOn {
        sample,
        channel: 0,
        key,
        velocity,
        end_sample,
        track: 0,
    }
}

fn sustain_events() -> Vec<SynthEvent> {
    let mut events = Vec::with_capacity(88 * 4);
    for key in 21..109u8 {
        for layer in 0..4u8 {
            events.push(note_on(0, key, 90 - layer * 5, 20 * SR as u64));
        }
    }
    events
}

fn short_events(secs: f64) -> Vec<SynthEvent> {
    let ticks = (secs * SR as f64 / TICK_SAMPLES as f64).ceil() as u64;
    let mut events = Vec::with_capacity((ticks * 88 * 4) as usize);
    for tick in 0..ticks {
        let sample = tick * TICK_SAMPLES;
        for key in 21..109u8 {
            for layer in 0..4u8 {
                events.push(note_on(sample, key, 90 - layer * 5, sample + TICK_SAMPLES));
            }
        }
    }
    events
}

fn funnel_events(per_key: usize) -> Vec<SynthEvent> {
    let mut events = Vec::with_capacity(128 * per_key);
    for key in 0..128u8 {
        for i in 0..per_key {
            // 力度分散，避免全部命中同一淘汰规则。
            let velocity = 1 + ((i * 37) % 126) as u8;
            events.push(note_on(0, key, velocity, 24_000));
        }
    }
    events
}

fn dup_events(count: usize) -> Vec<SynthEvent> {
    (0..count).map(|_| note_on(0, 60, 100, SR as u64)).collect()
}

fn dup_low_events(count: usize) -> Vec<SynthEvent> {
    (0..count).map(|_| note_on(0, 60, 6, SR as u64)).collect()
}

struct Stats {
    peak_voices: usize,
    blocks: usize,
    p50_ms: f64,
    p95_ms: f64,
    max_ms: f64,
    x_realtime: f64,
    ns_per_voice_sample: f64,
    checksum: u64,
    note_on_pct: f64,
    par_pct: f64,
    block_end_pct: f64,
}

fn pct(part: u64, total_ns: f64) -> f64 {
    100.0 * part as f64 / total_ns.max(1.0)
}

fn run_round(synth: &mut CpuSynth, buffers: &mut [ChannelBuffers], blocks: usize) -> (Stats, f64) {
    let mut durs = Vec::with_capacity(blocks);
    let mut voice_samples = 0u64;
    let mut peak_voices = 0usize;
    let mut checksum = 0xcbf2_9ce4_8422_2325u64;
    let base_on = PROF_NOTE_ON_NS.load(Ordering::Relaxed);
    let base_render = PROF_RENDER_NS.load(Ordering::Relaxed);
    let base_par = PROF_PAR_NS.load(Ordering::Relaxed);
    let base_end = PROF_BLOCK_END_NS.load(Ordering::Relaxed);
    let start = Instant::now();
    for _ in 0..blocks {
        let voices = synth.voice_count();
        voice_samples += voices as u64 * FRAMES as u64;
        peak_voices = peak_voices.max(voices);
        let t = Instant::now();
        synth.render_to_mixer(buffers);
        durs.push(t.elapsed().as_secs_f64() * 1000.0);
        for b in buffers.iter() {
            for &s in b.left.iter().chain(b.right.iter()) {
                checksum ^= u64::from(s.to_bits());
                checksum = checksum.wrapping_mul(0x100_0000_01b3);
            }
        }
    }
    let elapsed = start.elapsed().as_secs_f64();
    let total_ns = elapsed * 1e9;
    durs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let p50 = durs[durs.len() / 2];
    let p95 = durs[(durs.len() as f64 * 0.95) as usize % durs.len()];
    let max = *durs.last().unwrap_or(&0.0);
    let stats = Stats {
        peak_voices,
        blocks,
        p50_ms: p50,
        p95_ms: p95,
        max_ms: max,
        x_realtime: (blocks * FRAMES) as f64 / SR as f64 / elapsed.max(1e-9),
        ns_per_voice_sample: elapsed * 1e9 / voice_samples.max(1) as f64,
        checksum,
        note_on_pct: pct(PROF_NOTE_ON_NS.load(Ordering::Relaxed) - base_on, total_ns),
        par_pct: pct(
            PROF_PAR_NS.load(Ordering::Relaxed) - base_par,
            (PROF_RENDER_NS.load(Ordering::Relaxed) - base_render) as f64,
        ),
        block_end_pct: pct(
            PROF_BLOCK_END_NS.load(Ordering::Relaxed) - base_end,
            total_ns,
        ),
    };
    (stats, elapsed)
}

fn run_scenario(name: &str, events: Vec<SynthEvent>, secs: f64, rounds: usize) {
    let mut synth = CpuSynth::new(SR);
    synth
        .load_dense_soundfonts(0, &[sfz_path()])
        .expect("加载音色库失败");
    let blocks = (secs * SR as f64 / FRAMES as f64).ceil() as usize;
    let mut buffers = make_buffers();

    // 预热：线程池、音色缓存、分支预测。
    synth.load_events(events.clone());
    for _ in 0..20 {
        synth.render_to_mixer(&mut buffers);
    }

    let mut best: Option<Stats> = None;
    for _ in 0..rounds.max(1) {
        synth.load_events(events.clone());
        let (stats, _) = run_round(&mut synth, &mut buffers, blocks);
        if best
            .as_ref()
            .is_none_or(|b| stats.x_realtime > b.x_realtime)
        {
            best = Some(stats);
        }
    }
    let s = best.expect("至少一轮");
    println!(
        "{name},{},{},{:.3},{:.3},{:.3},{:.2},{:.1},{:016x},{:.1},{:.1},{:.1}",
        s.peak_voices,
        s.blocks,
        s.p50_ms,
        s.p95_ms,
        s.max_ms,
        s.x_realtime,
        s.ns_per_voice_sample,
        s.checksum,
        s.note_on_pct,
        s.par_pct,
        s.block_end_pct,
    );
}

#[test]
#[ignore = "release 性能基准，需要本地 SoundFont"]
fn bench_voice_kernel() {
    if !sfz_path().exists() {
        eprintln!("跳过：音色库不存在：{}", sfz_path().display());
        return;
    }
    let secs = env_f64("YINHE_BENCH_SECS", 1.0);
    let rounds = env_f64("YINHE_BENCH_ROUNDS", 3.0) as usize;
    // 基准默认显式开启详细计时；`YINHE_BENCH_PROF_TIMING=0` 可量化其开销。
    set_prof_timing(std::env::var("YINHE_BENCH_PROF_TIMING").as_deref() != Ok("0"));
    println!(
        "scenario,peak_voices,blocks,p50_ms,p95_ms,max_ms,x_realtime,ns_per_voice_sample,checksum,note_on_pct,par_of_render_pct,block_end_pct"
    );
    run_scenario("sustain", sustain_events(), secs, rounds);
    run_scenario("short", short_events(secs), secs, rounds);
    run_scenario("funnel", funnel_events(500), secs, rounds);
    run_scenario("dup", dup_events(10_000), secs, rounds);
    run_scenario("dup_low", dup_low_events(10_000), secs, rounds);
}
