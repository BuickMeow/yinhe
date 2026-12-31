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
use std::time::Instant;

use yinhe_types::HiddenFilter;
use yinhe_wgpu::{GpuTimingPoll, InstanceRenderer, NoteInstance, Uniforms};

use super::note_build::{
    ArrNoteBuildInputs, ArrNoteBuildMeta, ArrNoteBuildOutput, arr_note_layer_key_for_meta,
    arr_window_note_signature_at, candidate_still_valid, upload_arr_note_instances,
};
use super::note_worker::NoteWorker;

use crate::gpu_view::{FrameOutput, PaintPlan, TexturePlacement, ViewParams};
use crate::paint_budget::{CanvasKind, SharedFrameBudget};
use crate::render_context::{GpuCompletion, RenderContext};
use crate::render_context::{Presentation, UiWake};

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
pub(crate) struct ArrPrepAccum {
    pub(crate) frames: u64,
    pub(crate) note_rebuilds: u64,
    pub(crate) note_total_ms_sum: f64,
    pub(crate) note_total_ms_max: f64,
    pub(crate) note_build_ms_sum: f64,
    pub(crate) note_build_ms_max: f64,
    pub(crate) note_summary_ms_sum: f64,
    pub(crate) note_summary_ms_max: f64,
    pub(crate) note_raw_ms_sum: f64,
    pub(crate) note_raw_ms_max: f64,
    pub(crate) note_summary_segments: u64,
    pub(crate) note_candidates: u64,
    pub(crate) note_emitted: u64,
    pub(crate) folded_ms_sum: f64,
    pub(crate) folded_ms_max: f64,
    pub(crate) automation_ms_sum: f64,
    pub(crate) automation_ms_max: f64,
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
    pub gpu_ready: u64,
    pub gpu_invalid: u64,
    pub gpu_total_ms_sum: f64,
    pub last_gpu_ms: Option<f64>,
    /// CPU 准备阶段累计（与 YIN_PERF 诊断窗口共用同一累计结构）。
    pub prep: ArrPrepAccum,
    // ── P2 异步音符准备观测 ──
    pub note_jobs_submitted: u64,
    pub note_worker_builds_completed: u64,
    pub note_results_received: u64,
    pub note_results_deferred: u64,
    pub note_results_rejected: u64,
    pub note_uploads: u64,
    pub note_worker_build_ms_max: f64,
    pub note_upload_ms_max: f64,
    pub note_preview_frames: u64,
    pub note_old_texture_age_ms_max: f64,
    pub note_preview_clamp_ratio_max: f32,
    pub note_effective_displays: u64,
}

#[derive(Clone, Copy)]
struct ArrFront {
    content_sig: u64,
    data_sig: u64,
    scene: ViewParams,
    uv_max: (f32, f32),
    /// 前缓冲像素所在目标代次；尺寸切换后的旧画面不能原地重画到新目标。
    target_generation: u64,
    /// 前缓冲像素绘制时使用的 GPU 音符层键。
    note_key: u64,
    /// 实际绘制该前纹理时的音符层元数据；后续 GPU 层被上传替换不改这里。
    note_meta: Option<ArrNoteBuildMeta>,
}

const KEY_WORDS: usize = yinhe_types::KEY_COUNT.div_ceil(64);
type NoteKeyMask = [u64; KEY_WORDS];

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
    pub wake: UiWake,
}

#[derive(Default)]
pub(crate) struct ArrScheduler {
    front: Option<ArrFront>,
    in_flight: Option<GpuCompletion>,
    target_generation: u64,
    perf: ArrPerfSnapshot,
    prep_window: ArrPrepAccum,
    note_worker: Option<NoteWorker<ArrNoteBuildInputs>>,
    /// 当前 GPU 音符层内容对应的构建元数据（异步路径校验覆盖率）。
    gpu_note_meta: Option<ArrNoteBuildMeta>,
    front_updated_at: Option<Instant>,
    note_submitted_meta: Option<ArrNoteBuildMeta>,
    last_worker_builds_completed: u64,
    note_deferred_key: Option<u64>,
    /// 当前 GPU 音符层已包含的隐藏 key 掩码，用于局部隐藏/恢复更新。
    gpu_hidden_keys: NoteKeyMask,
    /// 当前 GPU 音符层已包含的各 key 音符修订快照。
    applied_note_revisions: Option<[u64; yinhe_types::KEY_COUNT]>,
}

#[derive(Clone, Copy, Debug)]
enum NoteRejectReason {
    Identity,
    Coverage,
    Superseded,
    Upload,
    NoRequest,
}

#[derive(Clone, Copy, Debug)]
enum CompletedNoteAction {
    Defer,
    Reject(NoteRejectReason),
    Handle,
}

/// 对已完成的后台音符结果只作一次决定：延期、拒收或上传。
fn decide_completed_note(
    meta: ArrNoteBuildMeta,
    current: Option<ArrNoteBuildMeta>,
    gpu_cover: Option<ArrNoteBuildMeta>,
    model: Option<&yinhe_core::YinModel>,
) -> CompletedNoteAction {
    let Some(current) = current else {
        return CompletedNoteAction::Reject(NoteRejectReason::NoRequest);
    };
    if !candidate_still_valid(&meta, &current, model) {
        return CompletedNoteAction::Reject(NoteRejectReason::Identity);
    }
    match gpu_cover {
        None if meta.covers(&current) => CompletedNoteAction::Handle,
        None => CompletedNoteAction::Reject(NoteRejectReason::Coverage),
        Some(gpu) if gpu.same_build_params(&current) => {
            if meta.same_build_params(&current) {
                CompletedNoteAction::Defer
            } else {
                CompletedNoteAction::Reject(NoteRejectReason::Superseded)
            }
        }
        Some(_) if !meta.covers(&current) => {
            CompletedNoteAction::Reject(NoteRejectReason::Coverage)
        }
        Some(gpu) if gpu.same_build_params(&meta) => CompletedNoteAction::Defer,
        Some(_) => CompletedNoteAction::Handle,
    }
}

/// 已提交的后台构建是否应协作取消：只对身份/候选窗口内容失效或已完全
/// 离开当前视口的旧请求取消；同文档缩放导致的窗口变化不取消仍有效的工作。
fn note_request_should_cancel(
    old: ArrNoteBuildMeta,
    current: ArrNoteBuildMeta,
    model: Option<&yinhe_core::YinModel>,
) -> bool {
    let invalid = !candidate_still_valid(&old, &current, model);
    let disjoint = old.win_hi < current.visible_lo
        || old.win_lo > current.visible_hi
        || old.track_range.1 <= current.visible_tracks.0
        || old.track_range.0 >= current.visible_tracks.1;
    invalid || disjoint
}

impl ArrScheduler {
    fn reject_note_result(&mut self, reason: NoteRejectReason) {
        self.perf.note_results_rejected = self.perf.note_results_rejected.saturating_add(1);
        #[cfg(feature = "tracy")]
        {
            tracy_client::plot!("AR result rejected", 1.0);
            match reason {
                NoteRejectReason::Identity => tracy_client::plot!("AR reject identity", 1.0),
                NoteRejectReason::Coverage => tracy_client::plot!("AR reject coverage", 1.0),
                NoteRejectReason::Superseded => tracy_client::plot!("AR reject superseded", 1.0),
                NoteRejectReason::Upload => tracy_client::plot!("AR reject upload", 1.0),
                NoteRejectReason::NoRequest => tracy_client::plot!("AR reject no request", 1.0),
            }
        }
        #[cfg(not(feature = "tracy"))]
        let _ = reason;
    }

    fn note_received(&mut self) {
        self.perf.note_results_received = self.perf.note_results_received.saturating_add(1);
        #[cfg(feature = "tracy")]
        tracy_client::plot!(
            "AR results received",
            self.perf.note_results_received as f64
        );
    }

    fn note_deferred(&mut self, meta: ArrNoteBuildMeta) {
        if self.note_deferred_key == Some(meta.key) {
            return;
        }
        self.note_deferred_key = Some(meta.key);
        self.perf.note_results_deferred = self.perf.note_results_deferred.saturating_add(1);
        #[cfg(feature = "tracy")]
        {
            tracy_client::plot!(
                "AR results deferred",
                self.perf.note_results_deferred as f64
            );
            tracy_client::plot!("AR deferred result waiting", 1.0);
        }
    }

    fn record_effective_display(&mut self) {
        self.perf.note_effective_displays = self.perf.note_effective_displays.saturating_add(1);
        #[cfg(feature = "tracy")]
        tracy_client::plot!(
            "AR effective display frames",
            self.perf.note_effective_displays as f64
        );
    }

    /// 当前已上传 GPU 音符层是否覆盖 `current` 的可见视口，
    /// 且其文档身份与候选窗口内容在当前模型上仍有效。
    fn gpu_layer_covering(
        &self,
        renderer: &InstanceRenderer,
        current: ArrNoteBuildMeta,
        model: Option<&yinhe_core::YinModel>,
    ) -> Option<ArrNoteBuildMeta> {
        let meta = self.gpu_note_meta?;
        (renderer.note_layer_cache_key(0) == Some(meta.key)
            && candidate_still_valid(&meta, &current, model)
            && meta.covers(&current))
        .then_some(meta)
    }

    /// 前纹理保存的绘制元数据是否仍有效：布局/文档身份由 `data_sig` 判断，
    /// 音符内容必须用前纹理自己的窗口在当前模型上重算校验。
    fn front_data_valid(
        &self,
        data_sig: u64,
        current: Option<ArrNoteBuildMeta>,
        model: Option<&yinhe_core::YinModel>,
    ) -> bool {
        let Some(front) = self.front else {
            return false;
        };
        if front.data_sig != data_sig {
            return false;
        }
        let (Some(meta), Some(current)) = (front.note_meta, current) else {
            return true;
        };
        candidate_still_valid(&meta, &current, model)
    }

    /// 当前 GPU 音符层内容在当前模型上仍有效（按该层自己的窗口/身份校验），
    /// 不要求它覆盖当前视口；不覆盖时可重画旧投影作为连续预览。
    fn gpu_layer_valid(
        &self,
        renderer: &InstanceRenderer,
        current: Option<ArrNoteBuildMeta>,
        model: Option<&yinhe_core::YinModel>,
    ) -> bool {
        let Some(meta) = self.gpu_note_meta else {
            return false;
        };
        let Some(current) = current else {
            return false;
        };
        renderer.note_layer_cache_key(0) == Some(meta.key)
            && candidate_still_valid(&meta, &current, model)
    }

    fn take_completed_with_key(&self, key: u64) -> Option<ArrNoteBuildOutput> {
        self.note_worker
            .as_ref()?
            .take_completed_where(|output| output.meta.key == key)
            .map(|(_, output)| output)
    }

    /// 文档切换/破坏性重置：丢弃旧画面与在途跟踪，保留已学习的 GPU 耗时。
    pub(crate) fn reset(&mut self) {
        self.front = None;
        self.in_flight = None;
        self.target_generation = 0;
        self.gpu_note_meta = None;
        self.front_updated_at = None;
        self.note_submitted_meta = None;
        self.note_deferred_key = None;
        self.gpu_hidden_keys = [0; KEY_WORDS];
        self.applied_note_revisions = None;
        if let Some(worker) = &self.note_worker {
            worker.reset();
        }
    }

    #[allow(dead_code)]
    pub(crate) fn perf_snapshot(&self) -> ArrPerfSnapshot {
        self.perf
    }

    fn record_prep(&mut self, prep: ArrPrepSample) {
        self.perf.prep.record(prep);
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
        let poll = renderer.poll_gpu_timing();
        paint_budget.record_timing_poll(CanvasKind::Ar, poll);
        match poll {
            GpuTimingPoll::Ready(t) => {
                self.perf.gpu_ready = self.perf.gpu_ready.saturating_add(1);
                self.perf.gpu_total_ms_sum += t.total_ms;
                #[cfg(feature = "tracy")]
                tracy_client::plot!("AR GPU ms", t.total_ms);
                self.perf.last_gpu_ms = Some(match self.perf.last_gpu_ms {
                    Some(old) => old * 0.7 + t.total_ms * 0.3,
                    None => t.total_ms,
                });
            }
            GpuTimingPoll::Invalid => {
                self.perf.gpu_invalid = self.perf.gpu_invalid.saturating_add(1);
            }
            GpuTimingPoll::Pending | GpuTimingPoll::Idle => {}
        }
    }

    fn finish_in_flight(&mut self) {
        if self.in_flight.as_ref().is_some_and(GpuCompletion::is_done) {
            self.in_flight = None;
        }
    }

    fn preview_for(&self, scene: &ViewParams) -> Option<TexturePlacement> {
        let front = self.front?;
        front.scene.placement_to(scene, front.uv_max)
    }

