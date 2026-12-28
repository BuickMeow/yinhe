//! Broken World（44,444,444 音符 / 193 轨）真实 GPU 渲染基准（ignored，release）。
//!
//! 运行：
//! ```sh
//! cargo test --release -p yinhe-egui broken_world_bench -- --ignored --nocapture
//! ```
//! 环境变量：`YIN_BENCH_MIDI`、`YIN_BENCH_FRAMES`（默认 120）、
//! `YIN_BENCH_SCENARIOS`（逗号过滤）、`YIN_BENCH_MANUAL_PX`（默认 24）、
//! `YIN_BENCH_NO_GPU_WAIT=1`。
//!
//! 口径：headless 直接驱动生产 `ProgressiveState`（PR 单纹理原地渐进/重投影调度）
//! 与 AR 整帧绘制，共享同一个 `SharedFrameBudget`；AR 保留 200px 左侧轨道标题
//! 面板。不含 egui UI 构建、AR CPU 数据准备与音频合成（全部场景均为无音源渲染对照）。
//! 每帧等待 GPU 完成并以 16.667ms 节拍起帧；帧间隔按实测 CPU+GPU 工作耗时
//! 是否超过 60Hz/30Hz 呈现预算计算（超过则记为错过的垂直同步帧）。
//!
//! 指标口径：
//! - `full_redraws`：生产调度实际执行整帧绘制的次数（PR 整帧 + AR 每帧整帧）。
//! - `tex_updates`：真实提交批次/整帧纹理更新的次数每秒与每帧。
//! - `gpu_idle_avg`：PR 生产调度器从 GPU 完成回调到下一次提交的平均空闲间隔。
//! - GPU 耗时/有效率来自生产调度器的 Timestamp Query 读回；失效样本不计入均值。

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use yinhe_core::YinModel;
use yinhe_types::{ArrangementView, KEY_COUNT, NoteSource, TimelineViewBase};
use yinhe_wgpu::{InstanceRenderer, Uniforms};

use crate::arrange::ArrScheduler;
use crate::arrange::scheduler::{ArrFrameRequest, ArrPerfSnapshot, ArrPrepSample};
use crate::paint_budget::SharedFrameBudget;
use crate::piano_view::progressive::{FrameRequest, ProgressivePerfSnapshot, ProgressiveState};
use crate::render_context::RenderContext;

const TARGET_VISIBLE_NOTES: usize = 689_725;
const FRAME_MS: f64 = 16.667;
pub(crate) const PR_KW: f32 = 60.0;
/// AR 左侧轨道标题面板宽度（非零，覆盖固定面板排除与左侧 Clamp 约束）。
const AR_LEFT_PANEL: f32 = 200.0;
pub(crate) const KEY_HEIGHT: f32 = 10.0;
const LANE_HEIGHT: f32 = 40.0;
const VIEWPORT_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

fn env_usize(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}
fn env_bool(name: &str) -> bool {
    matches!(std::env::var(name).as_deref(), Ok("1") | Ok("true"))
}
fn env_f64(name: &str, default: f64) -> f64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

fn bar_start_tick(model: &YinModel, bar_index_zero_based: u32) -> f64 {
    let ppq = f64::from(model.meta.ppq.max(1));
    let mut tick = 0.0;
    let mut bar = 0u32;
    while bar < bar_index_zero_based {
        let (num, den) = model.tempo_map.time_sig_at_tick(tick as u32);
        let ticks_per_bar = f64::from(num) * ppq * 4.0 / f64::from(1u32 << den.min(8));
        let next = tick + ticks_per_bar;
        let changed = model
            .tempo_map
            .time_sig_events
            .iter()
            .find(|e| e.tick as f64 > tick && (e.tick as f64) < next);
        tick = changed.map_or(next, |e| e.tick as f64);
        bar += 1;
    }
    tick
}

fn count_notes_in(model: &YinModel, lo: f64, hi: f64) -> usize {
    if hi <= lo {
        return 0;
    }
    let lo = lo.max(0.0) as u32;
    let hi = hi.max(f64::from(lo) + 1.0) as u32;
    let mut count = 0usize;
    for key_idx in 0..KEY_COUNT {
        let key = key_idx as u8;
        for note in model.key_notes_in_range(key, lo, hi) {
            if (note.end_tick as f64) > f64::from(lo) && (note.start_tick as f64) < f64::from(hi) {
                count += 1;
            }
        }
    }
    count
}

pub(crate) struct Scene {
    pub(crate) model: Arc<YinModel>,
    pub(crate) center_tick: f64,
    pub(crate) ppu: f64,
    pub(crate) ticks_per_frame: f64,
    pub(crate) visible_notes_est: usize,
    pub(crate) pr_w: f32,
    pub(crate) pr_h: f32,
    pub(crate) ar_h: f32,
}

pub(crate) fn load_scene() -> Scene {
    let path = std::env::var("YIN_BENCH_MIDI").unwrap_or_else(|_| {
        "/Users/jieneng/Music/MIDIs/[LC](Original)Broken World 44,444,444 Notes =)/[LC] (Original) Broken World 44,444,444 Notes =).mid".to_string()
    });
    let t = Instant::now();
    let model = Arc::new(yinhe_midi::parse_path(&path).expect("parse Broken World MIDI"));
    let total_notes: u64 = model.notes.iter().map(|n| n.len() as u64).sum();
    let ppq = f64::from(model.meta.ppq.max(1));
    let bar253 = bar_start_tick(&model, 252);
    let (num253, den253) = model.tempo_map.time_sig_at_tick(bar253 as u32);
    let bar_ticks = f64::from(num253) * ppq * 4.0 / f64::from(1u32 << den253.min(8));
    let center = bar253 + bar_ticks;
    let bpm = model.tempo_map.bpm_at_tick(center as u64);
    let pr_w = 1280.0f32;
    let pr_h = 720.0f32;
    let ar_h = 360.0f32;
    let main_w = f64::from(pr_w - PR_KW);

    let (mut lo_ppu, mut hi_ppu) = (0.005f64, 8.0f64);
    for _ in 0..16 {
        let mid = (lo_ppu * hi_ppu).sqrt();
        let span = main_w / mid;
        let count = count_notes_in(&model, center - span * 0.5, center + span * 0.5);
        if count > TARGET_VISIBLE_NOTES {
            lo_ppu = mid;
        } else {
            hi_ppu = mid;
        }
    }
    let ppu = (lo_ppu * hi_ppu).sqrt();
    let span = main_w / ppu;
    let visible_notes = count_notes_in(&model, center - span * 0.5, center + span * 0.5);
    let ticks_per_frame = f64::from(bpm) * ppq / 60.0 / 60.0;
    let new_notes = count_notes_in(
        &model,
        center + span * 0.5,
        center + span * 0.5 + ticks_per_frame,
    );
    eprintln!(
        "[bench] loaded notes={total_notes} tracks={} parse_ms={:.0} ppq={} tick_len={} bar253_tick={bar253:.0} bar253_sec={:.2}",
        model.tracks.len(),
        t.elapsed().as_secs_f64() * 1000.0,
        model.meta.ppq,
        model.tick_length,
        model.tempo_map.tick_to_seconds(bar253 as u64),
    );
    let ar_auto_lanes: usize = model.tracks.iter().map(|t| t.automation_lanes.len()).sum();
    let ar_auto_events: usize = model
        .tracks
        .iter()
        .flat_map(|t| t.automation_lanes.iter())
        .map(|l| l.events.len())
        .sum();
    eprintln!(
        "[bench] ar_auto_lanes={ar_auto_lanes} ar_auto_events={ar_auto_events} tempo_events={}",
        model.conductor.tempo.events.len()
    );
    eprintln!(
        "[bench] bpm={bpm:.1} ppu={ppu:.6} visible_notes={visible_notes} new_notes/frame≈{new_notes} ticks/frame={ticks_per_frame:.2} pr_view={pr_w:.0}x{pr_h:.0} ar_view_h={ar_h:.0} ar_left_panel={AR_LEFT_PANEL:.0}",
    );
    Scene {
        model,
        center_tick: center,
        ppu,
        ticks_per_frame,
        visible_notes_est: visible_notes,
        pr_w,
        pr_h,
        ar_h,
    }
}

