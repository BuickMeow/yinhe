//! 超大工程基准：造模型 / 区间查询 / 全选物化 / 成员判定扫描 / 单点编辑。
//!
//! 目的：给「1 亿音符」目标一个可重复的测量入口，而不是靠感觉。
//! 只依赖 yinhe-core，零新依赖；不写文件、不碰 GPU。
//!
//! 运行：
//! `cargo bench -p yinhe-core --bench model_1e8_bench`（默认 2000 万）
//! `YIN_BENCH_NOTES=100000000 cargo bench -p yinhe-core --bench model_1e8_bench`
//!
//! 参数：
//! - `YIN_BENCH_NOTES`   音符数，默认 20_000_000
//! - `YIN_BENCH_TRACKS`  轨道数，默认 16
//!
//! 内存量级（1 亿）：模型 1.6 GB（每音符 16 B），生成期 Vec 再占 1.6 GB，
//! 全选位图约 12.5 MB。32 GB 机器可单段跑完；同时保存/undo 时另行预算。

use std::sync::Arc;
use std::time::Instant;

use yinhe_core::{NoteEvent, TrackData, YinModel};
use yinhe_types::{MirinaeRegion, NoteSource, Region, RegionId};

/// 时间轴长度：与 note_hotpath_bench 一致，1 亿音符摊开后密度仍然稀疏。
const MAX_TICK: u32 = 10_000_000;

fn next_rng(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn env_usize(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|v| *v > 0)
        .unwrap_or(default)
}

fn print_time(label: &str, secs: f64, notes: usize) {
    let per_note_ns = secs * 1e9 / notes.max(1) as f64;
    println!("  {label:<28} {secs:>9.3} s  ({per_note_ns:>7.1} ns/音符)");
}

