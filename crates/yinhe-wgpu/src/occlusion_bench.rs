//! 多轨音符遮挡剔除调研基准（临时探针，可复现）。
//!
//! 目的：判断 `docs/2026-12/pr-note-occlusion.md` 的遮挡剔除方案是否值得导入。
//!
//! 运行：
//!   YIN_OCC_SONGS=5K cargo test -p yinhe-wgpu --release bench_occlusion -- --ignored --nocapture
//!
//! 覆盖：
//! - 同几何压紧（同 key、同 start/end 连续组保留最上层）：O(V)
//! - 完整逐像素区间覆盖：按每 key z-order 从顶到底，维护已覆盖像素列位图
//! - 世界坐标覆盖（探索能否跨滚动缓存）：本轮作为负结果保留——滚动态逐像素
//!   比对不通过，说明简单按 tick 缓存会因视口左缘 2px 延伸/剔除条件产生漏画，
//!   不能直接上线。
//! - CPU 构建 / 压紧成本、GPU 离屏绘制成本、逐像素一致性、端到端估算

use std::collections::HashSet;
use std::time::{Duration, Instant};

use wgpu::{Device, Queue, TextureFormat, TextureUsages};
use yinhe_types::NoteSource;

use crate::InstanceRenderer;
use crate::cull::tests::headless_device;
use crate::pianoroll::build_key_notes_in_range;
use crate::vertex::{MAX_SEL_RECTS, NoteInstance, SelectionUniform, Uniforms};

const WIDTH: u32 = 1536;
const HEIGHT: u32 = 1024;
const KEY_HEIGHT: f32 = 8.0; // 128 键铺满 1024px
const PPU: f32 = 1.0; // 1 px / tick

struct SongCase {
    name: &'static str,
    path: &'static str,
    tick_start: u32,
    tick_end: u32,
}

const SONGS: &[SongCase] = &[
    SongCase {
        name: "ReptilianDarkRitual",
        path: "/Users/jieneng/Music/MIDIs/ReptilianDarkRitual.mid",
        tick_start: 506880,
        tick_end: 506880 + 1536,
    },
    SongCase {
        name: "Ouranos",
        path: "/Users/jieneng/Music/MIDIs/Ouranos - HDSQ & The Romanticist [v1.6.6].mid",
        tick_start: 1196544,
        tick_end: 1196544 + 1536,
    },
    SongCase {
        name: "5K",
        path: "/Users/jieneng/Music/MIDIs/5K 5,555,555 notes by The Atom Bomb.mid",
        tick_start: 1142784,
        tick_end: 1142784 + 1536,
    },
    SongCase {
        name: "Night Voyager",
        path: "/Users/jieneng/Music/MIDIs/Night Voyager.mid",
        tick_start: 1680384,
        tick_end: 1680384 + 1536,
    },
    SongCase {
        name: "恭喜发财10c黑乐谱叠加",
        path: "/Users/jieneng/Music/MIDIs/恭喜发财10c黑乐谱叠加.mid",
        tick_start: 923136,
        tick_end: 923136 + 1536,
    },
];

/// 与 shader `note_geometry` 一致的横向 PR 屏幕参数。
#[derive(Clone, Copy)]
struct ScreenMap {
    width: f32,
    keyboard_width: f32,
    scroll_x: f32,
    ppu: f32,
}

impl ScreenMap {
    fn new(tick_start: u32) -> Self {
        Self {
            width: WIDTH as f32,
            keyboard_width: 0.0,
            scroll_x: tick_start as f32 * PPU,
            ppu: PPU,
        }
    }

