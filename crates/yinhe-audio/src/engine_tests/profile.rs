//! MIDI 结构画像（ignored）：定位“次要音符占复音”的具体层。
//!
//! 运行：
//! ```sh
//! YINHE_BENCH_MIDI=/path/to.mid \
//!   cargo test --release -p yinhe-audio bench_midi_profile -- --ignored --nocapture
//! ```
//!
//! 输出：总音符、峰值拍、峰值窗口的力度/门长/音高/轨道分布、峰值瞬间的
//! 活跃音符与完全重复率。用于决定“该合并、该代理还是该限流”。

use std::collections::HashMap;

use super::*;
use yinhe_core::YinModel;
use yinhe_types::KEY_COUNT;

const DEFAULT_MIDI: &str = "/Users/jieneng/Music/MIDIs/ReptilianDarkRitual.mid";

const VEL_LABELS: [&str; 6] = ["1-8", "9-16", "17-32", "33-64", "65-96", "97-127"];
const GATE_LABELS: [&str; 6] = ["0-1", "2-4", "5-16", "17-64", "65-480", ">480"];

fn vel_bucket(v: u8) -> usize {
    match v {
        0..=8 => 0,
        9..=16 => 1,
        17..=32 => 2,
        33..=64 => 3,
        65..=96 => 4,
        _ => 5,
    }
}

fn gate_bucket(g: u32) -> usize {
    match g {
        0..=1 => 0,
        2..=4 => 1,
        5..=16 => 2,
        17..=64 => 3,
        65..=480 => 4,
        _ => 5,
    }
}

#[derive(Default)]
struct TrackStat {
    count: usize,
    vel_sum: u64,
    gate_sum: u64,
}

fn print_hist(label: &str, labels: &[&str; 6], counts: &[usize; 6], total: usize) {
    let items: Vec<String> = counts
        .iter()
        .enumerate()
        .map(|(i, &n)| {
            format!(
                "{}={} ({:.1}%)",
                labels[i],
                n,
                100.0 * n as f64 / total.max(1) as f64
            )
        })
        .collect();
    eprintln!("  {label}: {}", items.join("  "));
}

