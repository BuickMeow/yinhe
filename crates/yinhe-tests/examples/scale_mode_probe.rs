//! 音阶模式性能基准（独立示例，不影响生产代码）。
//!
//! 用法：
//! `YIN_SCALE_PROBE_MODEL=/path/to/start.yin cargo run --release -p yinhe-tests --example scale_mode_probe`
//!
//! 覆盖：
//! - PitchLayout 构造（3 键域 × 12 根音 × 全部音阶 × 3 模式，O(键数)）
//! - 大工程加载后的切模式布局首帧/稳态 CPU 准备（布局切换、Uniform 行表、render job）
//! - NoteLayerCache 首次/稳态更新与缓存命中（不重建音符桶）
//! - CountingAlloc 堆常驻/峰值（布局对象、切换峰值、加载峰值、缓存增量）
//! - 大量音符选区下 Selection 矩形压缩状态（不展开逐音符）

use std::alloc::{GlobalAlloc, Layout, System};
use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use yinhe_core::Selection;
use yinhe_types::{
    KEY_COUNT, PianoRollView, PitchLayout, ScaleType, ScaleViewMode, TimelineViewBase, WorkingScale,
};
use yinhe_wgpu::{NoteCacheParams, NoteLayerCache, Uniforms, build_render_job, plan_window};

struct CountingAlloc;
static CURRENT: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

impl CountingAlloc {
    fn add(size: usize) {
        let cur = CURRENT.fetch_add(size, Ordering::Relaxed) + size;
        PEAK.fetch_max(cur, Ordering::Relaxed);
    }
    fn sub(size: usize) {
        CURRENT.fetch_sub(size, Ordering::Relaxed);
    }
}
unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            Self::add(layout.size());
        }
        ptr
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc_zeroed(layout) };
        if !ptr.is_null() {
            Self::add(layout.size());
        }
        ptr
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        Self::sub(layout.size());
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let new_ptr = unsafe { System.realloc(ptr, layout, new_size) };
        if !new_ptr.is_null() {
            if new_size >= layout.size() {
                Self::add(new_size - layout.size());
            } else {
                Self::sub(layout.size() - new_size);
            }
        }
        new_ptr
    }
}

#[global_allocator]
static ALLOC: CountingAlloc = CountingAlloc;

fn mb(bytes: usize) -> f64 {
    bytes as f64 / 1_048_576.0
}
fn current() -> usize {
    CURRENT.load(Ordering::Relaxed)
}
fn peak() -> usize {
    PEAK.load(Ordering::Relaxed)
}
fn reset_peak() {
    PEAK.store(current(), Ordering::Relaxed);
}