pub(crate) fn gpu_device() -> Option<Arc<eframe::egui_wgpu::RenderState>> {
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    desc.flags = wgpu::InstanceFlags::from_build_config()
        .difference(wgpu::InstanceFlags::VALIDATION_INDIRECT_CALL);
    let instance = wgpu::Instance::new(desc);
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).ok()?;
    let mut required = adapter.features() & wgpu::Features::INDIRECT_FIRST_INSTANCE;
    if adapter.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
        required |= wgpu::Features::TIMESTAMP_QUERY;
        if adapter
            .features()
            .contains(wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS)
        {
            required |= wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS;
        }
    }
    eprintln!(
        "[bench] adapter={:?} ts_query={} ts_inside_encoders={}",
        adapter.get_info().name,
        adapter.features().contains(wgpu::Features::TIMESTAMP_QUERY),
        adapter
            .features()
            .contains(wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS),
    );
    let desc = wgpu::DeviceDescriptor {
        required_features: required,
        required_limits: wgpu::Limits {
            max_texture_dimension_2d: 8192,
            max_storage_buffers_per_shader_stage: 16,
            ..wgpu::Limits::default()
        },
        ..Default::default()
    };
    let (device, queue) = pollster::block_on(adapter.request_device(&desc)).ok()?;
    let egui_renderer = eframe::egui_wgpu::Renderer::new(
        &device,
        VIEWPORT_FORMAT,
        eframe::egui_wgpu::RendererOptions::default(),
    );
    Some(Arc::new(eframe::egui_wgpu::RenderState {
        adapter,
        available_adapters: Vec::new(),
        instance,
        device,
        queue,
        target_format: VIEWPORT_FORMAT,
        renderer: Arc::new(eframe::egui::epaint::mutex::RwLock::new(egui_renderer)),
    }))
}

pub(crate) fn track_colors(model: &YinModel) -> Vec<[f32; 4]> {
    model
        .tracks
        .iter()
        .map(|t| {
            if t.color[3] > 0.0 {
                t.color
            } else {
                [0.7, 0.7, 0.7, 1.0]
            }
        })
        .collect()
}

fn setup_pr_renderer(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    model: &YinModel,
) -> InstanceRenderer {
    let mut renderer = InstanceRenderer::new(device.clone(), queue.clone(), VIEWPORT_FORMAT);
    renderer.set_lod_enabled(false);
    let hidden = yinhe_types::HiddenNotes::default();
    let visible = vec![true; model.tracks.len()];
    let t = Instant::now();
    let ok = crate::piano_view::gpu_upload::upload_all_with_summaries(
        &mut renderer,
        model,
        &hidden,
        &visible,
        &model.note_revisions,
        false,
        None,
        None,
    );
    assert!(ok && renderer.cull_ready(), "PR 全量流式上传失败");
    eprintln!(
        "[bench] PR uploaded all notes in {:.1}ms stats={:?}",
        t.elapsed().as_secs_f64() * 1000.0,
        renderer.gpu_upload_stats()
    );
    renderer.upload_track_colors(&track_colors(model));
    renderer.upload_track_mask(&visible);
    renderer.upload_track_selected(&HashSet::new());
    renderer.upload_selection(&yinhe_wgpu::build_selection_uniform(
        &yinhe_core::Selection::default(),
    ));
    renderer.ensure_layers(1);
    renderer.upload_note_layer(0, 0xdead_beef, |_| {});
    renderer
}

fn setup_ar_renderer(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    model: &YinModel,
) -> InstanceRenderer {
    let mut r = InstanceRenderer::new(device.clone(), queue.clone(), VIEWPORT_FORMAT);
    r.upload_track_colors(&track_colors(model));
    r.upload_track_mask(&vec![true; model.tracks.len()]);
    r.upload_track_selected(&HashSet::new());
    r.ensure_layers(2);
    let offsets: Vec<f32> = (0..model.tracks.len())
        .map(|i| i as f32 * LANE_HEIGHT)
        .collect();
    r.upload_track_offsets(&offsets);
    r.upload_row_heights(&vec![LANE_HEIGHT; model.tracks.len()]);
    r
}

pub(crate) fn make_pr_uniforms(
    model: &YinModel,
    scroll_x: f64,
    ppu: f64,
    w: f32,
    h: f32,
) -> Uniforms {
    let (tick_origin, rel_scroll) = yinhe_types::split_time_scroll(scroll_x, ppu);
    let total = 128.0 * KEY_HEIGHT;
    let scroll_y = (total - 61.0 * KEY_HEIGHT - h * 0.5).max(0.0);
    Uniforms {
        width: w,
        height: h,
        scroll_x: rel_scroll,
        scroll_y,
        pixels_per_tick: ppu as f32,
        key_height: KEY_HEIGHT,
        keyboard_width: PR_KW,
        mode: 1,
        tick_origin,
        track_count: model.tracks.len().min(yinhe_wgpu::MAX_TRACKS) as u32,
        key_count: 128,
        key_offset: 0,
        row_count: 128,
        lane_height: 0.0,
        ..Default::default()
    }
}

fn make_ar_uniforms(model: &YinModel, view: &ArrangementView, w: f32, h: f32) -> Uniforms {
    let (tick_origin, rel_scroll) =
        yinhe_types::split_time_scroll(view.base.scroll_x, view.base.pixels_per_tick);
    Uniforms {
        width: w,
        height: h,
        scroll_x: rel_scroll,
        scroll_y: view.base.scroll_y as f32,
        pixels_per_tick: view.base.pixels_per_tick as f32,
        tick_origin,
        keyboard_width: AR_LEFT_PANEL,
        mode: 2,
        lane_height: LANE_HEIGHT,
        track_count: model.tracks.len().min(yinhe_wgpu::MAX_TRACKS) as u32,
        key_count: model.display_key_count() as u32,
        ..Default::default()
    }
}

#[derive(Default)]
struct Stats {
    gaps_ms: Vec<f64>,
    work_ms_sum: f64,
    over_16: u64,
    over_33: u64,
    frames: u64,
    elapsed_s: f64,
    note_layer_rebuilds: u64,
    note_layer_build_ms: f64,
}

impl Stats {
    fn percentile(&self, q: f64) -> f64 {
        if self.gaps_ms.is_empty() {
            return 0.0;
        }
        let mut v = self.gaps_ms.clone();
        v.sort_by(|a, b| a.total_cmp(b));
        let idx = ((v.len() - 1) as f64 * q).round() as usize;
        v[idx.min(v.len() - 1)]
    }

    fn ratio(&self, n: u64) -> f64 {
        if self.frames == 0 {
            0.0
        } else {
            n as f64 / self.frames as f64
        }
    }

