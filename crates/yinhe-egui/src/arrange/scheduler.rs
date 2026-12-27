//! AR 单纹理世界坐标重投影与忙时复用调度。
//!
//! 只维护一张离屏纹理，不新增后台缓冲：
//! - 内容/数据与视口都一致时跳过 GPU 工作；
//! - 平移/缩放时用旧画面重投影 + 有效内容区 Clamp 顶住交互；
//! - GPU 在途时继续显示旧画面，不叠加提交；
//! - 移动中能整帧完成就直接更新；超预算且旧画面仍完整覆盖时先复用旧画面；
//! - 移动停止或旧画面即将失去覆盖时立即提交整帧，避免长期停留在旧画面；
//! - 数据失效时不再显示旧几何，等 GPU 空闲后立即绘制新内容。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use yinhe_wgpu::{GpuTimingPoll, InstanceRenderer, Uniforms};

use super::note_build::{
    ArrNoteBuildInputs, ArrNoteBuildMeta, ArrNoteBuildOutput, upload_arr_note_instances,
};
use super::note_worker::NoteWorker;

use crate::paint_budget::{CanvasKind, SharedFrameBudget};
use crate::piano_view::progressive::{PaintPlan, TexturePlacement, ViewParams, texture_placement};
use crate::render_context::RenderContext;

/// AR 每帧 CPU 准备耗时样本（窗口重建/摘要聚合/自动化准备）。
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ArrPrepSample {
    pub note_rebuilt: bool,
    pub note_total_ms: f64,
    pub note_build_ms: f64,
    pub note_summary_ms: f64,
    pub note_raw_ms: f64,
    pub note_summary_segments: u64,
    pub note_candidates: u64,
    pub note_emitted: u64,
    pub folded_ms: f64,
    pub automation_ms: f64,
}

#[derive(Clone, Copy, Debug, Default)]
struct ArrPrepAccum {
    frames: u64,
    note_rebuilds: u64,
    note_total_ms_sum: f64,
    note_total_ms_max: f64,
    note_build_ms_sum: f64,
    note_build_ms_max: f64,
    note_summary_ms_sum: f64,
    note_summary_ms_max: f64,
    note_raw_ms_sum: f64,
    note_raw_ms_max: f64,
    note_summary_segments: u64,
    note_candidates: u64,
    note_emitted: u64,
    folded_ms_sum: f64,
    folded_ms_max: f64,
    automation_ms_sum: f64,
    automation_ms_max: f64,
}

impl ArrPrepAccum {
    fn record_note_ready(&mut self, p: ArrPrepSample) {
        self.note_rebuilds = self.note_rebuilds.saturating_add(1);
        self.note_build_ms_sum += p.note_build_ms.max(0.0);
        self.note_build_ms_max = self.note_build_ms_max.max(p.note_build_ms);
        self.note_summary_ms_sum += p.note_summary_ms.max(0.0);
        self.note_summary_ms_max = self.note_summary_ms_max.max(p.note_summary_ms);
        self.note_raw_ms_sum += p.note_raw_ms.max(0.0);
        self.note_raw_ms_max = self.note_raw_ms_max.max(p.note_raw_ms);
        self.note_summary_segments = self
            .note_summary_segments
            .saturating_add(p.note_summary_segments);
        self.note_candidates = self.note_candidates.saturating_add(p.note_candidates);
        self.note_emitted = self.note_emitted.saturating_add(p.note_emitted);
    }

    fn record(&mut self, p: ArrPrepSample) {
        self.frames = self.frames.saturating_add(1);
        self.note_total_ms_sum += p.note_total_ms.max(0.0);
        self.note_total_ms_max = self.note_total_ms_max.max(p.note_total_ms);
        if p.note_rebuilt {
            self.record_note_ready(p);
        }
        self.folded_ms_sum += p.folded_ms.max(0.0);
        self.folded_ms_max = self.folded_ms_max.max(p.folded_ms);
        self.automation_ms_sum += p.automation_ms.max(0.0);
        self.automation_ms_max = self.automation_ms_max.max(p.automation_ms);
    }
}

/// AR（普通与浮动共用）累计性能快照。
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ArrPerfSnapshot {
    pub draws: u64,
    pub texture_updates: u64,
    pub exact_frames: u64,
    pub busy_reuse_frames: u64,
    pub deferred_frames: u64,
    pub gpu_ready: u64,
    pub gpu_invalid: u64,
    pub gpu_total_ms_sum: f64,
    pub last_gpu_ms: Option<f64>,
    pub prep_frames: u64,
    pub note_rebuilds: u64,
    pub note_total_ms_sum: f64,
    pub note_total_ms_max: f64,
    pub note_build_ms_sum: f64,
    pub note_build_ms_max: f64,
    pub note_summary_ms_sum: f64,
    pub note_summary_ms_max: f64,
    pub note_raw_ms_sum: f64,
    pub note_raw_ms_max: f64,
    pub note_summary_segments: u64,
    pub note_candidates: u64,
    pub note_emitted: u64,
    pub folded_ms_sum: f64,
    pub folded_ms_max: f64,
    pub automation_ms_sum: f64,
    pub automation_ms_max: f64,
    // ── P2 异步音符准备观测 ──
    pub note_jobs_submitted: u64,
    pub note_results_rejected: u64,
    pub note_uploads: u64,
    pub note_worker_build_ms_sum: f64,
    pub note_worker_build_ms_max: f64,
    pub note_upload_ms_sum: f64,
    pub note_upload_ms_max: f64,
    pub note_pending_frames: u64,
    pub note_preview_frames: u64,
    pub note_old_texture_age_ms_max: f64,
    pub note_preview_clamp_ratio_max: f32,
    pub note_last_accurate_latency_ms: f64,
}

#[derive(Clone, Copy)]
struct ArrFront {
    content_sig: u64,
    data_sig: u64,
    scene: ViewParams,
    uv_max: (f32, f32),
    /// 前缓冲像素绘制时使用的 GPU 音符层键。
    note_key: u64,
}

struct ArrInFlight {
    done: Arc<AtomicBool>,
}

pub(crate) struct ArrFrameRequest<'a> {
    pub render_ctx: &'a mut RenderContext,
    pub renderer: &'a mut InstanceRenderer,
    pub uniforms: &'a Uniforms,
    pub content_sig: u64,
    pub data_sig: u64,
    /// 幽灵/隐藏过滤等瞬时预览：即使指纹未变也按帧刷新当前内容。
    pub force_redraw: bool,
    /// 本次 AR 帧的 CPU 准备耗时分解。
    pub prep: ArrPrepSample,
    pub requested_physical: (u32, u32),
    pub paint_budget: &'a mut SharedFrameBudget,
    /// 当前视口期望的后台音符构建请求；None 走旧同步预置图层路径（基准/旧测试）。
    pub note_request: Option<ArrNoteBuildInputs>,
    /// 后台结果完成时主动唤醒 UI 重绘。
    pub repaint_ctx: Option<eframe::egui::Context>,
}

pub(crate) struct ArrFrameOutput {
    pub paint: PaintPlan,
    pub repaint: bool,
}