    /// 该音符在屏幕可见像素列上的保守区间 `[l, r)`（裁剪到视口）。
    /// 与 shader 保持一致：视口左缘 clamp、最小 2px、右侧超界裁剪。
    #[inline]
    fn visible_cols(&self, inst: &NoteInstance) -> Option<(usize, usize)> {
        let start = inst.start_tick() as f32;
        let end = inst.end_tick() as f32;
        let x_offset = self.keyboard_width - self.scroll_x;
        let raw_x = x_offset + start * self.ppu;
        let raw_right = x_offset + end * self.ppu;
        if raw_right <= self.keyboard_width || raw_x >= self.width {
            return None;
        }
        let px = raw_x.max(self.keyboard_width);
        let pw = (raw_right - px).max(2.0);
        let left = px.max(0.0).floor() as i32;
        let right = (px + pw).min(self.width).ceil() as i32;
        if right <= left {
            return None;
        }
        let view_lo = self.keyboard_width.max(0.0).floor() as i32;
        let view_hi = self.width.ceil() as i32;
        let l = left.max(view_lo);
        let r = right.min(view_hi);
        if r <= l {
            None
        } else {
            Some((l as usize, r as usize))
        }
    }
}

#[inline]
fn range_mask(lo: u32, hi: u32) -> u64 {
    debug_assert!(lo < hi && hi <= 64);
    let high = if hi == 64 { u64::MAX } else { (1u64 << hi) - 1 };
    let low = if lo == 0 { 0 } else { (1u64 << lo) - 1 };
    high & !low
}

/// `[l, r)` 像素列是否全部已在覆盖位图中。
#[inline]
fn range_all_set(cover: &[u64], l: usize, r: usize) -> bool {
    if l >= r {
        return true;
    }
    let sw = l >> 6;
    let ew = (r - 1) >> 6;
    let lb = (l & 63) as u32;
    let rb = ((r - 1) & 63) as u32 + 1;
    if sw == ew {
        let m = range_mask(lb, rb);
        cover[sw] & m == m
    } else {
        let m0 = range_mask(lb, 64);
        if cover[sw] & m0 != m0 {
            return false;
        }
        for &w in &cover[sw + 1..ew] {
            if w != u64::MAX {
                return false;
            }
        }
        let m1 = range_mask(0, rb);
        cover[ew] & m1 == m1
    }
}

/// 将 `[l, r)` 置入覆盖位图，返回本次新增覆盖的像素列数。
#[inline]
fn range_set(cover: &mut [u64], l: usize, r: usize) -> usize {
    if l >= r {
        return 0;
    }
    let sw = l >> 6;
    let ew = (r - 1) >> 6;
    let lb = (l & 63) as u32;
    let rb = ((r - 1) & 63) as u32 + 1;
    let mut added = 0usize;
    if sw == ew {
        let m = range_mask(lb, rb);
        let before = cover[sw];
        cover[sw] = before | m;
        added += (cover[sw] ^ before).count_ones() as usize;
    } else {
        let m0 = range_mask(lb, 64);
        let before = cover[sw];
        cover[sw] = before | m0;
        added += (cover[sw] ^ before).count_ones() as usize;
        for w in &mut cover[sw + 1..ew] {
            let before = *w;
            *w = u64::MAX;
            added += (u64::MAX ^ before).count_ones() as usize;
        }
        let m1 = range_mask(0, rb);
        let before = cover[ew];
        cover[ew] = before | m1;
        added += (cover[ew] ^ before).count_ones() as usize;
    }
    added
}

/// 简单方案：同 key 的 z-order 中，连续的同 `(start, end)` 组只保留最上层一个。
/// 输入必须已按绘制顺序（底 → 顶）排序。返回被剔除的实例数。
fn compact_identical(notes: &mut Vec<NoteInstance>) -> usize {
    let n = notes.len();
    if n < 2 {
        return 0;
    }
    let mut write = 0usize;
    for i in 0..n {
        if i + 1 < n {
            let a = notes[i];
            let b = notes[i + 1];
            // 几何只看真实 tick，忽略 selected/ghost 标志位。
            if a.start_tick() == b.start_tick() && a.end_tick() == b.end_tick() {
                continue;
            }
        }
        notes[write] = notes[i];
        write += 1;
    }
    let dropped = n - write;
    notes.truncate(write);
    dropped
}

