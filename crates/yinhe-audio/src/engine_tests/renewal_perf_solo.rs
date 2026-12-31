//! R4 新 Solo（控制掩码不变、仅音符隔离）性能探针（当前实现专用）。

use super::renewal_perf::{build_solo_model, prepare_solo_engine};
use std::time::Instant;

fn env_usize(key: &str, default: usize) -> usize {
    std::env::var(key)
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|&v| v > 0)
        .unwrap_or(default)
}

#[test]
#[ignore = "R4 新 Solo 掩码 release 性能探针"]
fn renewal_perf_solo_note_only_probe() {
    #[cfg(feature = "tracy")]
    let _tracy = tracy_client::Client::start();
    let tracks = env_usize("YINHE_PERF_SOLO_TRACKS", 16);
    let iters = env_usize("YINHE_PERF_SOLO_ITERS", 200);
    let model = build_solo_model(tracks);
    let mut engine = prepare_solo_engine(&model);
    let control = vec![false; tracks];
    let mut notes = vec![false; tracks];
    let mut solo_notes = vec![true; tracks];
    solo_notes[0] = false;
    let mut samples = Vec::with_capacity(iters);
    let wall = Instant::now();
    for i in 0..iters {
        let old = notes.clone();
        let new = if i % 2 == 0 {
            solo_notes.clone()
        } else {
            vec![false; tracks]
        };
        let t0 = Instant::now();
        engine.apply_track_masks(&control, &old, &control, &new);
        samples.push(t0.elapsed());
        notes = new;
    }
    let wall_ms = wall.elapsed().as_secs_f64() * 1000.0;
    let mut sorted = samples.clone();
    sorted.sort_unstable();
    let pick = |p: f64| {
        let idx = if sorted.is_empty() {
            0
        } else {
            ((sorted.len() - 1) as f64 * p).round() as usize
        };
        sorted.get(idx).map_or(0.0, |d| d.as_secs_f64() * 1000.0)
    };
    println!(
        "[renewal-perf] scenario=rapid_solo mode=new_note_only tracks={tracks} iters={iters} wall_ms={wall_ms:.3} op_p50_ms={p50:.4} op_p95_ms={p95:.4} op_p99_ms={p99:.4} op_max_ms={max:.4} active_notes={}",
        engine.playback.active_notes.len(),
        p50 = pick(0.50),
        p95 = pick(0.95),
        p99 = pick(0.99),
        max = sorted.last().map_or(0.0, |d| d.as_secs_f64() * 1000.0)
    );
}
