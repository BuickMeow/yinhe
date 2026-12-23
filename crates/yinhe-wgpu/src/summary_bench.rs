//! CPU Cull 当前 LOD 档摘要构建基准。
//!
//! 复现 `docs/2026-12/pr-cpu-cull-plan.md` 的 start.mid 全曲实验，并测生产路径：
//! - 现状 A：串行旧算法（HashMap 计数）
//! - 仅按键并行 B：旧算法按可见键并行
//! - 并行 + 计数改进 C：生产 `build_key_summaries_in_range`（数组计数 + 复用 scratch）
//!
//! 运行：
//!   YIN_SUMMARY_MIDI=/Users/jieneng/Music/MIDIs/start.mid \
//!     cargo test -p yinhe-wgpu --release bench_cpu_summary -- --ignored --nocapture
//!
//! 环境变量：
//!   YIN_SUMMARY_ROUNDS  测量轮数（默认 5）
//!   YIN_SUMMARY_SKIP_GPU=1  跳过上传/绘制/像素阶段

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use rayon::prelude::*;
use wgpu::{Device, Queue, TextureFormat, TextureUsages};
use yinhe_core::Selection;
use yinhe_types::{KEY_COUNT, NoteSource, PianoRollView, TimelineViewBase};

use crate::cull::tests::headless_device;
use crate::note_cache::NoteCacheParams;
use crate::pianoroll::summary::{
    build_key_summaries_full_bucket_specialized, build_key_summaries_in_range, scratch_stats,
};
use crate::pianoroll::{SUMMARY_BLOCK_TICKS, select_summary_level};
use crate::vertex::{MAX_SEL_RECTS, NoteInstance, SelectionUniform, Uniforms};
use crate::{InstanceRenderer, NoteLayerCache, plan_window};

const WIDTH: u32 = 1536;
const HEIGHT: u32 = 1024;
const KEY_HEIGHT: f32 = 8.0;

fn elapsed_ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1e3
}

