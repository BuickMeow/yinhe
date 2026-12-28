//! PR GPU Cull 单纹理渐进式渲染调度。
//!
//! 目标：把「实时交互」放在「完整渲染」之前，同时不额外分配离屏缓冲：
//! - 只用一张离屏纹理原地绘制；视口变化先通过纹理重投影 + 边缘钳制继续显示。
//! - 低负载整帧一次绘制；平移只补新增列；缩放忙时只拉伸旧画面，空闲时整帧
//!   原子重绘（单纹理内不做旧/新比例混合，避免扫描带与旧像素污染）。
//! - 工作量预算只由 GPU Timestamp Query 实测的每 chunk 耗时决定；UI 呈现
//!   节奏与渲染推进解耦：GPU 完成后后台推进器可在不挤占下一帧呈现的时间窗内
//!   继续提交下一批。
//! - 同一时刻最多一个渐进提交在途，队列不无限积压。

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use yinhe_types::KEY_COUNT;
use yinhe_wgpu::{SUMMARY_BLOCK_TICKS, Uniforms};

use crate::render_context::RenderContext;

mod budget;
mod detail;
mod diag;
mod feedback;
mod horizontal;
mod partial;
mod placement;
mod pump;
mod state;

#[cfg(test)]
mod tests;

use budget::{TARGET_BATCH_MS, budget_chunks, chunks_for_ms};
use placement::SceneKey;
pub(crate) use placement::{ContentSignature, TexturePlacement, ViewParams, texture_placement};
pub(crate) use pump::{PrPumpHandle, PrRender};

/// 单次普通音符编辑影响的保守世界范围（按 key 一行 + tick 区间）。
///
/// `tick_lo..tick_hi` 覆盖所有旧/新音符的视觉跨度，用于判断编辑是否落在
/// 已绘制纹理覆盖区之外，以及局部重绘时的横向裁剪范围。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DirtyKeyRange {
    pub key: u8,
    pub tick_lo: u32,
    pub tick_hi: u32,
}