/// 完整方案：按每 key 的绘制顺序从顶层向底层扫描，维护屏幕像素列覆盖位图；
/// 下层音符的可见像素列已被完全覆盖时剔除，否则保留并把它的可见区间加入覆盖。
/// 输入必须已按绘制顺序（底 → 顶）排序。返回被剔除的实例数。
fn compact_occluded(notes: &mut Vec<NoteInstance>, map: &ScreenMap, cover: &mut Vec<u64>) -> usize {
    let n = notes.len();
    if n == 0 {
        return 0;
    }
    let view_cols = map.width.ceil() as usize;
    let words = view_cols.div_ceil(64).max(1);
    cover.clear();
    cover.resize(words, 0);

    let mut write = n;
    let mut dropped = 0usize;
    let mut covered_px = 0usize;
    for j in (0..n).rev() {
        if covered_px >= view_cols {
            dropped += j + 1;
            break;
        }
        let inst = notes[j];
        let Some((l, r)) = map.visible_cols(&inst) else {
            dropped += 1;
            continue;
        };
        if range_all_set(cover, l, r) {
            dropped += 1;
            continue;
        }
        covered_px += range_set(cover, l, r);
        write -= 1;
        notes[write] = inst;
    }
    let kept = n - dropped;
    if write > 0 && kept > 0 {
        notes.copy_within(write..write + kept, 0);
    }
    notes.truncate(kept);
    dropped
}

/// 与滚动无关的版本：在世界像素坐标（`tick * ppu`，含最小 2px 规则）里做区间覆盖，
/// 区间裁剪到当前缓存窗口 `[tick_start, tick_end)`。滚动只平移 uniform，不影响覆盖关系，
/// 因此可在窗口重建时计算一次并复用；代价是 ppu 变化（缩放）时需要重算。
fn compact_world_occluded(
    notes: &mut Vec<NoteInstance>,
    tick_start: u32,
    tick_end: u32,
    ppu: f32,
    cover: &mut Vec<u64>,
) -> usize {
    let n = notes.len();
    if n == 0 {
        return 0;
    }
    let span_px = ((tick_end - tick_start) as f64 * f64::from(ppu)).ceil() as usize;
    if span_px == 0 {
        return 0;
    }
    let words = span_px.div_ceil(64).max(1);
    cover.clear();
    cover.resize(words, 0);
    let ts = f64::from(tick_start);

    let mut write = n;
    let mut dropped = 0usize;
    let mut covered_px = 0usize;
    for j in (0..n).rev() {
        if covered_px >= span_px {
            dropped += j + 1;
            break;
        }
        let inst = notes[j];
        let start_px = (f64::from(inst.start_tick()) - ts) * f64::from(ppu);
        let end_px = (f64::from(inst.end_tick()) - ts) * f64::from(ppu);
        // 缓存窗口左边界：终点落在窗口起点及以左的音符对窗口内任意视口都不可见。
        if end_px <= 0.0 || start_px >= span_px as f64 {
            dropped += 1;
            continue;
        }
        // shader：pixel_w = max(raw_right - pixel_x, 2.0)
        let right_px = end_px.max(start_px + 2.0);
        let l = start_px.floor().max(0.0) as i64;
        let r = right_px.ceil().min(span_px as f64) as i64;
        if r <= l {
            dropped += 1;
            continue;
        }
        let (l, r) = (l as usize, r as usize);
        if range_all_set(cover, l, r) {
            dropped += 1;
            continue;
        }
        covered_px += range_set(cover, l, r);
        write -= 1;
        notes[write] = inst;
    }
    let kept = n - dropped;
    if write > 0 && kept > 0 {
        notes.copy_within(write..write + kept, 0);
    }
    notes.truncate(kept);
    dropped
}

fn build_raw(
    model: &dyn NoteSource,
    tick_start: u32,
    tick_end: u32,
    hidden: &HashSet<(u16, u32, u8)>,
    visible: &[bool],
) -> Vec<Vec<NoteInstance>> {
    let mut per_key = Vec::with_capacity(128);
    for key in 0u8..128 {
        per_key.push(build_key_notes_in_range(
            model, key, tick_start, tick_end, hidden, visible, None, None,
        ));
    }
    per_key
}