    fn print(&self, name: &str, visible: usize, pr: PrDiff, ar: ArDiff) {
        let work_avg = if self.frames > 0 {
            self.work_ms_sum / self.frames as f64
        } else {
            0.0
        };
        let gpu_valid = pr.ready + ar.gpu_ready;
        let gpu_attempts = pr.ready + pr.invalid + ar.gpu_ready + ar.gpu_invalid;
        let ts_valid = if gpu_attempts > 0 {
            gpu_valid as f64 / gpu_attempts as f64
        } else {
            0.0
        };
        let avg = |sum: f64| {
            if gpu_valid > 0 {
                sum / gpu_valid as f64
            } else {
                0.0
            }
        };
        let gpu_total_avg = avg(pr.total_ms_sum + ar.gpu_total_ms_sum);
        let gpu_compute_avg = avg(pr.compute_ms_sum);
        let gpu_render_avg = avg(pr.render_ms_sum + ar.gpu_total_ms_sum);
        let tex_updates = pr.tex_updates.saturating_add(ar.texture_updates);
        let updates_per_s = if self.elapsed_s > 0.0 {
            tex_updates as f64 / self.elapsed_s
        } else {
            0.0
        };
        let updates_per_frame = if self.frames > 0 {
            tex_updates as f64 / self.frames as f64
        } else {
            0.0
        };
        let full_redraws = u64::from(pr.full_redraws).saturating_add(ar.draws);
        let gpu_idle_avg = if pr.idle_count > 0 {
            pr.idle_ms_sum / pr.idle_count as f64
        } else {
            0.0
        };
        let preview_age_avg = if pr.preview_age_count > 0 {
            pr.preview_age_ms_sum / pr.preview_age_count as f64
        } else {
            0.0
        };
        let estimated_gpu_avg = if pr.estimated_gpu_count > 0 {
            pr.estimated_gpu_ms_sum / pr.estimated_gpu_count as f64
        } else {
            0.0
        };
        let full_gpu_avg = if pr.full_gpu_count > 0 {
            pr.full_gpu_ms_sum / pr.full_gpu_count as f64
        } else {
            0.0
        };
        let ar_frames = ar.prep_frames.max(1) as f64;
        let ar_rebuilds = ar.note_rebuilds.max(1) as f64;
        let ar_note_total_avg = ar.note_total_ms_sum / ar_frames;
        let ar_note_build_avg = ar.note_build_ms_sum / ar_rebuilds;
        let ar_summary_avg = ar.note_summary_ms_sum / ar_rebuilds;
        let ar_raw_avg = ar.note_raw_ms_sum / ar_rebuilds;
        let ar_auto_avg = ar.automation_ms_sum / ar_frames;
        let ar_folded_avg = ar.folded_ms_sum / ar_frames;
        println!(
            "[bench][{name}] frames={} gap_ms[p50={:.2} p95={:.2} p99={:.2}] >16.67={:.1}% >33.33={:.1}% work_avg={:.2}ms | gpu_total_avg={:.2}ms compute_avg={:.2}ms render_avg={:.2}ms ts_valid={:.1}% | tex_updates={:.1}/s ({:.2}/frame) | full_redraws={} starts={} clear_only={} partial={} | preview_age_avg={:.2}ms max={:.2}ms(n={}) | full_gpu_ms avg={:.2} p50={:.2} p95={:.2} p99={:.2} max={:.2}(n={}) | estimated_gpu_avg={:.2}ms(n={}) | ar(draws={} exact={} busy={} deferred={}) | ar_prep(frames={} rebuilds={} note_total_avg={:.2}ms build_avg={:.2}ms summary_avg={:.2}ms raw_avg={:.2}ms candidates={} segments={} emitted={} folded_avg={:.2}ms auto_avg={:.2}ms) | gpu_idle_avg={:.2}ms(n={}) inflight_waits={} | diag(idle_with_pending_ms={:.2} deferred_by_budget={} deferred_by_center={} clamp_left_px={:.1} clamp_right_px={:.1} clamp_ratio={:.3} content_age_ms={:.2} content_age_max_ms={:.2} active_canvas_mask={:#x} gpu_submit_interval_ms={:.2} gpu_submit_interval_avg_ms={:.2}) | visible_notes={visible} | note_layer_rebuilds={} build_avg={:.2}ms | elapsed={:.2}s",
            self.frames,
            self.percentile(0.50),
            self.percentile(0.95),
            self.percentile(0.99),
            self.ratio(self.over_16) * 100.0,
            self.ratio(self.over_33) * 100.0,
            work_avg,
            gpu_total_avg,
            gpu_compute_avg,
            gpu_render_avg,
            ts_valid * 100.0,
            updates_per_s,
            updates_per_frame,
            full_redraws,
            pr.progressive_starts,
            pr.clear_only_frames,
            pr.partial_frames,
            preview_age_avg,
            pr.preview_age_max,
            pr.preview_age_count,
            full_gpu_avg,
            pr.full_gpu_p50,
            pr.full_gpu_p95,
            pr.full_gpu_p99,
            pr.full_gpu_max,
            pr.full_gpu_count,
            estimated_gpu_avg,
            pr.estimated_gpu_count,
            ar.draws,
            ar.exact_frames,
            ar.busy_reuse_frames,
            ar.deferred_frames,
            ar.prep_frames,
            ar.note_rebuilds,
            ar_note_total_avg,
            ar_note_build_avg,
            ar_summary_avg,
            ar_raw_avg,
            ar.note_candidates,
            ar.note_summary_segments,
            ar.note_emitted,
            ar_folded_avg,
            ar_auto_avg,
            gpu_idle_avg,
            pr.idle_count,
            pr.inflight_waits,
            pr.idle_with_pending_ms,
            pr.deferred_by_budget,
            pr.deferred_by_center,
            pr.clamp_left_px,
            pr.clamp_right_px,
            pr.clamp_ratio,
            pr.content_age_ms,
            pr.content_age_ms_max,
            pr.active_canvas_mask,
            pr.gpu_submit_interval_ms,
            pr.gpu_submit_interval_avg_ms,
            self.note_layer_rebuilds,
            if self.note_layer_rebuilds > 0 {
                self.note_layer_build_ms / self.note_layer_rebuilds as f64
            } else {
                0.0
            },
            self.elapsed_s,
        );
    }
}

#[derive(Clone, Copy, Default)]
struct PrDiff {
    ready: u64,
    invalid: u64,
    total_ms_sum: f64,
    compute_ms_sum: f64,
    render_ms_sum: f64,
    full_redraws: u32,
    tex_updates: u64,
    idle_ms_sum: f64,
    idle_count: u32,
    inflight_waits: u32,
    progressive_starts: u64,
    clear_only_frames: u64,
    partial_frames: u64,
    preview_age_ms_sum: f64,
    preview_age_max: f64,
    preview_age_count: u64,
    full_gpu_ms_sum: f64,
    full_gpu_count: u64,
    full_gpu_p50: f32,
    full_gpu_p95: f32,
    full_gpu_p99: f32,
    full_gpu_max: f32,
    estimated_gpu_ms_sum: f64,
    estimated_gpu_count: u64,
    idle_with_pending_ms: f64,
    deferred_by_budget: u64,
    deferred_by_center: u64,
    clamp_left_px: f32,
    clamp_right_px: f32,
    clamp_ratio: f32,
    content_age_ms: f32,
    content_age_ms_max: f32,
    active_canvas_mask: u32,
    gpu_submit_interval_ms: f32,
    gpu_submit_interval_avg_ms: f32,
}

fn diff_progressive(a: ProgressivePerfSnapshot, b: ProgressivePerfSnapshot) -> PrDiff {
    PrDiff {
        ready: b.gpu_ready.saturating_sub(a.gpu_ready),
        invalid: b.gpu_invalid.saturating_sub(a.gpu_invalid),
        total_ms_sum: (b.gpu_total_ms_sum - a.gpu_total_ms_sum).max(0.0),
        compute_ms_sum: (b.gpu_compute_ms_sum - a.gpu_compute_ms_sum).max(0.0),
        render_ms_sum: (b.gpu_render_ms_sum - a.gpu_render_ms_sum).max(0.0),
        full_redraws: b.full_redraws.saturating_sub(a.full_redraws),
        tex_updates: b.texture_updates.saturating_sub(a.texture_updates),
        idle_ms_sum: (b.gpu_idle_ms_sum - a.gpu_idle_ms_sum).max(0.0),
        idle_count: b.gpu_idle_count.saturating_sub(a.gpu_idle_count),
        inflight_waits: b.in_flight_waits.saturating_sub(a.in_flight_waits),
        progressive_starts: b.progressive_starts.saturating_sub(a.progressive_starts),
        clear_only_frames: b.clear_only_frames.saturating_sub(a.clear_only_frames),
        partial_frames: b.partial_frames.saturating_sub(a.partial_frames),
        preview_age_ms_sum: (b.preview_age_ms_sum - a.preview_age_ms_sum).max(0.0),
        preview_age_max: b.preview_age_ms_max,
        preview_age_count: b.preview_age_count.saturating_sub(a.preview_age_count),
        full_gpu_ms_sum: (b.full_gpu_ms_sum - a.full_gpu_ms_sum).max(0.0),
        full_gpu_count: b.full_gpu_ms_count.saturating_sub(a.full_gpu_ms_count),
        full_gpu_p50: b.full_gpu_ms_p50,
        full_gpu_p95: b.full_gpu_ms_p95,
        full_gpu_p99: b.full_gpu_ms_p99,
        full_gpu_max: b.full_gpu_ms_max,
        estimated_gpu_ms_sum: (b.estimated_gpu_ms_sum - a.estimated_gpu_ms_sum).max(0.0),
        estimated_gpu_count: b.estimated_gpu_count.saturating_sub(a.estimated_gpu_count),
        idle_with_pending_ms: (b.idle_with_pending_ms - a.idle_with_pending_ms).max(0.0),
        deferred_by_budget: b.deferred_by_budget.saturating_sub(a.deferred_by_budget),
        deferred_by_center: b.deferred_by_center.saturating_sub(a.deferred_by_center),
        clamp_left_px: b.clamp_left_px.max(a.clamp_left_px),
        clamp_right_px: b.clamp_right_px.max(a.clamp_right_px),
        clamp_ratio: b.clamp_ratio.max(a.clamp_ratio),
        content_age_ms: b.content_age_ms,
        content_age_ms_max: b.content_age_ms_max,
        active_canvas_mask: b.active_canvas_mask,
        gpu_submit_interval_ms: b.gpu_submit_interval_ms,
        gpu_submit_interval_avg_ms: b.gpu_submit_interval_avg_ms,
    }
}