fn percentile(sorted: &[Duration], p: f64) -> Duration {
    if sorted.is_empty() {
        return Duration::ZERO;
    }
    let idx = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn stats(label: &str, mut samples: Vec<Duration>) {
    samples.sort_unstable();
    let total: Duration = samples.iter().sum();
    let avg = total.as_secs_f64() * 1e9 / samples.len().max(1) as f64;
    let med = percentile(&samples, 0.50);
    let p95 = percentile(&samples, 0.95);
    let max = samples.last().copied().unwrap_or_default();
    println!(
        "[perf] {label}: n={} avg={:.0}ns p50={:.0}ns p95={:.0}ns max={:.0}ns",
        samples.len(),
        avg,
        med.as_nanos(),
        p95.as_nanos(),
        max.as_nanos()
    );
}

fn layout_bench() {
    let all_counts = [88u16, 128, 256];
    for count in all_counts {
        let mut samples = Vec::new();
        // 3 模式 × 12 根音 × 33 音阶 × 20 轮 = 23760 次构造。
        for _ in 0..20 {
            for mode in [
                ScaleViewMode::Chromatic,
                ScaleViewMode::Highlight,
                ScaleViewMode::Scale,
            ] {
                for root in 0..12u8 {
                    for &scale in ScaleType::ALL {
                        let working = WorkingScale { root, scale };
                        let t = Instant::now();
                        let layout = PitchLayout::new(count, working, mode);
                        std::hint::black_box(&layout);
                        samples.push(t.elapsed());
                    }
                }
            }
        }
        let per = samples.len();
        samples.sort_unstable();
        let avg = samples.iter().sum::<Duration>().as_secs_f64() * 1e9 / per as f64;
        println!(
            "[layout] count={count} samples={per} avg={avg:.0}ns p50={}ns p95={}ns max={}ns",
            percentile(&samples, 0.5).as_nanos(),
            percentile(&samples, 0.95).as_nanos(),
            samples.last().unwrap().as_nanos()
        );
    }
    // 单布局对象堆占用（88/128/256，Scale C 大调）。
    for count in all_counts {
        let before = current();
        let layout = PitchLayout::new(count, WorkingScale::C_MAJOR, ScaleViewMode::Scale);
        let heap = current().saturating_sub(before);
        println!(
            "[layout] count={count} size_of={}B heap={}B rows={} visible_keys={}",
            std::mem::size_of::<PitchLayout>(),
            heap,
            layout.row_count(),
            layout.editable_keys().count()
        );
        drop(layout);
    }
}

fn model_key_range(model: &yinhe_core::YinModel) -> (u8, u8) {
    let mut lo = 255u8;
    let mut hi = 0u8;
    for key in 0..KEY_COUNT {
        if !model.notes[key].is_empty() {
            lo = lo.min(key as u8);
            hi = hi.max(key as u8);
        }
    }
    if lo == 255 { (0, 0) } else { (lo, hi) }
}

fn view_for(count: u16, ppu: f32) -> PianoRollView {
    let mut view = PianoRollView {
        base: TimelineViewBase {
            pixels_per_tick: ppu,
            scroll_x: 0.0,
            scroll_y: 0.0,
            left_panel_width: 60.0,
            dirty: true,
            track_panel_row_height: 40.0,
            track_panel_scroll_y: 0.0,
            follow_target: None,
            follow_anim_start: 0.0,
            follow_anim_elapsed: 0.0,
        },
        key_height: 12.0,
        viewport_h: 900.0,
        main_size: 1500.0,
        layout: PitchLayout::for_key_count(count),
        ..Default::default()
    };
    view.clamp_scroll(1920.0, 900.0, 1_000_000.0);
    view
}

fn main() {
    println!("[probe] scale-mode performance probe");
    println!(
        "[probe] size_of PitchLayout={}B Selection={}B Uniforms={}B",
        std::mem::size_of::<PitchLayout>(),
        std::mem::size_of::<Selection>(),
        std::mem::size_of::<Uniforms>()
    );
    layout_bench();

    let path = std::env::var("YIN_SCALE_PROBE_MODEL")
        .unwrap_or_else(|_| "/Users/jieneng/Music/MIDIs/start.yin".to_string());
    println!("[model] loading {path}");
    let load_start = Instant::now();
    reset_peak();
    let base_mem = current();
    let model = if path.ends_with(".yin") {
        yinhe_yin::load_yin(&path).expect("load .yin failed")
    } else {
        yinhe_midi::parse_path(&path).expect("parse mid failed")
    };
    let load_time = load_start.elapsed();
    let model_mem = current();
    let load_peak = peak();
    let (lo_key, hi_key) = model_key_range(&model);
    println!(
        "[model] notes={} tracks={} tick_length={} key_range={}..={} heap={:.1}MB load_peak={:.1}MB load_time={:?}",
        model.note_count,
        model.tracks.len(),
        model.tick_length,
        lo_key,
        hi_key,
        mb(model_mem.saturating_sub(base_mem)),
        mb(load_peak.saturating_sub(base_mem)),
        load_time
    );
    let count = if hi_key > 127 {
        256
    } else if lo_key >= 21 && hi_key <= 108 {
        88
    } else {
        128
    };
    println!("[model] using key_count={count}");

    // 1. 切换模式首帧准备（布局切换 + GPU 行表 + render job）。
    let mut view = view_for(count, 10.0);
    // 把视口放到工程中部，避免视口落在空白开头导致缓存实例为空。
    let ppu = view.base.pixels_per_tick;
    view.base.scroll_x = ((model.tick_length as f32 * 0.5) * ppu - 900.0).max(0.0);
    let mut switch_samples = Vec::new();
    let mut uniform_samples = Vec::new();
    let mut job_samples = Vec::new();
    let selection = {
        let mut sel = Selection::default();
        let keys = view.layout.editable_keys();
        sel.set_editable_keys(Some(keys));
        let max_tick = (model.tick_length as u64 + 1).min(u32::MAX as u64) as u32;
        sel.add_rect_track_keys(
            0,
            max_tick,
            view.layout.start as u8,
            view.layout.end().min(255) as u8,
            0,
            u16::MAX,
            Some(keys),
        );
        sel
    };
    let track_colors = vec![[0.2, 0.7, 1.0, 1.0]];
    let working = WorkingScale::C_MAJOR;
    // 预热一帧。
    view.set_scale_layout(working, ScaleViewMode::Scale, Some(450.0));
    let mut uniforms = Uniforms::default();
    uniforms.set_pitch_layout(&view.layout);
    let _ = build_render_job(1920, 1080, &view, &selection, &track_colors, 1.0, false, 0);

    for i in 0..200 {
        let mode = if i % 2 == 0 {
            ScaleViewMode::Scale
        } else {
            ScaleViewMode::Chromatic
        };
        let t = Instant::now();
        view.set_scale_layout(working, mode, Some(450.0));
        switch_samples.push(t.elapsed());

        let t = Instant::now();
        uniforms.set_pitch_layout(&view.layout);
        uniform_samples.push(t.elapsed());

        let t = Instant::now();
        let job = build_render_job(1920, 1080, &view, &selection, &track_colors, 1.0, false, 0);
        std::hint::black_box(&job);
        job_samples.push(t.elapsed());
    }
    stats("layout_switch", switch_samples);
    stats("uniform_row_map", uniform_samples);
    stats("render_job_steady", job_samples);

    // 单次切换的额外堆峰值（旧布局 + 新布局短暂共存）。
    reset_peak();
    let before_switch = current();
    view.set_scale_layout(working, ScaleViewMode::Scale, Some(450.0));
    let switch_peak_extra = peak().saturating_sub(before_switch);
    let switch_current_extra = current().saturating_sub(before_switch);
    println!(
        "[switch] heap_current_delta={}B heap_peak_delta={}B (单布局 heap 量级)",
        switch_current_extra, switch_peak_extra
    );

    // 2. NoteLayerCache 首次/稳态更新（真实大工程、可见窗口裁剪）。
    let window = plan_window(&view, 1920.0, 900.0);
    println!(
        "[frame] viewport key_range={}..={} tick_window={}..={} (visible ticks ≈ {})",
        window.key_lo,
        window.key_hi,
        window.tick_start,
        window.tick_end,
        window.tick_end.saturating_sub(window.tick_start)
    );
    let mut cache = NoteLayerCache::new(1);
    let selection_opt = Some(&selection);
    let hidden: HashSet<(u16, u32, u8)> = HashSet::new();
    let track_selected = HashSet::new();
    let visible_tracks = vec![true; model.tracks.len()];
    let revisions = model.note_revisions;
    let cache_start = Instant::now();
    reset_peak();
    let cache_base = current();
    let changed = cache.update(&NoteCacheParams {
        midi: &model,
        view: &view,
        width: 1920.0,
        height: 900.0,
        track_visible: &visible_tracks,
        track_selected: &track_selected,
        hidden_notes: &hidden,
        hidden_hash: 0,
        selection: selection_opt,
        note_revisions: &revisions,
        lod_enabled: true,
        source_tag: 1,
    });
    let cache_first = cache_start.elapsed();
    let cache_peak = peak().saturating_sub(cache_base);
    let cache_current = current().saturating_sub(cache_base);
    let instances = cache.instances().len();
    let mut cache_steady_samples = Vec::new();
    for _ in 0..100 {
        let t = Instant::now();
        let changed = cache.update(&NoteCacheParams {
            midi: &model,
            view: &view,
            width: 1920.0,
            height: 900.0,
            track_visible: &visible_tracks,
            track_selected: &track_selected,
            hidden_notes: &hidden,
            hidden_hash: 0,
            selection: selection_opt,
            note_revisions: &revisions,
            lod_enabled: true,
            source_tag: 1,
        });
        std::hint::black_box(changed);
        cache_steady_samples.push(t.elapsed());
    }
    println!(
        "[frame] cache_first changed={changed} instances={instances} time={cache_first:?} heap_peak={:.1}MB heap_retained={:.1}MB",
        mb(cache_peak),
        mb(cache_current)
    );
    stats("cache_update_steady", cache_steady_samples);

    // 3. 选区在亿级全选下仍为紧凑矩形（不展开逐音符）。
    let sel_size = std::mem::size_of::<Selection>();
    println!(
        "[selection] rects={} members={} size={}B key_filter_heap≈{}B",
        selection.rects.len(),
        selection.has_explicit_members(),
        sel_size,
        if selection.has_key_restriction() {
            64
        } else {
            0
        }
    );

    // 4. 内存汇总（模型常驻、加载峰值、缓存构建期峰值）。
    println!(
        "[memory] model_heap={:.1}MB load_peak_extra={:.1}MB cache_peak_extra={:.1}MB final_heap={:.1}MB",
        mb(model_mem),
        mb(load_peak.saturating_sub(base_mem)),
        mb(cache_peak),
        mb(current())
    );
}
