//! M5 旁通性能探针（release 手动运行）：密集自动化下反复 M/S 的音频线程
//! 同步恢复耗时与重复 chase 计算量。Tracy 追踪配合 `--features tracy`。

use super::*;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn dense_automation_model(
    tracks: usize,
    lanes_per_track: usize,
    events_per_lane: usize,
) -> Arc<YinModel> {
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
    let mut track_data = Vec::with_capacity(tracks);
    for ti in 0..tracks {
        let mut t = TrackData::new(0, 0);
        let mut lanes = Vec::with_capacity(lanes_per_track);
        for li in 0..lanes_per_track {
            let target = match li % 4 {
                0 => AutomationTarget::Rpn { parameter: 0 },
                1 => AutomationTarget::Rpn { parameter: 1 },
                2 => AutomationTarget::Nrpn { parameter: 0x1234 },
                _ => AutomationTarget::CC {
                    controller: 1 + (li / 4) as u8 % 119,
                },
            };
            let events = (0..events_per_lane)
                .map(|i| AutomationEvent {
                    id: 0,
                    tick: (i as u32) * 16,
                    value: ((i * 37 + ti * 11 + li * 7) % 127) as f32 / 127.0,
                    shape: SegmentShape::Step,
                })
                .collect();
            lanes.push(AutomationLane {
                target,
                track: ti as u16,
                events,
            });
        }
        t.automation_lanes = lanes;
        track_data.push(Arc::new(t));
    }
    let mut model = YinModel {
        conductor: Arc::new(conductor),
        tracks: track_data,
        meta: ProjectMeta {
            ppq: 480,
            ..ProjectMeta::default()
        },
        ..Default::default()
    };
    model.rebuild();
    Arc::new(model)
}

fn pct(sorted: &[Duration], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[idx].as_secs_f64() * 1000.0
}

fn summarize(name: &str, mut samples: Vec<Duration>) {
    samples.sort_unstable();
    let sum: f64 = samples.iter().map(|d| d.as_secs_f64()).sum();
    let p50 = pct(&samples, 0.50);
    let p95 = pct(&samples, 0.95);
    let p99 = pct(&samples, 0.99);
    let max = samples.last().map_or(0.0, |d| d.as_secs_f64() * 1000.0);
    let avg = sum / samples.len().max(1) as f64 * 1000.0;
    println!(
        "[m5-bypass-perf] {name} n={} avg={avg:.3}ms p50={p50:.3}ms p95={p95:.3}ms p99={p99:.3}ms max={max:.3}ms",
        samples.len()
    );
}

#[test]
#[ignore = "M5 旁通性能探针：release 手动运行"]
fn m5_bypass_dense_automation_perf_probe() {
    #[cfg(feature = "tracy")]
    let _tracy = tracy_client::Client::start();
    let tracks = 128usize;
    let lanes = 8usize;
    let events = 512usize;
    let model = dense_automation_model(tracks, lanes, events);
    let layout = crate::spawn::channels_for_model(&model);
    let mut engine = AudioEngine::new(48_000, layout);
    engine.handle_command(AudioCommand::LoadModel {
        model: Arc::clone(&model),
    });
    engine.playback.playing = false;
    engine.playback.loop_enabled = true;
    engine.playback.loop_start_tick = 0;
    engine.playback.loop_end_tick = 100_000;
    engine.playback.current_tick = 4096;
    let skip0 = vec![false; tracks];
    engine.playback.skip_track = skip0.clone();
    let loop_states =
        crate::spawn::compute_chase_states_for_test(&model, 0, &engine.playback.skip_track);
    engine.playback.loop_chase = Some(crate::engine::LoopChase {
        generation: engine.playback.chase_generation,
        start_tick: 0,
        states: loop_states,
        plugin_params: Vec::new(),
    });

    let iters: usize = std::env::var("YINHE_BYPASS_PERF_ITERS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(200);
    let total_lanes = tracks * lanes;
    println!(
        "[m5-bypass-perf] scenario tracks={tracks} lanes={total_lanes} events={} iters={iters}",
        total_lanes * events
    );

    // 1) 整轨 M/S 反复切换。
    crate::spawn::MASKED_CHASE_COMPUTES.store(0, std::sync::atomic::Ordering::Relaxed);
    let mut track_samples = Vec::with_capacity(iters);
    for i in 0..iters {
        let mut new_skip = skip0.clone();
        new_skip[0] = i % 2 == 0;
        let old = engine.playback.skip_track.clone();
        let t0 = Instant::now();
        engine.apply_skip_mask(&old, &new_skip);
        track_samples.push(t0.elapsed());
    }
    let track_computes =
        crate::spawn::MASKED_CHASE_COMPUTES.load(std::sync::atomic::Ordering::Relaxed);
    summarize("track_m_s", track_samples);
    println!(
        "[m5-bypass-perf] track_m_s compute_calls_per_toggle={:.2}",
        track_computes as f64 / iters as f64
    );

    // 2) 单 AM lane M/S 反复切换。
    let target = AutomationTarget::CC { controller: 1 };
    let mut lane_map = crate::spawn::AmMuteMap::new();
    lane_map.insert(
        (0u16, target.clone()),
        yinhe_types::AmMuteState { mute: true },
    );
    let target2 = AutomationTarget::Rpn { parameter: 0 };
    let mut lane_map2 = crate::spawn::AmMuteMap::new();
    lane_map2.insert((0u16, target2), yinhe_types::AmMuteState { mute: true });
    crate::spawn::MASKED_CHASE_COMPUTES.store(0, std::sync::atomic::Ordering::Relaxed);
    let mut lane_samples = Vec::with_capacity(iters);
    for i in 0..iters {
        let map = if i % 2 == 0 {
            Arc::new(lane_map.clone())
        } else {
            Arc::new(lane_map2.clone())
        };
        let t0 = Instant::now();
        engine.set_am_ms(map);
        lane_samples.push(t0.elapsed());
    }
    let lane_computes =
        crate::spawn::MASKED_CHASE_COMPUTES.load(std::sync::atomic::Ordering::Relaxed);
    summarize("lane_m_s", lane_samples);
    println!(
        "[m5-bypass-perf] lane_m_s compute_calls_per_toggle={:.2}",
        lane_computes as f64 / iters as f64
    );

    // 3) 渲染线程旁通后额外异步 chase 的整通道全量计算代价（重复工作）。
    let full_skip = vec![false; tracks];
    let full_iters = 20usize.min(iters);
    let mut chase_samples = Vec::with_capacity(full_iters);
    for _ in 0..full_iters {
        let t0 = Instant::now();
        let states = crate::spawn::compute_chase_states_for_test(&model, 4096, &full_skip);
        std::hint::black_box(states);
        chase_samples.push(t0.elapsed());
    }
    summarize("async_full_chase_compute", chase_samples);

    // 4) 异步结果应用（apply_chase_result）代价。
    let states = crate::spawn::compute_chase_states_for_test(&model, 4096, &full_skip);
    let mut apply_samples = Vec::with_capacity(full_iters);
    for _ in 0..full_iters {
        engine.playback.dispatched_skip = crate::channel::ChaseSkip::default();
        let t0 = Instant::now();
        engine.apply_chase_result(&states, &[]);
        apply_samples.push(t0.elapsed());
    }
    summarize("async_apply_chase_result", apply_samples);
}
