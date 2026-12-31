//! MIDI 状态更新（R2/R3/R4）release 性能探针。
//! 运行：
//! `cargo test --release -p yinhe-audio --lib renewal_perf -- --ignored --nocapture`
//! 可通过环境变量增大规模/重复次数配合 Tracy 采集；默认规模保持单测 <120s。

use super::*;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use yinhe_core::{ConductorData, NoteEvent, ProjectMeta, TrackData, YinModel};
use yinhe_types::{AutomationEvent, AutomationLane, AutomationTarget, SegmentShape};

fn env_usize(key: &str, default: usize) -> usize {
    std::env::var(key)
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|&v| v > 0)
        .unwrap_or(default)
}

fn pct_ms(sorted: &[Duration], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[idx].as_secs_f64() * 1000.0
}

fn summarize(samples: &[Duration]) -> (f64, f64, f64, f64) {
    let mut s = samples.to_vec();
    s.sort_unstable();
    (
        pct_ms(&s, 0.50),
        pct_ms(&s, 0.95),
        pct_ms(&s, 0.99),
        s.last().map_or(0.0, |d| d.as_secs_f64() * 1000.0),
    )
}

/// 512 帧 / 48 kHz 的一个音频块预算（毫秒）。
const BLOCK_BUDGET_MS: f64 = 512.0 / 48_000.0 * 1000.0;

fn over_budget(samples: &[Duration]) -> usize {
    let budget = Duration::from_secs_f64(BLOCK_BUDGET_MS / 1000.0);
    samples.iter().filter(|&&d| d > budget).count()
}

fn rss_mb() -> f64 {
    #[cfg(unix)]
    unsafe {
        let mut ru: libc::rusage = std::mem::zeroed();
        if libc::getrusage(libc::RUSAGE_SELF, &mut ru) != 0 {
            return 0.0;
        }
        if cfg!(target_os = "macos") {
            ru.ru_maxrss as f64 / (1024.0 * 1024.0)
        } else {
            ru.ru_maxrss as f64 / 1024.0
        }
    }
    #[cfg(not(unix))]
    {
        0.0
    }
}

fn ev(tick: u32, value: f32) -> AutomationEvent {
    AutomationEvent {
        id: 0,
        tick,
        value,
        shape: SegmentShape::Step,
    }
}

fn conductor() -> ConductorData {
    ConductorData {
        tempo: AutomationLane {
            target: AutomationTarget::Tempo,
            track: 0,
            events: vec![ev(0, 120.0)],
        },
        time_sig: Vec::new(),
        key_sig: Vec::new(),
        markers: Vec::new(),
        lyrics: Vec::new(),
        chord: Vec::new(),
    }
}

fn sfz_path() -> PathBuf {
    std::env::var_os("YINHE_PERF_SFZ")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(
                "/Users/jieneng/Music/Soundfonts/Starry Studio Grand v2.7~/Presets/A_Standard/Studio Grand - Standard (No Hammer).sfz",
            )
        })
}

fn load_starry(engine: &mut AudioEngine) {
    let path = sfz_path();
    if !path.exists() {
        return;
    }
    let denses: Vec<u32> = (0..engine.channel_layout.num_channels()).collect();
    let _ = engine
        .synth
        .cpu_synth
        .load_dense_soundfonts_many(&denses, std::slice::from_ref(&path));
    let mut params = engine.mix.mixer_params.clone();
    for global in 0..16u8 {
        params.ensure_ap(global);
    }
    engine.set_mixer_params(params);
    engine.sync_track_lc_routing();
}