/// 当前帧由 GPU Cull 路径返回给覆盖层的绘制计划。
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum PaintPlan {
    /// 沿用旧路径：由覆盖层调用 `RenderContext::paint` 同步绘制并显示。
    LegacyDraw,
    /// 当前纹理按 placement 重投影显示，缺失区域由 ClampToEdge 自动补齐。
    Preview(TexturePlacement),
    /// 横向纯平移：单纹理循环寻址合成，只补画新增列。
    Horizontal(horizontal::HorizontalDisplay),
    /// 没有有效内容（切换文档/数据失效且 GPU 仍忙）：本帧不画旧内容。
    Blank,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RenderedQuality {
    Raw,
    /// 原始层或摘要层渐进补全中（前缓冲仅含已画批次，不能当完整缓存）。
    Partial,
    Summary(usize),
}

#[derive(Clone, Copy)]
struct FrontInfo {
    content_sig: u64,
    data_sig: u64,
    /// 不含音符几何/显隐数据的纯样式指纹；用于局部重绘时确认只有几何变化。
    style_sig: u64,
    scene: SceneKey,
    quality: RenderedQuality,
    uv_max: (f32, f32),
}

/// 上一帧样式输入的轻量快照：用于识别选区高亮/轨道配色变化并计算
/// 受影响的 key 行；其余样式变化仍走整帧渐进。仅在持有 ProgressiveState
/// 的渲染线程内读写。
#[derive(Clone, Debug)]
struct StyleSyncSnapshot {
    initialized: bool,
    selection_sig: u64,
    selection_keys: [u64; KEY_COUNT / 64],
    track_colors: Vec<[u32; 4]>,
    nonlocal_sig: u64,
}

impl Default for StyleSyncSnapshot {
    fn default() -> Self {
        Self {
            initialized: false,
            selection_sig: 0,
            selection_keys: [0; KEY_COUNT / 64],
            track_colors: Vec::new(),
            nonlocal_sig: 0,
        }
    }
}

struct DetailFill {
    content_sig: u64,
    data_sig: u64,
    style_sig: u64,
    /// 本任务锚定的视口（开始时的 scene/uniforms）；视口移动不清空任务，
    /// 继续按锚定视口分批绘制，完成后通过纹理重投影显示在最新视口。
    scene: SceneKey,
    uniforms: Uniforms,
    uv_max: (f32, f32),
    requested: (u32, u32),
    /// 本任务的写入目标：可见前缓冲，或按需创建的后缓冲。
    target: wgpu::TextureView,
    /// true = 直接画到前缓冲（没有可复用旧画面）；false = 隐藏画到后缓冲。
    visible: bool,
    /// 本批补全哪一层：原始层或指定摘要档。
    layer: yinhe_wgpu::ProgressiveLayer,
    work: yinhe_wgpu::ProgressiveWork,
    cursor: yinhe_wgpu::ProgressiveCursor,
    /// 存在选中轨道时先画全部未选中、再画全部选中，保持跨批选中置顶。
    selected_phase: bool,
    phase: yinhe_wgpu::ProgressivePhase,
}

/// 隐藏渐进已提交最后一批，等待 GPU 完成后在 UI 线程再次校验并交换。
struct SwapPending {
    content_sig: u64,
    data_sig: u64,
    style_sig: u64,
    scene: SceneKey,
    uniforms: Uniforms,
    uv_max: (f32, f32),
    requested: (u32, u32),
    layer: yinhe_wgpu::ProgressiveLayer,
    target_generation: u64,
}

struct InFlight {
    done: Arc<AtomicBool>,
    /// GPU 完成回调时间（用于统计队列空闲间隔与真实提交完成耗时）。
    done_at: Arc<std::sync::Mutex<Option<Instant>>>,
    started: Instant,
    chunks: u64,
    update_budget: bool,
    waited_frames: u32,
}

/// 已带 GPU 时间戳提交的元数据队列项：时间戳按提交顺序读回，必须 FIFO
/// 配对，避免前一笔时间戳被错配到后一笔更大批次上导致预算失控。
#[derive(Clone, Copy)]
struct PendingTiming {
    chunks: u64,
    full_frame: bool,
}

/// 每帧传给渐进调度器的输入。
pub(crate) struct FrameRequest<'a> {
    pub render_ctx: &'a mut RenderContext,
    pub renderer: &'a mut yinhe_wgpu::InstanceRenderer,
    pub uniforms: &'a Uniforms,
    /// 完整内容指纹（含选区/幽灵/配色等所有像素输入）。
    pub content_sig: u64,
    /// 数据层指纹（文档/音符修订/显隐）；只有它变化才会让旧音符几何失效。
    pub data_sig: u64,
    /// 纯样式指纹（选区/配色/幽灵/滤镜等），不含音符几何数据版本。
    pub style_sig: u64,
    /// 当前文档身份：文档切换必须立即丢弃旧纹理预览，不能当作过期内容展示。
    pub doc_id: u64,
    /// 本轮可局部重绘的受影响范围（普通音符增量编辑或选区/配色样式变化）。
    pub dirty_ranges: Option<&'a [DirtyKeyRange]>,
    /// 请求的物理纹理尺寸（纹理被设备上限裁剪前）。
    pub requested_physical: (u32, u32),
    pub lod_enabled: bool,
    /// 选中轨集合中是否至少有一条可见且有音符的轨道；空置顶轨不触发第二轮
    /// SelectedOnly 完整裁剪。
    pub selected_has_notes: bool,
}

/// 从 UI 帧请求快照出的渲染目标与参数；后台推进器无需持有 `RenderContext`。
#[derive(Clone)]
pub(super) struct FrameCtx {
    pub target: wgpu::TextureView,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub actual: (u32, u32),
    pub generation: u64,
    pub uv_max: (f32, f32),
    pub uniforms: Uniforms,
    pub content_sig: u64,
    pub data_sig: u64,
    pub style_sig: u64,
    pub doc_id: u64,
    pub requested_physical: (u32, u32),
    pub lod_enabled: bool,
    pub selected_has_notes: bool,
}

impl FrameCtx {
    fn from_request(req: &FrameRequest<'_>) -> Self {
        let actual = req.render_ctx.actual_size();
        let uv_max = (
            if actual.0 > 0 {
                (req.requested_physical.0 as f32 / actual.0 as f32).min(1.0)
            } else {
                1.0
            },
            if actual.1 > 0 {
                (req.requested_physical.1 as f32 / actual.1 as f32).min(1.0)
            } else {
                1.0
            },
        );
        Self {
            target: req.render_ctx.preview_view().clone(),
            device: req.render_ctx.device().clone(),
            queue: req.render_ctx.queue().clone(),
            actual,
            generation: req.render_ctx.target_generation(),
            uv_max,
            uniforms: *req.uniforms,
            content_sig: req.content_sig,
            data_sig: req.data_sig,
            style_sig: req.style_sig,
            doc_id: req.doc_id,
            requested_physical: req.requested_physical,
            lod_enabled: req.lod_enabled,
            selected_has_notes: req.selected_has_notes,
        }
    }
}

/// 每帧调度结果。
pub(crate) struct FrameOutput {
    pub paint: PaintPlan,
    pub repaint: bool,
}