#[derive(Default)]
pub(crate) struct ArrScheduler {
    front: Option<ArrFront>,
    in_flight: Option<ArrInFlight>,
    target_generation: u64,
    last_scene: Option<ViewParams>,
    /// 最近一次 AR GPU 耗时 EWMA（毫秒）；用于整帧预算判断。
    last_gpu_ms: Option<f64>,
    perf: ArrPerfSnapshot,
    prep_total: ArrPrepAccum,
    prep_window: ArrPrepAccum,
    note_worker: Option<NoteWorker<ArrNoteBuildInputs>>,
    /// 当前 GPU 音符层内容对应的构建元数据（异步路径校验覆盖率）。
    gpu_note_meta: Option<ArrNoteBuildMeta>,
    front_updated_at: Option<Instant>,
    note_request_started_at: Option<(u64, Instant)>,
    last_scene_change_at: Option<Instant>,
    note_submitted_meta: Option<ArrNoteBuildMeta>,
}

/// 已提交的后台构建是否应协作取消：只对硬失效或已完全离开当前视口的
/// 旧请求取消，同窗口/部分重叠移动保留正在执行的工作。
fn note_request_should_cancel(old: ArrNoteBuildMeta, current: ArrNoteBuildMeta) -> bool {
    let hard_changed = old.model_id != current.model_id
        || old.revision != current.revision
        || old.tv_hash != current.tv_hash
        || old.hidden_hash != current.hidden_hash;
    let disjoint = old.win_hi < current.visible_lo
        || old.win_lo > current.visible_hi
        || old.track_range.1 <= current.visible_tracks.0
        || old.track_range.0 >= current.visible_tracks.1;
    hard_changed || disjoint
}

impl ArrScheduler {
    fn reject_note_result(&mut self) {
        self.perf.note_results_rejected = self.perf.note_results_rejected.saturating_add(1);
        #[cfg(feature = "tracy")]
        tracy_client::plot!("AR result rejected", 1.0);
    }

    /// 文档切换/破坏性重置：丢弃旧画面与在途跟踪，保留已学习的 GPU 耗时。
    pub(crate) fn reset(&mut self) {
        self.front = None;
        self.in_flight = None;
        self.last_scene = None;
        self.target_generation = 0;
        self.gpu_note_meta = None;
        self.front_updated_at = None;
        self.note_request_started_at = None;
        self.last_scene_change_at = None;
        self.note_submitted_meta = None;
        if let Some(worker) = &self.note_worker {
            worker.reset();
        }
    }

    #[allow(dead_code)]
    pub(crate) fn perf_snapshot(&self) -> ArrPerfSnapshot {
        let mut out = self.perf;
        out.last_gpu_ms = self.last_gpu_ms;
        let p = self.prep_total;
        out.prep_frames = p.frames;
        out.note_rebuilds = p.note_rebuilds;
        out.note_total_ms_sum = p.note_total_ms_sum;
        out.note_total_ms_max = p.note_total_ms_max;
        out.note_build_ms_sum = p.note_build_ms_sum;
        out.note_build_ms_max = p.note_build_ms_max;
        out.note_summary_ms_sum = p.note_summary_ms_sum;
        out.note_summary_ms_max = p.note_summary_ms_max;
        out.note_raw_ms_sum = p.note_raw_ms_sum;
        out.note_raw_ms_max = p.note_raw_ms_max;
        out.note_summary_segments = p.note_summary_segments;
        out.note_candidates = p.note_candidates;
        out.note_emitted = p.note_emitted;
        out.folded_ms_sum = p.folded_ms_sum;
        out.folded_ms_max = p.folded_ms_max;
        out.automation_ms_sum = p.automation_ms_sum;
        out.automation_ms_max = p.automation_ms_max;
        out
    }

    fn record_prep(&mut self, prep: ArrPrepSample) {
        self.prep_total.record(prep);
        if !yinhe_memtrace::perf_probe::enabled() {
            return;
        }
        self.prep_window.record(prep);
        if self.prep_window.frames < 60 {
            return;
        }
        let p = self.prep_window;
        let rebuilds = p.note_rebuilds.max(1) as f64;
        eprintln!(
            "[yin_perf][ar_sched] frames={} note_rebuilds={} note_total_avg_ms={:.2} max_ms={:.2} note_build_avg_ms={:.2} max_ms={:.2} summary_avg_ms={:.2} max_ms={:.2} raw_avg_ms={:.2} max_ms={:.2} summary_segments={} raw_candidates={} emitted={} folded_avg_ms={:.2} max_ms={:.2} auto_avg_ms={:.2} max_ms={:.2}",
            p.frames,
            p.note_rebuilds,
            p.note_total_ms_sum / p.frames.max(1) as f64,
            p.note_total_ms_max,
            p.note_build_ms_sum / rebuilds,
            p.note_build_ms_max,
            p.note_summary_ms_sum / rebuilds,
            p.note_summary_ms_max,
            p.note_raw_ms_sum / rebuilds,
            p.note_raw_ms_max,
            p.note_summary_segments,
            p.note_candidates,
            p.note_emitted,
            p.folded_ms_sum / p.frames.max(1) as f64,
            p.folded_ms_max,
            p.automation_ms_sum / p.frames.max(1) as f64,
            p.automation_ms_max,
        );
        self.prep_window = ArrPrepAccum::default();
    }

    fn poll_timing(
        &mut self,
        renderer: &mut InstanceRenderer,
        paint_budget: &mut SharedFrameBudget,
    ) {
        match renderer.poll_gpu_timing() {
            GpuTimingPoll::Ready(t) => {
                self.perf.gpu_ready = self.perf.gpu_ready.saturating_add(1);
                self.perf.gpu_total_ms_sum += t.total_ms;
                #[cfg(feature = "tracy")]
                tracy_client::plot!("AR GPU ms", t.total_ms);
                self.last_gpu_ms = Some(match self.last_gpu_ms {
                    Some(old) => old * 0.7 + t.total_ms * 0.3,
                    None => t.total_ms,
                });
                paint_budget.record_gpu(CanvasKind::Ar, t.total_ms);
            }
            GpuTimingPoll::Invalid => {
                self.perf.gpu_invalid = self.perf.gpu_invalid.saturating_add(1);
            }
            GpuTimingPoll::Pending | GpuTimingPoll::Idle => {}
        }
    }

    fn finish_in_flight(&mut self) {
        if self
            .in_flight
            .as_ref()
            .is_some_and(|f| f.done.load(Ordering::Acquire))
        {
            self.in_flight = None;
        }
    }

    fn preview_for(&self, scene: &ViewParams) -> Option<TexturePlacement> {
        let front = self.front?;
        if front.scene.bits_eq(scene) {
            Some(TexturePlacement::identity(scene, front.uv_max))
        } else {
            texture_placement(&front.scene, scene, front.uv_max)
        }
    }

    fn ensure_note_worker(&mut self, repaint_ctx: Option<&eframe::egui::Context>) {
        if self.note_worker.is_some() {
            return;
        }
        let ctx = repaint_ctx.cloned();
        if let Some(worker) = NoteWorker::spawn(move || {
            if let Some(ctx) = &ctx {
                ctx.request_repaint();
            }
        }) {
            self.note_worker = Some(worker);
        }
    }

