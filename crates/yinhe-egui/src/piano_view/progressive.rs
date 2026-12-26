//! PR GPU Cull 单纹理渐进式渲染调度。
//!
//! 目标：把「实时交互」放在「完整渲染」之前，同时不额外分配离屏缓冲：
//! - 只用一张离屏纹理原地绘制；视口变化先通过纹理重投影 + 边缘钳制继续显示。
//! - 工作量在帧预算内直接整帧绘制；极端负载按帧预算分批原地补全可见内容。
//! - 同一时刻最多只允许一个渐进提交在 GPU 在途，避免堵死呈现队列。
//! - 只在「视口或内容变化」时工作；纯平移/缩放不会重新上传音符数据。

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use eframe::egui;

use yinhe_wgpu::{SUMMARY_BLOCK_TICKS, Uniforms};

use crate::render_context::RenderContext;

mod budget;
mod detail;
mod diag;
mod feedback;
mod horizontal;
mod horizontal_zoom;
mod placement;
mod state;

#[cfg(test)]
mod tests;

use budget::{BudgetController, FRAME_BUDGET_NS};
use placement::SceneKey;
pub(crate) use placement::{ContentSignature, TexturePlacement, ViewParams, texture_placement};

/// 当前帧由 GPU Cull 路径返回给覆盖层的绘制计划。
///
/// 所有有效预览纹理统一走 `Preview(TexturePlacement)` 合成：后台任务只生产
/// 音符纹理，覆盖层每帧独立计算视口变换并执行边缘钳制，不依赖任务进度。
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum PaintPlan {
    /// 沿用旧路径：由覆盖层调用 `RenderContext::paint` 同步绘制并显示。
    LegacyDraw,
    /// 当前纹理按 placement 重投影显示，缺失区域由 ClampToEdge 自动补齐。
    Preview(TexturePlacement),
    /// 横向纯平移：单纹理循环寻址合成，只补画新增列。
    Horizontal(horizontal::HorizontalDisplay),
    /// 横向缩放/过渡：按音高带混合旧画面拉伸与新画面（归一化目标/UV 片段）。
    HorizontalPieces(Vec<(egui::Rect, egui::Rect)>),
    /// 没有有效内容（切换文档/数据失效且 GPU 仍忙）：本帧不画旧内容。
    Blank,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RenderedQuality {
    Raw,
    /// 原始层或摘要层可见渐进补全中（前缓冲仅含已画批次，不能当完整缓存）。
    Partial,
    Summary(usize),
}

#[derive(Clone, Copy)]
struct FrontInfo {
    content_sig: u64,
    data_sig: u64,
    scene: SceneKey,
    quality: RenderedQuality,
    uv_max: (f32, f32),
}

struct DetailFill {
    content_sig: u64,
    data_sig: u64,
    /// 本任务锚定的视口（开始时的 scene/uniforms）；视口移动不清空任务，
    /// 继续按锚定视口分批绘制，完成后通过纹理重投影显示在最新视口。
    scene: SceneKey,
    uniforms: Uniforms,
    uv_max: (f32, f32),
    requested: (u32, u32),
    /// 本批补全哪一层：原始层或指定摘要档。
    layer: yinhe_wgpu::ProgressiveLayer,
    work: yinhe_wgpu::ProgressiveWork,
    cursor: yinhe_wgpu::ProgressiveCursor,
    /// 存在选中轨道时先画全部未选中、再画全部选中，保持跨批选中置顶。
    selected_phase: bool,
    phase: yinhe_wgpu::ProgressivePhase,
}

struct InFlight {
    done: Arc<AtomicBool>,
    /// GPU 完成回调时间（用于统计队列空闲间隔）。
    done_at: Arc<std::sync::Mutex<Option<Instant>>>,
    started: Instant,
    chunks: u64,
    update_budget: bool,
    /// 该提交是否带 GPU 时间戳测量；为 true 时完成窗口不作为主反馈，
    /// 只有时间戳确认无效后才退回完成窗口。
    gpu_timed: bool,
    /// 该提交的真实 GPU 耗时已经喂给预算（避免完成回调重复反馈）。
    timing_applied: bool,
    /// 该提交是否为整帧绘制（用于统计完整绘制真实 GPU 耗时分布）。
    full_frame: bool,
    waited_frames: u32,
}

/// 一笔已完成但 GPU 时间戳尚未读回的提交：读回有效时按真实耗时反馈，
/// 时间戳无效时退回完成窗口反馈，且同一提交只反馈一次。
#[derive(Clone, Copy)]
struct TimedFallback {
    chunks: u64,
    gap_ns: u64,
    waited_frames: u32,
    update_budget: bool,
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
    /// 仅幽灵预览、选区高亮等样式变化时，旧画面仍可作为等待 GPU 时的一帧预览。
    pub data_sig: u64,
    /// 请求的物理纹理尺寸（纹理被设备上限裁剪前）。
    pub requested_physical: (u32, u32),
    pub lod_enabled: bool,
    /// 选中轨集合中是否至少有一条可见且有音符的轨道；空置顶轨（如无音符
    /// 的 Master）不触发第二轮 SelectedOnly 完整裁剪。
    pub selected_has_notes: bool,
    /// PR / AR / AM 共享帧预算协调器。
    pub paint_budget: &'a mut crate::paint_budget::SharedFrameBudget,
}

impl FrameRequest<'_> {
    /// 重借用上下文，供低负载整帧快速路径等按值接收请求的内部调用。
    pub(super) fn reborrow(&mut self) -> FrameRequest<'_> {
        FrameRequest {
            render_ctx: &mut *self.render_ctx,
            renderer: &mut *self.renderer,
            uniforms: self.uniforms,
            content_sig: self.content_sig,
            data_sig: self.data_sig,
            requested_physical: self.requested_physical,
            lod_enabled: self.lod_enabled,
            selected_has_notes: self.selected_has_notes,
            paint_budget: &mut *self.paint_budget,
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
    /// 渐进任务启动次数（每次清屏已与首批合并为一次提交）。
    pub progressive_starts: u64,
    /// 仅清屏、未绘制首批的提交数（合并后应为 0）。
    pub clear_only_frames: u64,
    /// 显示不完整渐进画面的帧数。
    pub partial_frames: u64,
    /// 非当前精确视口画面（旧画面/渐进中）的预览年龄累计。
    pub preview_age_ms_sum: f64,
    pub preview_age_ms_max: f64,
    pub preview_age_count: u64,
    /// 完整绘制真实 GPU 耗时分布（最近窗口样本）。
    pub full_gpu_ms_sum: f64,
    pub full_gpu_ms_count: u64,
    pub full_gpu_ms_p50: f32,
    pub full_gpu_ms_p95: f32,
    pub full_gpu_ms_p99: f32,
    pub full_gpu_ms_max: f32,
    /// 基于每 chunk 实测耗时预测的完整绘制耗时。
    pub estimated_gpu_ms_sum: f64,
    pub estimated_gpu_count: u64,
    /// GPU 空闲但仍有待更新内容的累计/最近耗时（ms）。
    pub idle_with_pending_ms: f64,
    /// 因预算/中心覆盖策略主动推迟提交的次数（清理后应恒为 0）。
    pub deferred_by_budget: u64,
    pub deferred_by_center: u64,
    /// 横向循环合成左右 Clamp 的最大像素宽度与占比。
    pub clamp_left_px: f32,
    pub clamp_right_px: f32,
    pub clamp_ratio: f32,
    /// 当前/最大旧画面年龄（ms）。
    pub content_age_ms: f32,
    pub content_age_ms_max: f32,
    /// 活跃画布/阶段掩码：front/detail/pan/zoom/in_flight。
    pub active_canvas_mask: u32,
    /// 最近一次 GPU 提交间隔与窗口均值（ms）。
    pub gpu_submit_interval_ms: f32,
    pub gpu_submit_interval_avg_ms: f32,
}

/// 渐进式 GPU Cull 调度器（随 PR 渲染宿主常驻）。
pub(crate) struct ProgressiveState {
    front: Option<FrontInfo>,
    detail: Option<DetailFill>,
    horizontal: Option<horizontal::HorizontalCanvas>,
    horizontal_zoom: Option<horizontal_zoom::HorizontalZoom>,
    in_flight: Option<InFlight>,
    budget: BudgetController,
    target_generation: u64,
    prev_scene: Option<SceneKey>,
    last_frame_start: Option<Instant>,
    /// 当前渲染器是否支持并已确认能读回有效 GPU 时间戳。
    gpu_timing_enabled: bool,
    /// 至少成功读回过一次有效时间戳（诊断/能力判断，不决定是否保留完成窗口兜底）。
    gpu_timing_confirmed: bool,
    /// 当前渲染器是否支持 GPU 时间戳（无完整帧样本时允许先直画一帧学习）。
    gpu_timing_supported: bool,
    /// 已完成但时间戳尚未读回的提交，按顺序等待真实耗时或退回完成窗口。
    timed_fallbacks: Vec<TimedFallback>,
    /// 共享预算裁剪后的本帧 chunk 上限与最近真实每 chunk 耗时（ms）。
    shared_chunk_cap: u64,
    /// 基准/测试显式锁定的 chunk 预算（None = 使用自适应预算）。
    forced_budget_chunks: Option<u64>,
    gpu_ms_per_chunk: f64,
    diag_full_redraws: u32,
    diag_gpu_idle_ms_sum: f64,
    diag_gpu_idle_count: u32,
    last_gpu_done_at: Option<Instant>,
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
    perf_estimated_gpu_ms_sum: f64,
    perf_estimated_gpu_count: u64,
    /// 仅用真实完整帧样本估计每 chunk GPU 耗时：3 个样本取中位数，
    /// 避免首次冷启动/单次抖动污染预测。样本不足时返回 None（先直画学习）。
    full_gpu_calibration: [f32; 3],
    full_gpu_calibration_len: usize,
    full_gpu_calibration_next: usize,
    /// 当前纹理最近一次完整绘制或渐进启动的时刻（旧画面预览年龄起点）。
    front_changed_at: Option<Instant>,
    /// 本帧请求的完整内容指纹（用于判定当前显示是否精确属于当前内容）。
    last_content_sig: u64,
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
    diag_estimated_gpu_ms_sum: f64,
    diag_estimated_gpu_count: u64,
    diag_frames: u32,
    diag_budget_sum: f64,
    diag_budget_min: f64,
    diag_last_gap_ms: f64,
    diag_last_submitted: u64,
    diag_last_observed_ms: f64,
    diag_last_gpu_ms: Option<f64>,
    diag_last_waited: u32,
    // 新增诊断窗口
    perf_idle_with_pending_ms: f64,
    diag_idle_with_pending_ms: f64,
    perf_clamp_left_px: f32,
    perf_clamp_right_px: f32,
    perf_clamp_ratio: f32,
    diag_clamp_left_px: f32,
    diag_clamp_right_px: f32,
    diag_clamp_ratio: f32,
    perf_content_age_ms: f32,
    perf_content_age_ms_max: f32,
    diag_content_age_ms_max: f32,
    perf_active_canvas_mask: u32,
    perf_gpu_submit_interval_ms: f32,
    perf_gpu_submit_interval_sum: f64,
    perf_gpu_submit_interval_count: u64,
    diag_gpu_submit_interval_ms: f32,
    last_submit_at: Option<Instant>,
    last_frame_had_pending: bool,
}

impl Default for ProgressiveState {
    fn default() -> Self {
        Self {
            front: None,
            detail: None,
            horizontal: None,
            horizontal_zoom: None,
            in_flight: None,
            budget: BudgetController::default(),
            target_generation: 0,
            prev_scene: None,
            last_frame_start: None,
            gpu_timing_enabled: false,
            gpu_timing_confirmed: false,
            gpu_timing_supported: false,
            timed_fallbacks: Vec::new(),
            shared_chunk_cap: u64::MAX,
            forced_budget_chunks: None,
            gpu_ms_per_chunk: 0.0,
            diag_full_redraws: 0,
            diag_gpu_idle_ms_sum: 0.0,
            diag_gpu_idle_count: 0,
            last_gpu_done_at: None,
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
            perf_estimated_gpu_ms_sum: 0.0,
            perf_estimated_gpu_count: 0,
            full_gpu_calibration: [0.0; 3],
            full_gpu_calibration_len: 0,
            full_gpu_calibration_next: 0,
            front_changed_at: None,
            last_content_sig: 0,
            diag_progressive_starts: 0,
            diag_clear_only_frames: 0,
            diag_partial_frames: 0,
            diag_preview_age_ms_sum: 0.0,
            diag_preview_age_ms_max: 0.0,
            diag_preview_age_count: 0,
            diag_full_gpu_ms_sum: 0.0,
            diag_full_gpu_ms_max: 0.0,
            diag_full_gpu_ms_count: 0,
            diag_estimated_gpu_ms_sum: 0.0,
            diag_estimated_gpu_count: 0,
            diag_frames: 0,
            diag_budget_sum: 0.0,
            diag_budget_min: f64::INFINITY,
            diag_last_gap_ms: 0.0,
            diag_last_submitted: 0,
            diag_last_observed_ms: 0.0,
            diag_last_gpu_ms: None,
            diag_last_waited: 0,
            perf_idle_with_pending_ms: 0.0,
            diag_idle_with_pending_ms: 0.0,
            perf_clamp_left_px: 0.0,
            perf_clamp_right_px: 0.0,
            perf_clamp_ratio: 0.0,
            diag_clamp_left_px: 0.0,
            diag_clamp_right_px: 0.0,
            diag_clamp_ratio: 0.0,
            perf_content_age_ms: 0.0,
            perf_content_age_ms_max: 0.0,
            diag_content_age_ms_max: 0.0,
            perf_active_canvas_mask: 0,
            perf_gpu_submit_interval_ms: 0.0,
            perf_gpu_submit_interval_sum: 0.0,
            perf_gpu_submit_interval_count: 0,
            diag_gpu_submit_interval_ms: 0.0,
            last_submit_at: None,
            last_frame_had_pending: false,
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
            estimated_gpu_ms_sum: self.perf_estimated_gpu_ms_sum,
            estimated_gpu_count: self.perf_estimated_gpu_count,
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
        self.perf_estimated_gpu_ms_sum = 0.0;
        self.perf_estimated_gpu_count = 0;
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
        self.diag_estimated_gpu_ms_sum = 0.0;
        self.diag_estimated_gpu_count = 0;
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
        self.diag_gpu_submit_interval_ms = 0.0;
        self.last_submit_at = None;
        self.last_frame_had_pending = false;
        self.front_changed_at = Some(Instant::now());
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

    pub(super) fn record_full_gpu_ms(&mut self, ms: f64, chunks: u64) {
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
        if chunks > 0 {
            let sample = (ms / chunks as f64) as f32;
            if sample.is_finite() && sample >= 0.0 {
                let cap = self.full_gpu_calibration.len();
                self.full_gpu_calibration[self.full_gpu_calibration_next % cap] = sample;
                self.full_gpu_calibration_next = (self.full_gpu_calibration_next + 1) % cap;
                self.full_gpu_calibration_len = (self.full_gpu_calibration_len + 1).min(cap);
            }
        }
    }

    pub(super) fn estimate_full_gpu_ms(&self, chunks: u64) -> Option<f64> {
        if chunks == 0 || self.full_gpu_calibration_len < self.full_gpu_calibration.len() {
            return None;
        }
        let mut samples = self.full_gpu_calibration;
        samples.sort_by(|a, b| a.total_cmp(b));
        let per_chunk = f64::from(samples[samples.len() / 2]);
        if !per_chunk.is_finite() || per_chunk <= 0.0 {
            return None;
        }
        Some(chunks as f64 * per_chunk)
    }

    pub(super) fn record_estimated_work(&mut self, chunks: u64) {
        let Some(ms) = self.estimate_full_gpu_ms(chunks) else {
            return;
        };
        self.perf_estimated_gpu_ms_sum += ms;
        self.perf_estimated_gpu_count = self.perf_estimated_gpu_count.saturating_add(1);
        self.diag_estimated_gpu_ms_sum += ms;
        self.diag_estimated_gpu_count = self.diag_estimated_gpu_count.saturating_add(1);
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