/// 生产调度器累计性能快照（基准/诊断读取；不依赖 UI 帧间隔估算 GPU 耗时）。
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ProgressivePerfSnapshot {
    pub gpu_ready: u64,
    pub gpu_invalid: u64,
    pub gpu_total_ms_sum: f64,
    pub gpu_compute_ms_sum: f64,
    pub gpu_render_ms_sum: f64,
    pub full_redraws: u32,
    pub texture_updates: u64,
    pub gpu_idle_ms_sum: f64,
    pub gpu_idle_count: u32,
    pub in_flight_waits: u32,
    pub progressive_starts: u64,
    pub clear_only_frames: u64,
    pub partial_frames: u64,
    pub preview_age_ms_sum: f64,
    pub preview_age_ms_max: f64,
    pub preview_age_count: u64,
    pub full_gpu_ms_sum: f64,
    pub full_gpu_ms_count: u64,
    pub full_gpu_ms_p50: f32,
    pub full_gpu_ms_p95: f32,
    pub full_gpu_ms_p99: f32,
    pub full_gpu_ms_max: f32,
    /// 已废弃的整帧预测统计（保留字段以兼容基准输出）。
    pub estimated_gpu_ms_sum: f64,
    pub estimated_gpu_count: u64,
    pub idle_with_pending_ms: f64,
    pub deferred_by_budget: u64,
    pub deferred_by_center: u64,
    pub clamp_left_px: f32,
    pub clamp_right_px: f32,
    pub clamp_ratio: f32,
    pub content_age_ms: f32,
    pub content_age_ms_max: f32,
    pub active_canvas_mask: u32,
    pub gpu_submit_interval_ms: f32,
    pub gpu_submit_interval_avg_ms: f32,
}

/// 渐进式 GPU Cull 调度器（随 PR 渲染宿主常驻）。
pub(crate) struct ProgressiveState {
    front: Option<FrontInfo>,
    detail: Option<DetailFill>,
    horizontal: Option<horizontal::HorizontalCanvas>,
    /// 隐藏渐进期间保留的旧横向画布预览（只读显示，不参与增量推进）。
    preview_horizontal: Option<horizontal::HorizontalCanvas>,
    /// 后台隐藏渐进已完成、等待 UI 线程校验后交换的前缓冲快照。
    swap_pending: Option<SwapPending>,
    in_flight: Option<InFlight>,
    /// 最近一帧 UI 请求的渲染目标与参数（后台推进器读取）。
    ctx: Option<FrameCtx>,
    /// 最近一帧 UI 调度时刻（后台推进器据此计算本帧剩余时间窗）。
    last_frame_at: Option<Instant>,
    /// 已完成但时间戳尚未读回的提交队列（最多 1 个在途提交）。
    pending_timing: VecDeque<PendingTiming>,
    /// 实测每 chunk GPU 耗时 EWMA（毫秒；0 = 尚无样本）。
    gpu_ms_per_chunk: f64,
    /// 基准/测试显式锁定的 chunk 预算（None = 使用实测预算）。
    forced_budget_chunks: Option<u64>,
    target_generation: u64,
    /// 已建立纹理对应的文档身份；切换文档时用于丢弃旧文档预览。
    doc_id: Option<u64>,
    prev_scene: Option<SceneKey>,
    /// 投影比例/布局是否发生变化（缩放/布局切换）；纯平移不置位，
    /// 避免连续滚动或播放时被误判为永不稳定而无限等待。
    projection_changed: bool,
    last_frame_start: Option<Instant>,
    last_gpu_done_at: Option<Instant>,
    last_submit_at: Option<Instant>,
    last_content_sig: u64,
    front_changed_at: Option<Instant>,
    last_frame_had_pending: bool,
    /// 本帧 UI 同步泵是否完成过整帧绘制（用于该帧返回精确预览而非平移环显示）。
    frame_full_draw: bool,
    /// 本帧绘制失败需回退旧路径。
    legacy_fallback: bool,
    /// 上一帧样式输入，用于局部样例行刷新判定。
    style_sync: StyleSyncSnapshot,
    /// 原地渐进在锚定视口补完而当前视口已移动：下一 UI 帧先按重投影显示锚定画面。
    placed_after_detail: bool,
    diag_full_redraws: u32,
    diag_gpu_idle_ms_sum: f64,
    diag_gpu_idle_count: u32,
    perf_gpu_ready: u64,
    perf_gpu_invalid: u64,
    perf_gpu_total_ms_sum: f64,
    perf_gpu_compute_ms_sum: f64,
    perf_gpu_render_ms_sum: f64,
    perf_texture_updates: u64,
    perf_in_flight_waits: u32,
    perf_progressive_starts: u64,
    perf_clear_only_frames: u64,
    perf_partial_frames: u64,
    perf_preview_age_ms_sum: f64,
    perf_preview_age_ms_max: f64,
    perf_preview_age_count: u64,
    perf_full_gpu_ms_sum: f64,
    perf_full_gpu_samples: [f32; 64],
    perf_full_gpu_len: usize,
    perf_full_gpu_next: usize,
    perf_full_gpu_count: u64,
    perf_idle_with_pending_ms: f64,
    perf_clamp_left_px: f32,
    perf_clamp_right_px: f32,
    perf_clamp_ratio: f32,
    perf_content_age_ms: f32,
    perf_content_age_ms_max: f32,
    perf_active_canvas_mask: u32,
    perf_gpu_submit_interval_ms: f32,
    perf_gpu_submit_interval_sum: f64,
    perf_gpu_submit_interval_count: u64,
    // ── 局部矩形刷新（普通音符增量编辑）统计 ──
    perf_partial_refreshes: u64,
    perf_partial_refresh_rects: u64,
    perf_partial_refresh_chunks: u64,
    perf_partial_refresh_skipped: u64,
    // ── 横向画布建立/失效结构化计数 ──
    perf_horizontal_seed_ok: u64,
    perf_horizontal_seed_rejects: [u64; horizontal::SEED_REJECT_COUNT],
    perf_horizontal_invalidations: [u64; horizontal::INVALIDATE_REASON_COUNT],
    // ── YIN_PERF=1 运行时调度诊断窗口 ──
    diag_progressive_starts: u64,
    diag_clear_only_frames: u64,
    diag_partial_frames: u64,
    diag_preview_age_ms_sum: f64,
    diag_preview_age_ms_max: f64,
    diag_preview_age_count: u64,
    diag_full_gpu_ms_sum: f64,
    diag_full_gpu_ms_max: f64,
    diag_full_gpu_ms_count: u64,
    diag_frames: u32,
    diag_budget_sum: f64,
    diag_budget_min: f64,
    diag_last_gap_ms: f64,
    diag_last_submitted: u64,
    diag_last_observed_ms: f64,
    diag_last_gpu_ms: Option<f64>,
    diag_last_waited: u32,
    diag_idle_with_pending_ms: f64,
    diag_clamp_left_px: f32,
    diag_clamp_right_px: f32,
    diag_clamp_ratio: f32,
    diag_content_age_ms_max: f32,
    diag_gpu_submit_interval_ms: f32,
}

