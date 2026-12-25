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
//! 口径：headless 直接驱动生产 `InstanceRenderer` / `RingState` / 条带渲染与
//! 共享预算；AR 保留 200px 左侧轨道标题面板（排除出有效音乐内容）；不含 egui
//! UI 构建与音频合成（即全部场景均为无音源渲染对照）。
//! 每帧等待 GPU 完成并以 16.667ms 节拍起帧；帧间隔按实测 CPU+GPU 工作耗时
//! 是否超过 60Hz/30Hz 呈现预算计算（超过则记为错过的垂直同步帧）。
//!
//! 指标口径：
//! - `cand/frame`：PR 条带 cull 派发的候选 chunk 容量（chunks×256）加 AR 条带
//!   每块处理的实例数；`repeat/frame`：PR 与上一帧重合的候选 chunk 容量加
//!   AR 同一帧多子块重复处理的实例数。
//! - `clamped_ratio`：请求的时间轴预取像素中被环容量截断的比例（逐帧实测）。
//! - `discarded`：因整帧预算/方案约束被拒绝的预取候选音符容量（逐帧实测）。
//! - `tex_updates`：发生真实音符/曲线纹理条带更新的帧数/秒。

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use yinhe_core::YinModel;
use yinhe_types::{ArrangementView, KEY_COUNT, NoteSource, TimelineViewBase};
use yinhe_wgpu::{InstanceRenderer, ProgressiveLayer, StripPiece, Uniforms};

use crate::paint_budget::{CanvasKind, SharedFrameBudget};
use crate::ring_canvas::{RingState, ring_dimensions};

const TARGET_VISIBLE_NOTES: usize = 689_725;
const FRAME_MS: f64 = 16.667;
const PR_KW: f32 = 60.0;
/// AR 左侧轨道标题面板宽度（非零，覆盖固定面板排除与左侧 Clamp 约束）。
const AR_LEFT_PANEL: f32 = 200.0;
const KEY_HEIGHT: f32 = 10.0;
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

struct Scene {
    model: Arc<YinModel>,
    center_tick: f64,
    ppu: f64,
    ticks_per_frame: f64,
    visible_notes_est: usize,
    pr_w: f32,
    pr_h: f32,
    ar_h: f32,
}