#[derive(Clone, Copy, Default)]
struct ArDiff {
    draws: u64,
    texture_updates: u64,
    exact_frames: u64,
    busy_reuse_frames: u64,
    deferred_frames: u64,
    gpu_ready: u64,
    gpu_invalid: u64,
    gpu_total_ms_sum: f64,
    prep_frames: u64,
    note_rebuilds: u64,
    note_total_ms_sum: f64,
    note_build_ms_sum: f64,
    note_summary_ms_sum: f64,
    note_raw_ms_sum: f64,
    note_summary_segments: u64,
    note_candidates: u64,
    note_emitted: u64,
    folded_ms_sum: f64,
    automation_ms_sum: f64,
}

fn diff_arr(a: ArrPerfSnapshot, b: ArrPerfSnapshot) -> ArDiff {
    ArDiff {
        draws: b.draws.saturating_sub(a.draws),
        texture_updates: b.texture_updates.saturating_sub(a.texture_updates),
        exact_frames: b.exact_frames.saturating_sub(a.exact_frames),
        busy_reuse_frames: b.busy_reuse_frames.saturating_sub(a.busy_reuse_frames),
        deferred_frames: b.deferred_frames.saturating_sub(a.deferred_frames),
        gpu_ready: b.gpu_ready.saturating_sub(a.gpu_ready),
        gpu_invalid: b.gpu_invalid.saturating_sub(a.gpu_invalid),
        gpu_total_ms_sum: (b.gpu_total_ms_sum - a.gpu_total_ms_sum).max(0.0),
        prep_frames: b.prep_frames.saturating_sub(a.prep_frames),
        note_rebuilds: b.note_rebuilds.saturating_sub(a.note_rebuilds),
        note_total_ms_sum: (b.note_total_ms_sum - a.note_total_ms_sum).max(0.0),
        note_build_ms_sum: (b.note_build_ms_sum - a.note_build_ms_sum).max(0.0),
        note_summary_ms_sum: (b.note_summary_ms_sum - a.note_summary_ms_sum).max(0.0),
        note_raw_ms_sum: (b.note_raw_ms_sum - a.note_raw_ms_sum).max(0.0),
        note_summary_segments: b
            .note_summary_segments
            .saturating_sub(a.note_summary_segments),
        note_candidates: b.note_candidates.saturating_sub(a.note_candidates),
        note_emitted: b.note_emitted.saturating_sub(a.note_emitted),
        folded_ms_sum: (b.folded_ms_sum - a.folded_ms_sum).max(0.0),
        automation_ms_sum: (b.automation_ms_sum - a.automation_ms_sum).max(0.0),
    }
}

pub(crate) fn wait_gpu(device: &wgpu::Device) {
    if !env_bool("YIN_BENCH_NO_GPU_WAIT") {
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
    }
}

struct PrDriver {
    renderer: InstanceRenderer,
    ctx: RenderContext,
    state: ProgressiveState,
    viewport: (u32, u32),
}

impl PrDriver {
    fn new(
        wgpu_state: &Arc<eframe::egui_wgpu::RenderState>,
        renderer: InstanceRenderer,
        viewport: (u32, u32),
    ) -> Self {
        let ctx = RenderContext::from_render_state(Arc::clone(wgpu_state), viewport.0, viewport.1);
        Self {
            renderer,
            ctx,
            state: ProgressiveState::default(),
            viewport,
        }
    }

    fn frame(&mut self, uniforms: &Uniforms, _budget: &mut SharedFrameBudget) -> bool {
        self.renderer.upload_uniforms(*uniforms);
        let out = self.state.frame(FrameRequest {
            render_ctx: &mut self.ctx,
            renderer: &mut self.renderer,
            uniforms,
            content_sig: 1,
            data_sig: 1,
            style_sig: 1,
            doc_id: 1,
            dirty_ranges: None,
            requested_physical: self.viewport,
            lod_enabled: false,
            selected_has_notes: false,
        });
        out.repaint
    }

    /// 预热到静止精确状态（生产初始渐进补齐有预算跨帧过程，不计入测量窗口）。
    fn prewarm(
        &mut self,
        uniforms: &Uniforms,
        budget: &mut SharedFrameBudget,
        device: &wgpu::Device,
    ) {
        let mut stable = 0u32;
        for _ in 0..600 {
            budget.begin_frame();
            let repaint = self.frame(uniforms, budget);
            wait_gpu(device);
            if repaint {
                stable = 0;
            } else {
                stable += 1;
                if stable >= 2 {
                    break;
                }
            }
        }
    }

    fn snapshot(&self) -> ProgressivePerfSnapshot {
        self.state.perf_snapshot()
    }

    fn reset_perf_window(&mut self) {
        self.state.reset_perf_window();
    }
}

struct ArDriver {
    renderer: InstanceRenderer,
    ctx: RenderContext,
    scheduler: ArrScheduler,
    viewport: (u32, u32),
    last_layer_key: Option<u64>,
    colors: Vec<[f32; 4]>,
}

impl ArDriver {
    fn new(
        wgpu_state: &Arc<eframe::egui_wgpu::RenderState>,
        renderer: InstanceRenderer,
        viewport: (u32, u32),
    ) -> Self {
        let ctx = RenderContext::from_render_state(Arc::clone(wgpu_state), viewport.0, viewport.1);
        Self {
            renderer,
            ctx,
            scheduler: ArrScheduler::default(),
            viewport,
            last_layer_key: None,
            colors: Vec::new(),
        }
    }

    fn prepare_layer(
        &mut self,
        model: &YinModel,
        view: &ArrangementView,
        w: f32,
        h: f32,
        stats: &mut Stats,
    ) -> ArrPrepSample {
        let total_start = Instant::now();
        let (win_lo, win_hi) = yinhe_wgpu::plan_arr_window(view, w);
        let (trk_first, trk_last) = view.visible_track_range(h, model.tracks.len());
        let key = yinhe_wgpu::layer_cache_key(&[
            win_lo.to_bits(),
            win_hi.to_bits(),
            trk_first as u64,
            trk_last as u64,
            view.base.pixels_per_tick.to_bits(),
        ])
        .max(1);
        let mut prep = if self.last_layer_key == Some(key) {
            ArrPrepSample::default()
        } else {
            let visible = vec![true; model.tracks.len()];
            let hidden = yinhe_types::HiddenNotes::default();
            let mut build = yinhe_wgpu::ArrNoteBuildStats::default();
            let mut build_ms = 0.0;
            let rebuilt = self.renderer.upload_note_layer(0, key, |out| {
                let t = Instant::now();
                build = yinhe_wgpu::build_arr_notes_culled_in_window_timed(
                    out,
                    model,
                    view,
                    win_lo,
                    win_hi,
                    (trk_first, trk_last),
                    &visible,
                    &hidden,
                );
                build_ms = t.elapsed().as_secs_f64() * 1000.0;
            });
            assert!(rebuilt, "new cache key should rebuild AR note layer");
            self.last_layer_key = Some(key);
            stats.note_layer_rebuilds += 1;
            stats.note_layer_build_ms += build_ms;
            ArrPrepSample {
                note_rebuilt: true,
                note_total_ms: total_start.elapsed().as_secs_f64() * 1000.0,
                note_build_ms: build_ms,
                note_summary_ms: build.summary_ms,
                note_raw_ms: build.raw_ms,
                note_summary_segments: build.summary_segments,
                note_candidates: build.raw_candidates,
                note_emitted: build.emitted,
                folded_ms: 0.0,
                automation_ms: 0.0,
            }
        };
        let (folded_ms, automation_ms) = self.prepare_automation_bench(model, view, w, h);
        prep.folded_ms = folded_ms;
        prep.automation_ms = automation_ms;
        prep
    }