/// 4 通道 × tracks_per_ch 轨、每轨 2 个长音；用于 AR 电平表发布开销与回调。
pub(super) fn build_meter_model(tracks: usize) -> Arc<YinModel> {
    let tracks = tracks.max(4);
    let mut td = Vec::with_capacity(tracks);
    let mut notes_per_track: Vec<Vec<NoteEvent>> = Vec::with_capacity(tracks);
    for t in 0..tracks {
        let mut track = TrackData::new(0, (t % 4) as u8);
        track.name = format!("Meter{t}");
        track.automation_lanes = vec![AutomationLane {
            target: AutomationTarget::CC { controller: 11 },
            track: t as u16,
            events: vec![ev(0, 100.0 / 127.0)],
        }];
        td.push(Arc::new(track));
        notes_per_track.push(
            (0..2u8)
                .map(|i| NoteEvent {
                    id: 0,
                    start_tick: 0,
                    end_tick: 960 * 600 * 100,
                    key: 48 + ((t * 3 + i as usize) % 36) as u8,
                    velocity: 96,
                })
                .collect(),
        );
    }
    let mut model = YinModel {
        conductor: Arc::new(conductor()),
        tracks: td,
        meta: ProjectMeta {
            ppq: 480,
            default_bpm: 120.0,
            ..ProjectMeta::default()
        },
        ..Default::default()
    };
    model.load_track_notes(notes_per_track);
    model.rebuild();
    Arc::new(model)
}

#[test]
#[ignore = "R2 AR 电平表 release 性能探针"]
fn renewal_perf_ar_meter_probe() {
    #[cfg(feature = "tracy")]
    let _tracy = tracy_client::Client::start();
    let tracks = env_usize("YINHE_PERF_METER_TRACKS", 64);
    let blocks = env_usize("YINHE_PERF_METER_BLOCKS", 400);
    let model = build_meter_model(tracks);
    let layout = crate::spawn::channels_for_model(&model);
    let mut engine = AudioEngine::new(48_000, layout);
    engine.handle_command(AudioCommand::LoadModel {
        model: Arc::clone(&model),
    });
    load_starry(&mut engine);
    engine.handle_command(AudioCommand::Play { from_sample: 0 });
    let mut out = vec![0.0f32; 512 * 2];
    // 预热一帧并确认有真实 voice。
    engine.render(&mut out);
    engine.publish_track_levels();
    let voices = engine.synth.cpu_synth.voice_count();
    let levels_len = engine.track_levels().lock().unwrap().len();

    let mut render = Vec::with_capacity(blocks);
    let mut publish = Vec::with_capacity(blocks);
    let mut total = Vec::with_capacity(blocks);
    let wall = Instant::now();
    for _ in 0..blocks {
        let t0 = Instant::now();
        engine.render(&mut out);
        let r = t0.elapsed();
        let t1 = Instant::now();
        engine.publish_track_levels();
        let p = t1.elapsed();
        render.push(r);
        publish.push(p);
        total.push(r + p);
    }
    let wall_ms = wall.elapsed().as_secs_f64() * 1000.0;
    let (rp50, rp95, rp99, rmax) = summarize(&render);
    let (pp50, pp95, pp99, pmax) = summarize(&publish);
    let (tp50, tp95, tp99, tmax) = summarize(&total);
    let callback_over = over_budget(&total);
    let publish_total_ms: f64 = publish.iter().map(|d| d.as_secs_f64() * 1000.0).sum();
    let render_total_ms: f64 = render.iter().map(|d| d.as_secs_f64() * 1000.0).sum();
    let nonzero = engine
        .track_levels()
        .lock()
        .map(|g| g.iter().filter(|p| p.0 > 0.0 || p.1 > 0.0).count())
        .unwrap_or(0);
    println!(
        "[renewal-perf] scenario=ar_meter tracks={tracks} blocks={blocks} voices={voices} level_slots={levels_len} nonzero_slots={nonzero} publish_total_ms={publish_total_ms:.3} render_total_ms={render_total_ms:.3} publish_share={:.3} wall_ms={wall_ms:.3} budget_ms={BLOCK_BUDGET_MS:.3} callback_over_budget={callback_over} render_p50_ms={rp50:.4} render_p95_ms={rp95:.4} render_p99_ms={rp99:.4} render_max_ms={rmax:.4} publish_p50_ms={pp50:.4} publish_p95_ms={pp95:.4} publish_p99_ms={pp99:.4} publish_max_ms={pmax:.4} callback_p50_ms={tp50:.4} callback_p95_ms={tp95:.4} callback_p99_ms={tp99:.4} callback_max_ms={tmax:.4} rss_mb={:.2}",
        if render_total_ms > 0.0 {
            publish_total_ms / render_total_ms
        } else {
            0.0
        },
        rss_mb()
    );
}