fn load_scene() -> Scene {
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

fn gpu_device() -> Option<(wgpu::Device, wgpu::Queue)> {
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
    pollster::block_on(adapter.request_device(&desc)).ok()
}

fn track_colors(model: &YinModel) -> Vec<[f32; 4]> {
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

fn make_ring_view(device: &wgpu::Device, w: u32, h: u32) -> wgpu::TextureView {
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("bench_ring"),
        size: wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: VIEWPORT_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    tex.create_view(&Default::default())
}

fn make_pr_uniforms(model: &YinModel, scroll_x: f64, ppu: f64, w: f32, h: f32) -> Uniforms {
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
    gpu_total_ms: f64,
    gpu_compute_ms: f64,
    gpu_render_ms: f64,
    gpu_valid: u64,
    gpu_attempts: u64,
    texture_update_frames: u64,
    frames: u64,
    candidate_notes: u64,
    piece_count: u64,
    elapsed_s: f64,
    note_layer_rebuilds: u64,
    note_layer_build_ms: f64,
    repeated_candidates: u64,
    discarded_notes: u64,
    prefetch_requested_px: u64,
    prefetch_clamped_px: u64,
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
    fn print(&self, name: &str, visible: usize) {
        let updates_per_s = if self.elapsed_s > 0.0 {
            self.texture_update_frames as f64 / self.elapsed_s
        } else {
            0.0
        };
        let ts_valid = if self.gpu_attempts > 0 {
            self.gpu_valid as f64 / self.gpu_attempts as f64
        } else {
            0.0
        };
        let avg = |v: f64| {
            if self.gpu_valid > 0 {
                v / self.gpu_valid as f64
            } else {
                0.0
            }
        };
        let cand = if self.frames > 0 {
            self.candidate_notes as f64 / self.frames as f64
        } else {
            0.0
        };
        let repeated = if self.frames > 0 {
            self.repeated_candidates as f64 / self.frames as f64
        } else {
            0.0
        };
        let repeat_ratio = if cand > 0.0 {
            repeated / cand * 100.0
        } else {
            0.0
        };
        let clamped_ratio = if self.prefetch_requested_px > 0 {
            self.prefetch_clamped_px as f64 / self.prefetch_requested_px as f64
        } else {
            0.0
        };
        let work_avg = if self.frames > 0 {
            self.work_ms_sum / self.frames as f64
        } else {
            0.0
        };
        println!(
            "[bench][{name}] frames={} gap_ms[p50={:.2} p95={:.2} p99={:.2}] >16.67={:.1}% >33.33={:.1}% work_avg={:.2}ms | gpu_total_avg={:.2}ms compute_avg={:.2}ms render_avg={:.2}ms ts_valid={:.1}% | tex_updates={:.1}/s ({:.2}/frame) pieces={} | clamped_ratio={:.3} discarded={} | cand/frame={:.0} repeat/frame={:.0} ({:.1}%) visible_notes={visible} | note_layer_rebuilds={} build_avg={:.2}ms | elapsed={:.2}s",
            self.frames,
            self.percentile(0.50),
            self.percentile(0.95),
            self.percentile(0.99),
            self.ratio(self.over_16) * 100.0,
            self.ratio(self.over_33) * 100.0,
            work_avg,
            avg(self.gpu_total_ms),
            avg(self.gpu_compute_ms),
            avg(self.gpu_render_ms),
            ts_valid * 100.0,
            updates_per_s,
            self.ratio(self.texture_update_frames),
            self.piece_count,
            clamped_ratio,
            self.discarded_notes,
            cand,
            repeated,
            repeat_ratio,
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

fn poll_timing(
    renderer: &mut InstanceRenderer,
    device: &wgpu::Device,
    stats: &mut Stats,
) -> Option<yinhe_wgpu::GpuPassTiming> {
    for _ in 0..6 {
        match renderer.poll_gpu_timing() {
            yinhe_wgpu::GpuTimingPoll::Ready(t) => {
                stats.gpu_attempts += 1;
                stats.gpu_valid += 1;
                stats.gpu_total_ms += t.total_ms;
                stats.gpu_compute_ms += t.compute_ms;
                stats.gpu_render_ms += t.render_ms;
                return Some(t);
            }
            yinhe_wgpu::GpuTimingPoll::Invalid => {
                stats.gpu_attempts += 1;
                return None;
            }
            yinhe_wgpu::GpuTimingPoll::Pending => {
                let _ = device.poll(wgpu::PollType::wait_indefinitely());
            }
            yinhe_wgpu::GpuTimingPoll::Idle => return None,
        }
    }
    stats.gpu_attempts += 1;
    None
}

fn wait_gpu(device: &wgpu::Device) {
    if !env_bool("YIN_BENCH_NO_GPU_WAIT") {
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
    }
}

#[derive(Default)]
struct FrameOutcome {
    updated: bool,
    candidates: u64,
    pieces: u64,
    timed: bool,
    chunks: u64,
    repeated_candidates: u64,
    discarded_notes: u64,
    prefetch_requested_px: u64,
    prefetch_clamped_px: u64,
}

struct GroupPlanData {
    dispatch_uniforms: Uniforms,
    segments: Vec<yinhe_wgpu::KeyChunkRange>,
    pieces: Vec<StripPiece>,
}

struct PlanData {
    groups: Vec<GroupPlanData>,
    total_chunks: u64,
    chunk_set: HashSet<(u8, u32)>,
}

fn build_plan_data(
    plan: &crate::ring_canvas::RingPanPlan,
    renderer: &InstanceRenderer,
    layer: ProgressiveLayer,
) -> PlanData {
    let mut groups = Vec::with_capacity(plan.groups.len());
    let mut total_chunks = 0u64;
    let mut chunk_set = HashSet::new();
    for group in &plan.groups {
        let work = renderer.progressive_visible_work_for(layer, &group.dispatch_uniforms);
        total_chunks = total_chunks.saturating_add(work.total_chunks);
        let mut cursor = yinhe_wgpu::ProgressiveCursor::default();
        let segments = work.next_batch(&mut cursor, u64::MAX);
        for seg in &segments {
            for idx in seg.c_lo..seg.c_lo.saturating_add(seg.chunks) {
                chunk_set.insert((seg.key, idx));
            }
        }
        groups.push(GroupPlanData {
            dispatch_uniforms: group.dispatch_uniforms,
            segments,
            pieces: group
                .pieces
                .iter()
                .map(|p| (p.physical, p.virtual_uniforms))
                .collect(),
        });
    }
    PlanData {
        groups,
        total_chunks,
        chunk_set,
    }
}

struct PrDriver {
    renderer: InstanceRenderer,
    ring: RingState,
    ring_view: wgpu::TextureView,
    ring_size: (u32, u32),
    viewport: (u32, u32),
    prev_chunk_set: HashSet<(u8, u32)>,
}

impl PrDriver {
    fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        mut renderer: InstanceRenderer,
        uniforms: &Uniforms,
        viewport: (u32, u32),
    ) -> Self {
        let ring_size = ring_dimensions(uniforms, viewport).expect("ring dims");
        let ring_view = make_ring_view(device, ring_size.0, ring_size.1);
        let mut ring = RingState::default();
        let mut enc = device.create_command_encoder(&Default::default());
        renderer.draw(&mut enc, &ring_view, viewport.0, viewport.1);
        queue.submit([enc.finish()]);
        renderer.notify_submitted();
        assert!(ring.seed(uniforms, viewport, ring_size));
        Self {
            renderer,
            ring,
            ring_view,
            ring_size,
            viewport,
            prev_chunk_set: HashSet::new(),
        }
    }

    fn frame(
        &mut self,
        uniforms: &Uniforms,
        budget: &mut SharedFrameBudget,
        ms_per_chunk: f64,
    ) -> FrameOutcome {
        let base = self
            .ring
            .pan_plan(uniforms, self.viewport, 0)
            .expect("PR pan plan");
        let mut out = FrameOutcome::default();
        let cap = if ms_per_chunk > 0.0 {
            budget.cap_chunks(CanvasKind::Pr, u64::MAX, ms_per_chunk)
        } else {
            u64::MAX
        };
        let base_data = build_plan_data(&base, &self.renderer, ProgressiveLayer::Raw);
        let mut chosen_plan = base;
        let mut chosen_data = base_data;
        let exposed = chosen_plan.exposed_time_px;
        if budget.has_headroom() && exposed > 0 {
            let max_pf = self.ring.max_prefetch_px(uniforms, self.viewport);
            let want = exposed.min(max_pf);
            if want > 0
                && let Some(pf_plan) = self.ring.pan_plan(uniforms, self.viewport, want)
            {
                out.prefetch_requested_px = u64::from(pf_plan.prefetch_requested_px);
                out.prefetch_clamped_px = u64::from(pf_plan.prefetch_clamped_px);
                let pf_data = build_plan_data(&pf_plan, &self.renderer, ProgressiveLayer::Raw);
                if pf_plan.groups.len() <= 2 && pf_data.total_chunks <= cap {
                    chosen_plan = pf_plan;
                    chosen_data = pf_data;
                } else {
                    out.discarded_notes = pf_data.total_chunks * 256;
                }
            }
        }
        out.candidates = chosen_data.total_chunks * 256;
        out.chunks = chosen_data.total_chunks;
        out.repeated_candidates = chosen_data
            .chunk_set
            .intersection(&self.prev_chunk_set)
            .count() as u64
            * 256;
        self.prev_chunk_set = chosen_data.chunk_set;

        if !chosen_plan.groups.is_empty() {
            for data in &chosen_data.groups {
                out.pieces += data.pieces.len() as u64;
                let ok = self.renderer.render_progressive_strip_group(
                    &self.ring_view,
                    self.ring_size,
                    ProgressiveLayer::Raw,
                    &data.dispatch_uniforms,
                    uniforms,
                    &data.segments,
                    &data.pieces,
                    yinhe_wgpu::ProgressivePhase::Both,
                );
                assert!(ok, "PR strip render failed");
            }
            out.updated = true;
            out.timed = self.renderer.last_submit_gpu_timed();
        }
        self.ring.commit_pan(chosen_plan);
        out
    }
}

struct ArDriver {
    renderer: InstanceRenderer,
    ring: RingState,
    ring_view: wgpu::TextureView,
    ring_size: (u32, u32),
    viewport: (u32, u32),
    last_layer_key: Option<u64>,
    layer_instances: usize,
}

impl ArDriver {
    fn new(
        device: &wgpu::Device,
        renderer: InstanceRenderer,
        uniforms: &Uniforms,
        viewport: (u32, u32),
    ) -> Self {
        let ring_size = ring_dimensions(uniforms, viewport).expect("ar ring dims");
        let ring_view = make_ring_view(device, ring_size.0, ring_size.1);
        Self {
            renderer,
            ring: RingState::default(),
            ring_view,
            ring_size,
            viewport,
            last_layer_key: None,
            layer_instances: 0,
        }
    }

    fn prepare_layer(
        &mut self,
        model: &YinModel,
        view: &ArrangementView,
        w: f32,
        h: f32,
        stats: &mut Stats,
    ) {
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
        if self.last_layer_key == Some(key) {
            return;
        }
        let t = Instant::now();
        let visible = vec![true; model.tracks.len()];
        let hidden = yinhe_types::HiddenNotes::default();
        let mut instances = Vec::new();
        yinhe_wgpu::build_arr_notes_culled_in_window(
            &mut instances,
            model,
            view,
            win_lo,
            win_hi,
            (trk_first, trk_last),
            &visible,
            &hidden,
        );
        let count = instances.len();
        self.renderer
            .upload_note_layer(0, key, |out| out.extend_from_slice(&instances));
        self.last_layer_key = Some(key);
        self.layer_instances = count;
        stats.note_layer_rebuilds += 1;
        stats.note_layer_build_ms += t.elapsed().as_secs_f64() * 1000.0;
    }

    fn seed_full(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, uniforms: &Uniforms) {
        self.renderer.upload_uniforms(*uniforms);
        let mut enc = device.create_command_encoder(&Default::default());
        self.renderer
            .draw(&mut enc, &self.ring_view, self.viewport.0, self.viewport.1);
        queue.submit([enc.finish()]);
        self.renderer.notify_submitted();
        self.ring.reset();
        assert!(self.ring.seed(uniforms, self.viewport, self.ring_size));
    }

    fn frame(&mut self, uniforms: &Uniforms, budget: &mut SharedFrameBudget) -> FrameOutcome {
        self.renderer.upload_uniforms(*uniforms);
        let base = self
            .ring
            .pan_plan(uniforms, self.viewport, 0)
            .expect("ar pan plan");
        let mut out = FrameOutcome::default();
        let mut chosen = base;
        let exposed = chosen.exposed_time_px;
        if budget.has_headroom() && exposed > 0 {
            let max_pf = self.ring.max_prefetch_px(uniforms, self.viewport);
            let want = exposed.min(max_pf);
            if want > 0
                && let Some(pf) = self.ring.pan_plan(uniforms, self.viewport, want)
            {
                out.prefetch_requested_px = u64::from(pf.prefetch_requested_px);
                out.prefetch_clamped_px = u64::from(pf.prefetch_clamped_px);
                chosen = pf;
            }
        }
        let pieces: Vec<StripPiece> = chosen
            .groups
            .iter()
            .flat_map(|g| g.pieces.iter())
            .map(|p| (p.physical, p.virtual_uniforms))
            .collect();
        let piece_count = pieces.len() as u64;
        out.pieces = piece_count;
        out.candidates = self.layer_instances as u64 * piece_count;
        out.repeated_candidates = self.layer_instances as u64 * piece_count.saturating_sub(1);
        out.chunks = 0;
        if !pieces.is_empty() {
            let ok = self.renderer.render_direct_strip_group(
                &self.ring_view,
                self.ring_size,
                uniforms,
                &pieces,
            );
            assert!(ok, "AR direct strip failed");
            out.timed = self.renderer.last_submit_gpu_timed();
            out.updated = true;
        }
        self.ring.commit_pan(chosen);
        out
    }
}

#[allow(clippy::too_many_arguments)]
fn run_scenario(
    scene: &Scene,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    pr_shared: &mut Option<InstanceRenderer>,
    ar_shared: &mut Option<InstanceRenderer>,
    name: &str,
    use_pr: bool,
    use_ar: bool,
    playback: bool,
    frames: usize,
) {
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
    let mut ms_per_chunk = 0.0f64;

    let mut pr_driver = if use_pr {
        let renderer = pr_shared
            .take()
            .unwrap_or_else(|| setup_pr_renderer(device, queue, &scene.model));
        let uniforms = make_pr_uniforms(&scene.model, scroll_x, ppu, scene.pr_w, scene.pr_h);
        Some(PrDriver::new(device, queue, renderer, &uniforms, pr_vp))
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
            .unwrap_or_else(|| setup_ar_renderer(device, queue, &scene.model));
        let uniforms = make_ar_uniforms(&scene.model, &ar_view, scene.pr_w, scene.ar_h);
        let mut driver = ArDriver::new(device, renderer, &uniforms, ar_vp);
        driver.prepare_layer(&scene.model, &ar_view, scene.pr_w, scene.ar_h, &mut stats);
        driver.seed_full(device, queue, &uniforms);
        Some(driver)
    } else {
        None
    };
    let _ = device.poll(wgpu::PollType::wait_indefinitely());

    let warmup = 2usize.min(frames.saturating_sub(1));
    let mut deadline = Instant::now();
    let mut record_started: Option<Instant> = None;
    for frame_idx in 0..(warmup + frames) {
        let now = Instant::now();
        if now < deadline {
            std::thread::sleep(deadline - now);
        }
        let frame_start = Instant::now();
        deadline += Duration::from_nanos(16_667_000);
        budget.begin_frame();
        scroll_x += delta_px;
        let mut updated = false;
        let mut candidates = 0u64;
        let mut pieces = 0u64;
        let mut pr_chunks = 0u64;
        let mut repeated = 0u64;
        let mut discarded = 0u64;
        let mut prefetch_requested = 0u64;
        let mut prefetch_clamped = 0u64;
        if let Some(pr) = pr_driver.as_mut() {
            let uniforms = make_pr_uniforms(&scene.model, scroll_x, ppu, scene.pr_w, scene.pr_h);
            let out = pr.frame(&uniforms, &mut budget, ms_per_chunk);
            updated |= out.updated;
            candidates += out.candidates;
            pieces += out.pieces;
            pr_chunks = out.chunks;
            repeated += out.repeated_candidates;
            discarded += out.discarded_notes;
            prefetch_requested += out.prefetch_requested_px;
            prefetch_clamped += out.prefetch_clamped_px;
        }
        if let Some(ar) = ar_driver.as_mut() {
            ar_view.base.scroll_x = scroll_x;
            ar.prepare_layer(&scene.model, &ar_view, scene.pr_w, scene.ar_h, &mut stats);
            let uniforms = make_ar_uniforms(&scene.model, &ar_view, scene.pr_w, scene.ar_h);
            let out = ar.frame(&uniforms, &mut budget);
            updated |= out.updated;
            candidates += out.candidates;
            pieces += out.pieces;
            repeated += out.repeated_candidates;
            discarded += out.discarded_notes;
            prefetch_requested += out.prefetch_requested_px;
            prefetch_clamped += out.prefetch_clamped_px;
        }
        wait_gpu(device);
        let work_ms = frame_start.elapsed().as_secs_f64() * 1000.0;
        if let Some(pr) = pr_driver.as_mut()
            && let Some(t) = poll_timing(&mut pr.renderer, device, &mut stats)
        {
            budget.record_gpu(CanvasKind::Pr, t.total_ms);
            if pr_chunks > 0 {
                ms_per_chunk = t.total_ms / pr_chunks as f64;
            }
        }
        if let Some(ar) = ar_driver.as_mut()
            && let Some(t) = poll_timing(&mut ar.renderer, device, &mut stats)
        {
            budget.record_gpu(CanvasKind::Ar, t.total_ms);
        }
        if frame_idx == warmup {
            record_started = Some(Instant::now());
        }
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
            stats.candidate_notes += candidates;
            stats.piece_count += pieces;
            stats.repeated_candidates += repeated;
            stats.discarded_notes += discarded;
            stats.prefetch_requested_px += prefetch_requested;
            stats.prefetch_clamped_px += prefetch_clamped;
            if updated {
                stats.texture_update_frames += 1;
            }
        }
    }
    stats.elapsed_s = record_started
        .map(|t| t.elapsed().as_secs_f64())
        .unwrap_or(0.0);
    stats.print(name, scene.visible_notes_est);

    if let Some(d) = pr_driver.take() {
        *pr_shared = Some(d.renderer);
    }
    if let Some(d) = ar_driver.take() {
        *ar_shared = Some(d.renderer);
    }
}

#[test]
#[ignore = "需要本地 Broken World MIDI 与真实 GPU（release 运行）"]
fn broken_world_bench() {
    let scene = load_scene();
    let Some((device, queue)) = gpu_device() else {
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
            &device,
            &queue,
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
            &device,
            &queue,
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
            &device,
            &queue,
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
            &device,
            &queue,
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
            &device,
            &queue,
            &mut pr_renderer,
            &mut ar_renderer,
            "ar_pr_audio_off_follow",
            true,
            true,
            true,
            frames,
        );
    }
}