    /// 近似生产 AR 可见 lane 的自动化层准备耗时：只收集可见轨道行 + Master
    /// 折叠 Tempo 预览；与生产一致用稳定身份复用世界坐标快照。
    fn prepare_automation_bench(
        &mut self,
        model: &YinModel,
        view: &ArrangementView,
        w: f32,
        h: f32,
    ) -> (f64, f64) {
        let t_lanes = Instant::now();
        if self.colors.is_empty() {
            self.colors = track_colors(model);
        }
        let scroll_y = view.base.scroll_y as f32;
        let (trk_first, trk_last) = view.visible_track_range(h, model.tracks.len());
        let mut lanes: Vec<yinhe_wgpu::ArrAutomationLane<'_>> = Vec::new();
        for (track, _) in model
            .tracks
            .iter()
            .enumerate()
            .take(trk_last.min(model.tracks.len()))
            .skip(trk_first)
        {
            let y_top = track as f32 * LANE_HEIGHT - scroll_y;
            if y_top >= h || y_top + LANE_HEIGHT <= 0.0 {
                continue;
            }
            for lane in &model.tracks[track].automation_lanes {
                lanes.push(yinhe_wgpu::ArrAutomationLane {
                    lane,
                    y_top,
                    height: LANE_HEIGHT,
                    max_val: crate::arrange::am_lanes::lane_max_val(lane),
                    selection: yinhe_types::AnchorSelection::None,
                    skip_ticks: &[],
                    show_anchors: false,
                    translucent: false,
                });
            }
        }
        let y_top = -scroll_y;
        if trk_first == 0
            && y_top < h
            && y_top + LANE_HEIGHT > 0.0
            && model
                .tracks
                .first()
                .is_some_and(|t| t.kind == yinhe_core::TrackKind::Master)
            && !model.conductor.tempo.events.is_empty()
        {
            lanes.push(yinhe_wgpu::ArrAutomationLane {
                lane: &model.conductor.tempo,
                y_top,
                height: LANE_HEIGHT,
                max_val: crate::arrange::am_lanes::lane_max_val(&model.conductor.tempo),
                selection: yinhe_types::AnchorSelection::None,
                skip_ticks: &[],
                show_anchors: false,
                translucent: true,
            });
        }
        let folded_ms = t_lanes.elapsed().as_secs_f64() * 1000.0;
        let visible = vec![true; model.tracks.len()];
        let am_key = yinhe_wgpu::layer_cache_key(&[
            model as *const YinModel as usize as u64,
            trk_first as u64,
            trk_last as u64,
        ]);
        let colors = std::mem::take(&mut self.colors);
        let t0 = Instant::now();
        yinhe_wgpu::prepare_arr_automation(
            &mut self.renderer,
            w,
            h,
            &view.base,
            &lanes,
            &visible,
            &colors,
            false,
            yinhe_wgpu::ANCHOR_SCALE_DESKTOP,
            None,
            am_key,
        );
        let automation_ms = t0.elapsed().as_secs_f64() * 1000.0;
        self.colors = colors;
        (folded_ms, automation_ms)
    }

    fn frame(&mut self, uniforms: &Uniforms, budget: &mut SharedFrameBudget, prep: ArrPrepSample) {
        let _ = self.scheduler.frame(ArrFrameRequest {
            render_ctx: &mut self.ctx,
            renderer: &mut self.renderer,
            uniforms,
            content_sig: 1,
            data_sig: 1,
            force_redraw: false,
            prep,
            requested_physical: self.viewport,
            paint_budget: budget,
            note_request: None,
            repaint_ctx: None,
        });
    }

    fn snapshot(&self) -> ArrPerfSnapshot {
        self.scheduler.perf_snapshot()
    }
}

#[allow(clippy::too_many_arguments)]
fn run_scenario(
    scene: &Scene,
    wgpu_state: &Arc<eframe::egui_wgpu::RenderState>,
    pr_shared: &mut Option<InstanceRenderer>,
    ar_shared: &mut Option<InstanceRenderer>,
    name: &str,
    use_pr: bool,
    use_ar: bool,
    playback: bool,
    frames: usize,
) {
    let device = wgpu_state.device.clone();
    let queue = wgpu_state.queue.clone();
    let pr_vp = (scene.pr_w as u32, scene.pr_h as u32);
    let ar_vp = (scene.pr_w as u32, scene.ar_h as u32);
    let ppu = scene.ppu;
    let main_w = f64::from(scene.pr_w) - f64::from(PR_KW);
    let mut scroll_x = (scene.center_tick * ppu - main_w * 0.5).max(0.0);
    let delta_px = if playback {
        scene.ticks_per_frame * ppu
    } else {
        env_f64("YIN_BENCH_MANUAL_PX", 24.0)
    };
    let mut budget = SharedFrameBudget::default();
    let mut stats = Stats::default();

    let mut pr_driver = if use_pr {
        let renderer = pr_shared
            .take()
            .unwrap_or_else(|| setup_pr_renderer(&device, &queue, &scene.model));
        let mut driver = PrDriver::new(wgpu_state, renderer, pr_vp);
        let uniforms = make_pr_uniforms(&scene.model, scroll_x, ppu, scene.pr_w, scene.pr_h);
        driver.prewarm(&uniforms, &mut budget, &device);
        Some(driver)
    } else {
        None
    };

    let mut ar_view = ArrangementView::with_base(TimelineViewBase {
        pixels_per_tick: ppu,
        scroll_x,
        scroll_y: 0.0,
        left_panel_width: AR_LEFT_PANEL,
        dirty: true,
        track_panel_row_height: LANE_HEIGHT,
        track_panel_scroll_y: 0.0,
        follow_target: None,
        follow_anim_start: 0.0,
        follow_anim_elapsed: 0.0,
    });
    let mut ar_driver = if use_ar {
        let renderer = ar_shared
            .take()
            .unwrap_or_else(|| setup_ar_renderer(&device, &queue, &scene.model));
        let mut driver = ArDriver::new(wgpu_state, renderer, ar_vp);
        let prep = driver.prepare_layer(&scene.model, &ar_view, scene.pr_w, scene.ar_h, &mut stats);
        let uniforms = make_ar_uniforms(&scene.model, &ar_view, scene.pr_w, scene.ar_h);
        budget.begin_frame();
        driver.frame(&uniforms, &mut budget, prep);
        Some(driver)
    } else {
        None
    };
    let _ = device.poll(wgpu::PollType::wait_indefinitely());

    let warmup = 2usize.min(frames.saturating_sub(1));
    let mut deadline = Instant::now();
    let mut record_started: Option<Instant> = None;
    let mut pr_start = ProgressivePerfSnapshot::default();
    let mut ar_start = ArrPerfSnapshot::default();
    for frame_idx in 0..(warmup + frames) {
        let now = Instant::now();
        if now < deadline {
            std::thread::sleep(deadline - now);
        }
        if frame_idx == warmup {
            record_started = Some(Instant::now());
            if let Some(pr) = pr_driver.as_mut() {
                pr.reset_perf_window();
            }
            pr_start = pr_driver.as_ref().map(|d| d.snapshot()).unwrap_or_default();
            ar_start = ar_driver.as_ref().map(|d| d.snapshot()).unwrap_or_default();
        }
        let frame_start = Instant::now();
        deadline += Duration::from_nanos(16_667_000);
        budget.begin_frame();
        scroll_x += delta_px;
        if let Some(pr) = pr_driver.as_mut() {
            let uniforms = make_pr_uniforms(&scene.model, scroll_x, ppu, scene.pr_w, scene.pr_h);
            let _ = pr.frame(&uniforms, &mut budget);
        }
        if let Some(ar) = ar_driver.as_mut() {
            ar_view.base.scroll_x = scroll_x;
            let prep = ar.prepare_layer(&scene.model, &ar_view, scene.pr_w, scene.ar_h, &mut stats);
            let uniforms = make_ar_uniforms(&scene.model, &ar_view, scene.pr_w, scene.ar_h);
            ar.frame(&uniforms, &mut budget, prep);
        }
        wait_gpu(&device);
        let work_ms = frame_start.elapsed().as_secs_f64() * 1000.0;
        if frame_idx >= warmup {
            let vsync_gap = if work_ms > FRAME_MS {
                (work_ms / FRAME_MS).ceil() * FRAME_MS
            } else {
                FRAME_MS
            };
            stats.gaps_ms.push(vsync_gap);
            stats.work_ms_sum += work_ms;
            if work_ms > 16.667 {
                stats.over_16 += 1;
            }
            if work_ms > 33.333 {
                stats.over_33 += 1;
            }
            stats.frames += 1;
        }
    }
    stats.elapsed_s = record_started
        .map(|t| t.elapsed().as_secs_f64())
        .unwrap_or(0.0);

    let pr_end = pr_driver.as_ref().map(|d| d.snapshot()).unwrap_or_default();
    let ar_end = ar_driver.as_ref().map(|d| d.snapshot()).unwrap_or_default();
    stats.print(
        name,
        scene.visible_notes_est,
        diff_progressive(pr_start, pr_end),
        diff_arr(ar_start, ar_end),
    );

    if let Some(d) = pr_driver.take() {
        *pr_shared = Some(d.renderer);
    }
    if let Some(d) = ar_driver.take() {
        *ar_shared = Some(d.renderer);
    }
}