impl Default for ProgressiveState {
    fn default() -> Self {
        Self {
            front: None,
            detail: None,
            horizontal: None,
            preview_horizontal: None,
            swap_pending: None,
            in_flight: None,
            ctx: None,
            last_frame_at: None,
            pending_timing: VecDeque::new(),
            gpu_ms_per_chunk: 0.0,
            forced_budget_chunks: None,
            target_generation: 0,
            doc_id: None,
            prev_scene: None,
            projection_changed: false,
            last_frame_start: None,
            last_gpu_done_at: None,
            last_submit_at: None,
            last_content_sig: 0,
            front_changed_at: None,
            last_frame_had_pending: false,
            frame_full_draw: false,
            legacy_fallback: false,
            style_sync: StyleSyncSnapshot::default(),
            placed_after_detail: false,
            diag_full_redraws: 0,
            diag_gpu_idle_ms_sum: 0.0,
            diag_gpu_idle_count: 0,
            perf_gpu_ready: 0,
            perf_gpu_invalid: 0,
            perf_gpu_total_ms_sum: 0.0,
            perf_gpu_compute_ms_sum: 0.0,
            perf_gpu_render_ms_sum: 0.0,
            perf_texture_updates: 0,
            perf_in_flight_waits: 0,
            perf_progressive_starts: 0,
            perf_clear_only_frames: 0,
            perf_partial_frames: 0,
            perf_preview_age_ms_sum: 0.0,
            perf_preview_age_ms_max: 0.0,
            perf_preview_age_count: 0,
            perf_full_gpu_ms_sum: 0.0,
            perf_full_gpu_samples: [0.0; 64],
            perf_full_gpu_len: 0,
            perf_full_gpu_next: 0,
            perf_full_gpu_count: 0,
            perf_idle_with_pending_ms: 0.0,
            perf_clamp_left_px: 0.0,
            perf_clamp_right_px: 0.0,
            perf_clamp_ratio: 0.0,
            perf_content_age_ms: 0.0,
            perf_content_age_ms_max: 0.0,
            perf_active_canvas_mask: 0,
            perf_gpu_submit_interval_ms: 0.0,
            perf_gpu_submit_interval_sum: 0.0,
            perf_gpu_submit_interval_count: 0,
            perf_partial_refreshes: 0,
            perf_partial_refresh_rects: 0,
            perf_partial_refresh_chunks: 0,
            perf_partial_refresh_skipped: 0,
            perf_horizontal_seed_ok: 0,
            perf_horizontal_seed_rejects: [0; horizontal::SEED_REJECT_COUNT],
            perf_horizontal_invalidations: [0; horizontal::INVALIDATE_REASON_COUNT],
            diag_progressive_starts: 0,
            diag_clear_only_frames: 0,
            diag_partial_frames: 0,
            diag_preview_age_ms_sum: 0.0,
            diag_preview_age_ms_max: 0.0,
            diag_preview_age_count: 0,
            diag_full_gpu_ms_sum: 0.0,
            diag_full_gpu_ms_max: 0.0,
            diag_full_gpu_ms_count: 0,
            diag_frames: 0,
            diag_budget_sum: 0.0,
            diag_budget_min: f64::INFINITY,
            diag_last_gap_ms: 0.0,
            diag_last_submitted: 0,
            diag_last_observed_ms: 0.0,
            diag_last_gpu_ms: None,
            diag_last_waited: 0,
            diag_idle_with_pending_ms: 0.0,
            diag_clamp_left_px: 0.0,
            diag_clamp_right_px: 0.0,
            diag_clamp_ratio: 0.0,
            diag_content_age_ms_max: 0.0,
            diag_gpu_submit_interval_ms: 0.0,
        }
    }
}