    fn record_preview_wait(&mut self, has_preview: bool, count_frame: bool, clamp_ratio: f32) {
        if has_preview {
            if count_frame {
                self.perf.note_preview_frames = self.perf.note_preview_frames.saturating_add(1);
            }
            self.perf.note_preview_clamp_ratio_max =
                self.perf.note_preview_clamp_ratio_max.max(clamp_ratio);
            #[cfg(feature = "tracy")]
            tracy_client::plot!("AR preview clamp ratio", f64::from(clamp_ratio));
        }
        if let Some(changed) = self.front_updated_at {
            let age_ms = changed.elapsed().as_secs_f64() * 1000.0;
            self.perf.note_old_texture_age_ms_max =
                self.perf.note_old_texture_age_ms_max.max(age_ms);
            #[cfg(feature = "tracy")]
            tracy_client::plot!("AR old texture age ms", age_ms);
        }
    }

    fn ensure_note_worker(&mut self, wake: &UiWake) {
        if self.note_worker.is_some() {
            return;
        }
        let wake = wake.clone();
        if let Some(worker) = NoteWorker::spawn(move || wake.notify()) {
            self.note_worker = Some(worker);
        }
    }

    fn handle_note_output(
        &mut self,
        renderer: &mut InstanceRenderer,
        current: ArrNoteBuildMeta,
        model: Option<&yinhe_core::YinModel>,
        hidden_keys: NoteKeyMask,
        output: ArrNoteBuildOutput,
    ) {
        self.note_received();
        let build_ms = output.build_ms;
        let stats = output.stats;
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
        let hard_ok = candidate_still_valid(&meta, &current, model);
        let summary_exact = meta.same_build_params(&current);
        let covers = meta.covers(&current);
        #[cfg(feature = "tracy")]
        tracy_client::plot!("AR result summary exact", f64::from(summary_exact));
        let _ = summary_exact;
        if !hard_ok {
            self.reject_note_result(NoteRejectReason::Identity);
            return;
        }
        if !covers {
            self.reject_note_result(NoteRejectReason::Coverage);
            return;
        }
        // GPU 图层已是最新精确 key 时，不允许更旧的 provisional 结果覆盖它。
        if renderer.note_layer_cache_key(0) == Some(current.key) && meta.key != current.key {
            self.reject_note_result(NoteRejectReason::Superseded);
            return;
        }
        let upload_started = Instant::now();
        let uploaded = upload_arr_note_instances(renderer, meta.key, output.notes);
        let upload_ms = upload_started.elapsed().as_secs_f64() * 1000.0;
        if uploaded || renderer.note_layer_cache_key(0) == Some(meta.key) {
            if uploaded {
                self.perf.note_uploads = self.perf.note_uploads.saturating_add(1);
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
                self.perf.prep.record_note_ready(ready);
                self.prep_window.record_note_ready(ready);
            }
            self.gpu_note_meta = Some(meta);
            self.gpu_hidden_keys = hidden_keys;
            self.applied_note_revisions = model.map(|m| m.note_revisions);
            #[cfg(feature = "tracy")]
            {
                let exact = meta.key == current.key;
                tracy_client::plot!("AR result upload ms", upload_ms);
                tracy_client::plot!("AR result upload max ms", self.perf.note_upload_ms_max);
                tracy_client::plot!("AR note content updates", self.perf.note_uploads as f64);
                tracy_client::plot!("AR result exact", f64::from(exact));
            }
        } else {
            self.reject_note_result(NoteRejectReason::Upload);
        }
    }

    /// 编辑/隐藏变化发生在当前音符层同窗口内时，只按受影响 key 重建聚合片段，
    /// 其余 key/轨道保持旧实例不变；失败则交回后台整层构建路径。
    fn try_local_note_patch(
        &mut self,
        renderer: &mut InstanceRenderer,
        request: &ArrNoteBuildInputs,
    ) -> bool {
        let (Some(gpu), Some(applied)) = (self.gpu_note_meta, self.applied_note_revisions) else {
            return false;
        };
        let current = request.meta;
        // 局部重建只依赖 GPU 层自己的窗口与构建参数；预取窗口随缩放变化
        // 时，只要旧窗口仍覆盖当前视口，就可先在旧窗口上局部修正再立即重画，
        // 无需等新窗口整层构建（也避免 Defer 的旧覆盖层被误判失效）。
        if current.doc_id != gpu.doc_id
            || current.tv_hash != gpu.tv_hash
            || renderer.note_layer_cache_key(0) != Some(gpu.key)
        {
            return false;
        }
        let hidden_keys = request.hidden_notes.key_mask();
        let revisions = request.model.note_revisions;
        let hidden_changed = gpu.hidden_hash != current.hidden_hash;
        let mut affected = [false; yinhe_types::KEY_COUNT];
        let mut any = false;
        for key in 0..yinhe_types::KEY_COUNT {
            let bit = 1u64 << (key % 64);
            let hidden_touched = hidden_changed
                && ((self.gpu_hidden_keys[key / 64] & bit) != 0
                    || (hidden_keys[key / 64] & bit) != 0);
            if applied[key] != revisions[key] || hidden_touched {
                affected[key] = true;
                any = true;
            }
        }
        if !any {
            return false;
        }
        let hidden_empty = request.hidden_notes.is_empty_hidden();
        let mut updated = ArrNoteBuildMeta {
            note_sig: arr_window_note_signature_at(&request.model, gpu.win_lo, gpu.win_hi),
            hidden_hash: current.hidden_hash,
            // 隐藏集合非空时无法在摘要段上按音符过滤，受影响 key 必须按原始层
            // 重建并标记为 0 档；其余 key 保持旧层自身的构建参数与窗口。
            summary_block: if hidden_empty { gpu.summary_block } else { 0 },
            ..gpu
        };
        updated.key = arr_note_layer_key_for_meta(&updated, request.hidden_notes.len());
        if updated.key == gpu.key {
            self.gpu_note_meta = Some(updated);
            self.gpu_hidden_keys = hidden_keys;
            self.applied_note_revisions = Some(revisions);
            return true;
        }
        let summary_block =
            (hidden_empty && gpu.summary_block != 0).then_some(gpu.summary_block as u32);
        // 受影响 key 的原始层重建彼此独立：交给已有并行构建器一次重建，
        // 避免全曲窗口下逐 key 串行扫描把 UI 帧拖长（每个 key 只读自己的桶）。
        let keys: Vec<u8> = affected
            .iter()
            .enumerate()
            .filter_map(|(key, &is_affected)| is_affected.then_some(key as u8))
            .collect();
        let built_rows = yinhe_wgpu::build_arr_notes_culled_in_window_for_keys(
            &keys,
            &*request.model,
            gpu.win_lo,
            gpu.win_hi,
            gpu.track_range,
            &request.track_visible,
            &request.hidden_notes,
            summary_block,
            updated.merge_gap_ticks,
        );
        let mut built: Vec<Option<Vec<NoteInstance>>> =
            (0..yinhe_types::KEY_COUNT).map(|_| None).collect();
        for (key, notes) in built_rows {
            built[key as usize] = Some(notes);
        }
        let Some(old_layer) = renderer.note_layer_instances(0) else {
            return false;
        };
        let mut new_layer = Vec::with_capacity(old_layer.len());
        let mut old_iter = old_layer.iter().peekable();
        for key_idx in 0..yinhe_types::KEY_COUNT {
            let key = key_idx as u8;
            if let Some(notes) = built[key_idx].take() {
                new_layer.extend(notes);
            }
            let affected_key = affected[key_idx];
            while let Some(inst) = old_iter.peek() {
                let inst = **inst;
                if inst.key() != key {
                    break;
                }
                old_iter.next();
                if !affected_key {
                    new_layer.push(inst);
                }
            }
        }
        if old_iter.peek().is_some() {
            return false;
        }
        if !upload_arr_note_instances(renderer, updated.key, new_layer) {
            return false;
        }
        self.gpu_note_meta = Some(updated);
        self.gpu_hidden_keys = hidden_keys;
        self.applied_note_revisions = Some(revisions);
        true
    }