/// 强制小块预算下的横向平移/停止/反向/缩放后立即平移场景。
/// 用于稳定触发横向增量切片与缩放分带替换，并输出新诊断指标。
#[allow(clippy::too_many_arguments)]
fn run_forced_pr_scenario(
    scene: &Scene,
    wgpu_state: &Arc<eframe::egui_wgpu::RenderState>,
    pr_shared: &mut Option<InstanceRenderer>,
    name: &str,
    forced_chunks: u64,
    frames: usize,
    with_zoom: bool,
) {
    let device = wgpu_state.device.clone();
    let queue = wgpu_state.queue.clone();
    let pr_vp = (scene.pr_w as u32, scene.pr_h as u32);
    let ppu0 = scene.ppu;
    let main_w = f64::from(scene.pr_w) - f64::from(PR_KW);
    let base_scroll = (scene.center_tick * ppu0 - main_w * 0.5).max(0.0);
    let mut driver = {
        let renderer = pr_shared
            .take()
            .unwrap_or_else(|| setup_pr_renderer(&device, &queue, &scene.model));
        let mut driver = PrDriver::new(wgpu_state, renderer, pr_vp);
        let mut budget = SharedFrameBudget::default();
        let uniforms = make_pr_uniforms(&scene.model, base_scroll, ppu0, scene.pr_w, scene.pr_h);
        driver.prewarm(&uniforms, &mut budget, &device);
        driver
    };
    driver.state.force_chunk_budget(forced_chunks);

    let mut budget = SharedFrameBudget::default();
    let mut stats = Stats::default();
    let mut scroll_x = base_scroll;
    let mut ppu = ppu0;
    // 1/8/32px 移动、停稳帧、左右反向；每 37 帧做一次横向缩放并在下一帧立刻平移。
    let cycle = [1.0f64, 8.0, 32.0, 0.0, 0.0, -32.0, -8.0, -1.0];
    let warmup = 2usize.min(frames.saturating_sub(1));
    let mut deadline = Instant::now();
    let mut record_started: Option<Instant> = None;
    let mut pr_start = ProgressivePerfSnapshot::default();
    for frame_idx in 0..(warmup + frames) {
        let now = Instant::now();
        if now < deadline {
            std::thread::sleep(deadline - now);
        }
        if frame_idx == warmup {
            record_started = Some(Instant::now());
            driver.reset_perf_window();
            pr_start = driver.snapshot();
        }
        let frame_start = Instant::now();
        deadline += Duration::from_nanos(16_667_000);
        let step = cycle[frame_idx % cycle.len()];
        if with_zoom && frame_idx % 37 == 35 {
            // 横向缩放并保持视口中心附近内容；下一帧立刻按新 ppu 平移。
            ppu *= 1.06;
        } else if with_zoom && frame_idx % 37 == 36 {
            // 缩放后立即平移，保证不等待缩放音高带收敛。
            scroll_x += 8.0 / ppu;
        } else {
            scroll_x += step;
        }
        budget.begin_frame();
        let uniforms = make_pr_uniforms(&scene.model, scroll_x, ppu, scene.pr_w, scene.pr_h);
        let _ = driver.frame(&uniforms, &mut budget);
        wait_gpu(&device);
        let work_ms = frame_start.elapsed().as_secs_f64() * 1000.0;
        if frame_idx >= warmup {
            let vsync_gap = if work_ms > FRAME_MS {
                (work_ms / FRAME_MS).ceil() * FRAME_MS
            } else {
                FRAME_MS
            };
            stats.gaps_ms.push(vsync_gap);
            stats.work_ms_sum += work_ms;
            if work_ms > 16.667 {
                stats.over_16 += 1;
            }
            if work_ms > 33.333 {
                stats.over_33 += 1;
            }
            stats.frames += 1;
        }
    }
    stats.elapsed_s = record_started
        .map(|t| t.elapsed().as_secs_f64())
        .unwrap_or(0.0);
    let pr_end = driver.snapshot();
    stats.print(
        name,
        scene.visible_notes_est,
        diff_progressive(pr_start, pr_end),
        ArDiff::default(),
    );
    *pr_shared = Some(driver.renderer);
}

fn count_note_starts_between(model: &YinModel, lo: u32, hi: u32) -> usize {
    if hi <= lo {
        return 0;
    }
    (0..KEY_COUNT)
        .map(|idx| {
            let bucket = &model.notes[idx];
            bucket
                .count_before_tick(hi)
                .saturating_sub(bucket.count_before_tick(lo))
        })
        .sum()
}

/// 扫描全曲均匀候选窗口，找音符起点最少且非空的稀疏段中心。
fn find_sparse_center(scene: &Scene) -> (usize, f64) {
    let visible_span = (f64::from(scene.pr_w) - f64::from(PR_KW)).max(1.0) / scene.ppu;
    let total = scene.model.tick_length.max(1) as f64;
    let mut best: Option<(usize, f64)> = None;
    for i in 0..256u32 {
        let center = total * (f64::from(i) + 0.5) / 256.0;
        let lo = (center - visible_span * 0.5).max(0.0) as u32;
        let hi = (center + visible_span * 0.5).min(total) as u32;
        let count = count_note_starts_between(&scene.model, lo, hi);
        if count > 0 && best.is_none_or(|(prev, _)| count < prev) {
            best = Some((count, center));
        }
    }
    best.unwrap_or((scene.visible_notes_est, scene.center_tick))
}

fn settle_pr_lowload(
    driver: &mut PrDriver,
    uniforms: &Uniforms,
    budget: &mut SharedFrameBudget,
    device: &wgpu::Device,
    max_frames: u32,
) -> (u32, f64) {
    let start = Instant::now();
    let mut frames = 0u32;
    loop {
        budget.begin_frame();
        let repaint = driver.frame(uniforms, budget);
        wait_gpu(device);
        frames += 1;
        if !repaint || frames >= max_frames {
            break;
        }
    }
    (frames, start.elapsed().as_secs_f64() * 1000.0)
}