/// 视口在时间轴的可见 tick 区间（与着色器映射一致）。
fn visible_tick_span(u: &Uniforms) -> Option<(f64, f64)> {
    if !u.pixels_per_tick.is_finite() || u.pixels_per_tick <= 0.0 {
        return None;
    }
    let ppu = f64::from(u.pixels_per_tick);
    let origin = f64::from(u.tick_origin);
    let (lo, hi) = if u.orientation == 1 {
        let scroll = f64::from(u.scroll_y);
        (
            origin + scroll / ppu,
            origin + (scroll + f64::from(u.height)) / ppu,
        )
    } else {
        let scroll = f64::from(u.scroll_x);
        let width = (f64::from(u.width) - f64::from(u.keyboard_width)).max(0.0);
        (origin + scroll / ppu, origin + (scroll + width) / ppu)
    };
    if lo.is_finite() && hi.is_finite() && hi > lo {
        Some((lo, hi))
    } else {
        None
    }
}

/// 锚定任务视口窗口与当前视口窗口是否仍有时间交集；完全无交集时旧任务
/// 已经离开屏幕，应取消尚未提交的工作让新视口优先。
fn tick_spans_overlap(a: &Uniforms, b: &Uniforms) -> bool {
    if a.orientation != b.orientation {
        return false;
    }
    let (Some((a0, a1)), Some((b0, b1))) = (visible_tick_span(a), visible_tick_span(b)) else {
        return false;
    };
    a0 < b1 && b0 < a1
}