fn env_usize(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

// ── 旧实现参考（源码基线 ad68eb53 的 build_key_summary_in_range 原样保留，
//    仅用于基准 A/B 和输出对照；生产代码不引用）──────────────────────────────

fn legacy_dominant_track(counts: &HashMap<u16, u32>) -> u16 {
    let mut best = (u16::MAX, 0u32);
    for (&track, &n) in counts {
        if n > best.1 || (n == best.1 && track < best.0) {
            best = (track, n);
        }
    }
    best.0
}

fn legacy_key_summary_in_range(
    midi: &dyn NoteSource,
    key: u8,
    tick_start: u32,
    tick_end: u32,
    block_ticks: u32,
    track_visible: &[bool],
    hidden_notes: &dyn yinhe_types::HiddenFilter,
) -> Vec<NoteInstance> {
    let block_ticks = block_ticks.max(1);
    let mut out = Vec::new();
    let mut counts: HashMap<u16, u32> = HashMap::new();
    let mut state: Option<(u32, u32, u32, u8)> = None;
    for note in midi.key_notes_in_range(key, tick_start, tick_end) {
        if note.start_tick > tick_end {
            break;
        }
        if note.end_tick < tick_start {
            continue;
        }
        if !track_visible
            .get(note.track as usize)
            .copied()
            .unwrap_or(true)
        {
            continue;
        }
        if hidden_notes.is_hidden(note, key) {
            continue;
        }
        let block = note.start_tick / block_ticks;
        match state {
            Some((b, min_s, max_e, max_vel)) if b == block => {
                state = Some((
                    b,
                    min_s.min(note.start_tick),
                    max_e.max(note.end_tick),
                    max_vel.max(note.velocity),
                ));
                *counts.entry(note.track).or_insert(0) += 1;
            }
            Some((b, min_s, max_e, max_vel)) => {
                out.push(NoteInstance {
                    start_tick: min_s,
                    end_tick: max_e,
                    packed: NoteInstance::pack(key, legacy_dominant_track(&counts), max_vel),
                });
                counts.clear();
                counts.insert(note.track, 1);
                state = Some((block, note.start_tick, note.end_tick, note.velocity));
                let _ = b;
            }
            None => {
                counts.clear();
                counts.insert(note.track, 1);
                state = Some((block, note.start_tick, note.end_tick, note.velocity));
            }
        }
    }
    if let Some((_, min_s, max_e, max_vel)) = state {
        out.push(NoteInstance {
            start_tick: min_s,
            end_tick: max_e,
            packed: NoteInstance::pack(key, legacy_dominant_track(&counts), max_vel),
        });
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Variant {
    Serial,
    ParallelLegacy,
    Specialized,
    Production,
}

const VARIANTS: [Variant; 4] = [
    Variant::Serial,
    Variant::ParallelLegacy,
    Variant::Specialized,
    Variant::Production,
];

fn variant_name(v: Variant) -> &'static str {
    match v {
        Variant::Serial => "A 串行旧算法",
        Variant::ParallelLegacy => "B 并行旧算法",
        Variant::Specialized => "C0 实验专用完整桶",
        Variant::Production => "C 生产并行+数组计数",
    }
}

#[allow(clippy::too_many_arguments)] // 基准上下文透传
fn build_buckets(
    midi: &dyn NoteSource,
    keys: &[u8],
    tick_start: u32,
    tick_end: u32,
    block_ticks: u32,
    track_visible: &[bool],
    hidden_notes: &HashSet<(u16, u32, u8)>,
    variant: Variant,
) -> Vec<Vec<NoteInstance>> {
    match variant {
        Variant::Serial => keys
            .iter()
            .map(|&key| {
                legacy_key_summary_in_range(
                    midi,
                    key,
                    tick_start,
                    tick_end,
                    block_ticks,
                    track_visible,
                    hidden_notes,
                )
            })
            .collect(),
        Variant::ParallelLegacy => keys
            .par_iter()
            .map(|&key| {
                legacy_key_summary_in_range(
                    midi,
                    key,
                    tick_start,
                    tick_end,
                    block_ticks,
                    track_visible,
                    hidden_notes,
                )
            })
            .collect(),
        Variant::Specialized => {
            build_key_summaries_full_bucket_specialized(midi, keys, block_ticks, track_visible)
        }
        Variant::Production => build_key_summaries_in_range(
            midi,
            keys,
            tick_start,
            tick_end,
            block_ticks,
            track_visible,
            hidden_notes,
        ),
    }
}

fn flatten(buckets: &[Vec<NoteInstance>]) -> Vec<NoteInstance> {
    let total: usize = buckets.iter().map(Vec::len).sum();
    let mut flat = Vec::with_capacity(total);
    for bucket in buckets {
        flat.extend_from_slice(bucket);
    }
    flat
}

fn median(values: &[f64]) -> f64 {
    let mut v = values.to_vec();
    v.sort_by(|a, b| a.total_cmp(b));
    v[v.len() / 2]
}

fn p95(values: &[f64]) -> f64 {
    let mut v = values.to_vec();
    v.sort_by(|a, b| a.total_cmp(b));
    let idx = ((v.len() as f64 * 0.95).ceil() as usize)
        .saturating_sub(1)
        .min(v.len() - 1);
    v[idx]
}

fn make_view(ppu: f64) -> PianoRollView {
    PianoRollView {
        base: TimelineViewBase {
            pixels_per_tick: ppu,
            scroll_x: 0.0,
            scroll_y: 0.0,
            left_panel_width: 0.0,
            dirty: true,
            track_panel_row_height: 40.0,
            track_panel_scroll_y: 0.0,
            follow_target: None,
            follow_anim_start: 0.0,
            follow_anim_elapsed: 0.0,
        },
        key_height: KEY_HEIGHT,
        viewport_h: HEIGHT as f32,
        main_size: WIDTH as f32,
        orientation: yinhe_types::Orientation::Horizontal,
        layout: yinhe_types::PitchLayout::default(),
        scope_ticks: None,
        scope_viewport_w: 0.0,
        square_lock_ticks: None,
    }
}

fn read_rgba(
    device: &Device,
    queue: &Queue,
    texture: &wgpu::Texture,
    width: u32,
    height: u32,
) -> Vec<u8> {
    let bytes_per_row = width * 4;
    let aligned_row = bytes_per_row.div_ceil(256) * 256;
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("summary_readback"),
        size: (aligned_row * height) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = device.create_command_encoder(&Default::default());
    enc.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(aligned_row),
                rows_per_image: Some(height),
            },
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([enc.finish()]);
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let d2 = done.clone();
    buffer.slice(..).map_async(wgpu::MapMode::Read, move |_| {
        d2.store(true, std::sync::atomic::Ordering::SeqCst);
    });
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll failed");
    assert!(done.load(std::sync::atomic::Ordering::SeqCst));
    let mapped = buffer.slice(..).get_mapped_range().expect("readback map");
    let mut out = Vec::with_capacity((width * height * 4) as usize);
    for row in 0..height {
        let start = row as usize * aligned_row as usize;
        out.extend_from_slice(&mapped[start..start + bytes_per_row as usize]);
    }
    drop(mapped);
    buffer.unmap();
    out
}

fn draw_once(
    device: &Device,
    queue: &Queue,
    renderer: &mut InstanceRenderer,
    target: &wgpu::TextureView,
) -> Duration {
    let t = Instant::now();
    let mut enc = device.create_command_encoder(&Default::default());
    renderer.draw(&mut enc, target, WIDTH, HEIGHT);
    queue.submit([enc.finish()]);
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll failed");
    t.elapsed()
}

fn make_renderer(
    device: &Device,
    queue: &Queue,
    format: TextureFormat,
    colors: &[[f32; 4]],
    uniforms: Uniforms,
    data: Vec<NoteInstance>,
) -> InstanceRenderer {
    let mut r = InstanceRenderer::new(device.clone(), queue.clone(), format);
    r.upload_track_colors(colors);
    r.upload_selection(&SelectionUniform {
        rects: [[0; 4]; MAX_SEL_RECTS * 2],
    });
    r.upload_uniforms(uniforms);
    r.upload_owned_notes(0, 1, data);
    r
}

#[test]
#[ignore]
fn bench_cpu_summary() {
    let path = std::env::var("YIN_SUMMARY_MIDI")
        .unwrap_or_else(|_| "/Users/jieneng/Music/MIDIs/start.mid".to_string());
    let rounds = env_usize("YIN_SUMMARY_ROUNDS", 5);
    let skip_gpu = std::env::var("YIN_SUMMARY_SKIP_GPU").is_ok_and(|v| v == "1");

    println!("== 样本解析 ==");
    let t_parse = Instant::now();
    let model = yinhe_midi::parse_path(&path).expect("解析 MIDI 失败");
    let parse_ms = elapsed_ms(t_parse);
    println!(
        "文件 {path}，解析 {parse_ms:.2}ms，音符 {}，轨道 {}，长度 {} ticks，Rayon 线程 {}",
        model.note_count,
        model.tracks.len(),
        model.tick_length,
        rayon::current_num_threads()
    );

    let ppu = WIDTH as f32 / model.tick_length.max(1) as f32;
    let view = make_view(f64::from(ppu));
    let window = plan_window(&view, WIDTH as f32, HEIGHT as f32);
    let level = select_summary_level(ppu).expect("全曲 ppu 应进入摘要档");
    let block_ticks = SUMMARY_BLOCK_TICKS[level];
    let keys: Vec<u8> = view
        .layout
        .visible_keys_in(window.key_lo, window.key_hi)
        .map(|k| k as u8)
        .collect();
    let hidden_notes: HashSet<(u16, u32, u8)> = HashSet::new();
    println!(
        "窗口 tick {}..{}，key {}..{}（{} 键可见），ppu={ppu:.9}，LOD block={block_ticks}（level {level}）",
        window.tick_start,
        window.tick_end,
        window.key_lo,
        window.key_hi,
        keys.len()
    );

    let all_visible = vec![true; model.tracks.len().max(1)];
    let mut hide_track1 = all_visible.clone();
    if hide_track1.len() > 1 {
        hide_track1[1] = false;
    }
    let states: [(&str, Vec<bool>); 2] = [
        ("全轨显示", all_visible.clone()),
        ("隐藏轨道索引 1", hide_track1),
    ];

    let mut latest_visible_flat: Option<(Vec<NoteInstance>, Vec<NoteInstance>)> = None;

    for (state_name, track_visible) in &states {
        println!("\n== {state_name} ==");
        let mut warmup_ms = [0.0f64; 4];
        for (i, &variant) in VARIANTS.iter().enumerate() {
            let t = Instant::now();
            let _ = build_buckets(
                &model,
                &keys,
                window.tick_start,
                window.tick_end,
                block_ticks,
                track_visible,
                &hidden_notes,
                variant,
            );
            warmup_ms[i] = elapsed_ms(t);
        }
        println!(
            "预热: {} {:.2}ms, {} {:.2}ms, {} {:.2}ms, {} {:.2}ms",
            variant_name(VARIANTS[0]),
            warmup_ms[0],
            variant_name(VARIANTS[1]),
            warmup_ms[1],
            variant_name(VARIANTS[2]),
            warmup_ms[2],
            variant_name(VARIANTS[3]),
            warmup_ms[3],
        );

        let mut summary_samples: [Vec<f64>; 4] = Default::default();
        let mut concat_samples: [Vec<f64>; 4] = Default::default();
        let mut segment_count = 0usize;
        let mut last_buckets: [Option<Vec<Vec<NoteInstance>>>; 4] = Default::default();
        if state_name == &states[0].0 {
            scratch_stats::reset();
        }

        for round in 0..rounds {
            let order: [usize; 4] = if round % 2 == 0 {
                [0, 1, 2, 3]
            } else {
                [3, 2, 1, 0]
            };
            for idx in order {
                let t = Instant::now();
                let buckets = build_buckets(
                    &model,
                    &keys,
                    window.tick_start,
                    window.tick_end,
                    block_ticks,
                    track_visible,
                    &hidden_notes,
                    VARIANTS[idx],
                );
                let summary_ms = elapsed_ms(t);
                let t = Instant::now();
                let _flat = flatten(&buckets);
                let concat_ms = elapsed_ms(t);
                summary_samples[idx].push(summary_ms);
                concat_samples[idx].push(concat_ms);
                last_buckets[idx] = Some(buckets);
            }

            // 逐键比较：起止 tick、主导轨、力度、packed 全字段。
            assert_eq!(
                last_buckets[0].as_ref().unwrap().len(),
                keys.len(),
                "输出键数量必须与输入 keys 一致"
            );
            for (kidx, &key) in keys.iter().enumerate() {
                let reference = last_buckets[0].as_ref().unwrap()[kidx].as_slice();
                for other in 1..4 {
                    let got = last_buckets[other].as_ref().unwrap()[kidx].as_slice();
                    assert_eq!(
                        got.len(),
                        reference.len(),
                        "key {key} 变体 {} 段数不一致",
                        variant_name(VARIANTS[other])
                    );
                    for (si, (a, b)) in reference.iter().zip(got).enumerate() {
                        assert_eq!(
                            a,
                            b,
                            "key {key} 变体 {} 第 {si} 段不一致",
                            variant_name(VARIANTS[other])
                        );
                    }
                }
            }
            let count: usize = last_buckets[3].as_ref().unwrap().iter().map(Vec::len).sum();
            if round == 0 {
                segment_count = count;
            }
        }

        for i in 0..4 {
            println!(
                "{}: 摘要 P50 {:.2}ms / P95 {:.2}ms，扁平拼接 P50 {:.4}ms，段数 {}",
                variant_name(VARIANTS[i]),
                median(&summary_samples[i]),
                p95(&summary_samples[i]),
                median(&concat_samples[i]),
                segment_count,
            );
        }
        if state_name == &states[0].0 {
            latest_visible_flat = Some((
                flatten(last_buckets[0].as_ref().unwrap()),
                flatten(last_buckets[3].as_ref().unwrap()),
            ));
            let peak_ws = scratch_stats::peak_live();
            let max_ws_bytes = scratch_stats::max_workspace_bytes();
            println!(
                "生产 C scratch：并发峰值 {} 个工作区，单工作区最大 {} B，并发内存上界 {:.1} KiB",
                peak_ws,
                max_ws_bytes,
                (peak_ws * max_ws_bytes) as f64 / 1024.0
            );
        }
    }

    // ── 生产 NoteLayerCache 路径（对照文档表） ──
    println!("\n== 生产 NoteLayerCache 路径（全曲 LOD，4096 tick 档） ==");
    let selection = Selection::default();
    let track_selected: HashSet<u16> = HashSet::new();
    let revisions = [0u64; KEY_COUNT];
    let mut revisions_single = revisions;
    revisions_single[60] = 1;
    let hidden_hash = crate::hash_hidden(&hidden_notes);
    let mut cache = NoteLayerCache::new(1);
    let mut params = NoteCacheParams {
        midi: &model,
        view: &view,
        width: WIDTH as f32,
        height: HEIGHT as f32,
        track_visible: &all_visible,
        track_selected: &track_selected,
        hidden_notes: &hidden_notes,
        hidden_hash,
        selection: Some(&selection),
        note_revisions: &revisions,
        lod_enabled: true,
        source_tag: 1,
    };
    let t = Instant::now();
    let changed = cache.update(&params);
    let first_ms = elapsed_ms(t);
    assert!(changed, "首次全曲摘要构建应返回 true");
    println!(
        "首次构建: {first_ms:.2}ms，实例 {}",
        cache.instances().len()
    );
    let t = Instant::now();
    let changed = cache.update(&params);
    println!("同窗口复用: {:.4}ms，changed={changed}", elapsed_ms(t));
    assert!(!changed, "同窗口同依赖应命中缓存");
    params.note_revisions = &revisions_single;
    let t = Instant::now();
    let changed = cache.update(&params);
    let single_key_ms = elapsed_ms(t);
    println!("单键修订（key 60）: {single_key_ms:.2}ms，changed={changed}");
    assert!(changed);
    params.track_visible = &states[1].1;
    let t = Instant::now();
    let changed = cache.update(&params);
    let hide_ms = elapsed_ms(t);
    println!("隐藏轨道 1: {hide_ms:.2}ms，changed={changed}");
    assert!(changed);
    params.track_visible = &all_visible;
    let t = Instant::now();
    let changed = cache.update(&params);
    let restore_ms = elapsed_ms(t);
    println!("恢复轨道 1: {restore_ms:.2}ms，changed={changed}");
    assert!(changed);

    // ── 小曲全曲验证（默认 5K，不存在则跳过） ──
    let small_path = std::env::var("YIN_SUMMARY_SMALL_MIDI").unwrap_or_else(|_| {
        "/Users/jieneng/Music/MIDIs/5K 5,555,555 notes by The Atom Bomb.mid".to_string()
    });
    if std::path::Path::new(&small_path).exists() {
        let t = Instant::now();
        let small = yinhe_midi::parse_path(&small_path).expect("解析小曲失败");
        let small_parse_ms = elapsed_ms(t);
        let small_ppu = WIDTH as f32 / small.tick_length.max(1) as f32;
        let small_view = make_view(f64::from(small_ppu));
        let small_window = plan_window(&small_view, WIDTH as f32, HEIGHT as f32);
        let small_level = select_summary_level(small_ppu).expect("小曲全曲应进入摘要档");
        let small_block = SUMMARY_BLOCK_TICKS[small_level];
        let small_keys: Vec<u8> = small_view
            .layout
            .visible_keys_in(small_window.key_lo, small_window.key_hi)
            .map(|k| k as u8)
            .collect();
        let small_visible = vec![true; small.tracks.len().max(1)];
        let small_hidden: HashSet<(u16, u32, u8)> = HashSet::new();
        let small_sel = Selection::default();
        let small_sel_tracks: HashSet<u16> = HashSet::new();
        let small_revs = [0u64; KEY_COUNT];
        let mut small_cache = NoteLayerCache::new(3);
        let mut small_params = NoteCacheParams {
            midi: &small,
            view: &small_view,
            width: WIDTH as f32,
            height: HEIGHT as f32,
            track_visible: &small_visible,
            track_selected: &small_sel_tracks,
            hidden_notes: &small_hidden,
            hidden_hash: crate::hash_hidden(&small_hidden),
            selection: Some(&small_sel),
            note_revisions: &small_revs,
            lod_enabled: true,
            source_tag: 3,
        };
        let t = Instant::now();
        assert!(small_cache.update(&small_params));
        let small_first_ms = elapsed_ms(t);
        let small_instances = small_cache.instances().len();
        // 与逐键基线输出逐字段比较（keys 顺序、每键段内容一致）。
        let reference = build_buckets(
            &small,
            &small_keys,
            small_window.tick_start,
            small_window.tick_end,
            small_block,
            &small_visible,
            &small_hidden,
            Variant::Serial,
        );
        assert_eq!(
            flatten(&reference),
            small_cache.instances(),
            "小曲生产输出必须与串行基线一致"
        );
        let t = Instant::now();
        assert!(!small_cache.update(&small_params));
        let small_reuse_ms = elapsed_ms(t);
        let small_all_hidden = vec![false; small_visible.len()];
        let t = Instant::now();
        small_params.track_visible = &small_all_hidden;
        assert!(small_cache.update(&small_params));
        let small_hide_ms = elapsed_ms(t);
        println!(
            "\n== 小曲验证（{}）==\n解析 {small_parse_ms:.1}ms，block={small_block}，首建 {small_first_ms:.2}ms，复用 {small_reuse_ms:.4}ms，全隐藏重建 {small_hide_ms:.2}ms，实例 {small_instances}",
            small_path
        );
    }

    // ── 密集窗口原始层（附加：验证原始层同几何压紧与并行构建） ──
    println!("\n== 密集窗口原始层（附加） ==");
    let mut dense_view = make_view(1.0);
    dense_view.base.scroll_x = 3_069_696.0;
    let dense_hidden: HashSet<(u16, u32, u8)> = HashSet::new();
    let dense_sel = Selection::default();
    let dense_sel_tracks: HashSet<u16> = HashSet::new();
    let dense_revs = [0u64; KEY_COUNT];
    let mut dense_cache = NoteLayerCache::new(4);
    let dense_params = NoteCacheParams {
        midi: &model,
        view: &dense_view,
        width: WIDTH as f32,
        height: HEIGHT as f32,
        track_visible: &all_visible,
        track_selected: &dense_sel_tracks,
        hidden_notes: &dense_hidden,
        hidden_hash: crate::hash_hidden(&dense_hidden),
        selection: Some(&dense_sel),
        note_revisions: &dense_revs,
        lod_enabled: true,
        source_tag: 4,
    };
    let t = Instant::now();
    assert!(dense_cache.update(&dense_params));
    let dense_first_ms = elapsed_ms(t);
    let dense_instances = dense_cache.instances().len();
    let t = Instant::now();
    assert!(!dense_cache.update(&dense_params));
    let dense_reuse_ms = elapsed_ms(t);
    println!(
        "首建 {dense_first_ms:.2}ms，复用 {dense_reuse_ms:.4}ms，实例 {dense_instances}（原始层，含同几何压紧）"
    );

    if !skip_gpu {
        // ── 上传、绘制与 GPU 像素 ──
        let (ref_flat, prod_flat) = latest_visible_flat.unwrap_or_else(|| (Vec::new(), Vec::new()));
        let Some((device, queue)) = headless_device() else {
            println!("\n无可用 GPU 适配器：上传/绘制/像素未测");
            return;
        };
        let format = TextureFormat::Rgba8UnormSrgb;
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("summary_target"),
            size: wgpu::Extent3d {
                width: WIDTH,
                height: HEIGHT,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let target_view = target.create_view(&Default::default());
        let colors: Vec<[f32; 4]> = (0..model.tracks.len().max(1))
            .map(|i| {
                let f = (i % 16) as f32 / 16.0;
                [0.25 + f * 0.6, 0.5, 1.0 - f * 0.5, 1.0]
            })
            .collect();
        let uniforms = Uniforms {
            width: WIDTH as f32,
            height: HEIGHT as f32,
            scroll_x: 0.0,
            scroll_y: 0.0,
            pixels_per_tick: ppu,
            key_height: KEY_HEIGHT,
            keyboard_width: 0.0,
            mode: 1,
            note_outline: 1,
            track_count: colors.len() as u32,
            dark_theme: 1,
            ..Default::default()
        };

        // 单独计量上传（构建层 + write_buffer + 等待 GPU 拷贝）。
        let mut renderer = InstanceRenderer::new(device.clone(), queue.clone(), format);
        renderer.upload_track_colors(&colors);
        renderer.upload_selection(&SelectionUniform {
            rects: [[0; 4]; MAX_SEL_RECTS * 2],
        });
        renderer.upload_uniforms(uniforms);
        let upload_len = prod_flat.len();
        let t = Instant::now();
        renderer.upload_owned_notes(0, 1, prod_flat);
        let upload_cpu_ms = elapsed_ms(t);
        let t = Instant::now();
        queue.submit([device.create_command_encoder(&Default::default()).finish()]);
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("poll failed");
        let upload_wait_ms = elapsed_ms(t);
        println!(
            "\n上传生产摘要: CPU {upload_cpu_ms:.3}ms + 等待 {upload_wait_ms:.3}ms，实例 {upload_len}"
        );

        // 参考 A 渲染器，用于 GPU 像素对照。
        let mut renderer_ref = make_renderer(&device, &queue, format, &colors, uniforms, ref_flat);

        let _ = draw_once(&device, &queue, &mut renderer, &target_view);
        let prod_img = read_rgba(&device, &queue, &target, WIDTH, HEIGHT);
        let _ = draw_once(&device, &queue, &mut renderer_ref, &target_view);
        let ref_img = read_rgba(&device, &queue, &target, WIDTH, HEIGHT);
        let diff = ref_img
            .iter()
            .zip(prod_img.iter())
            .filter(|(a, b)| a != b)
            .count();
        println!(
            "GPU 像素对照（参考 A vs 生产 C）: {diff} 字节差异 / 共 {} 字节",
            ref_img.len()
        );

        for _ in 0..2 {
            let _ = draw_once(&device, &queue, &mut renderer, &target_view);
            let _ = draw_once(&device, &queue, &mut renderer_ref, &target_view);
        }
        let mut prod_draws = Vec::new();
        let mut ref_draws = Vec::new();
        let draw_rounds = 10;
        for round in 0..draw_rounds {
            let (first, second) = if round % 2 == 0 { (0, 1) } else { (1, 0) };
            for which in [first, second] {
                let dt = if which == 0 {
                    let d = draw_once(&device, &queue, &mut renderer, &target_view);
                    prod_draws.push(d.as_secs_f64() * 1e3);
                    d
                } else {
                    let d = draw_once(&device, &queue, &mut renderer_ref, &target_view);
                    ref_draws.push(d.as_secs_f64() * 1e3);
                    d
                };
                let _ = dt;
            }
        }
        println!(
            "绘制 P50（含录制+提交+等待 GPU）: 参考 A {:.2}ms，生产 C {:.2}ms",
            median(&ref_draws),
            median(&prod_draws)
        );
    }
}