/// 真实 Broken World 低负载交互延迟场景：记录从输入（横移/缩放/反向）到
/// `repaint=false` 且 GPU 完成的 UI 帧数与墙钟延迟；密集段超预算时按实际
/// 跨帧收敛帧数报告，稀疏段预期一次调度完成。
fn run_pr_lowload_scenario(
    scene: &Scene,
    wgpu_state: &Arc<eframe::egui_wgpu::RenderState>,
    pr_shared: &mut Option<InstanceRenderer>,
    name: &str,
) {
    let device = wgpu_state.device.clone();
    let queue = wgpu_state.queue.clone();
    let pr_vp = (scene.pr_w as u32, scene.pr_h as u32);
    let ppu0 = scene.ppu;
    let main_w = f64::from(scene.pr_w) - f64::from(PR_KW);
    let base_scroll = (scene.center_tick * ppu0 - main_w * 0.5).max(0.0);
    let renderer = pr_shared
        .take()
        .unwrap_or_else(|| setup_pr_renderer(&device, &queue, &scene.model));
    let mut driver = PrDriver::new(wgpu_state, renderer, pr_vp);
    let mut budget = SharedFrameBudget::default();
    let base_uniforms = make_pr_uniforms(&scene.model, base_scroll, ppu0, scene.pr_w, scene.pr_h);
    driver.prewarm(&base_uniforms, &mut budget, &device);

    let measure = |driver: &mut PrDriver,
                   budget: &mut SharedFrameBudget,
                   label: &str,
                   scroll: f64,
                   ppu: f64| {
        let uniforms = make_pr_uniforms(&scene.model, scroll, ppu, scene.pr_w, scene.pr_h);
        let (frames, latency_ms) = settle_pr_lowload(driver, &uniforms, budget, &device, 4000);
        eprintln!("[bench-lowload] {name} case={label} frames={frames} latency_ms={latency_ms:.2}");
    };

    for px in [120.0f64, 600.0, 1200.0] {
        measure(
            &mut driver,
            &mut budget,
            &format!("pan_{px:.0}px"),
            base_scroll + px,
            ppu0,
        );
    }
    let zoom_scroll = base_scroll + 1200.0;
    for (idx, factor) in [1.05f64, 1.10, 0.95, 1.20].into_iter().enumerate() {
        measure(
            &mut driver,
            &mut budget,
            &format!("zoom_{idx}"),
            zoom_scroll,
            ppu0 * factor,
        );
    }
    measure(
        &mut driver,
        &mut budget,
        "reverse_right_600px",
        base_scroll + 600.0,
        ppu0,
    );
    measure(
        &mut driver,
        &mut budget,
        "reverse_left_600px",
        (base_scroll - 600.0).max(0.0),
        ppu0,
    );
    *pr_shared = Some(driver.renderer);
}

/// Broken World 44M 音符稀疏段/密集段低负载交互延迟基准（ignored）。
/// 可与 `YIN_BENCH_SCENARIOS=pr_lowload_sparse` 或 `pr_lowload_dense` 单独运行。
#[test]
#[ignore = "需要本地 Broken World 44M MIDI 与真实 GPU（release 运行，可能较长）"]
fn broken_world_low_load_bench() {
    let scene = load_scene();
    let Some(wgpu_state) = gpu_device() else {
        eprintln!("[bench] no wgpu adapter; skipped");
        return;
    };
    let filter = std::env::var("YIN_BENCH_SCENARIOS").unwrap_or_default();
    let want = |name: &str| filter.is_empty() || filter.split(',').any(|s| s == name);
    let mut pr_renderer: Option<InstanceRenderer> = None;
    if want("pr_lowload_dense") {
        run_pr_lowload_scenario(&scene, &wgpu_state, &mut pr_renderer, "pr_lowload_dense");
    }
    if want("pr_lowload_sparse") {
        let (sparse_count, sparse_tick) = find_sparse_center(&scene);
        eprintln!(
            "[bench] sparse center_tick={sparse_tick:.0} visible_note_starts={sparse_count} (dense center={:.0} visible≈{})",
            scene.center_tick, scene.visible_notes_est
        );
        let sparse = Scene {
            model: Arc::clone(&scene.model),
            center_tick: sparse_tick,
            ppu: scene.ppu,
            ticks_per_frame: scene.ticks_per_frame,
            visible_notes_est: sparse_count,
            pr_w: scene.pr_w,
            pr_h: scene.pr_h,
            ar_h: scene.ar_h,
        };
        run_pr_lowload_scenario(&sparse, &wgpu_state, &mut pr_renderer, "pr_lowload_sparse");
    }
}

#[test]
#[ignore = "需要本地 Broken World MIDI 与真实 GPU（release 运行）"]
fn broken_world_bench() {
    #[cfg(feature = "tracy")]
    let _tracy = tracy_client::Client::start();
    let scene = load_scene();
    let Some(wgpu_state) = gpu_device() else {
        eprintln!("[bench] no wgpu adapter; skipped");
        return;
    };
    let frames = env_usize("YIN_BENCH_FRAMES", 120);
    let filter = std::env::var("YIN_BENCH_SCENARIOS").unwrap_or_default();
    let want = |name: &str| filter.is_empty() || filter.split(',').any(|s| s == name);
    let mut pr_renderer: Option<InstanceRenderer> = None;
    let mut ar_renderer: Option<InstanceRenderer> = None;
    if want("pr_playback") {
        run_scenario(
            &scene,
            &wgpu_state,
            &mut pr_renderer,
            &mut ar_renderer,
            "pr_playback",
            true,
            false,
            true,
            frames,
        );
    }
    if want("ar_playback") {
        run_scenario(
            &scene,
            &wgpu_state,
            &mut pr_renderer,
            &mut ar_renderer,
            "ar_playback",
            false,
            true,
            true,
            frames,
        );
    }
    if want("ar_pr_playback") {
        run_scenario(
            &scene,
            &wgpu_state,
            &mut pr_renderer,
            &mut ar_renderer,
            "ar_pr_playback",
            true,
            true,
            true,
            frames,
        );
    }
    if want("ar_pr_paused_manual_scroll") {
        run_scenario(
            &scene,
            &wgpu_state,
            &mut pr_renderer,
            &mut ar_renderer,
            "ar_pr_paused_manual_scroll",
            true,
            true,
            false,
            frames,
        );
    }
    if want("ar_pr_audio_off_follow") {
        run_scenario(
            &scene,
            &wgpu_state,
            &mut pr_renderer,
            &mut ar_renderer,
            "ar_pr_audio_off_follow",
            true,
            true,
            true,
            frames,
        );
    }
    for chunks in [1u64, 4, 16] {
        let name = format!("pr_pan_forced_{chunks}");
        if want(&name) {
            run_forced_pr_scenario(
                &scene,
                &wgpu_state,
                &mut pr_renderer,
                &name,
                chunks,
                frames,
                false,
            );
        }
    }
    if want("pr_zoom_then_pan_forced") {
        run_forced_pr_scenario(
            &scene,
            &wgpu_state,
            &mut pr_renderer,
            "pr_zoom_then_pan_forced",
            env_usize("YIN_BENCH_FORCE_CHUNKS", 4) as u64,
            frames,
            true,
        );
    }
}

/// 真实大型 Raw 工程（44M 音符、关闭 LOD）的编辑/Undo/Redo/滚动/翻页
/// Tracy 基线。headless 驱动生产 ProgressiveState + GPU 上传；不是完整桌面
/// UI 输入会话，但覆盖 PR::Upload/PartialRefresh/DrawRects/Frame 与 Edit::Undo。
struct RawUndoDriver {
    pr: PrDriver,
    doc: yinhe_editor_core::Document,
    sync: crate::piano_view::gpu_upload::UploadSyncState,
    tv: Vec<bool>,
    hidden: yinhe_types::HiddenNotes,
    tv_hash: u64,
    hidden_hash: u64,
    style_sig: u64,
}

impl RawUndoDriver {
    fn new(
        wgpu_state: &Arc<eframe::egui_wgpu::RenderState>,
        mut renderer: InstanceRenderer,
        viewport: (u32, u32),
        model: Arc<YinModel>,
    ) -> Self {
        let tv = vec![true; model.tracks.len()];
        let hidden = yinhe_types::HiddenNotes::default();
        let tv_hash = yinhe_wgpu::hash_bools(&tv);
        let hidden_hash = yinhe_wgpu::hash_hidden(&hidden);
        let sync = crate::piano_view::gpu_upload::UploadSyncState {
            mask_tv_hash: tv_hash,
            done_key: yinhe_wgpu::NoteBufferKey::from_hashes(0, tv_hash, hidden_hash).value(),
            done_revision: 0,
            done_hidden_hash: hidden_hash,
            done_hidden_keys: [0u64; KEY_COUNT / 64],
            done_region_revisions: model.region_revisions,
            done_hidden_entries: Some(std::sync::Arc::from([])),
            uploaded_tracks: vec![true; model.tracks.len()],
        };
        let mut doc = yinhe_editor_core::Document::empty();
        doc.data.model = Arc::clone(&model);
        renderer.upload_track_colors(&track_colors(&model));
        renderer.upload_track_mask(&tv);
        Self {
            pr: PrDriver::new(wgpu_state, renderer, viewport),
            doc,
            sync,
            tv,
            hidden,
            tv_hash,
            hidden_hash,
            style_sig: 0x5A17_0001,
        }
    }