impl ProgressiveState {
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn perf_snapshot(&self) -> ProgressivePerfSnapshot {
        let len = self.perf_full_gpu_len.min(self.perf_full_gpu_samples.len());
        let mut samples: Vec<f32> = self.perf_full_gpu_samples[..len].to_vec();
        samples.sort_by(|a, b| a.total_cmp(b));
        let q = |q: f64| -> f32 {
            if samples.is_empty() {
                0.0
            } else {
                let idx = ((samples.len() - 1) as f64 * q).round() as usize;
                samples[idx.min(samples.len() - 1)]
            }
        };
        ProgressivePerfSnapshot {
            gpu_ready: self.perf_gpu_ready,
            gpu_invalid: self.perf_gpu_invalid,
            gpu_total_ms_sum: self.perf_gpu_total_ms_sum,
            gpu_compute_ms_sum: self.perf_gpu_compute_ms_sum,
            gpu_render_ms_sum: self.perf_gpu_render_ms_sum,
            full_redraws: self.diag_full_redraws,
            texture_updates: self.perf_texture_updates,
            gpu_idle_ms_sum: self.diag_gpu_idle_ms_sum,
            gpu_idle_count: self.diag_gpu_idle_count,
            in_flight_waits: self.perf_in_flight_waits,
            progressive_starts: self.perf_progressive_starts,
            clear_only_frames: self.perf_clear_only_frames,
            partial_frames: self.perf_partial_frames,
            preview_age_ms_sum: self.perf_preview_age_ms_sum,
            preview_age_ms_max: self.perf_preview_age_ms_max,
            preview_age_count: self.perf_preview_age_count,
            full_gpu_ms_sum: self.perf_full_gpu_ms_sum,
            full_gpu_ms_count: self.perf_full_gpu_count,
            full_gpu_ms_p50: q(0.50),
            full_gpu_ms_p95: q(0.95),
            full_gpu_ms_p99: q(0.99),
            full_gpu_ms_max: q(1.0),
            estimated_gpu_ms_sum: 0.0,
            estimated_gpu_count: 0,
            idle_with_pending_ms: self.perf_idle_with_pending_ms,
            deferred_by_budget: 0,
            deferred_by_center: 0,
            clamp_left_px: self.perf_clamp_left_px,
            clamp_right_px: self.perf_clamp_right_px,
            clamp_ratio: self.perf_clamp_ratio,
            content_age_ms: self.perf_content_age_ms,
            content_age_ms_max: self.perf_content_age_ms_max,
            active_canvas_mask: self.perf_active_canvas_mask,
            gpu_submit_interval_ms: self.perf_gpu_submit_interval_ms,
            gpu_submit_interval_avg_ms: if self.perf_gpu_submit_interval_count > 0 {
                (self.perf_gpu_submit_interval_sum / self.perf_gpu_submit_interval_count as f64)
                    as f32
            } else {
                0.0
            },
        }
    }

    /// 当前是否已把指定内容版本准确显示在当前视口（供延迟/正确性回归使用）。
    ///
    /// 要求前缓冲签名/场景匹配、处于 Raw 完整质量、无隐藏渐进或交换挂起、
    /// 无未完成环平移，并且最近提交的 GPU 工作已完成。
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn current_display_exact(
        &self,
        content_sig: u64,
        data_sig: u64,
        style_sig: u64,
        uniforms: &Uniforms,
        actual: (u32, u32),
    ) -> bool {
        let in_flight_done = self
            .in_flight
            .as_ref()
            .is_none_or(|f| f.done.load(std::sync::atomic::Ordering::Acquire));
        if !in_flight_done || self.detail.is_some() || self.swap_pending.is_some() {
            return false;
        }
        let Some(front) = self.front else {
            return false;
        };
        let scene = SceneKey::new(uniforms);
        if front.content_sig != content_sig
            || front.data_sig != data_sig
            || front.style_sig != style_sig
            || !matches!(front.quality, RenderedQuality::Raw)
            || !front.scene.eq_bits(&scene)
        {
            return false;
        }
        if let Some(canvas) = &self.horizontal
            && (canvas.has_pending() || canvas.pending_for(uniforms, actual))
        {
            return false;
        }
        true
    }