fn flatten(per_key: &[Vec<NoteInstance>]) -> Vec<NoteInstance> {
    let total: usize = per_key.iter().map(Vec::len).sum();
    let mut flat = Vec::with_capacity(total);
    for v in per_key {
        flat.extend_from_slice(v);
    }
    flat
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
        label: Some("occ_readback"),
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

fn median(mut v: Vec<Duration>) -> Duration {
    v.sort_unstable();
    v[v.len() / 2]
}

fn p95(mut v: Vec<Duration>) -> Duration {
    v.sort_unstable();
    let idx = ((v.len() as f64 * 0.95).ceil() as usize).saturating_sub(1);
    v[idx.min(v.len() - 1)]
}

fn env_rounds(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

#[test]
#[ignore]
fn bench_occlusion() {
    let filter = std::env::var("YIN_OCC_SONGS").unwrap_or_default();
    let draw_rounds = env_rounds("YIN_OCC_ROUNDS", 15);
    let build_rounds = env_rounds("YIN_OCC_BUILD_ROUNDS", 3);

    let Some((device, queue)) = headless_device() else {
        eprintln!("无可用 GPU 适配器，跳过");
        return;
    };
    let format = TextureFormat::Rgba8UnormSrgb;
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("occ_target"),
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

    let mut all_summary = Vec::new();

    for case in SONGS {
        if !filter.is_empty() && !case.name.contains(&filter) {
            continue;
        }
        let t_parse = Instant::now();
        let Ok(model) = yinhe_midi::parse_path(case.path) else {
            println!("{}: 解析失败/文件不存在，跳过", case.name);
            continue;
        };
        let parse_ms = t_parse.elapsed().as_secs_f64() * 1e3;
        let hidden: HashSet<(u16, u32, u8)> = HashSet::new();
        let visible = vec![true; model.tracks.len().max(1)];
        let tracks = model.tracks.len().max(1);
        let colors: Vec<[f32; 4]> = (0..tracks)
            .map(|i| {
                let f = (i % 16) as f32 / 16.0;
                [0.25 + f * 0.6, 0.5, 1.0 - f * 0.5, 1.0]
            })
            .collect();
        let uniforms = Uniforms {
            width: WIDTH as f32,
            height: HEIGHT as f32,
            scroll_x: case.tick_start as f32 * PPU,
            scroll_y: 0.0,
            pixels_per_tick: PPU,
            key_height: KEY_HEIGHT,
            keyboard_width: 0.0,
            mode: 1,
            note_outline: 1,
            track_count: colors.len() as u32,
            dark_theme: 1,
            ..Default::default()
        };

        // ── 1. 原始构建计时 ──
        let mut build_times = Vec::new();
        let mut raw_keys = Vec::new();
        for round in 0..build_rounds {
            let t = Instant::now();
            raw_keys = build_raw(&model, case.tick_start, case.tick_end, &hidden, &visible);
            let dt = t.elapsed();
            if round > 0 {
                build_times.push(dt);
            }
        }
        let build_med = median(build_times);
        let raw_count: usize = raw_keys.iter().map(Vec::len).sum();

        // ── 2. 同几何压紧 + 完整像素覆盖 ──
        let map = ScreenMap::new(case.tick_start);
        let mut ident_keys = Vec::new();
        let mut ident_dropped = 0usize;
        let mut ident_times = Vec::new();
        for _ in 0..build_rounds {
            let mut work = raw_keys.clone();
            let t = Instant::now();
            let mut dropped = 0usize;
            for v in &mut work {
                dropped += compact_identical(v);
            }
            ident_times.push(t.elapsed());
            ident_dropped = dropped;
            ident_keys = work;
        }
        let ident_med = median(ident_times);

        let mut pix_keys = Vec::new();
        let mut pix_dropped = 0usize;
        let mut pix_times = Vec::new();
        let mut cover: Vec<u64> = Vec::new();
        for _ in 0..build_rounds {
            let mut work = raw_keys.clone();
            let t = Instant::now();
            let mut dropped = 0usize;
            for v in &mut work {
                dropped += compact_occluded(v, &map, &mut cover);
            }
            pix_times.push(t.elapsed());
            pix_dropped = dropped;
            pix_keys = work;
        }
        let pix_med = median(pix_times);

        let mut world_keys = Vec::new();
        let mut world_dropped = 0usize;
        let mut world_times = Vec::new();
        let mut cover_world: Vec<u64> = Vec::new();
        for _ in 0..build_rounds {
            let mut work = raw_keys.clone();
            let t = Instant::now();
            let mut dropped = 0usize;
            for v in &mut work {
                dropped += compact_world_occluded(
                    v,
                    case.tick_start,
                    case.tick_end,
                    PPU,
                    &mut cover_world,
                );
            }
            world_times.push(t.elapsed());
            world_dropped = dropped;
            world_keys = work;
        }
        let world_med = median(world_times);

        let ident_kept = raw_count - ident_dropped;
        let pix_kept = raw_count - pix_dropped;
        let world_kept = raw_count - world_dropped;
        println!(
            "\n=== {} (parse {:.0}ms, model notes {} ticks {}) ===\n  raw={}  ident={} (-{:.1}%, {:.2}ms)  pix={} (-{:.1}%, {:.2}ms)  world={} (-{:.1}%, {:.2}ms)  build={:.2}ms",
            case.name,
            parse_ms,
            model.note_count,
            model.tick_length,
            raw_count,
            ident_kept,
            ident_dropped as f64 / raw_count.max(1) as f64 * 100.0,
            ident_med.as_secs_f64() * 1e3,
            pix_kept,
            pix_dropped as f64 / raw_count.max(1) as f64 * 100.0,
            pix_med.as_secs_f64() * 1e3,
            world_kept,
            world_dropped as f64 / raw_count.max(1) as f64 * 100.0,
            world_med.as_secs_f64() * 1e3,
            build_med.as_secs_f64() * 1e3,
        );

        // ── 3. GPU 离屏绘制：基线 / 同几何 / 完整像素 ──
        let raw_flat = flatten(&raw_keys);
        let ident_flat = flatten(&ident_keys);
        let pix_flat = flatten(&pix_keys);
        let world_flat = flatten(&world_keys);
        let mut renderers = [
            make_renderer(&device, &queue, format, &colors, uniforms, raw_flat),
            make_renderer(&device, &queue, format, &colors, uniforms, ident_flat),
            make_renderer(&device, &queue, format, &colors, uniforms, pix_flat),
            make_renderer(&device, &queue, format, &colors, uniforms, world_flat),
        ];

        // 像素一致性：三个变体画出的像素必须完全一致。
        let mut images = Vec::new();
        let mut counts = Vec::new();
        for (idx, r) in renderers.iter_mut().enumerate() {
            let _ = draw_once(&device, &queue, r, &target_view);
            images.push(read_rgba(&device, &queue, &target, WIDTH, HEIGHT));
            counts.push(match idx {
                0 => raw_count,
                1 => ident_kept,
                2 => pix_kept,
                _ => world_kept,
            });
        }
        let diff_ident = images[0]
            .iter()
            .zip(images[1].iter())
            .filter(|(a, b)| a != b)
            .count();
        let diff_pix = images[0]
            .iter()
            .zip(images[2].iter())
            .filter(|(a, b)| a != b)
            .count();
        let diff_world = images[0]
            .iter()
            .zip(images[3].iter())
            .filter(|(a, b)| a != b)
            .count();
        println!(
            "  pixel diff: ident={} bytes, pix={} bytes, world={} bytes (total {} bytes)",
            diff_ident,
            diff_pix,
            diff_world,
            images[0].len()
        );

        // 跨滚动一致性：同一份压紧结果，只改 scroll_x，与 raw 逐像素比较。
        // ident 应与滚动无关恒为 0；world 是本轮保留的负结果（存在漏画差异）。
        for shift in [137.0f32, 700.0f32] {
            let u2 = Uniforms {
                scroll_x: uniforms.scroll_x + shift,
                ..uniforms
            };
            renderers[0].upload_uniforms(u2);
            renderers[1].upload_uniforms(u2);
            renderers[3].upload_uniforms(u2);
            let _ = draw_once(&device, &queue, &mut renderers[0], &target_view);
            let raw_img = read_rgba(&device, &queue, &target, WIDTH, HEIGHT);
            let _ = draw_once(&device, &queue, &mut renderers[1], &target_view);
            let ident_img = read_rgba(&device, &queue, &target, WIDTH, HEIGHT);
            let _ = draw_once(&device, &queue, &mut renderers[3], &target_view);
            let world_img = read_rgba(&device, &queue, &target, WIDTH, HEIGHT);
            let diff_ident = raw_img
                .iter()
                .zip(ident_img.iter())
                .filter(|(a, b)| a != b)
                .count();
            let diff_world = raw_img
                .iter()
                .zip(world_img.iter())
                .filter(|(a, b)| a != b)
                .count();
            println!(
                "  scroll +{shift}px pixel diff: ident={diff_ident} bytes, world={diff_world} bytes"
            );
        }
        for idx in [0usize, 1, 3] {
            renderers[idx].upload_uniforms(uniforms);
        }

        // 预热
        for _ in 0..3 {
            for r in &mut renderers {
                let _ = draw_once(&device, &queue, r, &target_view);
            }
        }
        // 交替测绘制耗时
        let mut samples: [Vec<Duration>; 4] = Default::default();
        for round in 0..draw_rounds {
            for step in 0..4 {
                let which = (round + step) % 4;
                let dt = draw_once(&device, &queue, &mut renderers[which], &target_view);
                samples[which].push(dt);
            }
        }
        let p50: Vec<Duration> = samples.iter().map(|s| median(s.clone())).collect();
        let p95s: Vec<Duration> = samples.iter().map(|s| p95(s.clone())).collect();
        println!(
            "  draw P50: raw {:.2}ms  ident {:.2}ms  pix {:.2}ms  world {:.2}ms | P95: raw {:.2}  ident {:.2}  pix {:.2}  world {:.2}",
            p50[0].as_secs_f64() * 1e3,
            p50[1].as_secs_f64() * 1e3,
            p50[2].as_secs_f64() * 1e3,
            p50[3].as_secs_f64() * 1e3,
            p95s[0].as_secs_f64() * 1e3,
            p95s[1].as_secs_f64() * 1e3,
            p95s[2].as_secs_f64() * 1e3,
            p95s[3].as_secs_f64() * 1e3,
        );
        let est = |compact: Duration, draw: Duration| {
            (build_med.as_secs_f64() + compact.as_secs_f64() + draw.as_secs_f64()) * 1e3
        };
        println!(
            "  CPU 估算(重建+压紧+绘制): raw {:.2}ms  ident {:.2}ms  pix {:.2}ms  world {:.2}ms",
            build_med.as_secs_f64() * 1e3 + p50[0].as_secs_f64() * 1e3,
            est(ident_med, p50[1]),
            est(pix_med, p50[2]),
            est(world_med, p50[3]),
        );
        println!(
            "  滚动稳态(不重建，仅绘制; pix 若逐帧重算另加 {:.2}ms): raw {:.2}ms  ident {:.2}ms  world {:.2}ms  pix {:.2}ms",
            pix_med.as_secs_f64() * 1e3,
            p50[0].as_secs_f64() * 1e3,
            p50[1].as_secs_f64() * 1e3,
            p50[3].as_secs_f64() * 1e3,
            (pix_med.as_secs_f64() + p50[2].as_secs_f64()) * 1e3,
        );
        all_summary.push((
            case.name, counts, p50, build_med, ident_med, pix_med, world_med,
        ));
    }

    println!("\n=== 汇总 ===");
    for (name, counts, p50, build, ident, pix, world) in all_summary {
        println!(
            "{name}: raw={} ident={} pix={} world={} | build {:.2} ident {:.2} pix {:.2} world {:.2} | draw {:.2} -> {:.2} / {:.2} / {:.2} ms",
            counts[0],
            counts[1],
            counts[2],
            counts[3],
            build.as_secs_f64() * 1e3,
            ident.as_secs_f64() * 1e3,
            pix.as_secs_f64() * 1e3,
            world.as_secs_f64() * 1e3,
            p50[0].as_secs_f64() * 1e3,
            p50[1].as_secs_f64() * 1e3,
            p50[2].as_secs_f64() * 1e3,
            p50[3].as_secs_f64() * 1e3,
        );
    }
}