    fn handle_note_output(
        &mut self,
        renderer: &mut InstanceRenderer,
        current: ArrNoteBuildMeta,
        output: ArrNoteBuildOutput,
    ) {
        let build_ms = output.build_ms;
        let stats = output.stats;
        self.perf.note_worker_build_ms_sum += build_ms;
        self.perf.note_worker_build_ms_max = self.perf.note_worker_build_ms_max.max(build_ms);
        #[cfg(feature = "tracy")]
        {
            tracy_client::plot!("AR worker build ms", build_ms);
            tracy_client::plot!("AR worker build max ms", self.perf.note_worker_build_ms_max);
        }
        #[cfg(feature = "tracy")]
        {
            tracy_client::plot!("AR note candidates", output.stats.raw_candidates as f64);
            tracy_client::plot!("AR note emitted", output.stats.emitted as f64);
            tracy_client::plot!("AR summary segments", output.stats.summary_segments as f64);
        }
        let meta = output.meta;
        let hard_ok = meta.model_id == current.model_id
            && meta.revision == current.revision
            && meta.tv_hash == current.tv_hash
            && meta.hidden_hash == current.hidden_hash;
        let summary_exact = meta.summary_block == current.summary_block
            && meta.merge_gap_ticks == current.merge_gap_ticks;
        let covers = meta.win_lo <= current.visible_lo
            && meta.win_hi >= current.visible_hi
            && meta.track_range.0 <= current.visible_tracks.0
            && meta.track_range.1 >= current.visible_tracks.1;
        #[cfg(feature = "tracy")]
        tracy_client::plot!("AR result summary exact", f64::from(summary_exact));
        let _ = summary_exact;
        if !hard_ok || !covers {
            self.reject_note_result();
            return;
        }
        // GPU 图层已是最新精确 key 时，不允许更旧的 provisional 结果覆盖它。
        if renderer.note_layer_cache_key(0) == Some(current.key) && meta.key != current.key {
            self.reject_note_result();
            return;
        }
        let upload_started = Instant::now();
        let uploaded = upload_arr_note_instances(renderer, meta.key, output.notes);
        let upload_ms = upload_started.elapsed().as_secs_f64() * 1000.0;
        if uploaded || renderer.note_layer_cache_key(0) == Some(meta.key) {
            if uploaded {
                self.perf.note_uploads = self.perf.note_uploads.saturating_add(1);
                self.perf.note_upload_ms_sum += upload_ms;
                self.perf.note_upload_ms_max = self.perf.note_upload_ms_max.max(upload_ms);
                let ready = ArrPrepSample {
                    note_rebuilt: true,
                    note_total_ms: build_ms + upload_ms,
                    note_build_ms: build_ms,
                    note_summary_ms: stats.summary_ms,
                    note_raw_ms: stats.raw_ms,
                    note_summary_segments: stats.summary_segments,
                    note_candidates: stats.raw_candidates,
                    note_emitted: stats.emitted,
                    ..ArrPrepSample::default()
                };
                self.prep_total.record_note_ready(ready);
                self.prep_window.record_note_ready(ready);
            }
            self.gpu_note_meta = Some(meta);
            #[cfg(feature = "tracy")]
            {
                let exact = meta.key == current.key;
                tracy_client::plot!("AR result upload ms", upload_ms);
                tracy_client::plot!("AR result upload max ms", self.perf.note_upload_ms_max);
                tracy_client::plot!("AR note content updates", self.perf.note_uploads as f64);
                tracy_client::plot!("AR result exact", f64::from(exact));
            }
        } else {
            self.reject_note_result();
        }
    }

