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
//! - `YIN_BENCH_NOTES`          普通音符数，默认 20_000_000
//! - `YIN_BENCH_TRACKS`         轨道数，默认 16
//! - `YIN_BENCH_REGIONS`        高密度网格区域数，默认 8
//! - `YIN_BENCH_REGION_TICKS`   每个高密度区域跨度（tick），默认 500_000
//! - `YIN_BENCH_REGION_STEP`    高密度网格步长（tick），默认 1
//! - `YIN_BENCH_WINDOW_TICKS`   窗口查询跨度（tick），默认 4096
//!
//! 内存量级（1 亿）：模型 1.6 GB（每音符 16 B），生成期 Vec 再占 1.6 GB，
//! 全选位图约 12.5 MB。32 GB 机器可单段跑完；同时保存/undo 时另行预算。

use std::sync::Arc;
use std::time::Instant;

use yinhe_core::{NoteEvent, TrackData, YinModel};
use yinhe_types::{
    Anchor, Contour, MirinaeRegion, NoteSource, Region, RegionGrid, RegionGridAlign, RegionId,
};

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

fn rect_region(start_tick: f64, end_tick: f64, key: f64) -> Region {
    Region {
        contours: vec![Contour {
            anchors: vec![
                Anchor::new(start_tick, key),
                Anchor::new(end_tick, key),
                Anchor::new(end_tick, key),
                Anchor::new(start_tick, key),
            ],
            closed: true,
        }],
    }
}

fn grid_window_cells(ticks: u32, step: u32, lo: u32, hi: u32) -> u64 {
    let step = u64::from(step.max(1));
    let last = (u64::from(ticks) - 1) / step;
    let first = (u64::from(lo) / step).min(last);
    let finish = ((u64::from(hi) - 1) / step).max(first).min(last);
    if finish < first {
        0
    } else {
        finish - first + 1
    }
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
    model.rebuild_region_stats();
    let region_ms = t0.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(model.note_count, count as u32, "区域不写回权威桶");
    assert_eq!(model.region_note_count as usize, region_slots.len());
    assert_eq!(
        model.view_note_count(),
        count as u64 + region_slots.len() as u64
    );
    println!(
        "  小区域 rebuild_region_stats {region_ms:>8.3} ms（区域 {} 音符 ≈ {} B；不物化音符）",
        model.region_note_count,
        model.region_note_count as usize * std::mem::size_of::<yinhe_types::Note>()
    );

    // 窗口摘要：按视口范围构建 LOD 段，包含区域生成音符。
    let t0 = Instant::now();
    let summary = model.region_notes_in_window(0, 50_000, 62, 62, &[true]);
    let summary_ms = t0.elapsed().as_secs_f64() * 1000.0;
    assert!(!summary.is_empty(), "窗口区域查询应返回生成音符");
    println!("  key62 窗口区域查询           {summary_ms:>8.3} ms");

    // ── 多区域 + 高密度网格：统计/窗口路径 vs 全量生成基线 ──
    let dense_regions = env_usize("YIN_BENCH_REGIONS", 8).clamp(1, 64);
    let dense_ticks =
        env_usize("YIN_BENCH_REGION_TICKS", 500_000).clamp(1, u32::MAX as usize) as u32;
    let dense_step = env_usize("YIN_BENCH_REGION_STEP", 1).clamp(1, u32::MAX as usize) as u32;
    let dense_key_start = 32u16;
    let small_region_notes = model.region_note_count;
    let mut expected_dense = 0u64;
    for i in 0..dense_regions {
        let key = dense_key_start + i as u16;
        let mut region = MirinaeRegion::new(
            RegionId((i + 2) as u32),
            (i % tracks) as u16,
            rect_region(0.0, f64::from(dense_ticks), f64::from(key)),
            100,
        );
        region.grid = Some(RegionGrid::new(dense_step, RegionGridAlign::Grid, 1.0));
        assert!(model.insert_region(region));
        expected_dense += grid_window_cells(dense_ticks, dense_step, 0, dense_ticks);
    }
    let expected_total = u64::from(small_region_notes) + expected_dense;
    model.bump_region_revision();
    let t0 = Instant::now();
    model.rebuild_region_stats();
    let dense_stats_ms = t0.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(u64::from(model.region_note_count), expected_total);
    println!(
        "  高密度区域统计同步          {dense_stats_ms:>8.3} ms（{} 区域，概念生成 {} 音符，零物化）",
        dense_regions, expected_dense
    );

    // 基线：旧路径每次区域同步都会全量展开所有区域音符。
    let t0 = Instant::now();
    let mut materialized = 0u64;
    for region in model.regions.values() {
        materialized += region.generated_notes(model.meta.ppq).len() as u64;
    }
    let baseline_ms = t0.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(materialized, expected_total);
    let baseline_ns_per_note = baseline_ms * 1e6 / materialized.max(1) as f64;
    let stats_speedup = if dense_stats_ms > 0.0 {
        baseline_ms / dense_stats_ms
    } else {
        f64::INFINITY
    };
    println!(
        "  全量生成基线                {baseline_ms:>8.3} ms（{} 音符，{:.1} ns/音符；统计快 {:.0}x）",
        materialized, baseline_ns_per_note, stats_speedup
    );
    drop(std::mem::take(&mut model.regions));
    // 仅保留用于窗口验证的高密度区域集合，避免普通查询被额外区域干扰。
    for i in 0..dense_regions {
        let key = dense_key_start + i as u16;
        let mut region = MirinaeRegion::new(
            RegionId((i + 2) as u32),
            (i % tracks) as u16,
            rect_region(0.0, f64::from(dense_ticks), f64::from(key)),
            100,
        );
        region.grid = Some(RegionGrid::new(dense_step, RegionGridAlign::Grid, 1.0));
        assert!(model.insert_region(region));
    }
    model.bump_region_revision();
    model.rebuild_region_stats();
    let window_ticks =
        env_usize("YIN_BENCH_WINDOW_TICKS", 4096).clamp(1, dense_ticks as usize) as u32;
    let win_lo = dense_ticks / 3;
    let win_hi = win_lo.saturating_add(window_ticks).min(dense_ticks);
    let expected_window =
        (dense_regions as u64) * grid_window_cells(dense_ticks, dense_step, win_lo, win_hi);
    let t0 = Instant::now();
    let mut window_hits = 0usize;
    for i in 0..dense_regions {
        let key = dense_key_start + i as u16;
        let mut out = Vec::new();
        model.collect_region_notes_in_range(key as u8, win_lo, win_hi, &mut out);
        window_hits += out.len();
    }
    let window_ms = t0.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(window_hits as u64, expected_window);
    println!(
        "  高密度区域窗口查询          {window_ms:>8.3} ms（命中 {} / {} 音符，窗口 [{win_lo},{win_hi})）",
        window_hits, expected_dense
    );
    drop(std::mem::take(&mut model.regions));
    model.bump_region_revision();
    model.rebuild_region_stats();

    // 恢复小区域，用于合并流窗口对照。
    let region_geometry = Region::swept_line((0.0, 62.0), (480.0, 64.0), 120.0);
    let region_slots = region_geometry.note_slots(model.meta.ppq);
    assert!(model.insert_region(MirinaeRegion::new(RegionId(1), 0, region_geometry, 90)));
    model.bump_region_revision();
    model.rebuild_region_stats();
    assert_eq!(
        u64::from(model.region_note_count),
        region_slots.len() as u64
    );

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