    /// 向当前 front 目标提交一次完整 AR 绘制并更新前帧元数据；只有新画面
    /// 真正提交后才按公共呈现结论结束尺寸交接预览。
    #[allow(clippy::too_many_arguments)]
    fn submit_full_draw(
        &mut self,
        render_ctx: &mut RenderContext,
        renderer: &mut InstanceRenderer,
        mut uniforms: Uniforms,
        actual: (u32, u32),
        wake: &UiWake,
        front: ArrFront,
    ) {
        #[cfg(feature = "tracy")]
        let _draw_span = tracy_client::span!("AR::Draw");
        uniforms.automation_tick_origin = renderer.automation_curve_tick_origin();
        renderer.upload_uniforms(uniforms);
        let mut enc = render_ctx
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("arrangement_frame"),
            });
        renderer.draw(&mut enc, render_ctx.preview_view(), actual.0, actual.1);
        render_ctx.submit_commands(enc, renderer);
        let completion = GpuCompletion::watch(render_ctx.queue(), Some(wake), false);
        self.in_flight = Some(completion);
        self.front = Some(front);
        // 整帧已提交到当前目标：结束尺寸切换预览，显示新纹理。
        render_ctx.apply_presentation(Presentation::Ready);
        self.front_updated_at = Some(Instant::now());
        self.perf.draws = self.perf.draws.saturating_add(1);
        self.perf.texture_updates = self.perf.texture_updates.saturating_add(1);
        #[cfg(feature = "tracy")]
        tracy_client::plot!("AR texture draws", self.perf.draws as f64);
        self.record_effective_display();
    }

    pub(crate) fn frame(&mut self, req: ArrFrameRequest<'_>) -> FrameOutput {
        #[cfg(feature = "tracy")]
        let _sched_span = tracy_client::span!("AR::Scheduler");
        let prep = req.prep;
        self.record_prep(prep);
        let mut note_request = req.note_request;
        let wake = req.wake.clone();
        req.render_ctx.poll_device();
        self.poll_timing(req.renderer, req.paint_budget);
        self.finish_in_flight();

        let frame = req.render_ctx.frame_info(req.requested_physical);
        let resized = self.target_generation != frame.generation;
        if resized {
            self.target_generation = frame.generation;
            // 尺寸切换：共享呈现层保留上一张有效纹理作为过渡预览；保留
            // front 元数据继续重投影显示，只解除旧目标上的在途阻塞。
            self.in_flight = None;
        }

        let (actual_w, actual_h) = frame.actual;
        if actual_w == 0 || actual_h == 0 {
            return FrameOutput {
                paint: PaintPlan::Blank,
                repaint: false,
            };
        }
        if self.front.is_none() {
            // 画面已被显式丢弃（文档切换/重置）：旧尺寸交接预览也不得继续显示。
            req.render_ctx.apply_presentation(Presentation::Cleared);
        }

        let current_note_meta = note_request.as_ref().map(|request| request.meta);
        let current_hidden_keys = note_request
            .as_ref()
            .map_or([0; KEY_WORDS], |request| request.hidden_notes.key_mask());
        // 候选校验统一用本帧当前请求持有的模型（不复制模型）；请求在
        // 提交点被 move 后仍在后续校验中使用。
        let model_arc = note_request
            .as_ref()
            .map(|request| Arc::clone(&request.model));
        let current_model = model_arc.as_deref();
        if current_note_meta.is_some() {
            self.ensure_note_worker(&wake);
        }
        if let Some(worker) = self.note_worker.as_ref() {
            let completed = worker.builds_completed();
            if completed > self.last_worker_builds_completed {
                let delta = completed - self.last_worker_builds_completed;
                self.last_worker_builds_completed = completed;
                self.perf.note_worker_builds_completed =
                    self.perf.note_worker_builds_completed.saturating_add(delta);
                #[cfg(feature = "tracy")]
                tracy_client::plot!(
                    "AR builds completed",
                    self.perf.note_worker_builds_completed as f64
                );
            }
        }
        let completed_meta = self
            .note_worker
            .as_ref()
            .and_then(|worker| worker.with_completed(|output| output.meta));
        let gpu_cover_before = if completed_meta.is_some() {
            current_note_meta
                .and_then(|cur| self.gpu_layer_covering(req.renderer, cur, current_model))
        } else {
            None
        };
        if let Some(meta) = completed_meta {
            let action =
                decide_completed_note(meta, current_note_meta, gpu_cover_before, current_model);
            if matches!(action, CompletedNoteAction::Defer) {
                self.note_deferred(meta);
            } else if let Some(output) = self.take_completed_with_key(meta.key) {
                self.note_deferred_key = None;
                match action {
                    CompletedNoteAction::Defer => unreachable!(),
                    CompletedNoteAction::Reject(reason) => {
                        drop(output);
                        self.note_received();
                        self.reject_note_result(reason);
                    }
                    CompletedNoteAction::Handle => {
                        let current =
                            current_note_meta.expect("handle action requires current request");
                        self.handle_note_output(
                            req.renderer,
                            current,
                            current_model,
                            current_hidden_keys,
                            output,
                        );
                    }
                }
            }
        } else if self.note_worker.is_some() {
            self.note_deferred_key = None;
            #[cfg(feature = "tracy")]
            tracy_client::plot!("AR deferred result waiting", 0.0);
        }

        if let (Some(old), Some(current)) = (self.note_submitted_meta, current_note_meta)
            && let Some(worker) = self.note_worker.as_ref()
            && note_request_should_cancel(old, current, current_model)
        {
            // 最新提交的请求可能仍是 pending（被后续请求覆盖），只有真实
            // running 的 key 与它一致时才协作取消。
            worker.cancel_running_if_key(old.key);
        }
        if let Some(request) = note_request.as_ref() {
            self.try_local_note_patch(req.renderer, request);
        }
        // 本帧统一计算一次上传后 GPU 层的覆盖/内容有效性，后续预取、精确判定
        // 与层可用性共用同一结果，避免重复按候选窗口重算内容指纹。
        let gpu_cover_after = current_note_meta
            .and_then(|cur| self.gpu_layer_covering(req.renderer, cur, current_model));
        let gpu_current_meta = current_note_meta
            .and_then(|current| gpu_cover_after.filter(|gpu| gpu.same_build_params(&current)));
        // GPU 层已覆盖且参数精确时，若已完成邮箱里已有预取结果就保留它，
        // 不再追赶连续变化的目标窗口（否则往返/高速移动会持续空转构建）。
        let gpu_exact_current_after = gpu_current_meta.is_some();
        let waiting_meta = self
            .note_worker
            .as_ref()
            .and_then(|worker| worker.with_completed(|output| output.meta));
        let mut hold_prefetch = gpu_exact_current_after && waiting_meta.is_some();
        if gpu_exact_current_after {
            // 目标窗口完全落在当前 GPU 窗口内时，构建它不会带来任何新内容，
            // 避免把“先收窄再扩宽”的中间窗口当成下一窗口；即使邮箱里已有等待的
            // 预取结果，也不能为这种目标窗口替换它。
            let desired_contained_in_gpu = match (gpu_current_meta, note_request.as_ref()) {
                (Some(gpu), Some(request)) => {
                    request.meta.same_document_identity(&gpu)
                        && request.meta.same_build_params(&gpu)
                        && gpu.covers_window(&request.meta)
                }
                _ => false,
            };
            if desired_contained_in_gpu {
                hold_prefetch = true;
            } else if let (Some(waiting), Some(request)) = (waiting_meta, note_request.as_ref()) {
                let desired = request.meta;
                // 新目标严格包含已完成的预取窗口时才替换它（例如先遇到窄窗口，
                // 随后扩展成更宽的下一窗口）；往返场景的平移窗口互不包含，不追赶。
                let strictly_larger = desired.win_lo < waiting.win_lo
                    || desired.win_hi > waiting.win_hi
                    || desired.track_range.0 < waiting.track_range.0
                    || desired.track_range.1 > waiting.track_range.1;
                if candidate_still_valid(&waiting, &desired, current_model)
                    && desired.same_build_params(&waiting)
                    && desired.covers_window(&waiting)
                    && strictly_larger
                {
                    hold_prefetch = false;
                }
            }
        }
        // 只有任务仍在当前请求且 GPU 层没有对应 key 时才提交；覆盖旧 pending。
        if let Some(request) = note_request.take() {
            let desired_key = request.meta.key;
            let request_meta = request.meta;
            if !hold_prefetch
                && req.renderer.note_layer_cache_key(0) != Some(desired_key)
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

        let uv_max = frame.uv_max;
        let scene = ViewParams::from_uniforms(req.uniforms);
        let gpu_note_key = req.renderer.note_layer_cache_key(0).unwrap_or(0);
        let layer_can_cover = current_note_meta.is_none_or(|_| gpu_cover_after.is_some());

        // 数据/布局/显隐失效，或前纹理窗口内音符在当前模型上已有变化：
        // 旧纹理像素不再对应当前内容，不能原样当作前帧显示。但若新音符层
        // 已就绪/可在旧投影上补画，应先重画再交接，而不是先清空整层等待。
        let front_invalid = self.front.is_some()
            && !self.front_data_valid(req.data_sig, current_note_meta, current_model);
        let mut draw_now = false;
        if front_invalid {
            if current_note_meta.is_some() && gpu_cover_after.is_some() {
                // 新层覆盖当前视口：本帧直接整帧重画到当前目标（即使上一提交
                // 仍在途，队列顺序保证新命令在旧命令之后执行，画面不会先清空）。
                draw_now = true;
            } else if let Some(front) = self.front
                && !resized
                && front.target_generation == frame.generation
                && front.scene.same_layout(&scene)
                && front.scene.transform_compatible(&scene)
                && self.gpu_layer_valid(req.renderer, current_note_meta, current_model)
            {
                // 新层暂未覆盖新视口，但旧层内容已有效：按旧投影重画旧尺寸画面
                // 更新受影响区域，再按 TexturePlacement 重投影作为过渡预览。
                let mut draw_uniforms = *req.uniforms;
                front.scene.apply_to_uniforms(&mut draw_uniforms);
                let new_front = ArrFront {
                    content_sig: req.content_sig,
                    data_sig: req.data_sig,
                    scene: front.scene,
                    uv_max: front.uv_max,
                    target_generation: frame.generation,
                    note_key: gpu_note_key,
                    note_meta: self.gpu_note_meta,
                };
                self.submit_full_draw(
                    req.render_ctx,
                    req.renderer,
                    draw_uniforms,
                    (actual_w, actual_h),
                    &wake,
                    new_front,
                );
                let preview = self
                    .preview_for(&scene)
                    .map(PaintPlan::Preview)
                    .unwrap_or(PaintPlan::Blank);
                return FrameOutput {
                    paint: preview,
                    repaint: false,
                };
            } else {
                // 没有可安全替代的画面（文档切换/布局不兼容/新层未就绪）：
                // 旧几何不得重现，显式失效并释放尺寸交接预览。
                self.front = None;
                self.front_updated_at = None;
                req.render_ctx.apply_presentation(Presentation::Cleared);
            }
        }

        let preview = self.preview_for(&scene);
        let preview_paint = preview.map(PaintPlan::Preview).unwrap_or(PaintPlan::Blank);
        let preview_clamp = preview.map(|p| p.clamp_ratio()).unwrap_or(1.0);
        if !layer_can_cover {
            self.record_preview_wait(
                matches!(preview_paint, PaintPlan::Preview(_)),
                true,
                preview_clamp,
            );
            #[cfg(feature = "tracy")]
            tracy_client::plot!("AR waiting note layer", 1.0);
            return FrameOutput {
                paint: preview_paint,
                repaint: false,
            };
        }
        #[cfg(feature = "tracy")]
        tracy_client::plot!("AR waiting note layer", 0.0);

        let front_matches_gpu = !draw_now
            && !front_invalid
            && !req.force_redraw
            && self.front.is_some_and(|f| {
                f.content_sig == req.content_sig
                    && f.data_sig == req.data_sig
                    && f.scene.bits_eq(&scene)
                    && f.note_key == gpu_note_key
            });
        if front_matches_gpu {
            // 同身份、内容有效且覆盖当前视口，摘要档位/合并间距一致才计精确；
            // 仅构建窗口不同不改变当前可见内容。过渡参数不计精确画面。
            let exact_params = current_note_meta.is_none_or(|current| {
                gpu_cover_after.is_some_and(|meta| meta.same_build_params(&current))
            });
            if exact_params {
                #[cfg(feature = "tracy")]
                let _exact_span = tracy_client::span!("AR::Exact");
                self.perf.exact_frames = self.perf.exact_frames.saturating_add(1);
            }
            self.record_effective_display();
            return FrameOutput {
                paint: preview_paint,
                repaint: false,
            };
        }

        if self.in_flight.is_some() && !draw_now {
            #[cfg(feature = "tracy")]
            let _busy_span = tracy_client::span!("AR::BusyReuse");
            self.perf.busy_reuse_frames = self.perf.busy_reuse_frames.saturating_add(1);
            self.record_preview_wait(
                matches!(preview_paint, PaintPlan::Preview(_)),
                false,
                preview_clamp,
            );
            return FrameOutput {
                paint: preview_paint,
                repaint: !wake.is_some(),
            };
        }

        // 重投影只负责显示：GPU 空闲或前帧已失效且新层可覆盖时必须立即推进绘制。
        let new_front = ArrFront {
            content_sig: req.content_sig,
            data_sig: req.data_sig,
            scene,
            uv_max,
            target_generation: frame.generation,
            note_key: gpu_note_key,
            note_meta: self.gpu_note_meta,
        };
        self.submit_full_draw(
            req.render_ctx,
            req.renderer,
            *req.uniforms,
            (actual_w, actual_h),
            &wake,
            new_front,
        );
        FrameOutput {
            paint: PaintPlan::Preview(TexturePlacement::identity(&scene, uv_max)),
            repaint: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{headless_render_state, read_rgba};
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

    type ArFixture = (
        Arc<eframe::egui_wgpu::RenderState>,
        InstanceRenderer,
        RenderContext,
        Uniforms,
        (u32, u32),
    );

    fn ar_renderer(wgpu_state: &Arc<eframe::egui_wgpu::RenderState>) -> InstanceRenderer {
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
        renderer
    }

    fn ar_fixture() -> Option<ArFixture> {
        let wgpu_state = headless_render_state()?;
        let renderer = ar_renderer(&wgpu_state);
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

    /// 普通 AR 与浮动 AR 各自持有独立上下文/调度器：一方的平移、重投影
    /// 和呈现计划不得改写另一方的前帧或目标纹理。
    #[test]
    fn ordinary_and_floating_ar_schedulers_keep_independent_fronts() {
        let Some((wgpu_state, mut renderer1, mut ctx1, base, viewport)) = ar_fixture() else {
            return;
        };
        let mut renderer2 = ar_renderer(&wgpu_state);
        let mut ctx2 =
            RenderContext::from_render_state(Arc::clone(&wgpu_state), viewport.0, viewport.1);
        let mut sched1 = ArrScheduler::default();
        let mut sched2 = ArrScheduler::default();
        let mut budget = SharedFrameBudget::default();
        let first = run_ar_frame(
            &mut sched1,
            &mut renderer1,
            &mut ctx1,
            &mut budget,
            &base,
            viewport,
            1,
            1,
            false,
        );
        assert!(matches!(first.paint, PaintPlan::Preview(_)));
        let mut panned = base;
        panned.scroll_x = 18.0;
        let second = run_ar_frame(
            &mut sched2,
            &mut renderer2,
            &mut ctx2,
            &mut budget,
            &panned,
            viewport,
            2,
            2,
            false,
        );
        assert!(matches!(second.paint, PaintPlan::Preview(_)));
        assert_ne!(ctx1.preview_texture_id(), ctx2.preview_texture_id());
        assert_eq!(sched1.perf_snapshot().draws, 1);
        assert_eq!(sched2.perf_snapshot().draws, 1);
        let still = run_ar_frame(
            &mut sched1,
            &mut renderer1,
            &mut ctx1,
            &mut budget,
            &base,
            viewport,
            1,
            1,
            false,
        );
        assert!(matches!(still.paint, PaintPlan::Preview(_)));
        assert_eq!(sched1.perf_snapshot().draws, 1);
        assert_eq!(ctx1.actual_size(), viewport);
        assert_eq!(ctx2.actual_size(), viewport);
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
    ) -> FrameOutput {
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
            wake: UiWake::default(),
        })
    }

    #[test]
    fn ar_texture_placement_handles_zero_key_height_and_scroll() {
        let old = ViewParams::from_uniforms(&ar_uniforms(10.0, 80.0, 0.1, 1280.0));
        let new = ViewParams::from_uniforms(&ar_uniforms(50.0, 120.0, 0.2, 1280.0));
        let p = crate::gpu_view::texture_placement(&old, &new, (1.0, 1.0))
            .expect("AR 平移/缩放应可重投影");
        // x: 时间缩放 2x；旧竖线 x=0 映射到新坐标：
        // 200*(1-2) + 10*2 - 50 = -230。
        let expected_min_x = 200.0 * (1.0 - 2.0) + 10.0 * 2.0 - 50.0;
        assert!((p.min_x - expected_min_x).abs() < 1e-3, "min_x={}", p.min_x);
        // y: 轨道像素坐标仅平移，不随 key_height=0 缩放。
        assert!((p.min_y - (80.0 - 120.0)).abs() < 1e-3);
        assert!((p.size_y - 360.0).abs() < 1e-3);
    }

    #[test]
    fn ar_lane_height_zoom_previews_with_vertical_reprojection_while_busy() {
        let Some((_wgpu_state, mut renderer, mut ctx, mut base, viewport)) = ar_fixture() else {
            return;
        };
        let mut scheduler = ArrScheduler::default();
        let mut budget = SharedFrameBudget::default();
        let first = run_ar_frame(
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
        assert!(matches!(first.paint, PaintPlan::Preview(_)));

        // GPU 忙时仅放大行高并保持同一滚动锚点：用 ay=新/旧、by=旧scroll*ay-新scroll
        // 重投影旧画面，不得 Blank。
        scheduler.in_flight = Some(GpuCompletion {
            done: Arc::new(AtomicBool::new(false)),
            done_at: None,
        });
        base.lane_height = 80.0;
        base.scroll_y = 80.0;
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
        assert!(
            matches!(out.paint, PaintPlan::Preview(_)),
            "行高缩放 GPU 忙时应返回预览而非 Blank"
        );
    }

    #[test]
    fn overlap_detects_when_old_view_no_longer_covers_any_current_content() {
        let old = ViewParams::from_uniforms(&ar_uniforms(0.0, 0.0, 1.0, 1000.0));
        let same = crate::gpu_view::texture_placement(&old, &old, (1.0, 1.0)).unwrap();
        assert!(same.has_valid_overlap());
        // 轻微平移仍与旧画面有重叠：可继续重投影复用。
        let slightly = ViewParams::from_uniforms(&ar_uniforms(300.0, 0.0, 1.0, 1000.0));
        let partial = crate::gpu_view::texture_placement(&old, &slightly, (1.0, 1.0)).unwrap();
        assert!(partial.has_valid_overlap());
        // 平移超过一个视口：旧画面完全失去覆盖，必须推进新画面。
        let far = ViewParams::from_uniforms(&ar_uniforms(1200.0, 0.0, 1.0, 1000.0));
        let lost = crate::gpu_view::texture_placement(&old, &far, (1.0, 1.0)).unwrap();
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
        scheduler.perf.last_gpu_ms = Some(1000.0);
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
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let moved_pixels = read_rgba(&device, &queue, ctx.front_texture(), viewport.0, viewport.1);
        assert_ne!(moved_pixels, first_pixels, "新视口应立即更新像素");

        // GPU 在途：新视口请求只显示旧画面并请求下一帧，不叠加提交。
        scheduler.in_flight = Some(GpuCompletion {
            done: Arc::new(AtomicBool::new(false)),
            done_at: None,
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
        scheduler.in_flight = Some(GpuCompletion {
            done: Arc::new(AtomicBool::new(false)),
            done_at: None,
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
        scheduler.perf.last_gpu_ms = Some(0.1);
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
        scheduler.perf.last_gpu_ms = Some(0.1);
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
        async_request_for_doc(
            model,
            view,
            track_visible,
            hidden_notes,
            1,
            revision,
            tv_hash,
        )
    }

    fn async_request_for_doc(
        model: &Arc<yinhe_core::YinModel>,
        view: &yinhe_types::ArrangementView,
        track_visible: &[bool],
        hidden_notes: &yinhe_types::HiddenNotes,
        doc_id: u64,
        _revision: u64,
        tv_hash: u64,
    ) -> ArrNoteBuildInputs {
        let w = view.base.left_panel_width + 260.0;
        let sig = super::super::note_build::arr_window_note_signature(model, view, w);
        super::super::note_build::plan_arr_note_build_request(
            Arc::clone(model),
            view,
            w,
            true,
            (0, 1),
            (0, 1),
            track_visible,
            hidden_notes,
            tv_hash,
            doc_id,
            sig,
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
    ) -> (FrameOutput, std::time::Duration) {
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
            wake: UiWake::new(repaint),
        });
        (out, t.elapsed())
    }

    /// 面板展开/收起改变尺寸时，新视口窗口尚未被旧 GPU 音符层覆盖：
    /// 共享呈现层应继续显示旧尺寸预览，而不是因目标代次变化清成空白；
    /// 新音符层就绪并整帧提交后再交接显示新尺寸纹理。
    #[test]
    fn resize_keeps_old_preview_until_new_window_layer_ready() {
        let Some((wgpu_state, mut renderer, mut ctx, base, viewport)) = ar_fixture() else {
            return;
        };
        let device = wgpu_state.device.clone();
        let queue = wgpu_state.queue.clone();
        assert!(renderer.upload_owned_notes(0, 999, Vec::new()));
        let model = Arc::new(yinhe_test_helpers::make_test_model());
        let hidden = yinhe_types::HiddenNotes::default();
        let mut scheduler = ArrScheduler::default();
        let mut budget = SharedFrameBudget::default();
        let repaint = eframe::egui::Context::default();
        let old_view = async_view_from_uniforms(&base);
        let old_w = old_view.base.left_panel_width + 260.0;
        let old_sig = super::super::note_build::arr_window_note_signature(&model, &old_view, old_w);
        let build_old_request = || {
            super::super::note_build::plan_arr_note_build_request(
                Arc::clone(&model),
                &old_view,
                old_w,
                true,
                (0, 1),
                (0, 1),
                &[true],
                &hidden,
                1,
                11,
                old_sig,
            )
        };
        let old_key = build_old_request().meta.key;

        // 旧尺寸画面完成后等待 GPU 空闲。
        let mut settled_old = false;
        for _ in 0..500 {
            let (out, _) = step_async_frame(
                &mut scheduler,
                &mut renderer,
                &mut ctx,
                &mut budget,
                &base,
                viewport,
                Some(build_old_request()),
                Some(repaint.clone()),
            );
            if renderer.note_layer_cache_key(0) == Some(old_key)
                && scheduler.perf_snapshot().draws >= 1
                && matches!(out.paint, PaintPlan::Preview(_))
            {
                settled_old = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(settled_old, "旧尺寸音符层应完成并绘制");
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let old_pixels = read_rgba(&device, &queue, ctx.front_texture(), viewport.0, viewport.1);
        let old_texture_id = ctx.preview_texture_id();

        // 展开面板：目标尺寸变宽，旧 GPU 层窗口（预取到 tick 520）不再覆盖新可见范围。
        let new_viewport = (800u32, viewport.1);
        ctx.ensure_size(new_viewport.0, new_viewport.1);
        assert!(ctx.has_retired(), "尺寸切换应保留旧纹理预览");
        let mut grown = base;
        grown.width = new_viewport.0 as f32;
        let new_view = async_view_from_uniforms(&grown);
        let new_w = new_viewport.0 as f32;
        let new_sig = super::super::note_build::arr_window_note_signature(&model, &new_view, new_w);
        let build_new_request = || {
            super::super::note_build::plan_arr_note_build_request(
                Arc::clone(&model),
                &new_view,
                new_w,
                true,
                (0, 1),
                (0, 1),
                &[true],
                &hidden,
                1,
                11,
                new_sig,
            )
        };
        let new_key = build_new_request().meta.key;
        let (out, _) = step_async_frame(
            &mut scheduler,
            &mut renderer,
            &mut ctx,
            &mut budget,
            &grown,
            new_viewport,
            Some(build_new_request()),
            Some(repaint.clone()),
        );
        let PaintPlan::Preview(placement) = &out.paint else {
            panic!("尺寸切换当帧不得变空白，实际 {:?}", out.paint);
        };
        assert!(
            (placement.min_x).abs() < 1e-3 && (placement.min_y).abs() < 1e-3,
            "旧画面应按原像素位置锚定，不做缩放"
        );
        assert!((placement.size_x - viewport.0 as f32).abs() < 1e-3);
        assert!((placement.view_w - new_viewport.0 as f32).abs() < 1e-3);
        assert_eq!(
            ctx.preview_texture_id(),
            old_texture_id,
            "新窗口层未就绪前应继续显示旧纹理"
        );
        let shown = read_rgba(
            &device,
            &queue,
            ctx.display_texture(),
            viewport.0,
            viewport.1,
        );
        assert_eq!(shown, old_pixels, "交接预览应保持旧尺寸完整画面");

        // 新窗口音符层构建、上传并整帧提交后完成交接。
        let mut settled_new = false;
        for _ in 0..500 {
            let (out, _) = step_async_frame(
                &mut scheduler,
                &mut renderer,
                &mut ctx,
                &mut budget,
                &grown,
                new_viewport,
                Some(build_new_request()),
                Some(repaint.clone()),
            );
            let preview_new = matches!(
                &out.paint,
                PaintPlan::Preview(p) if (p.view_w - new_viewport.0 as f32).abs() < 1e-3
            );
            if preview_new && !ctx.has_retired() {
                settled_new = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(settled_new, "新尺寸音符层应完成并接管显示");
        assert_eq!(
            renderer.note_layer_cache_key(0),
            Some(new_key),
            "应上传覆盖新可见范围的新窗口层"
        );
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let got = read_rgba(
            &device,
            &queue,
            ctx.front_texture(),
            new_viewport.0,
            new_viewport.1,
        );
        let reference = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("ar_resize_reference"),
            size: wgpu::Extent3d {
                width: new_viewport.0,
                height: new_viewport.1,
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
        renderer.upload_uniforms(grown);
        let mut enc = device.create_command_encoder(&Default::default());
        renderer.draw(&mut enc, &ref_view, new_viewport.0, new_viewport.1);
        queue.submit([enc.finish()]);
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let want = read_rgba(&device, &queue, &reference, new_viewport.0, new_viewport.1);
        let diff = got.iter().zip(want.iter()).filter(|(a, b)| a != b).count();
        assert_eq!(diff, 0, "交接后的新尺寸 AR 画面应与完整绘制一致");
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
        let mut notes = model.notes.iter().enumerate().flat_map(|(key, bucket)| {
            bucket
                .iter()
                .copied()
                .map(move |note| (key as u8, note))
                .collect::<Vec<_>>()
        });
        let (key_a, note_a) = notes.next().expect("model note a");
        let (key_b, note_b) = notes.next().expect("model note b");
        let mut hidden2 = yinhe_types::HiddenNotes::default();
        hidden2.insert(note_a.id, key_a);
        let mut hidden3 = yinhe_types::HiddenNotes::default();
        hidden3.insert(note_b.id, key_b);
        let mut scheduler = ArrScheduler::default();
        let mut budget = SharedFrameBudget::default();
        let repaint = eframe::egui::Context::default();

        // 先启动旧模型内容的构建，随后编辑模型内容（同窗口内）再切到新请求。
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
        // 等旧任务完成并进入结果箱；下一帧切到编辑后的新内容后必须拒绝该结果。
        std::thread::sleep(std::time::Duration::from_millis(20));
        let mut edited = (*model).clone();
        edited
            .update_note_at(key_a, note_a.start_tick, note_a.track, note_a.id, |n| {
                n.velocity = n.velocity.saturating_sub(1).max(1);
            })
            .expect("edit note");
        let edited = Arc::new(edited);

        let new_rev = async_request_for(&edited, &view, &[true], &hidden1, 2, 11);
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
            let req = async_request_for(&edited, &view, &[true], &hidden1, 2, 11);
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
        assert!(settled_rev, "编辑后的新结果应最终发布");

        // 同数量但不同隐藏音符身份：hidden_hash 不同，旧结果必须被拒绝。
        let h_key2 = async_request_for(&edited, &view, &[true], &hidden2, 2, 11)
            .meta
            .key;
        let h_key3 = async_request_for(&edited, &view, &[true], &hidden3, 2, 11)
            .meta
            .key;
        assert_ne!(h_key2, h_key3, "隐藏音符身份应进入音符层缓存键");
        let old_hidden = async_request_for(&edited, &view, &[true], &hidden2, 2, 11);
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
        let new_hidden = async_request_for(&edited, &view, &[true], &hidden3, 2, 11);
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
            let req = async_request_for(&edited, &view, &[true], &hidden3, 2, 11);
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
        let new_doc = async_request_for_doc(&model2, &view, &[true], &hidden, 2, 1, 12);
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
            let req = async_request_for_doc(&model2, &view, &[true], &hidden, 2, 1, 12);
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
    fn async_prefetched_result_defers_until_old_layer_loses_coverage() {
        let Some((_wgpu_state, mut renderer, mut ctx, base, viewport)) = ar_fixture() else {
            return;
        };
        let model = Arc::new(yinhe_test_helpers::make_test_model());
        let hidden = yinhe_types::HiddenNotes::default();
        let mut scheduler = ArrScheduler::default();
        let mut budget = SharedFrameBudget::default();
        let repaint = eframe::egui::Context::default();
        let base_view = async_view_from_uniforms(&base);
        let initial_key = async_request_for(&model, &base_view, &[true], &hidden, 1, 11)
            .meta
            .key;
        let _ = step_async_frame(
            &mut scheduler,
            &mut renderer,
            &mut ctx,
            &mut budget,
            &base,
            viewport,
            Some(async_request_for(
                &model,
                &base_view,
                &[true],
                &hidden,
                1,
                11,
            )),
            Some(repaint.clone()),
        );
        let mut initial_drawn = false;
        for _ in 0..500 {
            let _ = step_async_frame(
                &mut scheduler,
                &mut renderer,
                &mut ctx,
                &mut budget,
                &base,
                viewport,
                Some(async_request_for(
                    &model,
                    &base_view,
                    &[true],
                    &hidden,
                    1,
                    11,
                )),
                Some(repaint.clone()),
            );
            if renderer.note_layer_cache_key(0) == Some(initial_key)
                && scheduler.perf_snapshot().draws >= 1
            {
                initial_drawn = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(initial_drawn, "初始异步层应上传并绘制");
        let uploads_before = scheduler.perf_snapshot().note_uploads;

        // 平移半屏：预取窗口切到新 key，但旧层仍完整覆盖当前视口且构建参数
        // 相同；新结果只留在已完成邮箱，不得上传覆盖旧层。
        let mut covered = base;
        covered.scroll_x = 131.0;
        let covered_view = async_view_from_uniforms(&covered);
        let prefetched_key = async_request_for(&model, &covered_view, &[true], &hidden, 1, 11)
            .meta
            .key;
        assert_ne!(prefetched_key, initial_key);
        let mut deferred = false;
        for _ in 0..500 {
            let _ = step_async_frame(
                &mut scheduler,
                &mut renderer,
                &mut ctx,
                &mut budget,
                &covered,
                viewport,
                Some(async_request_for(
                    &model,
                    &covered_view,
                    &[true],
                    &hidden,
                    1,
                    11,
                )),
                Some(repaint.clone()),
            );
            if scheduler.perf_snapshot().note_results_deferred >= 1 {
                deferred = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(deferred, "预取结果应留在已完成邮箱等待旧层失效");
        assert_eq!(
            renderer.note_layer_cache_key(0),
            Some(initial_key),
            "旧层仍覆盖当前视口且参数相同时不得上传等价预取层"
        );
        assert_eq!(
            scheduler.perf_snapshot().note_uploads,
            uploads_before,
            "延迟上传不应增加内容上传次数"
        );

        // 继续平移直到旧层不再覆盖：应直接上传邮箱中已完成的预取结果，
        // 无需重新等待一次后台构建。
        let mut uncovered = base;
        uncovered.scroll_x = 400.0;
        let uncovered_view = async_view_from_uniforms(&uncovered);
        let mut uploaded_prefetch = false;
        for _ in 0..500 {
            let _ = step_async_frame(
                &mut scheduler,
                &mut renderer,
                &mut ctx,
                &mut budget,
                &uncovered,
                viewport,
                Some(async_request_for(
                    &model,
                    &uncovered_view,
                    &[true],
                    &hidden,
                    1,
                    11,
                )),
                Some(repaint.clone()),
            );
            if renderer.note_layer_cache_key(0) == Some(prefetched_key)
                && scheduler.perf_snapshot().note_uploads > uploads_before
            {
                uploaded_prefetch = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(uploaded_prefetch, "旧层失效时应立刻上传已完成的预取结果");
        assert!(
            scheduler.perf_snapshot().note_effective_displays > 0,
            "应记录有效显示帧"
        );
        let perf = scheduler.perf_snapshot();
        assert!(
            perf.note_worker_builds_completed >= 2,
            "应记录后台构建完成次数"
        );
        assert!(perf.note_results_received >= 2, "应记录结果接收次数");
        assert!(perf.note_results_deferred >= 1, "应记录延迟上传次数");
        assert_eq!(perf.note_results_rejected, 0, "正常预取不应被拒绝");
    }

    #[allow(clippy::too_many_arguments)]
    fn async_request_with_window(
        model: &Arc<yinhe_core::YinModel>,
        view: &yinhe_types::ArrangementView,
        track_visible: &[bool],
        hidden_notes: &yinhe_types::HiddenNotes,
        revision: u64,
        tv_hash: u64,
        win_lo: f64,
        win_hi: f64,
    ) -> ArrNoteBuildInputs {
        let _ = revision;
        let mut req = async_request_for(model, view, track_visible, hidden_notes, 1, tv_hash);
        // 自定义窗口的候选指纹必须与模型在该窗口上的真实内容指纹一致；
        // 否则按候选自己的窗口重算校验会认为内容已变。
        let sig = super::super::note_build::arr_window_note_signature_at(model, win_lo, win_hi);
        req.meta.win_lo = win_lo;
        req.meta.win_hi = win_hi;
        req.meta.note_sig = sig;
        req.meta.key = super::super::note_build::arr_note_layer_key(
            &req.view,
            &req.hidden_notes,
            true,
            win_lo,
            win_hi,
            req.meta.track_range,
            tv_hash,
            req.meta.doc_id,
            sig,
        );
        req
    }

    #[test]
    fn async_prefetch_skips_target_contained_in_gpu_layer() {
        let Some((_wgpu_state, mut renderer, mut ctx, base, viewport)) = ar_fixture() else {
            return;
        };
        let model = Arc::new(yinhe_test_helpers::make_test_model());
        let view = async_view_from_uniforms(&base);
        let hidden = yinhe_types::HiddenNotes::default();
        let mut scheduler = ArrScheduler::default();
        let mut budget = SharedFrameBudget::default();
        let repaint = eframe::egui::Context::default();

        // 先让 GPU 音符层持有比当前可见范围宽得多的窗口 [0, 900]。
        let initial_key =
            async_request_with_window(&model, &view, &[true], &hidden, 1, 11, 0.0, 900.0)
                .meta
                .key;
        let (first, _) = step_async_frame(
            &mut scheduler,
            &mut renderer,
            &mut ctx,
            &mut budget,
            &base,
            viewport,
            Some(async_request_with_window(
                &model,
                &view,
                &[true],
                &hidden,
                1,
                11,
                0.0,
                900.0,
            )),
            Some(repaint.clone()),
        );
        assert!(matches!(
            first.paint,
            PaintPlan::Blank | PaintPlan::Preview(_)
        ));
        let mut settled = false;
        for _ in 0..500 {
            let _ = step_async_frame(
                &mut scheduler,
                &mut renderer,
                &mut ctx,
                &mut budget,
                &base,
                viewport,
                Some(async_request_with_window(
                    &model,
                    &view,
                    &[true],
                    &hidden,
                    1,
                    11,
                    0.0,
                    900.0,
                )),
                Some(repaint.clone()),
            );
            let perf = scheduler.perf_snapshot();
            if renderer.note_layer_cache_key(0) == Some(initial_key)
                && perf.note_uploads >= 1
                && perf.draws >= 1
            {
                settled = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(settled, "宽窗口 GPU 层应先完成上传与绘制");

        // 目标窗口 [0, 600] 完全落在当前 GPU 窗口 [0, 900] 内，且参数相同：
        // 构建它不会带来任何新内容，不应排入后台任务。
        let contained =
            async_request_with_window(&model, &view, &[true], &hidden, 1, 11, 0.0, 600.0);
        let contained_key = contained.meta.key;
        assert_ne!(contained_key, initial_key);
        let submitted_before = scheduler.perf_snapshot().note_jobs_submitted;
        let _ = step_async_frame(
            &mut scheduler,
            &mut renderer,
            &mut ctx,
            &mut budget,
            &base,
            viewport,
            Some(contained),
            Some(repaint.clone()),
        );
        assert_eq!(
            scheduler.perf_snapshot().note_jobs_submitted,
            submitted_before,
            "完全被 GPU 层包含的目标窗口不应提交后台构建"
        );
        assert!(
            scheduler
                .note_worker
                .as_ref()
                .is_some_and(|worker| worker.would_enqueue(contained_key)),
            "被跳过的子窗口请求不应进入 worker 队列"
        );

        // 即使已完成邮箱中已有更窄的预取结果 [0, 300]，目标 [0, 600] 虽然严格更大，
        // 但仍完全落在 GPU 窗口内，也不能为它替换掉已有预取结果。
        let waiting = async_request_with_window(&model, &view, &[true], &hidden, 1, 11, 0.0, 300.0);
        let waiting_key = waiting.meta.key;
        assert!(
            scheduler
                .note_worker
                .as_ref()
                .expect("worker")
                .request(waiting)
        );
        let deadline = Instant::now() + std::time::Duration::from_secs(2);
        loop {
            if scheduler.note_worker.as_ref().is_some_and(|worker| {
                worker
                    .with_completed(|out| out.meta.key == waiting_key)
                    .unwrap_or(false)
            }) {
                break;
            }
            assert!(Instant::now() < deadline, "等待预取结果构建超时");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let _ = step_async_frame(
            &mut scheduler,
            &mut renderer,
            &mut ctx,
            &mut budget,
            &base,
            viewport,
            Some(async_request_with_window(
                &model,
                &view,
                &[true],
                &hidden,
                1,
                11,
                0.0,
                600.0,
            )),
            Some(repaint.clone()),
        );
        assert_eq!(
            scheduler.perf_snapshot().note_jobs_submitted,
            submitted_before,
            "目标窗口仍被 GPU 层包含时不得替换等待中的预取结果"
        );
        assert!(
            scheduler.note_worker.as_ref().is_some_and(|worker| {
                worker
                    .with_completed(|out| out.meta.key == waiting_key)
                    .unwrap_or(false)
            }),
            "等待中的预取结果应保留"
        );
    }

    #[test]
    fn async_prefetch_waiting_result_replaced_only_by_strictly_larger_window() {
        let Some((_wgpu_state, mut renderer, mut ctx, base, viewport)) = ar_fixture() else {
            return;
        };
        let model = Arc::new(yinhe_test_helpers::make_test_model());
        let view = async_view_from_uniforms(&base);
        let hidden = yinhe_types::HiddenNotes::default();
        let mut scheduler = ArrScheduler::default();
        let mut budget = SharedFrameBudget::default();
        let repaint = eframe::egui::Context::default();

        let initial_key =
            async_request_with_window(&model, &view, &[true], &hidden, 1, 11, 0.0, 900.0)
                .meta
                .key;
        let _ = step_async_frame(
            &mut scheduler,
            &mut renderer,
            &mut ctx,
            &mut budget,
            &base,
            viewport,
            Some(async_request_with_window(
                &model,
                &view,
                &[true],
                &hidden,
                1,
                11,
                0.0,
                900.0,
            )),
            Some(repaint.clone()),
        );
        let mut settled = false;
        for _ in 0..500 {
            let _ = step_async_frame(
                &mut scheduler,
                &mut renderer,
                &mut ctx,
                &mut budget,
                &base,
                viewport,
                Some(async_request_with_window(
                    &model,
                    &view,
                    &[true],
                    &hidden,
                    1,
                    11,
                    0.0,
                    900.0,
                )),
                Some(repaint.clone()),
            );
            if renderer.note_layer_cache_key(0) == Some(initial_key)
                && scheduler.perf_snapshot().draws >= 1
            {
                settled = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(settled, "初始 GPU 层应先完成绘制");

        // 邮箱中已有等待的预取窗口 [100, 1000]，它本身不覆盖当前视口 [0, 260]。
        let waiting =
            async_request_with_window(&model, &view, &[true], &hidden, 1, 11, 100.0, 1000.0);
        let waiting_key = waiting.meta.key;
        assert!(
            scheduler
                .note_worker
                .as_ref()
                .expect("worker")
                .request(waiting)
        );
        let deadline = Instant::now() + std::time::Duration::from_secs(2);
        loop {
            if scheduler.note_worker.as_ref().is_some_and(|worker| {
                worker
                    .with_completed(|out| out.meta.key == waiting_key)
                    .unwrap_or(false)
            }) {
                break;
            }
            assert!(Instant::now() < deadline, "等待预取结果构建超时");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }

        // 新目标 [0, 950] 不被 GPU 窗口 [0, 900] 包含，但也没有完整包含等待窗口
        // [100, 1000]：不得为它替换等待中的预取结果。
        let submitted_before = scheduler.perf_snapshot().note_jobs_submitted;
        let not_superset =
            async_request_with_window(&model, &view, &[true], &hidden, 1, 11, 0.0, 950.0);
        let not_superset_key = not_superset.meta.key;
        let _ = step_async_frame(
            &mut scheduler,
            &mut renderer,
            &mut ctx,
            &mut budget,
            &base,
            viewport,
            Some(not_superset),
            Some(repaint.clone()),
        );
        assert_eq!(
            scheduler.perf_snapshot().note_jobs_submitted,
            submitted_before,
            "未完整包含等待窗口的目标不应触发替换"
        );
        assert!(
            scheduler.note_worker.as_ref().is_some_and(|worker| {
                worker
                    .with_completed(|out| out.meta.key == waiting_key)
                    .unwrap_or(false)
                    && worker.would_enqueue(not_superset_key)
            }),
            "等待结果应保留且未完整包含的目标不得排队"
        );

        // 新目标 [0, 1100] 严格包含等待窗口 [100, 1000]：应允许提交并替换等待结果。
        let superset =
            async_request_with_window(&model, &view, &[true], &hidden, 1, 11, 0.0, 1100.0);
        let superset_key = superset.meta.key;
        let _ = step_async_frame(
            &mut scheduler,
            &mut renderer,
            &mut ctx,
            &mut budget,
            &base,
            viewport,
            Some(superset),
            Some(repaint.clone()),
        );
        assert_eq!(
            scheduler.perf_snapshot().note_jobs_submitted,
            submitted_before + 1,
            "严格包含等待窗口的新目标应提交后台构建"
        );
        let deadline = Instant::now() + std::time::Duration::from_secs(2);
        loop {
            if scheduler.note_worker.as_ref().is_some_and(|worker| {
                worker
                    .with_completed(|out| out.meta.key == superset_key)
                    .unwrap_or(false)
            }) {
                break;
            }
            assert!(Instant::now() < deadline, "替换后的预取结果应完成构建");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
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
    fn two_note_model() -> Arc<yinhe_core::YinModel> {
        use yinhe_core::{NoteEvent, TrackData, YinModel};
        let mut model = YinModel {
            tracks: vec![
                Arc::new(TrackData::new(0, 0)),
                Arc::new(TrackData::new(0, 1)),
            ],
            ..Default::default()
        };
        model.load_track_notes(vec![
            vec![
                NoteEvent {
                    id: 0,
                    start_tick: 100,
                    end_tick: 160,
                    key: 30,
                    velocity: 100,
                },
                NoteEvent {
                    id: 0,
                    start_tick: 1800,
                    end_tick: 1860,
                    key: 90,
                    velocity: 100,
                },
            ],
            Vec::new(),
        ]);
        Arc::new(model)
    }

    fn async_request_real(
        model: &Arc<yinhe_core::YinModel>,
        view: &yinhe_types::ArrangementView,
        track_visible: &[bool],
        hidden_notes: &yinhe_types::HiddenNotes,
        doc_id: u64,
    ) -> ArrNoteBuildInputs {
        let w = view.base.left_panel_width + 260.0;
        let sig = super::super::note_build::arr_window_note_signature(model, view, w);
        super::super::note_build::plan_arr_note_build_request(
            Arc::clone(model),
            view,
            w,
            true,
            (0, 2),
            (0, 2),
            track_visible,
            hidden_notes,
            yinhe_wgpu::hash_bools(track_visible),
            doc_id,
            sig,
        )
    }

    #[test]
    fn ar_zoom_window_change_reuses_valid_front_and_never_blanks() {
        let Some((wgpu_state, mut renderer, mut ctx, mut base, viewport)) = ar_fixture() else {
            return;
        };
        let device = wgpu_state.device.clone();
        let queue = wgpu_state.queue.clone();
        base.pixels_per_tick = 0.26;
        let model = two_note_model();
        let visible = [true, true];
        let hidden = yinhe_types::HiddenNotes::default();
        let mut scheduler = ArrScheduler::default();
        let mut budget = SharedFrameBudget::default();
        let repaint = eframe::egui::Context::default();

        let request = |uniforms: &Uniforms| {
            let view = async_view_from_uniforms(uniforms);
            async_request_real(&model, &view, &visible, &hidden, 7)
        };
        let initial_key = request(&base).meta.key;
        let initial_sig = request(&base).meta.note_sig;
        let _ = step_async_frame(
            &mut scheduler,
            &mut renderer,
            &mut ctx,
            &mut budget,
            &base,
            viewport,
            Some(request(&base)),
            Some(repaint.clone()),
        );
        let mut drawn = false;
        for _ in 0..1000 {
            let (out, _) = step_async_frame(
                &mut scheduler,
                &mut renderer,
                &mut ctx,
                &mut budget,
                &base,
                viewport,
                Some(request(&base)),
                Some(repaint.clone()),
            );
            if renderer.note_layer_cache_key(0) == Some(initial_key)
                && scheduler.perf_snapshot().draws >= 1
                && matches!(out.paint, PaintPlan::Preview(_))
            {
                drawn = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(drawn, "初始 AR 层应上传并绘制");
        assert!(scheduler.front.is_some());

        // 缩放：预取窗口 0..2000 → 0..1600，窗口指纹变化但文档未编辑。
        let mut zoomed = base;
        zoomed.pixels_per_tick = 0.325;
        let zoom_req = request(&zoomed);
        assert_eq!(zoom_req.meta.win_lo, 0.0);
        assert!(
            zoom_req.meta.win_hi >= 800.0 && zoom_req.meta.win_hi < 1800.0,
            "缩放后的预取窗口应覆盖可见区且排除 tick 1800: {}",
            zoom_req.meta.win_hi
        );
        assert_ne!(zoom_req.meta.note_sig, initial_sig, "窗口指纹随窗口变化");
        assert_ne!(zoom_req.meta.key, initial_key);
        let (out, _) = step_async_frame(
            &mut scheduler,
            &mut renderer,
            &mut ctx,
            &mut budget,
            &zoomed,
            viewport,
            Some(request(&zoomed)),
            Some(repaint.clone()),
        );
        assert!(
            !matches!(out.paint, PaintPlan::Blank),
            "缩放首帧在旧层仍覆盖视口时不得 Blank"
        );
        assert!(scheduler.front.is_some(), "缩放不得清除仍有效的前纹理");
        let perf = scheduler.perf_snapshot();
        assert_eq!(perf.note_results_rejected, 0, "窗口变化不应拒收后台结果");

        // GPU 忙时连续反向缩放：继续重投影旧画面，不返回 Blank。
        scheduler.in_flight = Some(GpuCompletion {
            done: Arc::new(AtomicBool::new(false)),
            done_at: None,
        });
        for ppu in [0.26f32, 0.325, 0.3, 0.26, 0.325] {
            let mut u = base;
            u.pixels_per_tick = ppu;
            let (out, _) = step_async_frame(
                &mut scheduler,
                &mut renderer,
                &mut ctx,
                &mut budget,
                &u,
                viewport,
                Some(request(&u)),
                Some(repaint.clone()),
            );
            assert!(
                matches!(out.paint, PaintPlan::Preview(_)),
                "GPU busy 缩放 ppu={ppu} 应复用旧画面而非 Blank: {:?}",
                out.paint
            );
        }
        scheduler.in_flight = None;

        // 停稳在放大后的视口：收敛到精确帧并与完整重绘逐像素一致。
        let mut settled = false;
        for _ in 0..1000 {
            let (out, _) = step_async_frame(
                &mut scheduler,
                &mut renderer,
                &mut ctx,
                &mut budget,
                &zoomed,
                viewport,
                Some(request(&zoomed)),
                Some(repaint.clone()),
            );
            assert!(!matches!(out.paint, PaintPlan::Blank));
            if scheduler.perf_snapshot().exact_frames >= 1 {
                settled = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(settled, "停止缩放后应收敛到精确帧");
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let got = read_rgba(&device, &queue, ctx.front_texture(), viewport.0, viewport.1);
        assert!(
            got.iter().any(|p| p[0] > 8 || p[1] > 8 || p[2] > 8),
            "缩放后交叠区域音符仍应可见"
        );
        let reference = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("ar_zoom_reference"),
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
        renderer.upload_uniforms(zoomed);
        let mut enc = device.create_command_encoder(&Default::default());
        renderer.draw(&mut enc, &ref_view, viewport.0, viewport.1);
        queue.submit([enc.finish()]);
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let want = read_rgba(&device, &queue, &reference, viewport.0, viewport.1);
        assert_eq!(got, want, "缩放收敛后的像素应与完整绘制一致");
    }

    #[test]
    fn ar_edit_or_hidden_inside_window_rejects_stale_layer_and_late_result() {
        use yinhe_types::HiddenNotes;
        let Some((wgpu_state, mut renderer, mut ctx, mut base, viewport)) = ar_fixture() else {
            return;
        };
        let device = wgpu_state.device.clone();
        let queue = wgpu_state.queue.clone();
        base.pixels_per_tick = 0.1;
        renderer.upload_track_offsets(&[0.0]);
        renderer.upload_row_heights(&[40.0]);
        let model = two_note_model();
        let visible = [true, true];
        let hidden = HiddenNotes::default();
        let mut scheduler = ArrScheduler::default();
        let mut budget = SharedFrameBudget::default();
        let repaint = eframe::egui::Context::default();
        let make_req = |model: &Arc<yinhe_core::YinModel>, u: &Uniforms, hidden: &HiddenNotes| {
            let view = async_view_from_uniforms(u);
            async_request_real(model, &view, &visible, hidden, 7)
        };
        let has_note = |pixels: &[[u8; 4]], x: u32, y: u32| {
            let mut found = false;
            for yy in y.saturating_sub(2)..=y + 2 {
                for xx in x.saturating_sub(2)..=x + 2 {
                    let px = pixels[(yy * viewport.0 + xx) as usize];
                    if px[0] > 16 || px[1] > 16 || px[2] > 16 || px[3] > 16 {
                        found = true;
                    }
                }
            }
            found
        };
        let bystander_box = |pixels: &[[u8; 4]]| -> Vec<[u8; 4]> {
            let mut out = Vec::new();
            for y in 8..16 {
                for x in 236..250 {
                    out.push(pixels[(y * viewport.0 + x) as usize]);
                }
            }
            out
        };

        // 初始层绘制。
        let key0 = make_req(&model, &base, &hidden).meta.key;
        let _ = step_async_frame(
            &mut scheduler,
            &mut renderer,
            &mut ctx,
            &mut budget,
            &base,
            viewport,
            Some(make_req(&model, &base, &hidden)),
            Some(repaint.clone()),
        );
        let mut drawn = false;
        for _ in 0..1000 {
            let (out, _) = step_async_frame(
                &mut scheduler,
                &mut renderer,
                &mut ctx,
                &mut budget,
                &base,
                viewport,
                Some(make_req(&model, &base, &hidden)),
                Some(repaint.clone()),
            );
            if renderer.note_layer_cache_key(0) == Some(key0)
                && scheduler.perf_snapshot().draws >= 1
                && matches!(out.paint, PaintPlan::Preview(_))
            {
                drawn = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(drawn);
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let before = read_rgba(&device, &queue, ctx.front_texture(), viewport.0, viewport.1);
        let bystander_before = bystander_box(&before);
        assert!(has_note(&before, 73, 30), "目标旧位置初始应可见");
        assert!(has_note(&before, 242, 11), "旁观音符初始应可见");
        assert!(bystander_before.iter().any(|p| p[3] > 8));

        // 制造一个旧窗口的后台结果（缩小到旧 GPU 窗口不能覆盖的视口，
        // 否则预取会被“已精确覆盖”逻辑留在邮箱不提交），随后在它完成前
        // 移动目标音符。
        let old_zoomed = {
            let mut u = base;
            u.pixels_per_tick = 0.12;
            u
        };
        let old_req = make_req(&model, &old_zoomed, &hidden);
        let old_key = old_req.meta.key;
        let _ = step_async_frame(
            &mut scheduler,
            &mut renderer,
            &mut ctx,
            &mut budget,
            &old_zoomed,
            viewport,
            Some(old_req),
            Some(repaint.clone()),
        );
        std::thread::sleep(std::time::Duration::from_millis(20));

        let mut edited = (*model).clone();
        let note = edited.notes[30].first().copied().expect("tick 100 note");
        let note_id = note.id;
        edited
            .move_note_at(30, note.start_tick, note.track, note.id, 30, 500)
            .expect("move tick 100 -> 500");
        let edited = Arc::new(edited);
        let rejected_before = scheduler.perf_snapshot().note_results_rejected;
        let (out, _) = step_async_frame(
            &mut scheduler,
            &mut renderer,
            &mut ctx,
            &mut budget,
            &base,
            viewport,
            Some(make_req(&edited, &base, &hidden)),
            Some(repaint.clone()),
        );
        assert!(
            matches!(out.paint, PaintPlan::Preview(_)),
            "窗口内编辑后不得清空整层，实际 {:?}",
            out.paint
        );
        assert!(
            scheduler.perf_snapshot().note_results_rejected > rejected_before,
            "编辑后晚到的旧结果必须被拒收"
        );
        assert_ne!(renderer.note_layer_cache_key(0), Some(old_key));
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let after_edit = read_rgba(&device, &queue, ctx.front_texture(), viewport.0, viewport.1);
        assert!(!has_note(&after_edit, 73, 30), "旧目标位置不得残留");
        assert!(has_note(&after_edit, 113, 30), "移动后的目标应立即正确显示");
        assert_eq!(
            bystander_box(&after_edit),
            bystander_before,
            "旁观音符像素应保持连续"
        );

        // 新层完成后保持正确像素。
        let new_key = make_req(&edited, &base, &hidden).meta.key;
        let mut recovered = false;
        for _ in 0..1000 {
            let (out, _) = step_async_frame(
                &mut scheduler,
                &mut renderer,
                &mut ctx,
                &mut budget,
                &base,
                viewport,
                Some(make_req(&edited, &base, &hidden)),
                Some(repaint.clone()),
            );
            if renderer.note_layer_cache_key(0) == Some(new_key)
                && matches!(out.paint, PaintPlan::Preview(_))
                && scheduler.front.is_some()
            {
                recovered = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(recovered, "编辑后的新层应上传并恢复显示");
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let after = read_rgba(&device, &queue, ctx.front_texture(), viewport.0, viewport.1);
        assert_ne!(after, before, "编辑后画面应更新");
        assert!(has_note(&after, 113, 30));
        assert!(!has_note(&after, 73, 30));
        assert_eq!(bystander_box(&after), bystander_before);

        // 隐藏音符身份变化：隐藏目标不可见，旁观像素连续。
        let mut hidden2 = HiddenNotes::default();
        hidden2.insert(note_id, 30);
        let (out_hidden, _) = step_async_frame(
            &mut scheduler,
            &mut renderer,
            &mut ctx,
            &mut budget,
            &base,
            viewport,
            Some(make_req(&edited, &base, &hidden2)),
            Some(repaint.clone()),
        );
        assert!(
            matches!(out_hidden.paint, PaintPlan::Preview(_)),
            "隐藏变化不得清空整层，实际 {:?}",
            out_hidden.paint
        );
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let hidden_px = read_rgba(&device, &queue, ctx.front_texture(), viewport.0, viewport.1);
        assert!(!has_note(&hidden_px, 113, 30), "隐藏目标不得可见");
        assert_eq!(bystander_box(&hidden_px), bystander_before);

        // 取消隐藏：目标恢复，旁观像素仍连续。
        let (out_restore, _) = step_async_frame(
            &mut scheduler,
            &mut renderer,
            &mut ctx,
            &mut budget,
            &base,
            viewport,
            Some(make_req(&edited, &base, &hidden)),
            Some(repaint.clone()),
        );
        assert!(matches!(out_restore.paint, PaintPlan::Preview(_)));
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let restored_px = read_rgba(&device, &queue, ctx.front_texture(), viewport.0, viewport.1);
        assert!(has_note(&restored_px, 113, 30), "取消隐藏后目标应恢复");
        assert_eq!(bystander_box(&restored_px), bystander_before);

        // 拖动隐藏后松手提交：源位置不残留，新位置出现，旁观像素连续。
        let (out_drag, _) = step_async_frame(
            &mut scheduler,
            &mut renderer,
            &mut ctx,
            &mut budget,
            &base,
            viewport,
            Some(make_req(&edited, &base, &hidden2)),
            Some(repaint.clone()),
        );
        assert!(matches!(out_drag.paint, PaintPlan::Preview(_)));
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let drag_px = read_rgba(&device, &queue, ctx.front_texture(), viewport.0, viewport.1);
        assert!(!has_note(&drag_px, 113, 30), "拖动隐藏时源位置不得可见");
        assert_eq!(bystander_box(&drag_px), bystander_before);
        let mut moved_again = (*edited).clone();
        moved_again
            .move_note_at(30, 500, note.track, note_id, 30, 700)
            .expect("move tick 500 -> 700");
        let moved_again = Arc::new(moved_again);
        let (out_commit, _) = step_async_frame(
            &mut scheduler,
            &mut renderer,
            &mut ctx,
            &mut budget,
            &base,
            viewport,
            Some(make_req(&moved_again, &base, &hidden)),
            Some(repaint.clone()),
        );
        assert!(matches!(out_commit.paint, PaintPlan::Preview(_)));
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let commit_px = read_rgba(&device, &queue, ctx.front_texture(), viewport.0, viewport.1);
        assert!(!has_note(&commit_px, 113, 30), "松手后源位置不得残留");
        assert!(has_note(&commit_px, 133, 30), "松手后目标位置应正确");
        assert_eq!(bystander_box(&commit_px), bystander_before);

        // GPU 忙且新数据已就绪：不得因旧前帧失效而整层消失，也不得重画旧几何；
        // 新音符层已覆盖当前视口，应直接提交新画面并由新像素接管。
        let mut moved_third = (*moved_again).clone();
        moved_third
            .move_note_at(30, 700, note.track, note_id, 30, 900)
            .expect("move tick 700 -> 900");
        let moved_third = Arc::new(moved_third);
        let draws_before_busy = scheduler.perf_snapshot().draws;
        scheduler.in_flight = Some(GpuCompletion {
            done: Arc::new(AtomicBool::new(false)),
            done_at: None,
        });
        let (out_busy, _) = step_async_frame(
            &mut scheduler,
            &mut renderer,
            &mut ctx,
            &mut budget,
            &base,
            viewport,
            Some(make_req(&moved_third, &base, &hidden)),
            Some(repaint.clone()),
        );
        assert!(
            matches!(out_busy.paint, PaintPlan::Preview(_)),
            "GPU 忙但新音符层已覆盖视口时不得返回 Blank: {:?}",
            out_busy.paint
        );
        assert!(
            scheduler.perf_snapshot().draws > draws_before_busy,
            "新内容已就绪时应直接绘制，而不是等待旧提交空转"
        );
        scheduler.in_flight = None;
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let busy_px = read_rgba(&device, &queue, ctx.front_texture(), viewport.0, viewport.1);
        assert!(
            !has_note(&busy_px, 133, 30),
            "GPU 忙编辑后旧目标位置不得残留"
        );
        assert!(
            has_note(&busy_px, 153, 30),
            "GPU 忙编辑后新目标位置应立即显示"
        );
        assert_eq!(bystander_box(&busy_px), bystander_before);

        let (out_ready, _) = step_async_frame(
            &mut scheduler,
            &mut renderer,
            &mut ctx,
            &mut budget,
            &base,
            viewport,
            Some(make_req(&moved_third, &base, &hidden)),
            Some(repaint.clone()),
        );
        assert!(
            matches!(out_ready.paint, PaintPlan::Preview(_)),
            "GPU 空闲后应继续显示新数据画面"
        );
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let final_px = read_rgba(&device, &queue, ctx.front_texture(), viewport.0, viewport.1);
        assert!(!has_note(&final_px, 133, 30));
        assert!(has_note(&final_px, 153, 30));
        assert_eq!(bystander_box(&final_px), bystander_before);
    }

    /// 预取窗口已随缩放变化、旧 GPU 层仍覆盖当前视口且旧窗口仍在邮箱/使用中，
    /// 此时发生窗口内编辑：应在旧 GPU 窗口上局部重建受影响 key 并立即重画，
    /// 不因“预取窗口不相等”失去覆盖而清空整层。
    #[test]
    fn ar_edit_after_zoom_keeps_covering_old_gpu_window() {
        use yinhe_types::HiddenNotes;
        let Some((wgpu_state, mut renderer, mut ctx, mut base, viewport)) = ar_fixture() else {
            return;
        };
        let device = wgpu_state.device.clone();
        let queue = wgpu_state.queue.clone();
        base.pixels_per_tick = 0.26;
        renderer.upload_track_offsets(&[0.0]);
        renderer.upload_row_heights(&[40.0]);
        let mut model = (*two_note_model()).clone();
        let second = model.notes[90].first().copied().expect("tick 1800 note");
        model
            .move_note_at(90, second.start_tick, second.track, second.id, 90, 0)
            .expect("move tick 1800 -> 0 for visible bystander");
        let model = Arc::new(model);
        let visible = [true, true];
        let hidden = HiddenNotes::default();
        let mut scheduler = ArrScheduler::default();
        let mut budget = SharedFrameBudget::default();
        let repaint = eframe::egui::Context::default();
        let make_req = |model: &Arc<yinhe_core::YinModel>, u: &Uniforms| {
            let view = async_view_from_uniforms(u);
            async_request_real(model, &view, &visible, &hidden, 7)
        };
        let has_note = |pixels: &[[u8; 4]], x: u32, y: u32| {
            for yy in y.saturating_sub(6)..=y + 6 {
                for xx in x.saturating_sub(6)..=x + 6 {
                    let px = pixels[(yy * viewport.0 + xx) as usize];
                    if px[0] > 16 || px[1] > 16 || px[2] > 16 || px[3] > 16 {
                        return true;
                    }
                }
            }
            false
        };
        let bystander_box = |pixels: &[[u8; 4]]| -> Vec<[u8; 4]> {
            let mut out = Vec::new();
            for y in 7..15 {
                for x in 61..72 {
                    out.push(pixels[(y * viewport.0 + x) as usize]);
                }
            }
            out
        };

        let initial_req = make_req(&model, &base);
        let initial_key = initial_req.meta.key;
        let initial_win_hi = initial_req.meta.win_hi;
        let _ = step_async_frame(
            &mut scheduler,
            &mut renderer,
            &mut ctx,
            &mut budget,
            &base,
            viewport,
            Some(initial_req),
            Some(repaint.clone()),
        );
        let mut drawn = false;
        for _ in 0..1000 {
            let (out, _) = step_async_frame(
                &mut scheduler,
                &mut renderer,
                &mut ctx,
                &mut budget,
                &base,
                viewport,
                Some(make_req(&model, &base)),
                Some(repaint.clone()),
            );
            if renderer.note_layer_cache_key(0) == Some(initial_key)
                && scheduler.perf_snapshot().draws >= 1
                && matches!(out.paint, PaintPlan::Preview(_))
            {
                drawn = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(drawn, "初始 AR 层应上传并绘制");
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let before = read_rgba(&device, &queue, ctx.front_texture(), viewport.0, viewport.1);
        assert!(has_note(&before, 86, 30), "目标旧位置初始应可见");
        assert!(has_note(&before, 63, 11), "旁观目标初始应可见");
        let bystander_before = bystander_box(&before);

        // 缩放到 ppu=0.325：预取窗口从 0..2000 变为 0..1600，旧 GPU 层窗口仍
        // 覆盖当前可见范围；随后立即编辑，且旧请求仍在使用中（Defer 场景）。
        let mut zoomed = base;
        zoomed.pixels_per_tick = 0.325;
        let zoomed_req = make_req(&model, &zoomed);
        assert_ne!(zoomed_req.meta.win_hi, initial_win_hi);
        let _ = step_async_frame(
            &mut scheduler,
            &mut renderer,
            &mut ctx,
            &mut budget,
            &zoomed,
            viewport,
            Some(zoomed_req),
            Some(repaint.clone()),
        );
        let mut edited = (*model).clone();
        let target = edited.notes[30].first().copied().expect("tick 100 note");
        edited
            .move_note_at(30, target.start_tick, target.track, target.id, 30, 300)
            .expect("move tick 100 -> 300");
        let edited = Arc::new(edited);
        let (out, _) = step_async_frame(
            &mut scheduler,
            &mut renderer,
            &mut ctx,
            &mut budget,
            &zoomed,
            viewport,
            Some(make_req(&edited, &zoomed)),
            Some(repaint.clone()),
        );
        assert!(
            matches!(out.paint, PaintPlan::Preview(_)),
            "缩放窗口变化后编辑不得整层 Blank: {:?}",
            out.paint
        );
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let after = read_rgba(&device, &queue, ctx.front_texture(), viewport.0, viewport.1);
        assert!(
            !has_note(&after, 92, 30),
            "旧目标位置不得残留（窗口变化 + 编辑）"
        );
        assert!(
            has_note(&after, 157, 30),
            "编辑后的新位置应立即显示（窗口变化 + 编辑）"
        );
        assert_eq!(
            bystander_box(&after),
            bystander_before,
            "旁观区域像素应保持连续"
        );
    }

    /// 删除最后一个音符是合法空内容：应提交一张空底图并继续返回可见预览纹理，
    /// 不能沿用旧音符或把空内容当成等待中的 Blank 状态。
    #[test]
    fn ar_delete_last_notes_draws_legal_empty_scene() {
        let Some((wgpu_state, mut renderer, mut ctx, base, viewport)) = ar_fixture() else {
            return;
        };
        let device = wgpu_state.device.clone();
        let queue = wgpu_state.queue.clone();
        let model = two_note_model();
        let visible = [true, true];
        let hidden = yinhe_types::HiddenNotes::default();
        let mut scheduler = ArrScheduler::default();
        let mut budget = SharedFrameBudget::default();
        let repaint = eframe::egui::Context::default();
        let make_req = |model: &Arc<yinhe_core::YinModel>| {
            let view = async_view_from_uniforms(&base);
            async_request_real(model, &view, &visible, &hidden, 7)
        };
        let initial_key = make_req(&model).meta.key;
        let _ = step_async_frame(
            &mut scheduler,
            &mut renderer,
            &mut ctx,
            &mut budget,
            &base,
            viewport,
            Some(make_req(&model)),
            Some(repaint.clone()),
        );
        let mut drawn = false;
        for _ in 0..1000 {
            let (out, _) = step_async_frame(
                &mut scheduler,
                &mut renderer,
                &mut ctx,
                &mut budget,
                &base,
                viewport,
                Some(make_req(&model)),
                Some(repaint.clone()),
            );
            if renderer.note_layer_cache_key(0) == Some(initial_key)
                && matches!(out.paint, PaintPlan::Preview(_))
            {
                drawn = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(drawn);
        let mut empty = (*model).clone();
        for key in [30u8, 90u8] {
            while let Some(note) = empty.notes[key as usize].iter().next().copied() {
                empty
                    .remove_note_at(key, note.start_tick, note.track, note.id)
                    .expect("remove note");
            }
        }
        let empty = Arc::new(empty);
        assert_eq!(empty.note_count, 0);
        let (out, _) = step_async_frame(
            &mut scheduler,
            &mut renderer,
            &mut ctx,
            &mut budget,
            &base,
            viewport,
            Some(make_req(&empty)),
            Some(repaint.clone()),
        );
        assert!(
            matches!(out.paint, PaintPlan::Preview(_)),
            "合法空画面应显示已提交的空纹理，而非 Blank: {:?}",
            out.paint
        );
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let px = read_rgba(&device, &queue, ctx.front_texture(), viewport.0, viewport.1);
        assert!(
            px.iter().all(|p| p[3] == 0),
            "删除最后一个音符后画布必须为空，不得残留旧几何"
        );
    }

    /// 窗口内移动音符与同 key 另一音符重叠：局部重建该 key 聚合后，旧位置不
    /// 残留、重叠/旁观区域和新位置像素都与完整重建逐像素一致。
    #[test]
    fn ar_overlapping_move_matches_full_arrangement_rebuild() {
        use yinhe_core::{NoteEvent, TrackData, YinModel};
        let Some((wgpu_state, mut renderer, mut ctx, base, viewport)) = ar_fixture() else {
            return;
        };
        let device = wgpu_state.device.clone();
        let queue = wgpu_state.queue.clone();
        let mut model = YinModel {
            tracks: vec![
                Arc::new(TrackData::new(0, 0)),
                Arc::new(TrackData::new(0, 1)),
            ],
            ..Default::default()
        };
        model.load_track_notes(vec![
            vec![
                NoteEvent {
                    id: 0,
                    start_tick: 100,
                    end_tick: 200,
                    key: 30,
                    velocity: 100,
                },
                NoteEvent {
                    id: 0,
                    start_tick: 250,
                    end_tick: 350,
                    key: 30,
                    velocity: 100,
                },
                NoteEvent {
                    id: 0,
                    start_tick: 500,
                    end_tick: 600,
                    key: 90,
                    velocity: 100,
                },
            ],
            Vec::new(),
        ]);
        let model = Arc::new(model);
        let visible = [true, true];
        let hidden = yinhe_types::HiddenNotes::default();
        let mut scheduler = ArrScheduler::default();
        let mut budget = SharedFrameBudget::default();
        let repaint = eframe::egui::Context::default();
        let make_req = |model: &Arc<YinModel>| {
            let view = async_view_from_uniforms(&base);
            async_request_real(model, &view, &visible, &hidden, 7)
        };
        let initial_key = make_req(&model).meta.key;
        let _ = step_async_frame(
            &mut scheduler,
            &mut renderer,
            &mut ctx,
            &mut budget,
            &base,
            viewport,
            Some(make_req(&model)),
            Some(repaint.clone()),
        );
        let mut drawn = false;
        for _ in 0..1000 {
            let (out, _) = step_async_frame(
                &mut scheduler,
                &mut renderer,
                &mut ctx,
                &mut budget,
                &base,
                viewport,
                Some(make_req(&model)),
                Some(repaint.clone()),
            );
            if renderer.note_layer_cache_key(0) == Some(initial_key)
                && matches!(out.paint, PaintPlan::Preview(_))
            {
                drawn = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(drawn, "初始 AR 层应上传并绘制");
        let _ = device.poll(wgpu::PollType::wait_indefinitely());

        let mut edited = (*model).clone();
        let target = edited.notes[30].first().copied().expect("tick 100 note");
        edited
            .move_note_at(30, target.start_tick, target.track, target.id, 30, 240)
            .expect("move tick 100 -> 240 overlapping tick 250");
        let edited = Arc::new(edited);
        let (out, _) = step_async_frame(
            &mut scheduler,
            &mut renderer,
            &mut ctx,
            &mut budget,
            &base,
            viewport,
            Some(make_req(&edited)),
            Some(repaint.clone()),
        );
        assert!(
            matches!(out.paint, PaintPlan::Preview(_)),
            "重叠移动局部刷新后应保持可见画面: {:?}",
            out.paint
        );
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let got = read_rgba(&device, &queue, ctx.front_texture(), viewport.0, viewport.1);
        assert!(got.iter().any(|p| p[3] > 16), "移动后画面不得为空");

        // 完整重建参考：新渲染器/上下文按最终模型走同一窗口构建。
        let mut ref_renderer = ar_renderer(&wgpu_state);
        let mut ref_ctx =
            RenderContext::from_render_state(Arc::clone(&wgpu_state), viewport.0, viewport.1);
        let mut ref_scheduler = ArrScheduler::default();
        let ref_key = make_req(&edited).meta.key;
        let _ = step_async_frame(
            &mut ref_scheduler,
            &mut ref_renderer,
            &mut ref_ctx,
            &mut budget,
            &base,
            viewport,
            Some(make_req(&edited)),
            Some(repaint.clone()),
        );
        let mut ref_drawn = false;
        for _ in 0..1000 {
            let (out, _) = step_async_frame(
                &mut ref_scheduler,
                &mut ref_renderer,
                &mut ref_ctx,
                &mut budget,
                &base,
                viewport,
                Some(make_req(&edited)),
                Some(repaint.clone()),
            );
            if ref_renderer.note_layer_cache_key(0) == Some(ref_key)
                && matches!(out.paint, PaintPlan::Preview(_))
            {
                ref_drawn = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(ref_drawn, "参考 AR 层应完成构建并绘制");
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let want = read_rgba(
            &device,
            &queue,
            ref_ctx.front_texture(),
            viewport.0,
            viewport.1,
        );
        assert_eq!(got, want, "重叠移动后局部刷新必须与完整重建逐像素一致");
    }

    /// 旧 GPU 窗口不再覆盖缩小后的新可见范围、且同帧发生旧窗口内编辑：
    /// 应先按旧投影重画更新后的旧层并重投影预览，等新窗口层就绪再交接，
    /// 不能因为新层未到就清空整层或残留旧目标。
    #[test]
    fn ar_zoom_out_edit_redraws_old_projection_until_new_window_ready() {
        use yinhe_types::HiddenNotes;
        let Some((wgpu_state, mut renderer, mut ctx, mut base, viewport)) = ar_fixture() else {
            return;
        };
        let device = wgpu_state.device.clone();
        let queue = wgpu_state.queue.clone();
        base.pixels_per_tick = 0.26;
        renderer.upload_track_offsets(&[0.0]);
        renderer.upload_row_heights(&[40.0]);
        let mut model = (*two_note_model()).clone();
        let second = model.notes[90].first().copied().expect("tick 1800 note");
        model
            .move_note_at(90, second.start_tick, second.track, second.id, 90, 500)
            .expect("move tick 1800 -> 500 for visible bystander");
        let model = Arc::new(model);
        let visible = [true, true];
        let hidden = HiddenNotes::default();
        let mut scheduler = ArrScheduler::default();
        let mut budget = SharedFrameBudget::default();
        let repaint = eframe::egui::Context::default();
        let make_req = |model: &Arc<yinhe_core::YinModel>, u: &Uniforms, visible: &[bool]| {
            let view = async_view_from_uniforms(u);
            async_request_real(model, &view, visible, &hidden, 7)
        };
        let has_note = |pixels: &[[u8; 4]], x: u32, y: u32| {
            for yy in y.saturating_sub(6)..=y + 6 {
                for xx in x.saturating_sub(6)..=x + 6 {
                    let px = pixels[(yy * viewport.0 + xx) as usize];
                    if px[0] > 16 || px[1] > 16 || px[2] > 16 || px[3] > 16 {
                        return true;
                    }
                }
            }
            false
        };
        let bystander_box = |pixels: &[[u8; 4]]| -> Vec<[u8; 4]> {
            let mut out = Vec::new();
            for y in 7..15 {
                for x in 186..196 {
                    out.push(pixels[(y * viewport.0 + x) as usize]);
                }
            }
            out
        };

        let initial_req = make_req(&model, &base, &visible);
        let initial_key = initial_req.meta.key;
        let _ = step_async_frame(
            &mut scheduler,
            &mut renderer,
            &mut ctx,
            &mut budget,
            &base,
            viewport,
            Some(initial_req),
            Some(repaint.clone()),
        );
        let mut drawn = false;
        for _ in 0..1000 {
            let (out, _) = step_async_frame(
                &mut scheduler,
                &mut renderer,
                &mut ctx,
                &mut budget,
                &base,
                viewport,
                Some(make_req(&model, &base, &visible)),
                Some(repaint.clone()),
            );
            if renderer.note_layer_cache_key(0) == Some(initial_key)
                && scheduler.perf_snapshot().draws >= 1
                && matches!(out.paint, PaintPlan::Preview(_))
            {
                drawn = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(drawn, "初始 AR 层应上传并绘制");
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let before = read_rgba(&device, &queue, ctx.front_texture(), viewport.0, viewport.1);
        assert!(has_note(&before, 86, 30));
        assert!(has_note(&before, 190, 11));
        let bystander_before = bystander_box(&before);

        // 缩小到 ppu=0.12：新可见范围 0..2166 超出旧 GPU 窗口 0..2000，
        // 同帧把窗口内目标从 tick100 移到 300（新窗口后台构建尚未返回）。
        let mut zoomed = base;
        zoomed.pixels_per_tick = 0.12;
        let mut edited = (*model).clone();
        let target = edited.notes[30].first().copied().expect("tick 100 note");
        edited
            .move_note_at(30, target.start_tick, target.track, target.id, 30, 300)
            .expect("move tick 100 -> 300");
        let edited = Arc::new(edited);
        let (out, _) = step_async_frame(
            &mut scheduler,
            &mut renderer,
            &mut ctx,
            &mut budget,
            &zoomed,
            viewport,
            Some(make_req(&edited, &zoomed, &visible)),
            Some(repaint.clone()),
        );
        let PaintPlan::Preview(placement) = &out.paint else {
            panic!("新窗口未就绪时应显示旧投影重投影预览，实际 {:?}", out.paint);
        };
        assert!(
            placement.size_x < viewport.0 as f32,
            "旧投影预览应按 ppu 比例缩小而不是拉伸填满"
        );
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let mid = read_rgba(&device, &queue, ctx.front_texture(), viewport.0, viewport.1);
        assert!(!has_note(&mid, 86, 30), "旧投影重画后旧目标不得残留");
        assert!(has_note(&mid, 138, 30), "旧投影重画应更新到编辑后的新位置");
        assert_eq!(bystander_box(&mid), bystander_before, "旁观区域保持连续");

        // 新窗口层完成后按当前投影整帧绘制并与完整重绘一致。
        let desired_key = make_req(&edited, &zoomed, &visible).meta.key;
        let mut settled = false;
        for _ in 0..1000 {
            let (out, _) = step_async_frame(
                &mut scheduler,
                &mut renderer,
                &mut ctx,
                &mut budget,
                &zoomed,
                viewport,
                Some(make_req(&edited, &zoomed, &visible)),
                Some(repaint.clone()),
            );
            let full_width = matches!(
                &out.paint,
                PaintPlan::Preview(p) if p.size_x >= viewport.0 as f32 - 1e-3
            );
            if renderer.note_layer_cache_key(0) == Some(desired_key)
                && full_width
                && matches!(out.paint, PaintPlan::Preview(_))
            {
                settled = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(settled, "新窗口层应完成并显示");
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let got = read_rgba(&device, &queue, ctx.front_texture(), viewport.0, viewport.1);
        let reference = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("ar_old_projection_reference"),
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
        renderer.upload_uniforms(zoomed);
        let mut enc = device.create_command_encoder(&Default::default());
        renderer.draw(&mut enc, &ref_view, viewport.0, viewport.1);
        queue.submit([enc.finish()]);
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let want = read_rgba(&device, &queue, &reference, viewport.0, viewport.1);
        assert_eq!(got, want, "新窗口交接后应与完整绘制逐像素一致");
    }

    #[test]
    fn cancellation_only_for_hard_invalidation_or_disjoint_view() {
        let base = ArrNoteBuildMeta {
            key: 1,
            doc_id: 7,
            note_sig: 3,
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
        assert!(!note_request_should_cancel(base, same, None));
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
        assert!(!note_request_should_cancel(base, overlapping, None));
        // 完全离开时间窗口或可见轨道：可取消。
        let far_time = ArrNoteBuildMeta {
            key: 3,
            win_lo: 480.0,
            win_hi: 900.0,
            visible_lo: 501.0,
            visible_hi: 700.0,
            ..base
        };
        assert!(note_request_should_cancel(base, far_time, None));
        let far_tracks = ArrNoteBuildMeta {
            key: 4,
            track_range: (6, 9),
            visible_tracks: (6, 8),
            ..base
        };
        assert!(note_request_should_cancel(base, far_tracks, None));
        // 硬失效：文档身份/音符几何版本、轨道显隐、隐藏音符身份。
        for changed in [
            ArrNoteBuildMeta { doc_id: 8, ..base },
            ArrNoteBuildMeta {
                note_sig: 4,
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
            assert!(note_request_should_cancel(base, changed, None));
        }
    }
}