    pub(crate) fn frame(&mut self, req: ArrFrameRequest<'_>) -> ArrFrameOutput {
        #[cfg(feature = "tracy")]
        let _sched_span = tracy_client::span!("AR::Scheduler");
        let prep = req.prep;
        self.record_prep(prep);
        let mut note_request = req.note_request;
        let repaint_ctx = req.repaint_ctx.clone();
        let _ = req.render_ctx.device().poll(wgpu::PollType::Poll);
        self.poll_timing(req.renderer, req.paint_budget);
        self.finish_in_flight();

        let target_generation = req.render_ctx.target_generation();
        if self.target_generation != target_generation {
            self.target_generation = target_generation;
            self.front = None;
            self.in_flight = None;
            self.front_updated_at = None;
        }

        let (actual_w, actual_h) = req.render_ctx.actual_size();
        if actual_w == 0 || actual_h == 0 {
            return ArrFrameOutput {
                paint: PaintPlan::Blank,
                repaint: false,
            };
        }

        let current_note_meta = note_request.as_ref().map(|request| request.meta);
        if let Some(meta) = current_note_meta
            && self
                .note_request_started_at
                .is_none_or(|(key, _)| key != meta.key)
        {
            self.note_request_started_at = Some((meta.key, Instant::now()));
        }
        if current_note_meta.is_some() {
            self.ensure_note_worker(repaint_ctx.as_ref());
        }
        let completed = self
            .note_worker
            .as_ref()
            .and_then(|worker| worker.take_completed());
        if let Some((_key, output)) = completed {
            if let Some(current) = current_note_meta {
                self.handle_note_output(req.renderer, current, output);
            } else {
                self.reject_note_result();
            }
        }

        if let (Some(old), Some(current)) = (self.note_submitted_meta, current_note_meta)
            && let Some(worker) = self.note_worker.as_ref()
            && note_request_should_cancel(old, current)
        {
            worker.cancel_running();
        }
        // 只有任务仍在当前请求且 GPU 层没有对应 key 时才提交；覆盖旧 pending。
        if let Some(request) = note_request.take() {
            let desired_key = request.meta.key;
            let request_meta = request.meta;
            if req.renderer.note_layer_cache_key(0) != Some(desired_key)
                && let Some(worker) = self.note_worker.as_ref()
                && worker.would_enqueue(desired_key)
                && worker.request(request)
            {
                self.note_submitted_meta = Some(request_meta);
                self.perf.note_jobs_submitted = self.perf.note_jobs_submitted.saturating_add(1);
                #[cfg(feature = "tracy")]
                tracy_client::plot!(
                    "AR note jobs submitted",
                    self.perf.note_jobs_submitted as f64
                );
            }
        }

        let uv_max = (
            (req.requested_physical.0 as f32 / actual_w as f32).min(1.0),
            (req.requested_physical.1 as f32 / actual_h as f32).min(1.0),
        );
        let scene = ViewParams::from_uniforms(req.uniforms);
        let previous_scene = self.last_scene;
        self.last_scene = Some(scene);
        let moving = previous_scene.is_some_and(|p| !p.bits_eq(&scene));
        if moving {
            self.last_scene_change_at = Some(Instant::now());
        }

        // 数据层失效（编辑/显隐/行布局变化）：旧纹理不可再展示。
        if self
            .front
            .as_ref()
            .is_some_and(|f| f.data_sig != req.data_sig)
        {
            self.front = None;
            self.front_updated_at = None;
        }

        let gpu_note_key = req.renderer.note_layer_cache_key(0).unwrap_or(0);
        let layer_can_cover = if let Some(current) = current_note_meta {
            self.gpu_note_meta.is_some_and(|meta| {
                req.renderer.note_layer_cache_key(0) == Some(meta.key)
                    && meta.model_id == current.model_id
                    && meta.revision == current.revision
                    && meta.tv_hash == current.tv_hash
                    && meta.hidden_hash == current.hidden_hash
                    && meta.win_lo <= current.visible_lo
                    && meta.win_hi >= current.visible_hi
                    && meta.track_range.0 <= current.visible_tracks.0
                    && meta.track_range.1 >= current.visible_tracks.1
            })
        } else {
            true
        };

        let preview = self.preview_for(&scene);
        let preview_clamp = preview.map(|p| p.clamp_ratio()).unwrap_or(1.0);
        if !layer_can_cover {
            self.perf.note_pending_frames = self.perf.note_pending_frames.saturating_add(1);
            let paint = preview.map(PaintPlan::Preview).unwrap_or(PaintPlan::Blank);
            if matches!(paint, PaintPlan::Preview(_)) {
                self.perf.note_preview_frames = self.perf.note_preview_frames.saturating_add(1);
                self.perf.note_preview_clamp_ratio_max =
                    self.perf.note_preview_clamp_ratio_max.max(preview_clamp);
                #[cfg(feature = "tracy")]
                tracy_client::plot!("AR preview clamp ratio", f64::from(preview_clamp));
            }
            if let Some(changed) = self.front_updated_at {
                let age_ms = changed.elapsed().as_secs_f64() * 1000.0;
                self.perf.note_old_texture_age_ms_max =
                    self.perf.note_old_texture_age_ms_max.max(age_ms);
                #[cfg(feature = "tracy")]
                tracy_client::plot!("AR old texture age ms", age_ms);
            }
            #[cfg(feature = "tracy")]
            tracy_client::plot!("AR waiting note layer", 1.0);
            return ArrFrameOutput {
                paint,
                repaint: false,
            };
        }
        #[cfg(feature = "tracy")]
        tracy_client::plot!("AR waiting note layer", 0.0);

        let front_matches_gpu = !req.force_redraw
            && self.front.is_some_and(|f| {
                f.content_sig == req.content_sig
                    && f.data_sig == req.data_sig
                    && f.scene.bits_eq(&scene)
                    && f.note_key == gpu_note_key
            });
        if front_matches_gpu {
            // 摘要档位/合并间距不同的过渡层仍可原地复用，但不计为精确画面；
            // 后台精确结果完成后由 worker 唤醒收尾。
            let exact_params = current_note_meta.is_none_or(|c| c.key == gpu_note_key);
            if exact_params {
                #[cfg(feature = "tracy")]
                let _exact_span = tracy_client::span!("AR::Exact");
                self.perf.exact_frames = self.perf.exact_frames.saturating_add(1);
            }
            let paint = self
                .preview_for(&scene)
                .map(PaintPlan::Preview)
                .unwrap_or(PaintPlan::Blank);
            return ArrFrameOutput {
                paint,
                repaint: false,
            };
        }

        if self.in_flight.is_some() {
            #[cfg(feature = "tracy")]
            let _busy_span = tracy_client::span!("AR::BusyReuse");
            self.perf.busy_reuse_frames = self.perf.busy_reuse_frames.saturating_add(1);
            let paint = preview.map(PaintPlan::Preview).unwrap_or(PaintPlan::Blank);
            if matches!(paint, PaintPlan::Preview(_)) {
                self.perf.note_preview_clamp_ratio_max =
                    self.perf.note_preview_clamp_ratio_max.max(preview_clamp);
                #[cfg(feature = "tracy")]
                tracy_client::plot!("AR preview clamp ratio", f64::from(preview_clamp));
            }
            if let Some(changed) = self.front_updated_at {
                let age_ms = changed.elapsed().as_secs_f64() * 1000.0;
                self.perf.note_old_texture_age_ms_max =
                    self.perf.note_old_texture_age_ms_max.max(age_ms);
                #[cfg(feature = "tracy")]
                tracy_client::plot!("AR old texture age ms", age_ms);
            }
            return ArrFrameOutput {
                paint,
                repaint: repaint_ctx.is_none(),
            };
        }

        // 重投影只负责显示：GPU 空闲且音符层能覆盖当前视口时必须立即推进绘制。

        // 绘制整帧：更新失败不存在半途回退路径，直接写入唯一目标纹理。
        #[cfg(feature = "tracy")]
        let _draw_span = tracy_client::span!("AR::Draw");
        req.renderer.upload_uniforms(*req.uniforms);
        let mut enc =
            req.render_ctx
                .device()
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("arrangement_frame"),
                });
        req.renderer
            .draw(&mut enc, req.render_ctx.preview_view(), actual_w, actual_h);
        req.render_ctx.queue().submit([enc.finish()]);
        req.renderer.notify_submitted();
        let done = Arc::new(AtomicBool::new(false));
        let done2 = Arc::clone(&done);
        let gpu_wake = repaint_ctx.clone();
        req.render_ctx.queue().on_submitted_work_done(move || {
            done2.store(true, Ordering::Release);
            if let Some(ctx) = &gpu_wake {
                ctx.request_repaint();
            }
        });
        self.in_flight = Some(ArrInFlight { done });
        self.front = Some(ArrFront {
            content_sig: req.content_sig,
            data_sig: req.data_sig,
            scene,
            uv_max,
            note_key: gpu_note_key,
        });
        self.front_updated_at = Some(Instant::now());
        self.perf.draws = self.perf.draws.saturating_add(1);
        self.perf.texture_updates = self.perf.texture_updates.saturating_add(1);
        if let Some(current) = current_note_meta
            && gpu_note_key == current.key
        {
            let request_started = self.note_request_started_at.map(|(_, at)| at);
            let started = match (self.last_scene_change_at, request_started) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (a, b) => a.or(b),
            };
            if let Some(started) = started {
                let latency_ms = started.elapsed().as_secs_f64() * 1000.0;
                self.perf.note_last_accurate_latency_ms = latency_ms;
                #[cfg(feature = "tracy")]
                tracy_client::plot!("AR input to accurate ms", latency_ms);
            }
        }
        ArrFrameOutput {
            paint: PaintPlan::Preview(TexturePlacement::identity(&scene, uv_max)),
            repaint: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    use yinhe_wgpu::NoteInstance;

    fn ar_uniforms(scroll_x: f32, scroll_y: f32, ppu: f32, width: f32) -> Uniforms {
        Uniforms {
            width,
            height: 360.0,
            scroll_x,
            scroll_y,
            pixels_per_tick: ppu,
            keyboard_width: 200.0,
            mode: 2,
            key_count: 128,
            lane_height: 40.0,
            track_count: 1,
            ..Default::default()
        }
    }

    fn headless_render_state() -> Option<Arc<eframe::egui_wgpu::RenderState>> {
        use eframe::egui_wgpu::{RenderState, Renderer, RendererOptions};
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
        let device_desc = wgpu::DeviceDescriptor {
            required_features: required,
            required_limits: wgpu::Limits {
                max_texture_dimension_2d: 8192,
                max_storage_buffers_per_shader_stage: 16,
                ..wgpu::Limits::default()
            },
            ..Default::default()
        };
        let (device, queue) = pollster::block_on(adapter.request_device(&device_desc)).ok()?;
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let renderer = Renderer::new(&device, format, RendererOptions::default());
        Some(Arc::new(RenderState {
            adapter,
            available_adapters: Vec::new(),
            instance,
            device,
            queue,
            target_format: format,
            renderer: Arc::new(eframe::egui::epaint::mutex::RwLock::new(renderer)),
        }))
    }

    fn read_rgba(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        texture: &wgpu::Texture,
        width: u32,
        height: u32,
    ) -> Vec<[u8; 4]> {
        let bytes_per_row = width * 4;
        let aligned_row = bytes_per_row.div_ceil(256) * 256;
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("arr_readback"),
            size: u64::from(aligned_row) * u64::from(height),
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
        let done = Arc::new(AtomicBool::new(false));
        let done2 = Arc::clone(&done);
        buffer.slice(..).map_async(wgpu::MapMode::Read, move |_| {
            done2.store(true, Ordering::SeqCst);
        });
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        assert!(done.load(Ordering::SeqCst));
        let mapped = buffer.slice(..).get_mapped_range().expect("readback map");
        let mut out = Vec::with_capacity((width * height) as usize);
        for row in 0..height {
            let start = row as usize * aligned_row as usize;
            let row_data = &mapped[start..start + bytes_per_row as usize];
            for px in row_data.as_chunks::<4>().0 {
                out.push(*px);
            }
        }
        out
    }

    type ArFixture = (
        Arc<eframe::egui_wgpu::RenderState>,
        InstanceRenderer,
        RenderContext,
        Uniforms,
        (u32, u32),
    );

    fn ar_fixture() -> Option<ArFixture> {
        let wgpu_state = headless_render_state()?;
        let mut renderer = InstanceRenderer::new(
            wgpu_state.device.clone(),
            wgpu_state.queue.clone(),
            wgpu_state.target_format,
        );
        renderer.upload_track_colors(&[[0.8, 0.2, 0.2, 1.0]]);
        renderer.upload_track_mask(&[true]);
        renderer.upload_track_selected(&std::collections::HashSet::new());
        renderer.upload_track_offsets(&[0.0]);
        renderer.upload_row_heights(&[40.0]);
        renderer.ensure_layers(1);
        renderer.upload_note_layer(0, 1, |out| {
            // 稀疏短音符：平移后像素图案必须变化，避免连续覆盖导致误判。
            for i in 0..80u32 {
                let start = i * 12;
                out.push(NoteInstance {
                    start_tick: start,
                    end_tick: start + 5,
                    packed: NoteInstance::pack(60, 0, 100),
                });
            }
        });
        let viewport = (320u32, 200u32);
        let ctx = RenderContext::from_render_state(Arc::clone(&wgpu_state), viewport.0, viewport.1);
        let mut base = Uniforms {
            width: 320.0,
            height: 200.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
            pixels_per_tick: 1.0,
            keyboard_width: 60.0,
            mode: 2,
            key_count: 128,
            lane_height: 40.0,
            track_count: 1,
            ..Default::default()
        };
        base.min_border_width = 1.0;
        Some((wgpu_state, renderer, ctx, base, viewport))
    }

    #[allow(clippy::too_many_arguments)]
    fn run_ar_frame(
        scheduler: &mut ArrScheduler,
        renderer: &mut InstanceRenderer,
        render_ctx: &mut RenderContext,
        budget: &mut SharedFrameBudget,
        uniforms: &Uniforms,
        viewport: (u32, u32),
        content_sig: u64,
        data_sig: u64,
        force_redraw: bool,
    ) -> ArrFrameOutput {
        budget.begin_frame();
        scheduler.frame(ArrFrameRequest {
            render_ctx,
            renderer,
            uniforms,
            content_sig,
            data_sig,
            force_redraw,
            prep: ArrPrepSample::default(),
            requested_physical: viewport,
            paint_budget: budget,
            note_request: None,
            repaint_ctx: None,
        })
    }

    #[test]
    fn ar_texture_placement_handles_zero_key_height_and_scroll() {
        let old = ViewParams::from_uniforms(&ar_uniforms(10.0, 80.0, 0.1, 1280.0));
        let new = ViewParams::from_uniforms(&ar_uniforms(50.0, 120.0, 0.2, 1280.0));
        let p = texture_placement(&old, &new, (1.0, 1.0)).expect("AR 平移/缩放应可重投影");
        // x: 时间缩放 2x；旧竖线 x=0 映射到新坐标：
        // 200*(1-2) + 10*2 - 50 = -230。
        let expected_min_x = 200.0 * (1.0 - 2.0) + 10.0 * 2.0 - 50.0;
        assert!((p.min_x - expected_min_x).abs() < 1e-3, "min_x={}", p.min_x);
        // y: 轨道像素坐标仅平移，不随 key_height=0 缩放。
        assert!((p.min_y - (80.0 - 120.0)).abs() < 1e-3);
        assert!((p.size_y - 360.0).abs() < 1e-3);
    }

    #[test]
    fn overlap_detects_when_old_view_no_longer_covers_any_current_content() {
        let old = ViewParams::from_uniforms(&ar_uniforms(0.0, 0.0, 1.0, 1000.0));
        let same = texture_placement(&old, &old, (1.0, 1.0)).unwrap();
        assert!(same.has_valid_overlap());
        // 轻微平移仍与旧画面有重叠：可继续重投影复用。
        let slightly = ViewParams::from_uniforms(&ar_uniforms(300.0, 0.0, 1.0, 1000.0));
        let partial = texture_placement(&old, &slightly, (1.0, 1.0)).unwrap();
        assert!(partial.has_valid_overlap());
        // 平移超过一个视口：旧画面完全失去覆盖，必须推进新画面。
        let far = ViewParams::from_uniforms(&ar_uniforms(1200.0, 0.0, 1.0, 1000.0));
        let lost = texture_placement(&old, &far, (1.0, 1.0)).unwrap();
        assert!(
            !lost.has_valid_overlap(),
            "旧画面与当前视口无重叠时必须推进新画面"
        );
    }

    #[test]
    fn scheduler_reprojects_reuses_busy_and_matches_full_draw_after_pan_zoom() {
        let Some((wgpu_state, mut renderer, mut ctx, base, viewport)) = ar_fixture() else {
            return;
        };
        let device = wgpu_state.device.clone();
        let queue = wgpu_state.queue.clone();
        let mut scheduler = ArrScheduler::default();
        let mut budget = SharedFrameBudget::default();

        // 首次绘制完整画面。
        let out = run_ar_frame(
            &mut scheduler,
            &mut renderer,
            &mut ctx,
            &mut budget,
            &base,
            viewport,
            11,
            7,
            false,
        );
        assert!(matches!(out.paint, PaintPlan::Preview(_)));
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        assert_eq!(scheduler.perf_snapshot().draws, 1);
        let first_pixels = read_rgba(&device, &queue, ctx.front_texture(), viewport.0, viewport.1);
        assert!(
            first_pixels
                .iter()
                .any(|px| px[0] > 8 || px[1] > 8 || px[2] > 8),
            "AR 首帧应画出音符"
        );

        // 相同内容与视口：跳过 GPU，只显示现有纹理。
        let out = run_ar_frame(
            &mut scheduler,
            &mut renderer,
            &mut ctx,
            &mut budget,
            &base,
            viewport,
            11,
            7,
            false,
        );
        assert!(matches!(out.paint, PaintPlan::Preview(_)));
        assert!(!out.repaint);
        assert_eq!(scheduler.perf_snapshot().draws, 1);

        // GPU 空闲时，即使历史估算很慢且正在移动，也必须立即绘制新内容。
        scheduler.last_gpu_ms = Some(1000.0);
        let mut moved = base;
        moved.scroll_x = 10.0;
        let out = run_ar_frame(
            &mut scheduler,
            &mut renderer,
            &mut ctx,
            &mut budget,
            &moved,
            viewport,
            11,
            7,
            false,
        );
        assert!(matches!(out.paint, PaintPlan::Preview(_)));
        assert_eq!(scheduler.perf_snapshot().draws, 2);
        assert_eq!(scheduler.perf_snapshot().deferred_frames, 0);
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let moved_pixels = read_rgba(&device, &queue, ctx.front_texture(), viewport.0, viewport.1);
        assert_ne!(moved_pixels, first_pixels, "新视口应立即更新像素");

        // GPU 在途：新视口请求只显示旧画面并请求下一帧，不叠加提交。
        scheduler.in_flight = Some(ArrInFlight {
            done: Arc::new(AtomicBool::new(false)),
        });
        let mut moved2 = base;
        moved2.scroll_x = 20.0;
        let out = run_ar_frame(
            &mut scheduler,
            &mut renderer,
            &mut ctx,
            &mut budget,
            &moved2,
            viewport,
            11,
            7,
            false,
        );
        assert!(matches!(out.paint, PaintPlan::Preview(_)));
        assert!(out.repaint);
        assert_eq!(scheduler.perf_snapshot().draws, 2);

        // 数据失效且 GPU 仍忙：不得显示旧几何。
        scheduler.in_flight = Some(ArrInFlight {
            done: Arc::new(AtomicBool::new(false)),
        });
        let out = run_ar_frame(
            &mut scheduler,
            &mut renderer,
            &mut ctx,
            &mut budget,
            &moved2,
            viewport,
            11,
            8,
            false,
        );
        assert!(matches!(out.paint, PaintPlan::Blank));
        assert!(out.repaint);

        // 数据失效但 GPU 空闲：立即绘制新数据。
        scheduler.in_flight = None;
        scheduler.last_gpu_ms = Some(0.1);
        let out = run_ar_frame(
            &mut scheduler,
            &mut renderer,
            &mut ctx,
            &mut budget,
            &moved2,
            viewport,
            11,
            8,
            false,
        );
        assert!(matches!(out.paint, PaintPlan::Preview(_)));
        assert_eq!(scheduler.perf_snapshot().draws, 3);
        let _ = device.poll(wgpu::PollType::wait_indefinitely());

        // 平移 + 缩放后停稳：最终像素与同视口完整绘制逐像素一致。
        scheduler.in_flight = None;
        scheduler.last_gpu_ms = Some(0.1);
        let mut final_u = base;
        final_u.scroll_x = 80.0;
        final_u.scroll_y = 12.0;
        final_u.pixels_per_tick = 0.5;
        let out = run_ar_frame(
            &mut scheduler,
            &mut renderer,
            &mut ctx,
            &mut budget,
            &final_u,
            viewport,
            11,
            8,
            false,
        );
        assert!(matches!(out.paint, PaintPlan::Preview(_)));
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let got = read_rgba(&device, &queue, ctx.front_texture(), viewport.0, viewport.1);

        let reference = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("ar_reference"),
            size: wgpu::Extent3d {
                width: viewport.0,
                height: viewport.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu_state.target_format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let ref_view = reference.create_view(&Default::default());
        renderer.upload_uniforms(final_u);
        let mut enc = device.create_command_encoder(&Default::default());
        renderer.draw(&mut enc, &ref_view, viewport.0, viewport.1);
        queue.submit([enc.finish()]);
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let want = read_rgba(&device, &queue, &reference, viewport.0, viewport.1);
        let diff = got.iter().zip(want.iter()).filter(|(a, b)| a != b).count();
        assert_eq!(diff, 0, "AR 重投影/整帧更新后应与完整绘制逐像素一致");
    }
    fn async_request_for(
        model: &Arc<yinhe_core::YinModel>,
        view: &yinhe_types::ArrangementView,
        track_visible: &[bool],
        hidden_notes: &yinhe_types::HiddenNotes,
        revision: u64,
        tv_hash: u64,
    ) -> ArrNoteBuildInputs {
        super::super::note_build::plan_arr_note_build_request(
            Arc::clone(model),
            view,
            view.base.left_panel_width + 260.0,
            (0, 1),
            (0, 1),
            track_visible,
            hidden_notes,
            tv_hash,
            revision,
        )
    }

    fn async_view_from_uniforms(uniforms: &Uniforms) -> yinhe_types::ArrangementView {
        let mut view = yinhe_types::ArrangementView::default();
        view.base.pixels_per_tick = f64::from(uniforms.pixels_per_tick);
        view.base.scroll_x = f64::from(uniforms.scroll_x);
        view.base.scroll_y = f64::from(uniforms.scroll_y);
        view.base.left_panel_width = uniforms.keyboard_width;
        view.base.track_panel_row_height = uniforms.lane_height;
        view
    }

    #[allow(clippy::too_many_arguments)]
    fn step_async_frame(
        scheduler: &mut ArrScheduler,
        renderer: &mut InstanceRenderer,
        ctx: &mut RenderContext,
        budget: &mut SharedFrameBudget,
        uniforms: &Uniforms,
        viewport: (u32, u32),
        request: Option<ArrNoteBuildInputs>,
        repaint: Option<eframe::egui::Context>,
    ) -> (ArrFrameOutput, std::time::Duration) {
        budget.begin_frame();
        let t = Instant::now();
        let out = scheduler.frame(ArrFrameRequest {
            render_ctx: ctx,
            renderer,
            uniforms,
            content_sig: 1,
            data_sig: 1,
            force_redraw: false,
            prep: ArrPrepSample::default(),
            requested_physical: viewport,
            paint_budget: budget,
            note_request: request,
            repaint_ctx: repaint,
        });
        (out, t.elapsed())
    }

    #[test]
    fn async_note_worker_returns_ui_and_draws_after_ready() {
        let Some((wgpu_state, mut renderer, mut ctx, base, viewport)) = ar_fixture() else {
            return;
        };
        let device = wgpu_state.device.clone();
        let queue = wgpu_state.queue.clone();
        // 置空初始图层；异步音符层必须由后台构建后上传。
        assert!(renderer.upload_owned_notes(0, 999, Vec::new()));
        let model = Arc::new(yinhe_test_helpers::make_test_model());
        let view = async_view_from_uniforms(&base);
        let hidden = yinhe_types::HiddenNotes::default();
        let mut scheduler = ArrScheduler::default();
        let mut budget = SharedFrameBudget::default();
        let repaint = eframe::egui::Context::default();

        let (first, first_wall) = {
            let req = async_request_for(&model, &view, &[true], &hidden, 1, 11);
            step_async_frame(
                &mut scheduler,
                &mut renderer,
                &mut ctx,
                &mut budget,
                &base,
                viewport,
                Some(req),
                Some(repaint.clone()),
            )
        };
        assert!(
            matches!(first.paint, PaintPlan::Blank | PaintPlan::Preview(_)),
            "首帧不应等待后台构建"
        );
        assert!(
            first_wall < std::time::Duration::from_millis(50),
            "首帧同步耗时异常: {first_wall:?}"
        );
        assert_eq!(scheduler.perf_snapshot().draws, 0);
        assert_eq!(scheduler.perf_snapshot().note_jobs_submitted, 1);

        let mut settled = false;
        for _ in 0..500 {
            let req = async_request_for(&model, &view, &[true], &hidden, 1, 11);
            let (out, _) = step_async_frame(
                &mut scheduler,
                &mut renderer,
                &mut ctx,
                &mut budget,
                &base,
                viewport,
                Some(req),
                Some(repaint.clone()),
            );
            let perf = scheduler.perf_snapshot();
            if perf.note_uploads >= 1
                && perf.draws >= 1
                && matches!(out.paint, PaintPlan::Preview(_))
            {
                settled = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(settled, "后台音符结果应在有限帧内上传并绘制");
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let pixels = read_rgba(&device, &queue, ctx.front_texture(), viewport.0, viewport.1);
        assert!(
            pixels.iter().any(|p| p[0] > 8 || p[1] > 8 || p[2] > 8),
            "异步音符层完成后应绘制出音符"
        );
        let perf = scheduler.perf_snapshot();
        assert_eq!(perf.note_results_rejected, 0);
        assert!(perf.note_uploads >= 1);
        assert!(perf.note_jobs_submitted <= 2, "同 key 不应重复排队");
    }

    #[test]
    fn async_note_result_rejects_stale_revision_and_hidden_identity() {
        let Some((wgpu_state, mut renderer, mut ctx, base, viewport)) = ar_fixture() else {
            return;
        };
        let model = Arc::new(yinhe_test_helpers::make_test_model());
        let view = async_view_from_uniforms(&base);
        let hidden1 = yinhe_types::HiddenNotes::default();
        let mut hidden2 = yinhe_types::HiddenNotes::default();
        hidden2.insert(1, 60);
        let mut hidden3 = yinhe_types::HiddenNotes::default();
        hidden3.insert(2, 60);
        let mut scheduler = ArrScheduler::default();
        let mut budget = SharedFrameBudget::default();
        let repaint = eframe::egui::Context::default();

        // 先启动 revision=1 的旧构建，随后当前请求切到 revision=2。
        let old = async_request_for(&model, &view, &[true], &hidden1, 1, 11);
        let _ = step_async_frame(
            &mut scheduler,
            &mut renderer,
            &mut ctx,
            &mut budget,
            &base,
            viewport,
            Some(old),
            Some(repaint.clone()),
        );
        // 等旧任务完成并进入结果箱；下一帧切到新 revision 后必须拒绝该结果。
        std::thread::sleep(std::time::Duration::from_millis(20));

        let new_rev = async_request_for(&model, &view, &[true], &hidden1, 2, 11);
        let new_key = new_rev.meta.key;
        let _ = step_async_frame(
            &mut scheduler,
            &mut renderer,
            &mut ctx,
            &mut budget,
            &base,
            viewport,
            Some(new_rev),
            Some(repaint.clone()),
        );
        let mut settled_rev = false;
        for _ in 0..500 {
            let req = async_request_for(&model, &view, &[true], &hidden1, 2, 11);
            let _ = step_async_frame(
                &mut scheduler,
                &mut renderer,
                &mut ctx,
                &mut budget,
                &base,
                viewport,
                Some(req),
                Some(repaint.clone()),
            );
            if renderer.note_layer_cache_key(0) == Some(new_key)
                && scheduler.perf_snapshot().note_uploads >= 1
            {
                settled_rev = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(settled_rev, "revision=2 的新结果应最终发布");

        // 同数量但不同隐藏音符身份：hidden_hash 不同，旧结果必须被拒绝。
        let h_key2 = async_request_for(&model, &view, &[true], &hidden2, 2, 11)
            .meta
            .key;
        let h_key3 = async_request_for(&model, &view, &[true], &hidden3, 2, 11)
            .meta
            .key;
        assert_ne!(h_key2, h_key3, "隐藏音符身份应进入音符层缓存键");
        let old_hidden = async_request_for(&model, &view, &[true], &hidden2, 2, 11);
        let _ = step_async_frame(
            &mut scheduler,
            &mut renderer,
            &mut ctx,
            &mut budget,
            &base,
            viewport,
            Some(old_hidden),
            Some(repaint.clone()),
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
        let new_hidden = async_request_for(&model, &view, &[true], &hidden3, 2, 11);
        let _ = step_async_frame(
            &mut scheduler,
            &mut renderer,
            &mut ctx,
            &mut budget,
            &base,
            viewport,
            Some(new_hidden),
            Some(repaint.clone()),
        );
        let mut settled_hidden = false;
        for _ in 0..500 {
            let req = async_request_for(&model, &view, &[true], &hidden3, 2, 11);
            let _ = step_async_frame(
                &mut scheduler,
                &mut renderer,
                &mut ctx,
                &mut budget,
                &base,
                viewport,
                Some(req),
                Some(repaint.clone()),
            );
            if renderer.note_layer_cache_key(0) == Some(h_key3) {
                settled_hidden = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(settled_hidden, "新隐藏音符身份结果应最终发布");
        let perf = scheduler.perf_snapshot();
        assert!(
            perf.note_results_rejected >= 1,
            "旧 revision/隐藏身份结果应至少拒绝一次: {perf:?}"
        );
        let _ = wgpu_state.device.poll(wgpu::PollType::wait_indefinitely());
    }
    #[test]
    fn async_note_result_rejects_stale_track_mask_and_reset_discards_document() {
        let Some((_wgpu_state, mut renderer, mut ctx, base, viewport)) = ar_fixture() else {
            return;
        };
        let model = Arc::new(yinhe_test_helpers::make_test_model());
        let view = async_view_from_uniforms(&base);
        let hidden = yinhe_types::HiddenNotes::default();
        let mut scheduler = ArrScheduler::default();
        let mut budget = SharedFrameBudget::default();
        let repaint = eframe::egui::Context::default();

        // 启动旧轨道显隐版本的构建，随后当前请求切到新 tv_hash。
        let old = async_request_for(&model, &view, &[true], &hidden, 1, 11);
        let _ = step_async_frame(
            &mut scheduler,
            &mut renderer,
            &mut ctx,
            &mut budget,
            &base,
            viewport,
            Some(old),
            Some(repaint.clone()),
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
        let new = async_request_for(&model, &view, &[true], &hidden, 1, 12);
        let new_key = new.meta.key;
        let _ = step_async_frame(
            &mut scheduler,
            &mut renderer,
            &mut ctx,
            &mut budget,
            &base,
            viewport,
            Some(new),
            Some(repaint.clone()),
        );
        let mut settled_track_mask = false;
        for _ in 0..500 {
            let req = async_request_for(&model, &view, &[true], &hidden, 1, 12);
            let _ = step_async_frame(
                &mut scheduler,
                &mut renderer,
                &mut ctx,
                &mut budget,
                &base,
                viewport,
                Some(req),
                Some(repaint.clone()),
            );
            if renderer.note_layer_cache_key(0) == Some(new_key) {
                settled_track_mask = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(settled_track_mask, "新轨道显隐版本应最终发布");
        assert!(
            scheduler.perf_snapshot().note_results_rejected >= 1,
            "旧轨道显隐结果必须被拒绝"
        );

        // 切换文档：重置丢弃旧前缓冲与后台代次，旧层像素不得继续显示。
        scheduler.reset();
        let model2 = Arc::new(yinhe_test_helpers::make_test_model());
        let new_doc = async_request_for(&model2, &view, &[true], &hidden, 1, 12);
        let new_doc_key = new_doc.meta.key;
        let (first, _) = step_async_frame(
            &mut scheduler,
            &mut renderer,
            &mut ctx,
            &mut budget,
            &base,
            viewport,
            Some(new_doc),
            Some(repaint.clone()),
        );
        assert!(
            matches!(first.paint, PaintPlan::Blank),
            "切换文档后旧纹理不得显示"
        );
        let mut settled_doc = false;
        for _ in 0..500 {
            let req = async_request_for(&model2, &view, &[true], &hidden, 1, 12);
            let _ = step_async_frame(
                &mut scheduler,
                &mut renderer,
                &mut ctx,
                &mut budget,
                &base,
                viewport,
                Some(req),
                Some(repaint.clone()),
            );
            if renderer.note_layer_cache_key(0) == Some(new_doc_key)
                && scheduler.perf_snapshot().draws >= 2
            {
                settled_doc = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(settled_doc, "新文档异步层应自动上传并完成绘制");
    }

    #[test]
    fn async_zoom_preserves_old_texture_until_new_result_draws() {
        let Some((wgpu_state, mut renderer, mut ctx, base, viewport)) = ar_fixture() else {
            return;
        };
        let device = wgpu_state.device.clone();
        let queue = wgpu_state.queue.clone();
        let model = Arc::new(yinhe_test_helpers::make_test_model());
        let view = async_view_from_uniforms(&base);
        let hidden = yinhe_types::HiddenNotes::default();
        let mut scheduler = ArrScheduler::default();
        let mut budget = SharedFrameBudget::default();
        let repaint = eframe::egui::Context::default();

        // 先完成初始异步层并读取旧纹理像素。
        let _ = step_async_frame(
            &mut scheduler,
            &mut renderer,
            &mut ctx,
            &mut budget,
            &base,
            viewport,
            Some(async_request_for(&model, &view, &[true], &hidden, 1, 11)),
            Some(repaint.clone()),
        );
        let mut drawn = false;
        for _ in 0..500 {
            let (_, _) = step_async_frame(
                &mut scheduler,
                &mut renderer,
                &mut ctx,
                &mut budget,
                &base,
                viewport,
                Some(async_request_for(&model, &view, &[true], &hidden, 1, 11)),
                Some(repaint.clone()),
            );
            if scheduler.perf_snapshot().draws >= 1 {
                drawn = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(drawn, "初始异步层应完成绘制");
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let old_raw = read_rgba(&device, &queue, ctx.front_texture(), viewport.0, viewport.1);

        // 缩小时间轴：旧音符层窗口不再覆盖新可见范围，新请求在后台构建，
        // 当前帧必须保留旧纹理重投影预览。
        let mut moved = base;
        moved.pixels_per_tick = 0.25;
        let moved_view = async_view_from_uniforms(&moved);
        let (out, _) = step_async_frame(
            &mut scheduler,
            &mut renderer,
            &mut ctx,
            &mut budget,
            &moved,
            viewport,
            Some(async_request_for(
                &model,
                &moved_view,
                &[true],
                &hidden,
                1,
                11,
            )),
            Some(repaint.clone()),
        );
        assert!(
            matches!(out.paint, PaintPlan::Preview(_)),
            "等待新层期间应显示旧画面重投影预览"
        );
        let waiting_raw = read_rgba(&device, &queue, ctx.front_texture(), viewport.0, viewport.1);
        assert_eq!(waiting_raw, old_raw, "等待新层不得改写旧前缓冲像素");
        let perf = scheduler.perf_snapshot();
        assert!(perf.note_preview_frames >= 1);
        assert!(
            perf.note_preview_clamp_ratio_max > 0.0,
            "部分重叠平移应记录 Clamp"
        );

        // 持续给出最新请求，最终应自动上传并绘制，无需额外输入。
        let mut settled = false;
        for _ in 0..500 {
            let (out, _) = step_async_frame(
                &mut scheduler,
                &mut renderer,
                &mut ctx,
                &mut budget,
                &moved,
                viewport,
                Some(async_request_for(
                    &model,
                    &moved_view,
                    &[true],
                    &hidden,
                    1,
                    11,
                )),
                Some(repaint.clone()),
            );
            if scheduler.perf_snapshot().note_uploads >= 2
                && scheduler.perf_snapshot().draws >= 2
                && matches!(out.paint, PaintPlan::Preview(_))
            {
                settled = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(settled, "停稳后后台结果应自动上传并完成最终绘制");
        assert!(scheduler.perf_snapshot().note_results_rejected == 0);
        let _ = wgpu_state.device.poll(wgpu::PollType::wait_indefinitely());
    }
    #[test]
    fn cancellation_only_for_hard_invalidation_or_disjoint_view() {
        let base = ArrNoteBuildMeta {
            key: 1,
            model_id: 7,
            revision: 3,
            tv_hash: 11,
            hidden_hash: 13,
            summary_block: 0,
            merge_gap_ticks: 10,
            win_lo: 100.0,
            win_hi: 500.0,
            track_range: (2, 6),
            visible_lo: 200.0,
            visible_hi: 400.0,
            visible_tracks: (3, 5),
        };
        // 同窗口或部分重叠移动：不中断正在执行的构建。
        let same = base;
        assert!(!note_request_should_cancel(base, same));
        let overlapping = ArrNoteBuildMeta {
            key: 2,
            win_lo: 150.0,
            win_hi: 550.0,
            visible_lo: 420.0,
            visible_hi: 600.0,
            track_range: (3, 7),
            visible_tracks: (5, 6),
            ..base
        };
        assert!(!note_request_should_cancel(base, overlapping));
        // 完全离开时间窗口或可见轨道：可取消。
        let far_time = ArrNoteBuildMeta {
            key: 3,
            win_lo: 480.0,
            win_hi: 900.0,
            visible_lo: 501.0,
            visible_hi: 700.0,
            ..base
        };
        assert!(note_request_should_cancel(base, far_time));
        let far_tracks = ArrNoteBuildMeta {
            key: 4,
            track_range: (6, 9),
            visible_tracks: (6, 8),
            ..base
        };
        assert!(note_request_should_cancel(base, far_tracks));
        // 硬失效：文档/数据 revision、轨道显隐、隐藏音符身份。
        for changed in [
            ArrNoteBuildMeta {
                model_id: 8,
                ..base
            },
            ArrNoteBuildMeta {
                revision: 4,
                ..base
            },
            ArrNoteBuildMeta {
                tv_hash: 12,
                ..base
            },
            ArrNoteBuildMeta {
                hidden_hash: 14,
                ..base
            },
        ] {
            assert!(note_request_should_cancel(base, changed));
        }
    }
}