    /// 基准在预热结束后重置测量窗口（不影响预算/调度状态）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn reset_perf_window(&mut self) {
        self.perf_gpu_ready = 0;
        self.perf_gpu_invalid = 0;
        self.perf_gpu_total_ms_sum = 0.0;
        self.perf_gpu_compute_ms_sum = 0.0;
        self.perf_gpu_render_ms_sum = 0.0;
        self.perf_texture_updates = 0;
        self.perf_in_flight_waits = 0;
        self.perf_progressive_starts = 0;
        self.perf_clear_only_frames = 0;
        self.perf_partial_frames = 0;
        self.perf_preview_age_ms_sum = 0.0;
        self.perf_preview_age_ms_max = 0.0;
        self.perf_preview_age_count = 0;
        self.perf_full_gpu_ms_sum = 0.0;
        self.perf_full_gpu_samples = [0.0; 64];
        self.perf_full_gpu_len = 0;
        self.perf_full_gpu_next = 0;
        self.perf_full_gpu_count = 0;
        self.diag_full_redraws = 0;
        self.diag_gpu_idle_ms_sum = 0.0;
        self.diag_gpu_idle_count = 0;
        self.diag_progressive_starts = 0;
        self.diag_clear_only_frames = 0;
        self.diag_partial_frames = 0;
        self.diag_preview_age_ms_sum = 0.0;
        self.diag_preview_age_ms_max = 0.0;
        self.diag_preview_age_count = 0;
        self.diag_full_gpu_ms_sum = 0.0;
        self.diag_full_gpu_ms_max = 0.0;
        self.diag_full_gpu_ms_count = 0;
        self.diag_frames = 0;
        self.diag_budget_sum = 0.0;
        self.diag_budget_min = f64::INFINITY;
        self.perf_idle_with_pending_ms = 0.0;
        self.diag_idle_with_pending_ms = 0.0;
        self.perf_clamp_left_px = 0.0;
        self.perf_clamp_right_px = 0.0;
        self.perf_clamp_ratio = 0.0;
        self.diag_clamp_left_px = 0.0;
        self.diag_clamp_right_px = 0.0;
        self.diag_clamp_ratio = 0.0;
        self.perf_content_age_ms = 0.0;
        self.perf_content_age_ms_max = 0.0;
        self.diag_content_age_ms_max = 0.0;
        self.perf_active_canvas_mask = 0;
        self.perf_gpu_submit_interval_ms = 0.0;
        self.perf_gpu_submit_interval_sum = 0.0;
        self.perf_gpu_submit_interval_count = 0;
        self.perf_partial_refreshes = 0;
        self.perf_partial_refresh_rects = 0;
        self.perf_partial_refresh_chunks = 0;
        self.perf_partial_refresh_skipped = 0;
        self.perf_horizontal_seed_ok = 0;
        self.perf_horizontal_seed_rejects = [0; horizontal::SEED_REJECT_COUNT];
        self.perf_horizontal_invalidations = [0; horizontal::INVALIDATE_REASON_COUNT];
        self.diag_gpu_submit_interval_ms = 0.0;
        self.last_submit_at = None;
        self.last_frame_had_pending = false;
        self.front_changed_at = Some(Instant::now());
    }

    /// 局部矩形刷新统计：(成功次数, 重绘矩形数, 提交 chunk 数, 跳过/回退次数)。
    #[cfg_attr(not(test), allow(dead_code))]
    #[allow(dead_code)]
    pub(crate) fn partial_refresh_stats(&self) -> (u64, u64, u64, u64) {
        (
            self.perf_partial_refreshes,
            self.perf_partial_refresh_rects,
            self.perf_partial_refresh_chunks,
            self.perf_partial_refresh_skipped,
        )
    }

    /// 横向画布结构化统计：(建立成功, 各拒绝原因计数, 各失效原因计数)。
    #[allow(dead_code)]
    pub(crate) fn horizontal_diag_stats(
        &self,
    ) -> (
        u64,
        [u64; horizontal::SEED_REJECT_COUNT],
        [u64; horizontal::INVALIDATE_REASON_COUNT],
    ) {
        (
            self.perf_horizontal_seed_ok,
            self.perf_horizontal_seed_rejects,
            self.perf_horizontal_invalidations,
        )
    }

    /// 计算本轮选区高亮/轨道配色变化的局部刷新范围。
    ///
    /// - 首次调用/非局部样式（主题、轨道置顶、幽灵等）变化返回 None，由调用方
    ///   走既有整帧渐进；
    /// - 仅选区或轨道配色变化时返回受影响 key 的整行范围（tick 全范围，避免长音符
    ///   跨越选框边界的漏绘），空 Vec 表示变化不影响可见音符行；
    /// - 选区指纹包含矩形、属性筛选、键限制、成员位图与排除表；配色按轨道
    ///   精确比较，再通过 `tracks_key_presence` 定位该轨有音符的 key。
    pub(crate) fn plan_style_dirty(
        &mut self,
        midi_arc: Option<&Arc<yinhe_core::YinModel>>,
        selection_sig: u64,
        selection_keys: [u64; KEY_COUNT / 64],
        track_colors: &[[f32; 4]],
        nonlocal_sig: u64,
    ) -> Option<Vec<DirtyKeyRange>> {
        let packed_colors: Vec<[u32; 4]> =
            track_colors.iter().map(|c| c.map(f32::to_bits)).collect();
        let current = StyleSyncSnapshot {
            initialized: true,
            selection_sig,
            selection_keys,
            track_colors: packed_colors,
            nonlocal_sig,
        };
        if !self.style_sync.initialized {
            self.style_sync = current;
            return None;
        }
        let selection_changed = self.style_sync.selection_sig != selection_sig;
        let colors_changed = self.style_sync.track_colors != current.track_colors;
        let nonlocal_changed = self.style_sync.nonlocal_sig != nonlocal_sig;
        let mut keys = [0u64; KEY_COUNT / 64];
        let mut resolvable = true;
        if !nonlocal_changed {
            if selection_changed {
                for i in 0..keys.len() {
                    keys[i] |= self.style_sync.selection_keys[i] | selection_keys[i];
                }
            }
            if colors_changed {
                let n = self
                    .style_sync
                    .track_colors
                    .len()
                    .max(current.track_colors.len());
                let changed: Vec<u16> = (0..n)
                    .filter(|&i| self.style_sync.track_colors.get(i) != current.track_colors.get(i))
                    .map(|i| i as u16)
                    .collect();
                if !changed.is_empty() {
                    if let Some(model) = midi_arc {
                        let mut presence = [false; KEY_COUNT];
                        if yinhe_types::NoteSource::tracks_key_presence(
                            model.as_ref(),
                            &changed,
                            &mut presence,
                        ) {
                            for (key, &present) in presence.iter().enumerate() {
                                if present {
                                    keys[key / 64] |= 1u64 << (key % 64);
                                }
                            }
                        } else {
                            resolvable = false;
                        }
                    } else {
                        resolvable = false;
                    }
                }
            }
        }
        let changed_any = selection_changed || colors_changed || nonlocal_changed;
        self.style_sync = current;
        if nonlocal_changed || !resolvable || !changed_any {
            return None;
        }
        let mut ranges = Vec::new();
        for (word_i, &word) in keys.iter().enumerate() {
            let mut w = word;
            while w != 0 {
                let bit = w.trailing_zeros() as usize;
                let key = word_i * 64 + bit;
                if key < KEY_COUNT {
                    ranges.push(DirtyKeyRange {
                        key: key as u8,
                        tick_lo: 0,
                        tick_hi: u32::MAX,
                    });
                }
                w &= w - 1;
            }
        }
        Some(ranges)
    }

    pub(super) fn note_texture_update(&mut self) {
        self.perf_texture_updates = self.perf_texture_updates.saturating_add(1);
    }

    pub(super) fn note_progressive_start(&mut self) {
        self.perf_progressive_starts = self.perf_progressive_starts.saturating_add(1);
        self.diag_progressive_starts = self.diag_progressive_starts.saturating_add(1);
    }

    pub(super) fn note_clear_only_frame(&mut self) {
        self.perf_clear_only_frames = self.perf_clear_only_frames.saturating_add(1);
        self.diag_clear_only_frames = self.diag_clear_only_frames.saturating_add(1);
    }

    pub(super) fn note_partial_frame(&mut self) {
        self.perf_partial_frames = self.perf_partial_frames.saturating_add(1);
        self.diag_partial_frames = self.diag_partial_frames.saturating_add(1);
    }

    pub(super) fn note_preview_age(&mut self, age_ms: f64) {
        if !age_ms.is_finite() || age_ms < 0.0 {
            return;
        }
        self.perf_preview_age_ms_sum += age_ms;
        self.perf_preview_age_ms_max = self.perf_preview_age_ms_max.max(age_ms);
        self.perf_preview_age_count = self.perf_preview_age_count.saturating_add(1);
        self.diag_preview_age_ms_sum += age_ms;
        self.diag_preview_age_ms_max = self.diag_preview_age_ms_max.max(age_ms);
        self.diag_preview_age_count = self.diag_preview_age_count.saturating_add(1);
    }

    pub(super) fn record_full_gpu_ms(&mut self, ms: f64) {
        if !ms.is_finite() || ms < 0.0 {
            return;
        }
        let slot = self
            .perf_full_gpu_samples
            .get_mut(self.perf_full_gpu_next)
            .map(|v| {
                *v = ms as f32;
            });
        if slot.is_some() {
            let cap = self.perf_full_gpu_samples.len();
            self.perf_full_gpu_next = (self.perf_full_gpu_next + 1) % cap;
            self.perf_full_gpu_len = (self.perf_full_gpu_len + 1).min(cap);
        }
        self.perf_full_gpu_ms_sum += ms;
        self.perf_full_gpu_count = self.perf_full_gpu_count.saturating_add(1);
        self.diag_full_gpu_ms_sum += ms;
        self.diag_full_gpu_ms_max = self.diag_full_gpu_ms_max.max(ms);
        self.diag_full_gpu_ms_count = self.diag_full_gpu_ms_count.saturating_add(1);
    }
}

fn natural_summary_level(
    renderer: &yinhe_wgpu::InstanceRenderer,
    uniforms: &Uniforms,
    lod_enabled: bool,
) -> Option<usize> {
    if !lod_enabled {
        return None;
    }
    let best = yinhe_wgpu::select_summary_level(uniforms.pixels_per_tick)?;
    (best..SUMMARY_BLOCK_TICKS.len()).find(|&level| renderer.summary_level_ready(level))
}

/// 测试用的视口布局兼容性判定（与内部 `ViewParams::transform_compatible` 同义）。
#[cfg(test)]
pub(crate) fn view_transform_compatible(old: &Uniforms, new: &Uniforms) -> bool {
    ViewParams::from_uniforms(old).transform_compatible(&ViewParams::from_uniforms(new))
}