    fn signatures(&self) -> (u64, u64) {
        let note_sig = yinhe_core::note_geometry_signature(
            &self.doc.data.model.note_revisions,
            Some(&self.doc.data.model.region_revisions),
        );
        let mut data = crate::piano_view::progressive::ContentSignature::new();
        data.u64(1);
        data.u64(note_sig);
        data.u64(self.tv_hash);
        data.u64(self.hidden_hash);
        data.bool(false);
        let data_sig = data.finish();
        let mut content = crate::piano_view::progressive::ContentSignature::new();
        content.u64(data_sig);
        content.u64(self.style_sig);
        (data_sig, content.finish())
    }

    fn frame(&mut self, device: &wgpu::Device, uniforms: &Uniforms) -> bool {
        let (data_sig, content_sig) = self.signatures();
        let outcome = {
            #[cfg(feature = "tracy")]
            let _upload_span = tracy_client::span!("PR::Upload");
            crate::piano_view::gpu_upload::upload(crate::piano_view::gpu_upload::GpuUploadState {
                pianoroll: &mut self.pr.renderer,
                midi: Some(self.doc.data.model.as_ref()),
                revision: self.doc.data.revision,
                note_revisions: &self.doc.data.model.note_revisions,
                lod_enabled: false,
                track_visible: &self.tv,
                track_selected: &HashSet::new(),
                hidden_notes: &self.hidden,
                tv_hash: self.tv_hash,
                hidden_hash: self.hidden_hash,
                sync: &mut self.sync,
                cancel: None,
                pending_note_deltas: Some(&mut self.doc.data.pending_gpu_note_deltas),
            })
        };
        let dirty = if outcome.partial_eligible {
            Some(outcome.note_edits.as_slice())
        } else {
            None
        };
        self.pr.renderer.upload_uniforms(*uniforms);
        let out = self.pr.state.frame(FrameRequest {
            render_ctx: &mut self.pr.ctx,
            renderer: &mut self.pr.renderer,
            uniforms,
            content_sig,
            data_sig,
            style_sig: self.style_sig,
            doc_id: 1,
            dirty_ranges: dirty,
            requested_physical: self.pr.viewport,
            lod_enabled: false,
            selected_has_notes: false,
        });
        wait_gpu(device);
        out.repaint
    }

    fn settle(&mut self, device: &wgpu::Device, uniforms: &Uniforms) -> usize {
        let mut stable = 0usize;
        for frame in 1..=600 {
            let repaint = self.frame(device, uniforms);
            if repaint {
                stable = 0;
            } else {
                stable += 1;
                if stable >= 3 {
                    return frame;
                }
            }
        }
        600
    }
}

fn raw_undo_scroll_bench_impl() {
    #[cfg(feature = "tracy")]
    let _tracy = tracy_client::Client::start();
    let scene = load_scene();
    let Some(wgpu_state) = gpu_device() else {
        eprintln!("[bench] no wgpu adapter; skipped");
        return;
    };
    let device = wgpu_state.device.clone();
    let queue = wgpu_state.queue.clone();
    let renderer = setup_pr_renderer(&device, &queue, &scene.model);
    let vp = (scene.pr_w as u32, scene.pr_h as u32);
    let ppu = scene.ppu;
    let main_w = f64::from(scene.pr_w) - f64::from(PR_KW);
    let mut scroll_x = (scene.center_tick * ppu - main_w * 0.5).max(0.0);
    let mut bench = RawUndoDriver::new(&wgpu_state, renderer, vp, Arc::clone(&scene.model));
    let mut uniforms =
        make_pr_uniforms(&bench.doc.data.model, scroll_x, ppu, scene.pr_w, scene.pr_h);
    let settle_frames = bench.settle(&device, &uniforms);
    let start = bench.pr.state.perf_snapshot();
    let partial_before = bench.pr.state.partial_refresh_stats();

    // 选当前视口内一个音符做单音符 gate 编辑。
    let tick_lo = (scroll_x / ppu).floor().max(0.0) as u32;
    let tick_hi = ((scroll_x + main_w) / ppu).ceil().max(0.0) as u32;
    let mut picked: Option<(u8, yinhe_types::Note)> = None;
    'pick: for key_idx in 32..96usize {
        let key = key_idx as u8;
        if let Some(note) = bench.doc.data.model.notes[key_idx]
            .range(tick_lo, tick_hi)
            .next()
            .copied()
        {
            picked = Some((key, note));
            break 'pick;
        }
    }
    let Some((edit_key, edit_note)) = picked else {
        eprintln!("[bench] no visible note at center");
        return;
    };
    let mut phase_ms: Vec<(&str, f64, usize)> = Vec::new();
    let mut run_frames = |bench: &mut RawUndoDriver,
                          uniforms: &mut Uniforms,
                          scroll_x: &mut f64,
                          frames: usize,
                          step_px: f64,
                          name: &'static str| {
        let t = Instant::now();
        for _ in 0..frames {
            let deadline = Instant::now() + Duration::from_millis(16);
            *scroll_x += step_px;
            *uniforms = make_pr_uniforms(
                &bench.doc.data.model,
                *scroll_x,
                ppu,
                scene.pr_w,
                scene.pr_h,
            );
            bench.frame(&device, uniforms);
            let now = Instant::now();
            if deadline > now {
                std::thread::sleep(deadline - now);
            }
        }
        phase_ms.push((
            name,
            t.elapsed().as_secs_f64() * 1000.0 / frames as f64,
            frames,
        ));
    };

    // Edit -> frames
    let before = bench.doc.capture_snapshot();
    let new_end = edit_note.end_tick.saturating_add(20);
    if let Some(action) = bench.doc.set_note_end_tick(
        edit_key,
        edit_note.start_tick,
        edit_note.track,
        edit_note.id,
        new_end,
    ) {
        bench.doc.push_undo(action, "bench end", before);
    }
    run_frames(&mut bench, &mut uniforms, &mut scroll_x, 8, 0.0, "edit");
    // Undo -> frames
    bench.doc.undo_with_sync();
    run_frames(&mut bench, &mut uniforms, &mut scroll_x, 8, 0.0, "undo");
    // Redo -> frames
    bench.doc.redo_with_sync();
    run_frames(&mut bench, &mut uniforms, &mut scroll_x, 8, 0.0, "redo");
    // Undo then scroll immediately -> frames
    bench.doc.undo_with_sync();
    run_frames(
        &mut bench,
        &mut uniforms,
        &mut scroll_x,
        24,
        24.0,
        "undo_scroll",
    );
    // Page jump (one viewport width) -> frames
    run_frames(
        &mut bench,
        &mut uniforms,
        &mut scroll_x,
        1,
        main_w,
        "page_jump",
    );
    run_frames(
        &mut bench,
        &mut uniforms,
        &mut scroll_x,
        8,
        0.0,
        "page_settle",
    );
    // Playback follow scroll -> frames
    let playback_px = scene.ticks_per_frame * ppu;
    run_frames(
        &mut bench,
        &mut uniforms,
        &mut scroll_x,
        24,
        playback_px,
        "playback_follow",
    );

    let end = bench.pr.state.perf_snapshot();
    let partial_after = bench.pr.state.partial_refresh_stats();
    eprintln!(
        "[bench][raw_undo_scroll] settle_frames={settle_frames} key={edit_key} note_id={} phases_ms=[{}] full_redraws={} tex_updates={} partial_refresh={}→{} rects={} chunks={} partial_skipped={}",
        edit_note.id,
        phase_ms
            .iter()
            .map(|(n, ms, frames)| format!("{n}:{ms:.2}ms×{frames}"))
            .collect::<Vec<_>>()
            .join(" "),
        end.full_redraws.saturating_sub(start.full_redraws),
        end.texture_updates.saturating_sub(start.texture_updates),
        partial_before.0,
        partial_after.0,
        partial_after.1.saturating_sub(partial_before.1),
        partial_after.2.saturating_sub(partial_before.2),
        partial_after.3.saturating_sub(partial_before.3),
    );
}

#[test]
#[ignore = "需要本地 Broken World MIDI 与真实 GPU（release 运行，可能较长）"]
fn raw_undo_scroll_bench() {
    raw_undo_scroll_bench_impl();
}