#[test]
#[ignore = "MIDI 画像：YINHE_BENCH_MIDI=/path/to.mid"]
fn bench_midi_profile() {
    use std::time::Instant;

    let path = std::env::var("YINHE_BENCH_MIDI").unwrap_or_else(|_| DEFAULT_MIDI.into());
    if !std::path::Path::new(&path).exists() {
        eprintln!("跳过：文件不存在：{path}");
        return;
    }
    let t0 = Instant::now();
    let model: Arc<YinModel> = Arc::new(yinhe_midi::parse_path(&path).expect("parse"));
    let parse_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let ppq = model.meta.ppq.max(1);
    let total: usize = (0..KEY_COUNT).map(|k| model.notes[k].len()).sum();

    let mut max_end = 0u32;
    for k in 0..KEY_COUNT {
        for n in model.notes[k].iter() {
            max_end = max_end.max(n.end_tick);
        }
    }
    let beats = (max_end / ppq + 1) as usize;
    let mut per_beat = vec![0usize; beats.max(1)];
    for k in 0..KEY_COUNT {
        for n in model.notes[k].iter() {
            per_beat[(n.start_tick / ppq) as usize] += 1;
        }
    }
    let (peak_beat, peak_count) = per_beat
        .iter()
        .enumerate()
        .max_by_key(|entry| *entry.1)
        .map(|entry| (entry.0 as u32, *entry.1))
        .unwrap_or((0, 0));
    let beat_secs = model
        .tempo_map
        .tick_to_seconds(u64::from(peak_beat + 1) * u64::from(ppq))
        - model
            .tempo_map
            .tick_to_seconds(u64::from(peak_beat) * u64::from(ppq));
    let bpm = 60.0 / beat_secs.max(1e-9);
    let ms_per_tick = beat_secs * 1000.0 / f64::from(ppq);

    eprintln!(
        "\n=== {}\n  parse={parse_ms:.0}ms notes={total} tracks={} ppq={ppq} 峰值拍={peak_beat}（第 {} 小节）count={peak_count} bpm≈{bpm:.1} 1tick≈{ms_per_tick:.3}ms",
        path.rsplit('/').next().unwrap_or(&path),
        model.tracks.len(),
        peak_beat / 4 + 1,
    );

    // 峰值拍 ±2 拍窗口。
    let win_start = peak_beat.saturating_sub(2) * ppq;
    let win_end = (peak_beat + 3) * ppq;
    let track_channels: Vec<u8> = model.tracks.iter().map(|t| t.global_channel()).collect();
    let mut vel = [0usize; 6];
    let mut gate = [0usize; 6];
    let mut oct = [0usize; 16];
    let mut win_notes = 0usize;
    let mut tracks: HashMap<u16, TrackStat> = HashMap::new();
    let mut dup_all: HashMap<(u8, u8, u32, u32), u32> = HashMap::new();
    let mut dup_ch: HashMap<(u8, u8, u8, u32, u32), u32> = HashMap::new();
    let mut dup_track: HashMap<(u16, u8, u8, u8, u32, u32), u32> = HashMap::new();
    for k in 0..KEY_COUNT {
        for n in model.notes[k].iter() {
            if n.start_tick < win_start || n.start_tick >= win_end {
                continue;
            }
            win_notes += 1;
            vel[vel_bucket(n.velocity)] += 1;
            let g = n.end_tick.saturating_sub(n.start_tick);
            gate[gate_bucket(g)] += 1;
            oct[(k / 12).min(15)] += 1;
            let st = tracks.entry(n.track).or_default();
            st.count += 1;
            st.vel_sum += u64::from(n.velocity);
            st.gate_sum += u64::from(g);
            let ch = track_channels.get(n.track as usize).copied().unwrap_or(0);
            *dup_all
                .entry((k as u8, n.velocity, n.start_tick, n.end_tick))
                .or_default() += 1;
            *dup_ch
                .entry((ch, k as u8, n.velocity, n.start_tick, n.end_tick))
                .or_default() += 1;
            *dup_track
                .entry((n.track, ch, k as u8, n.velocity, n.start_tick, n.end_tick))
                .or_default() += 1;
        }
    }
    let doc = win_notes;
    eprintln!("  窗口 [{}拍-2, +3) 音符={doc}", peak_beat);
    print_hist("力度", &VEL_LABELS, &vel, doc);
    print_hist("门长 tick", &GATE_LABELS, &gate, doc);
    let oct_items: Vec<String> = oct
        .iter()
        .enumerate()
        .filter(|entry| *entry.1 > 0)
        .map(|entry| (entry.0, *entry.1))
        .map(|(i, n)| {
            format!(
                "C{}={} ({:.1}%)",
                i as i32 - 1,
                n,
                100.0 * n as f64 / doc.max(1) as f64
            )
        })
        .collect();
    eprintln!("  音高: {}", oct_items.join("  "));
    let mut track_rank: Vec<(u16, &TrackStat)> = tracks.iter().map(|(&t, s)| (t, s)).collect();
    track_rank.sort_by_key(|(_, s)| std::cmp::Reverse(s.count));
    eprintln!("  轨道 Top8:");
    for (track, s) in track_rank.iter().take(8) {
        let avg_vel = s.vel_sum as f64 / s.count.max(1) as f64;
        let avg_gate = s.gate_sum as f64 / s.count.max(1) as f64;
        let ch = track_channels.get(*track as usize).copied().unwrap_or(0);
        eprintln!(
            "    轨{track} ch{ch}: {} ({:.1}%) 平均力度={avg_vel:.1} 平均门长={avg_gate:.1}tick",
            s.count,
            100.0 * s.count as f64 / doc.max(1) as f64,
        );
    }
    let dup_cross = 1.0 - dup_all.len() as f64 / doc.max(1) as f64;
    let dup_same = 1.0 - dup_ch.len() as f64 / doc.max(1) as f64;
    let dup_track_rate = 1.0 - dup_track.len() as f64 / doc.max(1) as f64;
    eprintln!(
        "  窗口完全重复：跨通道={:.1}%(最大组={}) 同通道={:.1}%(最大组={}) 同轨同通道={:.1}%(最大组={})",
        100.0 * dup_cross,
        dup_all.values().copied().max().unwrap_or(0),
        100.0 * dup_same,
        dup_ch.values().copied().max().unwrap_or(0),
        100.0 * dup_track_rate,
        dup_track.values().copied().max().unwrap_or(0),
    );

    // 峰值瞬间：start <= t < end。
    let t = peak_beat * ppq + ppq / 2;
    let mut active = 0usize;
    let mut active_vel = [0usize; 6];
    let mut active_gate = [0usize; 6];
    let mut active_tracks: HashMap<u16, usize> = HashMap::new();
    let mut act_all: HashMap<(u8, u8, u32, u32), u32> = HashMap::new();
    let mut act_ch: HashMap<(u8, u8, u8, u32, u32), u32> = HashMap::new();
    let mut act_track: HashMap<(u16, u8, u8, u8, u32, u32), u32> = HashMap::new();
    for k in 0..KEY_COUNT {
        for n in model.notes[k].iter() {
            if n.start_tick <= t && n.end_tick > t {
                active += 1;
                active_vel[vel_bucket(n.velocity)] += 1;
                active_gate[gate_bucket(n.end_tick.saturating_sub(n.start_tick))] += 1;
                *active_tracks.entry(n.track).or_default() += 1;
                let ch = track_channels.get(n.track as usize).copied().unwrap_or(0);
                *act_all
                    .entry((k as u8, n.velocity, n.start_tick, n.end_tick))
                    .or_default() += 1;
                *act_ch
                    .entry((ch, k as u8, n.velocity, n.start_tick, n.end_tick))
                    .or_default() += 1;
                *act_track
                    .entry((n.track, ch, k as u8, n.velocity, n.start_tick, n.end_tick))
                    .or_default() += 1;
            }
        }
    }
    eprintln!("  峰值瞬间 t={t} 活跃音符={active}");
    eprintln!(
        "  峰值瞬间完全重复：跨通道={:.1}% 同通道={:.1}% 同轨同通道={:.1}%",
        100.0 * (1.0 - act_all.len() as f64 / active.max(1) as f64),
        100.0 * (1.0 - act_ch.len() as f64 / active.max(1) as f64),
        100.0 * (1.0 - act_track.len() as f64 / active.max(1) as f64),
    );
    print_hist("  活跃力度", &VEL_LABELS, &active_vel, active);
    print_hist("  活跃门长", &GATE_LABELS, &active_gate, active);
    let mut active_rank: Vec<(u16, usize)> = active_tracks.into_iter().collect();
    active_rank.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    let active_track_items: Vec<String> = active_rank
        .iter()
        .take(8)
        .map(|(track, n)| {
            format!(
                "轨{track}:{n} ({:.1}%)",
                100.0 * *n as f64 / active.max(1) as f64
            )
        })
        .collect();
    eprintln!("  活跃轨道 Top8: {}", active_track_items.join("  "));
}