pub(super) fn build_dense_cc_model(
    tracks: usize,
    lanes: usize,
    events: usize,
    step: u32,
) -> Arc<YinModel> {
    let controllers = [
        1u8, 7, 10, 11, 71, 72, 73, 74, 91, 93, 64, 65, 66, 67, 68, 69,
    ];
    let mut td = Vec::with_capacity(tracks);
    for ti in 0..tracks {
        let mut track = TrackData::new(0, (ti % 16) as u8);
        track.name = format!("CC{ti}");
        track.automation_lanes = (0..lanes)
            .map(|li| {
                let controller = controllers[li % controllers.len()];
                AutomationLane {
                    target: AutomationTarget::CC { controller },
                    track: ti as u16,
                    events: (0..events)
                        .map(|i| {
                            let v = ((i * 37 + ti * 11 + li * 7) % 127) as f32 / 127.0;
                            ev((i as u32) * step, v)
                        })
                        .collect(),
                }
            })
            .collect();
        td.push(Arc::new(track));
    }
    let mut model = YinModel {
        conductor: Arc::new(conductor()),
        tracks: td,
        meta: ProjectMeta {
            ppq: 480,
            default_bpm: 120.0,
            ..ProjectMeta::default()
        },
        ..Default::default()
    };
    model.rebuild();
    Arc::new(model)
}