fn main() {
    let count = env_usize("YIN_BENCH_NOTES", 20_000_000);
    let tracks = env_usize("YIN_BENCH_TRACKS", 16).clamp(1, 256);
    println!("model_1e8_bench: notes = {count}, tracks = {tracks}");

    // ── 生成输入（与 MIDI 导入后的状态一致：按 key/start 排序）──
    let t0 = Instant::now();
    let mut per_track: Vec<Vec<NoteEvent>> = vec![Vec::new(); tracks];
    let mut rng = 0x05EE_D1E8_0000_0001;
    for i in 0..count {
        let start = (next_rng(&mut rng) % u64::from(MAX_TICK)) as u32;
        let key = (next_rng(&mut rng) % 128) as u8;
        per_track[i % tracks].push(NoteEvent {
            id: 0,
            start_tick: start,
            end_tick: start.saturating_add(120),
            key,
            velocity: 100,
        });
    }
    for notes in &mut per_track {
        notes.sort_unstable_by_key(|n| (n.key, n.start_tick));
    }
    print_time("生成输入", t0.elapsed().as_secs_f64(), count);

    let mut model = YinModel {
        tracks: (0..tracks)
            .map(|i| Arc::new(TrackData::new((i % 16) as u8, (i % 16) as u8)))
            .collect(),
        ..Default::default()
    };

    let t0 = Instant::now();
    model.load_track_notes(per_track);
    print_time("load_track_notes", t0.elapsed().as_secs_f64(), count);

    let t0 = Instant::now();
    model.rebuild();
    print_time("rebuild", t0.elapsed().as_secs_f64(), count);
    assert_eq!(model.note_count, count as u32, "造模型音符数不符");

    // ── 小区域 + 1 亿普通音符：区域派生桶只物化区域音符，不复制普通桶 ──
    let region_geometry = Region::swept_line((0.0, 62.0), (480.0, 64.0), 120.0);
    let region_slots = region_geometry.note_slots(model.meta.ppq);
    assert!(model.insert_region(MirinaeRegion::new(RegionId(1), 0, region_geometry, 90)));
    model.bump_region_revision();
    let t0 = Instant::now();
    model.rebuild_region_views();
    let region_ms = t0.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(model.note_count, count as u32, "区域不写回权威桶");
    assert_eq!(model.region_note_count as usize, region_slots.len());
    assert_eq!(
        model.view_note_count(),
        count as u64 + region_slots.len() as u64
    );
    println!(
        "  小区域 rebuild_region_views {region_ms:>8.3} ms（区域 {} 音符 ≈ {} B；普通桶零复制）",
        model.region_note_count,
        model.region_note_count as usize * std::mem::size_of::<yinhe_types::Note>()
    );

    // 普通桶 LOD 仍可直接构建；区域 key 的摘要走双流合并。
    let t0 = Instant::now();
    let summary = model.key_summary_for_render(62, 4096);
    let summary_ms = t0.elapsed().as_secs_f64() * 1000.0;
    assert!(
        summary
            .segments
            .iter()
            .any(|s| s.track == 0 && s.velocity >= 90),
        "区域 key 的 LOD 摘要应包含区域音符"
    );
    println!("  key62 合并 LOD 摘要         {summary_ms:>8.3} ms");

    // 窗口查询对照：读合并流不得额外复制普通音符桶。
    let window_lo = 0u32;
    let window_hi = 50_000u32;
    let t0 = Instant::now();
    let mut raw_hits = 0usize;
    for key in 0..128u8 {
        raw_hits += model.key_notes(key).range(window_lo, window_hi).count();
    }
    let raw_range_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let t0 = Instant::now();
    let mut merged_hits = 0usize;
    for key in 0..128u8 {
        merged_hits += model
            .key_notes_all_start_range(key, window_lo, window_hi)
            .count();
    }
    let merged_range_ms = t0.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(merged_hits, raw_hits + region_slots.len());
    println!(
        "  窗口起点查询 raw/merged     {raw_range_ms:>8.3} / {merged_range_ms:>8.3} ms（命中 {} + {} 区域）",
        raw_hits,
        region_slots.len()
    );

    let t0 = Instant::now();
    let mut raw_overlap = 0usize;
    for key in 0..128u8 {
        raw_overlap += model.key_notes_in_range(key, window_lo, window_hi).count();
    }
    let raw_overlap_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let t0 = Instant::now();
    let mut merged_overlap = 0usize;
    for key in 0..128u8 {
        merged_overlap += model
            .key_notes_all_in_range(key, window_lo, window_hi)
            .count();
    }
    let merged_overlap_ms = t0.elapsed().as_secs_f64() * 1000.0;
    println!(
        "  窗口重叠查询 raw/merged     {raw_overlap_ms:>8.3} / {merged_overlap_ms:>8.3} ms（命中 {raw_overlap} / {merged_overlap}）"
    );

    // ── 区间查询：每个 key 取 1/100 时间窗，累计命中数 ──
    let t0 = Instant::now();
    let window = MAX_TICK / 100;
    let mut hits = 0usize;
    for round in 0..100u32 {
        let lo = round * window;
        let hi = lo + window;
        for key in 0..128u8 {
            hits += model.key_notes(key).range(lo, hi).count();
        }
    }
    print_time("区间查询 100 轮", t0.elapsed().as_secs_f64(), count);
    println!("  区间查询命中 {hits}");

    // ── 全选物化（一次点击全选的真实代价）──
    let mut selection = yinhe_core::Selection::default();
    selection.add_rect(0, MAX_TICK, 0, 127);
    let t0 = Instant::now();
    selection.materialize_pending(&model);
    print_time("全选物化位图", t0.elapsed().as_secs_f64(), count);

    // ── 成员判定扫描（批量编辑提交前的资格判定）──
    let t0 = Instant::now();
    let mut accepted = 0usize;
    for key in 0..128u8 {
        for note in model.key_notes(key).iter() {
            if selection.accepts_note(note, key) {
                accepted += 1;
            }
        }
    }
    print_time("成员判定扫描", t0.elapsed().as_secs_f64(), count);
    assert_eq!(accepted, count, "全选应接受全部音符");

    // ── 单点编辑：按 id 改力度 + rebuild_dirty ──
    let key = 60u8;
    let id = model
        .key_notes(key)
        .range(0, MAX_TICK)
        .next()
        .map(|n| n.id)
        .expect("至少一个音符");
    let iters = 1000usize.min(count);
    let t0 = Instant::now();
    for i in 0..iters {
        let velocity = 1 + (i % 126) as u8;
        model.update_note_by_id(key, id, |n| n.velocity = velocity);
        model.rebuild_dirty();
    }
    let per_op = t0.elapsed().as_secs_f64() / iters as f64;
    println!(
        "  单点改力度 + rebuild     {:.1} µs/次（{iters} 次）",
        per_op * 1e6
    );

    println!();
    println!("done");
}