#[test]
#[ignore = "R3/R4 密集 CC release 性能探针"]
fn renewal_perf_dense_cc_probe() {
    #[cfg(feature = "tracy")]
    let _tracy = tracy_client::Client::start();
    let tracks = env_usize("YINHE_PERF_CC_TRACKS", 16);
    let lanes = env_usize("YINHE_PERF_CC_LANES", 8);
    let events = env_usize("YINHE_PERF_CC_EVENTS", 512);
    let step = 8u32;
    let repeat = env_usize("YINHE_PERF_CC_REPEAT", 1);
    let model = build_dense_cc_model(tracks, lanes, events, step);
    let end_tick = ((events - 1) as u32).saturating_mul(step);
    let blocks = std::env::var("YINHE_PERF_CC_BLOCKS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|&v| v > 0)
        .unwrap_or_else(|| {
            let samples = u64::from(end_tick) * 50; // 120 BPM / PPQ480 -> 50 samples/tick
            ((samples / 512) as usize).saturating_add(8)
        });
    let layout = crate::spawn::channels_for_model(&model);
    let mut engine = AudioEngine::new(48_000, layout);
    engine.handle_command(AudioCommand::LoadModel {
        model: Arc::clone(&model),
    });
    let mut out = vec![0.0f32; 512 * 2];
    let mut block_dt = Vec::with_capacity(blocks * repeat);
    let wall = Instant::now();
    for _ in 0..repeat {
        engine.seek_to(0);
        engine.playback.playing = true;
        let mut remaining = blocks;
        while remaining > 0 {
            let t0 = Instant::now();
            engine.render(&mut out);
            block_dt.push(t0.elapsed());
            remaining -= 1;
        }
    }
    let wall_ms = wall.elapsed().as_secs_f64() * 1000.0;
    let (p50, p95, p99, max) = summarize(&block_dt);
    let over = over_budget(&block_dt);
    let total_events = tracks.saturating_mul(lanes).saturating_mul(events);
    println!(
        "[renewal-perf] scenario=dense_cc tracks={tracks} lanes={lanes} events_per_lane={events} total_events={total_events} repeat={repeat} dispatched_events={} blocks={} step_tick={step} wall_ms={wall_ms:.3} budget_ms={BLOCK_BUDGET_MS:.3} block_over_budget={over} block_p50_ms={p50:.4} block_p95_ms={p95:.4} block_p99_ms={p99:.4} block_max_ms={max:.4} rss_mb={:.2}",
        total_events.saturating_mul(repeat),
        block_dt.len(),
        rss_mb()
    );
}

pub(super) fn build_solo_model(tracks: usize) -> Arc<YinModel> {
    let tracks = tracks.max(2);
    let mut td = Vec::with_capacity(tracks);
    let mut notes_per_track: Vec<Vec<NoteEvent>> = Vec::with_capacity(tracks);
    for ti in 0..tracks {
        let mut track = TrackData::new(0, (ti % 4) as u8);
        track.name = format!("Solo{ti}");
        track.automation_lanes = vec![
            AutomationLane {
                target: AutomationTarget::CC { controller: 11 },
                track: ti as u16,
                events: vec![ev(0, (40 + ti % 80) as f32 / 127.0)],
            },
            AutomationLane {
                target: AutomationTarget::CC { controller: 74 },
                track: ti as u16,
                events: vec![ev(0, (30 + ti % 90) as f32 / 127.0)],
            },
        ];
        td.push(Arc::new(track));
        notes_per_track.push(vec![NoteEvent {
            id: 0,
            start_tick: 0,
            end_tick: 960 * 600,
            key: 48 + (ti % 36) as u8,
            velocity: 100,
        }]);
    }
    let mut model = YinModel {
        conductor: Arc::new(conductor()),
        tracks: td,
        meta: ProjectMeta {
            ppq: 480,
            default_bpm: 120.0,
            ..ProjectMeta::default()
        },
        ..Default::default()
    };
    model.load_track_notes(notes_per_track);
    model.rebuild();
    Arc::new(model)
}

pub(super) fn prepare_solo_engine(model: &Arc<YinModel>) -> AudioEngine {
    let layout = crate::spawn::channels_for_model(model);
    let mut engine = AudioEngine::new(48_000, layout);
    engine.handle_command(AudioCommand::LoadModel {
        model: Arc::clone(model),
    });
    load_starry(&mut engine);
    engine.handle_command(AudioCommand::Play { from_sample: 0 });
    let mut out = vec![0.0f32; 512 * 2];
    let target = engine.tick_to_sample(480);
    while engine.sample_position() < target {
        engine.render(&mut out);
    }
    engine
}

#[test]
#[ignore = "R4 快速独奏切换 release 性能探针"]
fn renewal_perf_rapid_solo_probe() {
    #[cfg(feature = "tracy")]
    let _tracy = tracy_client::Client::start();
    let tracks = env_usize("YINHE_PERF_SOLO_TRACKS", 16);
    let iters = env_usize("YINHE_PERF_SOLO_ITERS", 200);
    let model = build_solo_model(tracks);
    let mut engine = prepare_solo_engine(&model);
    let all_false = vec![false; tracks];
    let mut solo_mask = vec![true; tracks];
    solo_mask[0] = false;
    let mut skip = all_false.clone();
    let mut samples = Vec::with_capacity(iters);
    let wall = Instant::now();
    for i in 0..iters {
        let old = skip.clone();
        let new = if i % 2 == 0 {
            solo_mask.clone()
        } else {
            all_false.clone()
        };
        let t0 = Instant::now();
        engine.apply_skip_mask(&old, &new);
        samples.push(t0.elapsed());
        skip = new;
    }
    let wall_ms = wall.elapsed().as_secs_f64() * 1000.0;
    let (p50, p95, p99, max) = summarize(&samples);
    println!(
        "[renewal-perf] scenario=rapid_solo mode=legacy_apply_skip_mask tracks={tracks} iters={iters} wall_ms={wall_ms:.3} op_p50_ms={p50:.4} op_p95_ms={p95:.4} op_p99_ms={p99:.4} op_max_ms={max:.4} active_notes={} rss_mb={:.2}",
        engine.playback.active_notes.len(),
        rss_mb()
    );
}

#[test]
#[ignore = "R4 长曲随机 seek release 性能探针"]
fn renewal_perf_random_seek_probe() {
    #[cfg(feature = "tracy")]
    let _tracy = tracy_client::Client::start();
    let path = std::env::var("YINHE_PERF_MIDI")
        .unwrap_or_else(|_| "/Users/jieneng/Music/MIDIs/Cyberhexad.mid".into());
    let model = yinhe_midi::parse_path(&path)
        .unwrap_or_else(|e| panic!("缺少或无法解析随机 seek 样本 {path}: {e}"));
    let model = Arc::new(model);
    let layout = crate::spawn::channels_for_model(&model);
    let mut engine = AudioEngine::new(48_000, layout);
    engine.handle_command(AudioCommand::LoadModel {
        model: Arc::clone(&model),
    });
    load_starry(&mut engine);
    engine.playback.playing = false;
    let end_tick = u64::from(model.tick_length.max(1) as u32);
    let seeks = env_usize("YINHE_PERF_SEEKS", 24);
    let blocks_after = env_usize("YINHE_PERF_SEEK_BLOCKS", 2);
    let mut seek_samples = Vec::with_capacity(seeks);
    let mut chase_samples = Vec::with_capacity(seeks);
    let mut apply_samples = Vec::with_capacity(seeks);
    let mut block_samples = Vec::new();
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut out = vec![0.0f32; 512 * 2];
    let wall = Instant::now();
    for _ in 0..seeks {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let tick = ((seed >> 33) % end_tick) as u32;
        let sample = engine.tick_to_sample(tick);
        let t0 = Instant::now();
        engine.seek_to(sample);
        seek_samples.push(t0.elapsed());
        let t1 = Instant::now();
        let states = crate::spawn::compute_chase_states_for_test(
            &model,
            engine.current_tick(),
            &engine.playback.skip_track,
        );
        chase_samples.push(t1.elapsed());
        let t2 = Instant::now();
        engine.apply_chase_result(&states, &[]);
        apply_samples.push(t2.elapsed());
        engine.playback.playing = true;
        for _ in 0..blocks_after {
            let t3 = Instant::now();
            engine.render(&mut out);
            block_samples.push(t3.elapsed());
        }
    }
    let wall_ms = wall.elapsed().as_secs_f64() * 1000.0;
    let (sp50, sp95, sp99, smax) = summarize(&seek_samples);
    let (cp50, cp95, cp99, cmax) = summarize(&chase_samples);
    let (ap50, ap95, ap99, amax) = summarize(&apply_samples);
    let (bp50, bp95, bp99, bmax) = summarize(&block_samples);
    let block_over = over_budget(&block_samples);
    println!(
        "[renewal-perf] scenario=random_seek midi={} tracks={} tick_length={} seeks={seeks} blocks_per_seek={blocks_after} wall_ms={wall_ms:.3} budget_ms={BLOCK_BUDGET_MS:.3} block_over_budget={block_over} seek_p50_ms={sp50:.4} seek_p95_ms={sp95:.4} seek_p99_ms={sp99:.4} seek_max_ms={smax:.4} chase_p50_ms={cp50:.4} chase_p95_ms={cp95:.4} chase_p99_ms={cp99:.4} chase_max_ms={cmax:.4} apply_p50_ms={ap50:.4} apply_p95_ms={ap95:.4} apply_p99_ms={ap99:.4} apply_max_ms={amax:.4} block_p50_ms={bp50:.4} block_p95_ms={bp95:.4} block_p99_ms={bp99:.4} block_max_ms={bmax:.4} rss_mb={:.2}",
        std::path::Path::new(&path)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("midi"),
        model.tracks.len(),
        model.tick_length,
        rss_mb()
    );
}
