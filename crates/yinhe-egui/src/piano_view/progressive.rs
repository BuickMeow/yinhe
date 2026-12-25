//! PR GPU Cull 渐进式渲染调度（实验原型）。
//!
//! 目标：把「实时交互」放在「完整渲染」之前。当前实现聚焦 GPU Cull 路径：
//! - 双缓冲离屏纹理：前缓冲始终展示一张完整、可用的画面；后缓冲逐步补全原始层。
//! - 视图变化/数据变化时先画最轻的已就绪摘要概览，再按帧预算分批补全原始音符。
//! - 同一时刻最多只允许一个渐进提交在 GPU 在途；忙时复用前缓冲做平移/缩放，
//!   避免一次性提交大任务把呈现队列堵死。
//! - 只在「视口或内容变化」时工作；纯平移/缩放不会重新上传音符数据。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use eframe::egui;
use yinhe_wgpu::{GpuTimingPoll, SUMMARY_BLOCK_TICKS, Uniforms};

use crate::render_context::RenderContext;

/// 渐进式渲染调度（拆分出的纯预算控制器）。
mod budget;
use budget::{BudgetController, FRAME_BUDGET_NS};

/// 当前帧由 GPU Cull 路径返回给覆盖层的绘制计划。
///
/// 所有有效预览纹理统一走 `Preview(TexturePlacement)` 合成：后台任务只生产
/// 音符纹理，覆盖层每帧独立计算视口变换并执行边缘钳制，不依赖任务进度。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum PaintPlan {
    /// 沿用旧路径：由覆盖层调用 `RenderContext::paint` 同步绘制并显示。
    LegacyDraw,
    /// 有效前缓冲：按 placement 重投影，缺失区域由 ClampToEdge 自动补齐。
    Preview(TexturePlacement),
    /// 没有有效内容（切换文档/数据失效且 GPU 仍忙）：本帧不画旧内容。
    Blank,
}

/// 旧纹理逻辑矩形到当前内容区局部坐标的仿射变换（轴对齐）。
///
/// 坐标单位为 egui 逻辑点，原点为内容区左上角。音符在两组视图参数下都是
/// 时间与音高的线性函数，因此平移、缩放视口时旧画面可以临时精确贴合。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TexturePlacement {
    pub min_x: f32,
    pub min_y: f32,
    pub size_x: f32,
    pub size_y: f32,
    pub uv_max_x: f32,
    pub uv_max_y: f32,
    /// 当前视口的逻辑尺寸（与 uniforms.width/height 一致）。
    pub view_w: f32,
    pub view_h: f32,
}

impl TexturePlacement {
    fn identity(view: &ViewParams, uv_max: (f32, f32)) -> Self {
        Self {
            min_x: 0.0,
            min_y: 0.0,
            size_x: view.width,
            size_y: view.height,
            uv_max_x: uv_max.0,
            uv_max_y: uv_max.1,
            view_w: view.width,
            view_h: view.height,
        }
    }

    /// 让旧纹理铺满当前内容区的 UV 范围；超出旧纹理有效范围的部分由采样器
    /// `ClampToEdge` 延伸最外侧像素，消除高速平移时露出的背景空白。
    fn cover_uv(&self) -> Option<((f32, f32), (f32, f32))> {
        if self.size_x <= 0.0 || self.size_y <= 0.0 || self.view_w <= 0.0 || self.view_h <= 0.0 {
            return None;
        }
        let u0 = (-self.min_x / self.size_x) * self.uv_max_x;
        let u1 = ((self.view_w - self.min_x) / self.size_x) * self.uv_max_x;
        let v0 = (-self.min_y / self.size_y) * self.uv_max_y;
        let v1 = ((self.view_h - self.min_y) / self.size_y) * self.uv_max_y;
        if !u0.is_finite()
            || !u1.is_finite()
            || !v0.is_finite()
            || !v1.is_finite()
            || u1 <= u0
            || v1 <= v0
        {
            return None;
        }
        Some(((u0, v0), (u1, v1)))
    }

    /// 统一的最终合成：目标矩形始终铺满内容区，UV 允许越过 [0,1]，由 wgpu
    /// 采样器 ClampToEdge 把外侧像素按行/列延伸；不区分 Exact/Placed。
    pub(crate) fn paint(
        &self,
        render_ctx: &RenderContext,
        painter: &egui::Painter,
        content_rect: egui::Rect,
    ) {
        let Some(((u0, v0), (u1, v1))) = self.cover_uv() else {
            return;
        };
        let uv = egui::Rect::from_min_max(egui::pos2(u0, v0), egui::pos2(u1, v1));
        render_ctx.paint_front_placed(painter, content_rect, content_rect, uv);
    }
}

/// 影响一张纹理像素映射的视口参数（来自 GPU uniforms）。
#[derive(Clone, Copy, Debug)]
struct ViewParams {
    width: f32,
    height: f32,
    scroll_x: f32,
    scroll_y: f32,
    pixels_per_tick: f32,
    key_height: f32,
    keyboard_width: f32,
    tick_origin: u32,
    orientation: u32,
    mode: u32,
    key_count: u32,
    key_offset: u32,
    row_count: u32,
    layout_hash: u32,
}

impl ViewParams {
    fn from_uniforms(u: &Uniforms) -> Self {
        Self {
            width: u.width,
            height: u.height,
            scroll_x: u.scroll_x,
            scroll_y: u.scroll_y,
            pixels_per_tick: u.pixels_per_tick,
            key_height: u.key_height,
            keyboard_width: u.keyboard_width,
            tick_origin: u.tick_origin,
            orientation: u.orientation,
            mode: u.mode,
            key_count: u.key_count,
            key_offset: u.key_offset,
            row_count: u.row_count,
            layout_hash: u.layout_hash,
        }
    }

    fn bits_eq(&self, o: &Self) -> bool {
        self.width.to_bits() == o.width.to_bits()
            && self.height.to_bits() == o.height.to_bits()
            && self.scroll_x.to_bits() == o.scroll_x.to_bits()
            && self.scroll_y.to_bits() == o.scroll_y.to_bits()
            && self.pixels_per_tick.to_bits() == o.pixels_per_tick.to_bits()
            && self.key_height.to_bits() == o.key_height.to_bits()
            && self.keyboard_width.to_bits() == o.keyboard_width.to_bits()
            && self.tick_origin == o.tick_origin
            && self.orientation == o.orientation
            && self.mode == o.mode
            && self.key_count == o.key_count
            && self.key_offset == o.key_offset
            && self.row_count == o.row_count
            && self.layout_hash == o.layout_hash
    }

    /// 平移/缩放旧纹理只在这组布局身份不变时才线性成立；音高布局折叠、横竖切换
    /// 会改变行/轴的对应关系，必须重新渲染而不是硬套旧纹理。
    fn transform_compatible(&self, o: &Self) -> bool {
        self.orientation == o.orientation
            && self.mode == o.mode
            && self.key_count == o.key_count
            && self.key_offset == o.key_offset
            && self.row_count == o.row_count
            && self.layout_hash == o.layout_hash
            && self.pixels_per_tick.is_finite()
            && o.pixels_per_tick.is_finite()
            && self.pixels_per_tick > 0.0
            && o.pixels_per_tick > 0.0
            && self.key_height.is_finite()
            && o.key_height.is_finite()
            && self.key_height > 0.0
            && o.key_height > 0.0
            && self.width.is_finite()
            && self.height.is_finite()
            && o.width.is_finite()
            && o.height.is_finite()
    }
}

#[derive(Clone, Copy, Debug)]
struct SceneKey {
    view: ViewParams,
}

impl SceneKey {
    fn new(u: &Uniforms) -> Self {
        Self {
            view: ViewParams::from_uniforms(u),
        }
    }

    fn eq_bits(&self, o: &Self) -> bool {
        self.view.bits_eq(&o.view)
    }
}

/// 计算旧纹理逻辑矩形到当前视口局部坐标的贴合变换。
///
/// `old_uv_max` 是旧纹理物理尺寸被设备上限裁剪后的有效 UV 范围。
fn texture_placement(
    old: &ViewParams,
    new: &ViewParams,
    old_uv_max: (f32, f32),
) -> Option<TexturePlacement> {
    if !old.transform_compatible(new) {
        return None;
    }
    let (ax, bx, ay, by) = if old.orientation == 0 {
        // 横向：时间沿 X，音高沿 Y。
        let ax = f64::from(new.pixels_per_tick) / f64::from(old.pixels_per_tick);
        let bx = f64::from(new.keyboard_width) * (1.0 - ax)
            + (f64::from(old.tick_origin) - f64::from(new.tick_origin))
                * f64::from(new.pixels_per_tick)
            + f64::from(old.scroll_x) * ax
            - f64::from(new.scroll_x);
        let ay = f64::from(new.key_height) / f64::from(old.key_height);
        let by = f64::from(old.scroll_y) * ay - f64::from(new.scroll_y);
        (ax, bx, ay, by)
    } else {
        // 纵向：音高沿 X，时间沿 Y。
        let ax = f64::from(new.key_height) / f64::from(old.key_height);
        let bx = f64::from(old.scroll_x) * ax - f64::from(new.scroll_x);
        let ay = f64::from(new.pixels_per_tick) / f64::from(old.pixels_per_tick);
        let by = (f64::from(old.tick_origin) - f64::from(new.tick_origin))
            * f64::from(new.pixels_per_tick)
            + f64::from(old.scroll_y) * ay
            - f64::from(new.scroll_y);
        (ax, bx, ay, by)
    };
    let size_x = f64::from(old.width) * ax;
    let size_y = f64::from(old.height) * ay;
    if !ax.is_finite()
        || !ay.is_finite()
        || !bx.is_finite()
        || !by.is_finite()
        || !size_x.is_finite()
        || !size_y.is_finite()
        || ax <= 0.0
        || ay <= 0.0
    {
        return None;
    }
    Some(TexturePlacement {
        min_x: bx as f32,
        min_y: by as f32,
        size_x: size_x as f32,
        size_y: size_y as f32,
        uv_max_x: old_uv_max.0,
        uv_max_y: old_uv_max.1,
        view_w: new.width,
        view_h: new.height,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RenderedQuality {
    Raw,
    /// 原始层或摘要层可见渐进补全中（前缓冲仅含已画批次，不能当完整缓存）。
    Partial,
    Summary(usize),
}

#[derive(Clone, Copy, Debug)]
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
    /// 本批补全哪一层：原始层或指定摘要档。
    layer: yinhe_wgpu::ProgressiveLayer,
    work: yinhe_wgpu::ProgressiveWork,
    cursor: yinhe_wgpu::ProgressiveCursor,
    /// true = 直接分批绘制到前缓冲（无隐藏概览可用时）；false = 后缓冲完成后交换。
    visible: bool,
    /// 存在选中轨道时先画全部未选中、再画全部选中，保持跨批选中置顶。
    selected_phase: bool,
    phase: yinhe_wgpu::ProgressivePhase,
}

struct InFlight {
    done: Arc<AtomicBool>,
    started: Instant,
    chunks: u64,
    update_budget: bool,
    /// 该提交是否带 GPU 时间戳测量；为 true 时完成窗口不作为主反馈，
    /// 只有时间戳确认无效后才退回完成窗口。
    gpu_timed: bool,
    /// 该提交的真实 GPU 耗时已经喂给预算（避免完成回调重复反馈）。
    timing_applied: bool,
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
}

/// 每帧调度结果。
pub(crate) struct FrameOutput {
    pub paint: PaintPlan,
    pub repaint: bool,
}

/// 内容指纹累加器：用于区分「视口变化」与「数据/样式变化」。
pub(crate) struct ContentSignature(u64);

impl ContentSignature {
    pub(crate) fn new() -> Self {
        // FNV-1a 64 初值；跨帧稳定即可，不需要密码学强度。
        Self(0xcbf2_9ce4_8422_2325)
    }

    fn write_u64(&mut self, v: u64) {
        for b in v.to_le_bytes() {
            self.0 ^= u64::from(b);
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }

    pub(crate) fn u64(&mut self, v: u64) {
        self.write_u64(v);
    }

    pub(crate) fn u32(&mut self, v: u32) {
        self.write_u64(u64::from(v));
    }

    pub(crate) fn bool(&mut self, v: bool) {
        self.write_u64(u64::from(v));
    }

    pub(crate) fn f32(&mut self, v: f32) {
        self.write_u64(u64::from(v.to_bits()));
    }

    #[cfg(test)]
    pub(crate) fn f32_slice(&mut self, values: &[f32]) {
        self.write_u64(values.len() as u64);
        for &v in values {
            self.f32(v);
        }
    }

    /// 把影响音符外观/数据的 uniform 字段写进指纹；视口变换字段（位置、缩放、
    /// 尺寸、滚动、原点）由 SceneKey 单独处理，不混入内容指纹。
    pub(crate) fn uniforms_content(&mut self, u: &Uniforms) {
        self.u32(u.mode);
        self.f32(u.min_border_width);
        self.u32(u.track_count);
        self.u32(u.sel_rect_count);
        self.u32(u.note_outline);
        self.f32(u.lane_height);
        self.f32(u.value_zoom);
        self.f32(u.value_scroll);
        self.u32(u.filter_key);
        self.u32(u.filter_track);
        self.u32(u.filter_velocity);
        self.u32(u.filter_gate_lo);
        self.u32(u.filter_gate_hi);
        self.u32(u.filter_flags);
        self.u32(u.exclude_mask);
        self.u32(u.dark_theme);
        self.f32(u.ghost_dx);
        self.f32(u.ghost_dy);
        self.u32(u.key_count);
        self.u32(u.key_offset);
        self.u32(u.row_count);
        self.u32(u.layout_hash);
        self.u32(u.note_label_enabled);
        self.u32(u.velocity_fill_mode);
        self.f32(u.velocity_marker_radius);
        self.f32(u.velocity_line_width);
        self.f32(u.unfilled_factor);
        for row in u.row_map {
            for v in row {
                self.u32(v);
            }
        }
    }

    pub(crate) fn finish(self) -> u64 {
        self.0
    }
}

/// 渐进式 GPU Cull 调度器（随 PR 渲染宿主常驻）。
pub(crate) struct ProgressiveState {
    front: Option<FrontInfo>,
    detail: Option<DetailFill>,
    in_flight: Option<InFlight>,
    budget: BudgetController,
    target_generation: u64,
    prev_scene: Option<SceneKey>,
    last_frame_start: Option<Instant>,
    /// 当前渲染器是否支持并已确认能读回有效 GPU 时间戳。
    gpu_timing_enabled: bool,
    /// 至少成功读回过一次有效时间戳（诊断/能力判断，不决定是否保留完成窗口兜底）。
    gpu_timing_confirmed: bool,
    /// 已完成但时间戳尚未读回的提交，按顺序等待真实耗时或退回完成窗口。
    timed_fallbacks: Vec<TimedFallback>,
    // ── YIN_PERF=1 运行时调度诊断窗口 ──
    diag_frames: u32,
    diag_budget_sum: f64,
    diag_budget_min: f64,
    diag_last_gap_ms: f64,
    diag_last_submitted: u64,
    diag_last_observed_ms: f64,
    diag_last_gpu_ms: Option<f64>,
    diag_last_waited: u32,
}

impl Default for ProgressiveState {
    fn default() -> Self {
        Self {
            front: None,
            detail: None,
            in_flight: None,
            budget: BudgetController::default(),
            target_generation: 0,
            prev_scene: None,
            last_frame_start: None,
            gpu_timing_enabled: false,
            gpu_timing_confirmed: false,
            timed_fallbacks: Vec::new(),
            diag_frames: 0,
            diag_budget_sum: 0.0,
            diag_budget_min: f64::INFINITY,
            diag_last_gap_ms: 0.0,
            diag_last_submitted: 0,
            diag_last_observed_ms: 0.0,
            diag_last_gpu_ms: None,
            diag_last_waited: 0,
        }
    }
}

impl ProgressiveState {
    pub(crate) fn reset(&mut self) {
        let start = self.last_frame_start;
        *self = Self::default();
        self.last_frame_start = start;
    }

    /// 纹理被其它渲染路径（CPU/render_thread）改写后调用，丢弃旧快照。
    /// 保留预算估计，避免切换路径时重新学一遍。
    pub(crate) fn invalidate_texture(&mut self) {
        self.front = None;
        self.detail = None;
        self.in_flight = None;
        self.prev_scene = None;
    }

    /// 完整一帧：传入当前视图/内容，完成必要的渐进提交，返回覆盖层绘制计划。
    pub(crate) fn frame(&mut self, req: FrameRequest<'_>) -> FrameOutput {
        // 先轮询设备，让完成回调推进；只在 GPU Cull 间接绘制路径启用。
        let now = Instant::now();
        let frame_gap = self
            .last_frame_start
            .map(|last| now.saturating_duration_since(last));
        self.last_frame_start = Some(now);
        if let Some(gap) = frame_gap {
            self.diag_last_gap_ms = gap.as_secs_f64() * 1000.0;
        }
        let _ = req.render_ctx.device().poll(wgpu::PollType::Poll);
        self.poll_gpu_feedback(req.renderer);
        self.finish_in_flight(frame_gap);

        if !req.renderer.supports_progressive_batches() {
            self.invalidate_texture();
            return FrameOutput {
                paint: PaintPlan::LegacyDraw,
                repaint: false,
            };
        }

        let target_generation = req.render_ctx.target_generation();
        if self.target_generation != target_generation {
            self.target_generation = target_generation;
            self.front = None;
            self.detail = None;
            self.prev_scene = None;
        }

        let (actual_w, actual_h) = req.render_ctx.actual_size();
        if actual_w == 0 || actual_h == 0 {
            return FrameOutput {
                paint: PaintPlan::Blank,
                repaint: false,
            };
        }
        let uv_max = (
            (req.requested_physical.0 as f32 / actual_w as f32).min(1.0),
            (req.requested_physical.1 as f32 / actual_h as f32).min(1.0),
        );

        let scene = SceneKey::new(req.uniforms);
        self.prev_scene = Some(scene);

        // 数据变化（编辑/显隐/切文档/LOD 开关）后旧音符几何立即失效，绝不允许
        // 把旧内容贴到新视口上；只有幽灵/选区等样式变化时保留旧画面作忙时兜底。
        if self
            .front
            .as_ref()
            .is_some_and(|f| f.content_sig != req.content_sig && f.data_sig != req.data_sig)
        {
            self.front = None;
        }
        // 数据/样式变化后旧进度失效；**视口移动不清空 detail**：任务绑定开始时的
        // 锚定视口继续推进，避免持续移动时进度永远归零。
        if self
            .detail
            .as_ref()
            .is_some_and(|d| d.content_sig != req.content_sig || d.data_sig != req.data_sig)
        {
            self.detail = None;
        }
        // 视口移动不清空进行中的任务；但若布局/方向已不兼容，或旧视口与
        // 当前可见 tick 窗口完全无交集（已经离开屏幕），取消尚未提交的部分。
        let current_view = ViewParams::from_uniforms(req.uniforms);
        if self.detail.as_ref().is_some_and(|d| {
            !d.scene.view.transform_compatible(&current_view)
                || !tick_spans_overlap(&d.uniforms, req.uniforms)
        }) {
            self.detail = None;
        }

        let busy = self.in_flight.is_some();
        let front_exact = self
            .front
            .as_ref()
            .is_some_and(|f| f.content_sig == req.content_sig && f.scene.eq_bits(&scene));
        let on_plane = self.paint_for_current(req.data_sig, &scene, &req);

        // 进行中的分批任务即使视口仍在移动也必须持续推进，避免任务饥饿。
        if self.detail.is_some() {
            if busy {
                return self.output(on_plane, true);
            }
            return self.advance_detail(req);
        }

        // 自然选择是摘要档：按摘要层自身工作量决定整帧或分批。
        let natural_summary = natural_summary_level(req.renderer, req.uniforms, req.lod_enabled);
        if let Some(level) = natural_summary {
            if front_exact
                && self
                    .front
                    .as_ref()
                    .is_some_and(|f| f.quality == RenderedQuality::Summary(level))
            {
                return self.output(self.plan_for_front(req.data_sig, &req), false);
            }
            let summary_work = req.renderer.progressive_visible_work(
                yinhe_wgpu::ProgressiveLayer::Summary(level),
                req.uniforms,
            );
            let fits = summary_work.total_chunks == 0
                || (summary_work.total_chunks as f64) <= self.budget_chunks() as f64;
            if busy {
                return self.output(on_plane, true);
            }
            if fits {
                return self.draw_full_to_front(req, scene, uv_max, true, level);
            }
            return self.start_summary_detail(req, scene, uv_max, level, summary_work, on_plane);
        }

        // 自然选择是原始层。
        if front_exact
            && self
                .front
                .as_ref()
                .is_some_and(|f| f.quality == RenderedQuality::Raw)
        {
            return self.output(self.plan_for_front(req.data_sig, &req), false);
        }

        // 没有任何可用的当前画面：判断原始层工作量，决定直接画还是概览/可见分批。
        let raw_work = req
            .renderer
            .progressive_visible_work(yinhe_wgpu::ProgressiveLayer::Raw, req.uniforms);
        let raw_fits = raw_work.total_chunks == 0
            || (raw_work.total_chunks as f64) <= self.budget_chunks() as f64;

        if raw_fits {
            if busy {
                return self.output(on_plane, true);
            }
            // 原始层本身在预算内：沿用整帧绘制。
            return self.draw_full_to_front(req, scene, uv_max, false, 0);
        }
        if busy {
            return self.output(on_plane, true);
        }

        // 只有 LOD 开启且存在已就绪摘要时，才把摘要当作过渡概览；关闭 LOD
        // 不阻止原始层分批补全（两者语义解耦）。
        let overview_level = if req.lod_enabled {
            req.renderer
                .pick_progressive_overview_level(req.uniforms, self.budget_chunks())
        } else {
            None
        };

        if let Some(level) = overview_level {
            // 当前前缓冲已经是本视图的完整摘要概览：直接开始补原始层。
            if front_exact
                && self
                    .front
                    .as_ref()
                    .is_some_and(|f| f.quality == RenderedQuality::Summary(level))
            {
                return self.start_raw_detail(req, scene, uv_max, raw_work, on_plane);
            }
            let overview_work = req.renderer.progressive_visible_work(
                yinhe_wgpu::ProgressiveLayer::Summary(level),
                req.uniforms,
            );
            let overview_fits = overview_work.total_chunks == 0
                || (overview_work.total_chunks as f64) <= self.budget_chunks() as f64;
            if overview_fits {
                return self.start_overview_and_detail(req, scene, uv_max, level, raw_work);
            }
            return self.start_summary_detail(req, scene, uv_max, level, overview_work, on_plane);
        }

        // 无摘要可作概览（LOD 关闭或摘要未就绪）：原始层可见渐进补全。
        // 仅幽灵/选区样式变化时沿用整帧更新，避免样式变化每帧清空重画原始层。
        let style_only = self
            .front
            .as_ref()
            .is_some_and(|f| f.data_sig == req.data_sig && f.content_sig != req.content_sig);
        if style_only {
            if busy {
                return self.output(on_plane, true);
            }
            return self.draw_full_to_front(req, scene, uv_max, false, 0);
        }
        if busy {
            return self.output(on_plane, true);
        }
        self.start_raw_detail(req, scene, uv_max, raw_work, on_plane)
    }

    fn output(&mut self, paint: PaintPlan, repaint: bool) -> FrameOutput {
        self.record_diag();
        FrameOutput { paint, repaint }
    }

    /// YIN_PERF=1 时每 60 个 UI 帧输出一行 PR 渐进调度诊断。
    fn record_diag(&mut self) {
        if !yinhe_memtrace::perf_probe::enabled() {
            return;
        }
        let budget = self.budget.chunk_budget();
        self.diag_frames += 1;
        self.diag_budget_sum += budget;
        self.diag_budget_min = self.diag_budget_min.min(budget);
        if self.diag_frames < 60 {
            return;
        }
        let (total, remaining, layer, phase, visible) = self
            .detail
            .as_ref()
            .map(|d| {
                (
                    d.work.total_chunks,
                    d.work.remaining_chunks(&d.cursor),
                    format!("{:?}", d.layer),
                    format!("{:?}", d.phase),
                    d.visible,
                )
            })
            .unwrap_or((0, 0, "-".to_string(), "-".to_string(), false));
        let gpu_ms = self
            .diag_last_gpu_ms
            .map(|v| format!("{v:.2}"))
            .unwrap_or_else(|| "-".to_string());
        eprintln!(
            "[yin_perf][pr_sched] budget_avg={:.1} budget_min={:.1} target_batch_ms={:.2} submitted_chunks={} total_chunks={} remaining_chunks={} frame_gap_ms={:.2} observed_ms={:.2} gpu_ms={} gpu_timed={} waited_frames={} layer={} phase={} visible={}",
            self.diag_budget_sum / f64::from(self.diag_frames),
            self.diag_budget_min,
            BudgetController::target_batch_ns() as f64 / 1_000_000.0,
            self.diag_last_submitted,
            total,
            remaining,
            self.diag_last_gap_ms,
            self.diag_last_observed_ms,
            gpu_ms,
            self.gpu_timing_enabled,
            self.diag_last_waited,
            layer,
            phase,
            visible,
        );
        self.diag_frames = 0;
        self.diag_budget_sum = 0.0;
        self.diag_budget_min = f64::INFINITY;
    }

    fn budget_chunks(&self) -> u64 {
        self.budget.budget_chunks()
    }

    fn paint_for_current(
        &self,
        data_sig: u64,
        scene: &SceneKey,
        req: &FrameRequest<'_>,
    ) -> PaintPlan {
        let Some(front) = self.front else {
            return PaintPlan::Blank;
        };
        // 数据层失效时绝不显示旧几何；只有样式指纹不同的旧画面可作为过渡。
        if front.data_sig != data_sig {
            return PaintPlan::Blank;
        }
        let current = ViewParams::from_uniforms(req.uniforms);
        if front.scene.eq_bits(scene) {
            return PaintPlan::Preview(TexturePlacement::identity(&current, front.uv_max));
        }
        match texture_placement(&front.scene.view, &current, front.uv_max) {
            Some(p) => PaintPlan::Preview(p),
            None => PaintPlan::Blank,
        }
    }

    /// 以当前视口计算前缓冲的合成计划（更新 front 快照后调用）。
    fn plan_for_front(&self, data_sig: u64, req: &FrameRequest<'_>) -> PaintPlan {
        let current_scene = SceneKey::new(req.uniforms);
        self.paint_for_current(data_sig, &current_scene, req)
    }

    /// 消费在途批次：只有「到下一帧检查时仍未完成」才说明 GPU 落后并收缩；
    /// 已完成但帧间隔偏大（vsync/UI 忙碌/用户空闲）只冻结增长，不误判为 GPU 耗时。
    fn finish_in_flight(&mut self, frame_gap: Option<Duration>) {
        let gap_ns = frame_gap
            .map(|g| g.as_nanos().min(u64::MAX as u128) as u64)
            .unwrap_or(FRAME_BUDGET_NS);
        let Some(f) = self.in_flight.as_mut() else {
            return;
        };
        let observed_ms = f.started.elapsed().as_secs_f64() * 1000.0;
        self.diag_last_observed_ms = observed_ms;
        if !f.done.load(Ordering::Acquire) {
            if f.update_budget && f.chunks > 0 && !f.gpu_timed {
                let chunks = f.chunks;
                let waited = f.waited_frames;
                self.budget.on_batch_still_busy(chunks, waited);
            }
            f.waited_frames = f.waited_frames.saturating_add(1);
            self.diag_last_waited = f.waited_frames;
            return;
        }
        let chunks = f.chunks;
        let update = f.update_budget;
        let waited_frames = f.waited_frames;
        let gpu_timed = f.gpu_timed;
        let timing_applied = f.timing_applied;
        self.diag_last_waited = waited_frames;
        self.in_flight = None;
        if !update || chunks == 0 {
            return;
        }
        if gpu_timed {
            if !timing_applied {
                // 等真实 GPU 耗时读回；期间不再用 UI 帧间隔猜测。
                self.timed_fallbacks.push(TimedFallback {
                    chunks,
                    gap_ns,
                    waited_frames,
                    update_budget: update,
                });
            }
            return;
        }
        if waited_frames == 0 {
            self.budget.on_batch_completed(chunks, gap_ns, 0);
        }
        // waited_frames > 0 时在仍忙碌的首帧已按本提交减半过一次，不重复反馈。
    }

    /// 处理提交粒度的 GPU 时间戳结果，并在读回失效时退回完成窗口反馈。
    fn poll_gpu_feedback(&mut self, renderer: &mut yinhe_wgpu::InstanceRenderer) {
        let supported = renderer.supports_gpu_timestamps();
        match renderer.poll_gpu_timing() {
            GpuTimingPoll::Ready(timing) => {
                self.gpu_timing_confirmed = true;
                self.gpu_timing_enabled = true;
                self.diag_last_gpu_ms = Some(timing.total_ms);
                let matched_inflight = self
                    .in_flight
                    .as_mut()
                    .filter(|f| f.gpu_timed && !f.timing_applied);
                if let Some(f) = matched_inflight {
                    f.timing_applied = true;
                    let chunks = f.chunks.max(timing.chunks);
                    if f.update_budget && chunks > 0 {
                        self.budget.on_gpu_batch_time(chunks, timing.total_ms);
                    }
                } else if let Some(fb) = self.timed_fallbacks.first().copied() {
                    self.timed_fallbacks.remove(0);
                    let chunks = fb.chunks.max(timing.chunks);
                    if fb.update_budget && chunks > 0 {
                        self.budget.on_gpu_batch_time(chunks, timing.total_ms);
                    }
                }
            }
            GpuTimingPoll::Invalid => {
                // 时间戳无效（如 Metal 偶发 0 槽位）：立即恢复完成窗口兜底，
                // 不能因历史成功过就永久关闭反馈。
                self.gpu_timing_enabled = false;
                self.gpu_timing_confirmed = false;
                if let Some(f) = self.in_flight.as_mut().filter(|f| f.gpu_timed) {
                    // 转回未计时提交，后续忙碌/完成路径走完成窗口反馈。
                    f.gpu_timed = false;
                } else if let Some(fb) = self.timed_fallbacks.first().copied() {
                    self.timed_fallbacks.remove(0);
                    self.apply_completion_feedback(fb);
                }
            }
            GpuTimingPoll::Pending | GpuTimingPoll::Idle => {
                self.gpu_timing_enabled = supported && self.gpu_timing_confirmed;
            }
        }
    }

    fn apply_completion_feedback(&mut self, fb: TimedFallback) {
        if !fb.update_budget || fb.chunks == 0 {
            return;
        }
        if fb.waited_frames > 0 {
            self.budget.on_batch_still_busy(fb.chunks, 0);
        } else {
            self.budget.on_batch_completed(fb.chunks, fb.gap_ns, 0);
        }
    }

    fn watch_submit(
        &mut self,
        render_ctx: &RenderContext,
        chunks: u64,
        update_budget: bool,
        gpu_timed: bool,
    ) {
        let done = Arc::new(AtomicBool::new(false));
        let done2 = Arc::clone(&done);
        render_ctx
            .queue()
            .on_submitted_work_done(move || done2.store(true, Ordering::Release));
        self.diag_last_submitted = chunks;
        self.in_flight = Some(InFlight {
            done,
            started: Instant::now(),
            chunks,
            update_budget,
            gpu_timed,
            timing_applied: false,
            waited_frames: 0,
        });
    }

    /// 把整帧画进前缓冲并记录快照。`force_summary` 为 Some 时使用指定摘要档；
    /// 否则走渲染器自然选择（摘要或原始层）。
    fn draw_full_to_front(
        &mut self,
        req: FrameRequest<'_>,
        scene: SceneKey,
        uv_max: (f32, f32),
        force_summary: bool,
        level: usize,
    ) -> FrameOutput {
        let (width, height) = req.render_ctx.actual_size();
        let target = req.render_ctx.preview_view().clone();
        let ok = if force_summary {
            req.renderer
                .draw_summary_forced(&target, width, height, level)
        } else {
            let mut enc =
                req.render_ctx
                    .device()
                    .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                        label: Some("progressive_full_frame"),
                    });
            req.renderer.draw(&mut enc, &target, width, height);
            true
        };
        if !ok {
            self.front = None;
            self.detail = None;
            return FrameOutput {
                paint: PaintPlan::LegacyDraw,
                repaint: false,
            };
        }
        let quality = if force_summary {
            RenderedQuality::Summary(level)
        } else {
            match req.renderer.lod_block() {
                Some(block) => match SUMMARY_BLOCK_TICKS.iter().position(|&b| b == block) {
                    Some(i) => RenderedQuality::Summary(i),
                    None => RenderedQuality::Raw,
                },
                None => RenderedQuality::Raw,
            }
        };
        self.front = Some(FrontInfo {
            content_sig: req.content_sig,
            data_sig: req.data_sig,
            scene,
            quality,
            uv_max,
        });
        self.detail = None;
        let chunks = req
            .renderer
            .progressive_visible_work(
                match quality {
                    RenderedQuality::Raw | RenderedQuality::Partial => {
                        yinhe_wgpu::ProgressiveLayer::Raw
                    }
                    RenderedQuality::Summary(i) => yinhe_wgpu::ProgressiveLayer::Summary(i),
                },
                req.uniforms,
            )
            .total_chunks;
        let gpu_timed = req.renderer.last_submit_gpu_timed();
        self.watch_submit(req.render_ctx, chunks, chunks > 0, gpu_timed);
        let paint = self.plan_for_front(req.data_sig, &req);
        self.output(paint, false)
    }

    fn start_overview_and_detail(
        &mut self,
        req: FrameRequest<'_>,
        scene: SceneKey,
        uv_max: (f32, f32),
        level: usize,
        raw_work: yinhe_wgpu::ProgressiveWork,
    ) -> FrameOutput {
        let (width, height) = req.render_ctx.actual_size();
        let back_view = req.render_ctx.ensure_back_view();
        if !req
            .renderer
            .draw_summary_forced(&back_view, width, height, level)
        {
            return self.draw_full_to_front(req, scene, uv_max, false, 0);
        }
        req.render_ctx.swap_front_back();
        self.front = Some(FrontInfo {
            content_sig: req.content_sig,
            data_sig: req.data_sig,
            scene,
            quality: RenderedQuality::Summary(level),
            uv_max,
        });
        self.detail = None;

        // 把刚换到后缓冲的旧前缓冲清空并画静态层，作为原始层渐进补全目标。
        // 无论视口是否仍在移动都立即启动任务，由后续帧持续推进，避免饥饿。
        let back_view = req.render_ctx.ensure_back_view();
        req.renderer
            .clear_progressive_target(&back_view, width, height);
        let selected_phase =
            req.selected_has_notes && req.renderer.progressive_has_selected_tracks();
        let phase = if selected_phase {
            yinhe_wgpu::ProgressivePhase::UnselectedOnly
        } else {
            yinhe_wgpu::ProgressivePhase::Both
        };
        self.detail = Some(DetailFill {
            content_sig: req.content_sig,
            data_sig: req.data_sig,
            scene,
            uniforms: *req.uniforms,
            uv_max,
            layer: yinhe_wgpu::ProgressiveLayer::Raw,
            work: raw_work,
            cursor: yinhe_wgpu::ProgressiveCursor::default(),
            visible: false,
            selected_phase,
            phase,
        });
        // 概览 + 清屏提交都很轻，但同样登记完成回调，与后续批次共用在途闸门。
        let overview_chunks = req
            .renderer
            .progressive_visible_work(yinhe_wgpu::ProgressiveLayer::Summary(level), req.uniforms)
            .total_chunks;
        let gpu_timed = req.renderer.last_submit_gpu_timed();
        self.watch_submit(
            req.render_ctx,
            overview_chunks,
            overview_chunks > 0,
            gpu_timed,
        );
        let paint = self.plan_for_front(req.data_sig, &req);
        self.output(paint, true)
    }

    /// 摘要概览本身超出帧预算时也拆批：有可复用旧画面时在后缓冲补全，
    /// 否则直接分帧填到前缓冲，避免一次提交超大摘要整帧。
    #[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
    fn start_summary_detail(
        &mut self,
        req: FrameRequest<'_>,
        scene: SceneKey,
        uv_max: (f32, f32),
        level: usize,
        overview_work: yinhe_wgpu::ProgressiveWork,
        on_plane: PaintPlan,
    ) -> FrameOutput {
        let (width, height) = req.render_ctx.actual_size();
        let keep_preview = matches!(on_plane, PaintPlan::Preview(_))
            && self
                .front
                .as_ref()
                .is_some_and(|f| f.data_sig == req.data_sig);
        let visible = !keep_preview;
        if visible {
            let front_view = req.render_ctx.preview_view().clone();
            req.renderer
                .clear_progressive_target(&front_view, width, height);
            self.front = Some(FrontInfo {
                content_sig: req.content_sig,
                data_sig: req.data_sig,
                scene,
                quality: RenderedQuality::Partial,
                uv_max,
            });
        } else {
            let back_view = req.render_ctx.ensure_back_view();
            req.renderer
                .clear_progressive_target(&back_view, width, height);
        }
        let selected_phase =
            req.selected_has_notes && req.renderer.progressive_has_selected_tracks();
        let phase = if selected_phase {
            yinhe_wgpu::ProgressivePhase::UnselectedOnly
        } else {
            yinhe_wgpu::ProgressivePhase::Both
        };
        self.detail = Some(DetailFill {
            content_sig: req.content_sig,
            data_sig: req.data_sig,
            scene,
            uniforms: *req.uniforms,
            uv_max,
            layer: yinhe_wgpu::ProgressiveLayer::Summary(level),
            work: overview_work,
            cursor: yinhe_wgpu::ProgressiveCursor::default(),
            visible,
            selected_phase,
            phase,
        });
        let paint = self.plan_for_front(req.data_sig, &req);
        self.output(paint, true)
    }

    /// 开始原始层渐进补全：有可复用的当前画面时在隐藏后缓冲构建，绝不
    /// 清空前缓冲；只有完全没有可用画面时才直接填到可见前缓冲。
    fn start_raw_detail(
        &mut self,
        req: FrameRequest<'_>,
        scene: SceneKey,
        uv_max: (f32, f32),
        raw_work: yinhe_wgpu::ProgressiveWork,
        on_plane: PaintPlan,
    ) -> FrameOutput {
        let (width, height) = req.render_ctx.actual_size();
        let keep_preview = matches!(on_plane, PaintPlan::Preview(_))
            && self
                .front
                .as_ref()
                .is_some_and(|f| f.data_sig == req.data_sig);
        let visible = !keep_preview;
        if visible {
            let front_view = req.render_ctx.preview_view().clone();
            req.renderer
                .clear_progressive_target(&front_view, width, height);
            self.front = Some(FrontInfo {
                content_sig: req.content_sig,
                data_sig: req.data_sig,
                scene,
                quality: RenderedQuality::Partial,
                uv_max,
            });
        } else {
            let back_view = req.render_ctx.ensure_back_view();
            req.renderer
                .clear_progressive_target(&back_view, width, height);
        }
        let selected_phase =
            req.selected_has_notes && req.renderer.progressive_has_selected_tracks();
        let phase = if selected_phase {
            yinhe_wgpu::ProgressivePhase::UnselectedOnly
        } else {
            yinhe_wgpu::ProgressivePhase::Both
        };
        self.detail = Some(DetailFill {
            content_sig: req.content_sig,
            data_sig: req.data_sig,
            scene,
            uniforms: *req.uniforms,
            uv_max,
            layer: yinhe_wgpu::ProgressiveLayer::Raw,
            work: raw_work,
            cursor: yinhe_wgpu::ProgressiveCursor::default(),
            visible,
            selected_phase,
            phase,
        });
        let paint = self.plan_for_front(req.data_sig, &req);
        self.output(paint, true)
    }

    fn advance_detail(&mut self, req: FrameRequest<'_>) -> FrameOutput {
        let (width, height) = req.render_ctx.actual_size();
        let budget = self.budget_chunks();
        let Some(detail) = self.detail.as_mut() else {
            return self.output(PaintPlan::Blank, true);
        };
        let selected_phase = detail.selected_phase;
        let visible = detail.visible;
        let layer = detail.layer;
        let phase = detail.phase;
        let anchor_scene = detail.scene;
        let anchor_uv_max = detail.uv_max;
        let segments = detail.work.next_batch(&mut detail.cursor, budget);
        let cursor_done = detail.cursor.is_finished(&detail.work);
        let switch_to_selected =
            cursor_done && selected_phase && phase == yinhe_wgpu::ProgressivePhase::UnselectedOnly;
        let finish = cursor_done && !switch_to_selected;
        let uniforms = detail.uniforms;
        let content_sig = detail.content_sig;
        let data_sig = detail.data_sig;
        let chunks: u64 = segments.iter().map(|s| u64::from(s.chunks)).sum();

        let target_view = if visible {
            req.render_ctx.preview_view().clone()
        } else {
            req.render_ctx.ensure_back_view()
        };
        let ok = req.renderer.render_progressive_batch_phase(
            &target_view,
            width,
            height,
            &uniforms,
            layer,
            &segments,
            phase,
            finish,
        );
        if !ok {
            self.detail = None;
            return FrameOutput {
                paint: PaintPlan::LegacyDraw,
                repaint: false,
            };
        }
        if finish {
            if !visible {
                req.render_ctx.swap_front_back();
            }
            let quality = match layer {
                yinhe_wgpu::ProgressiveLayer::Raw => RenderedQuality::Raw,
                yinhe_wgpu::ProgressiveLayer::Summary(level) => RenderedQuality::Summary(level),
            };
            self.front = Some(FrontInfo {
                content_sig,
                data_sig,
                scene: anchor_scene,
                quality,
                uv_max: anchor_uv_max,
            });
            self.detail = None;
            let gpu_timed = req.renderer.last_submit_gpu_timed();
            self.watch_submit(req.render_ctx, chunks, chunks > 0, gpu_timed);
            let current_scene = SceneKey::new(req.uniforms);
            let paint = self.paint_for_current(data_sig, &current_scene, &req);
            let scene_moved = !anchor_scene.eq_bits(&current_scene);
            let repaint = matches!(layer, yinhe_wgpu::ProgressiveLayer::Summary(_)) || scene_moved;
            return self.output(paint, repaint);
        }
        if switch_to_selected && let Some(detail) = self.detail.as_mut() {
            detail.phase = yinhe_wgpu::ProgressivePhase::SelectedOnly;
            detail.cursor = yinhe_wgpu::ProgressiveCursor::default();
        }
        let gpu_timed = req.renderer.last_submit_gpu_timed();
        self.watch_submit(req.render_ctx, chunks, chunks > 0, gpu_timed);
        let current_scene = SceneKey::new(req.uniforms);
        let on_plane = self.paint_for_current(data_sig, &current_scene, &req);
        self.output(on_plane, true)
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

#[cfg(test)]
mod tests {
    use super::*;

    fn uniforms(
        orientation: u32,
        ppu: f32,
        scroll_x: f32,
        scroll_y: f32,
        key_height: f32,
        tick_origin: u32,
    ) -> Uniforms {
        Uniforms {
            width: 800.0,
            height: 600.0,
            scroll_x,
            scroll_y,
            pixels_per_tick: ppu,
            key_height,
            keyboard_width: 60.0,
            tick_origin,
            orientation,
            mode: 1,
            key_count: 128,
            key_offset: 0,
            row_count: 128,
            ..Default::default()
        }
    }

    fn placement(old: &Uniforms, new: &Uniforms) -> TexturePlacement {
        texture_placement(
            &ViewParams::from_uniforms(old),
            &ViewParams::from_uniforms(new),
            (1.0, 1.0),
        )
        .expect("compatible layout")
    }

    #[test]
    fn identity_view_maps_texture_to_itself() {
        let u = uniforms(0, 0.1, 0.0, 120.0, 12.0, 0);
        let p = placement(&u, &u);
        assert!((p.min_x).abs() < 1e-4);
        assert!((p.min_y).abs() < 1e-4);
        assert!((p.size_x - 800.0).abs() < 1e-3);
        assert!((p.size_y - 600.0).abs() < 1e-3);
    }

    #[test]
    fn horizontal_pan_shifts_texture_without_rescaling() {
        let old = uniforms(0, 0.1, 10.0, 120.0, 12.0, 0);
        let new = uniforms(0, 0.1, 60.0, 120.0, 12.0, 0);
        let p = placement(&old, &new);
        // 视口右移 50px：旧内容向左贴 50px。
        assert!((p.min_x + 50.0).abs() < 1e-3);
        assert!((p.min_y).abs() < 1e-3);
        assert!((p.size_x - 800.0).abs() < 1e-3);
        assert!((p.size_y - 600.0).abs() < 1e-3);
        // 铺满内容区做 ClampToEdge：右边界超出旧纹理 50px，采样钳在边缘。
        let ((u0, v0), (u1, v1)) = p.cover_uv().expect("uv_max=1 时应启用边缘延伸");
        assert!((u0 - 50.0 / 800.0).abs() < 1e-4);
        assert!((u1 - 850.0 / 800.0).abs() < 1e-4);
        assert_eq!((v0, v1), (0.0, 1.0));
    }

    #[test]
    fn pan_left_and_vertical_pan_extend_clamped_edges() {
        let old = uniforms(0, 0.1, 60.0, 120.0, 12.0, 0);
        let new = uniforms(0, 0.1, 10.0, 170.0, 12.0, 0);
        let p = placement(&old, &new);
        let ((u0, v0), (u1, v1)) = p.cover_uv().expect("应启用边缘延伸");
        assert!((u0 + 50.0 / 800.0).abs() < 1e-4);
        assert!((u1 - 750.0 / 800.0).abs() < 1e-4);
        assert!((v0 - 50.0 / 600.0).abs() < 1e-4);
        assert!((v1 - 650.0 / 600.0).abs() < 1e-4);
    }

    #[test]
    fn cover_uv_uses_uv_max_without_separate_fallback_path() {
        let old = uniforms(0, 0.1, 10.0, 120.0, 12.0, 0);
        let new = uniforms(0, 0.1, 60.0, 120.0, 12.0, 0);
        let mut p = placement(&old, &new);
        assert!(p.cover_uv().is_some());
        p.uv_max_x = 0.75;
        let ((u0, _), (u1, _)) = p.cover_uv().expect("有效预览纹理统一走边缘钳制合成");
        assert!((u0 - 50.0 / 800.0 * 0.75).abs() < 1e-4);
        assert!((u1 - 850.0 / 800.0 * 0.75).abs() < 1e-4);
    }

    #[test]
    fn horizontal_zoom_scales_around_anchor_with_origin_switch() {
        // 模拟 split_time_scroll 切换整数原点：old 0.1ppu/scroll 0 → new 0.2ppu/scroll 100
        // 即新视口原点 tick=500、相对滚动 0，tick=0 的屏幕位置从 60 变到 -40。
        let old = uniforms(0, 0.1, 0.0, 0.0, 12.0, 0);
        let new = uniforms(0, 0.2, 0.0, 0.0, 12.0, 500);
        let p = placement(&old, &new);
        assert!((p.min_x - (-60.0 - 100.0)).abs() < 1e-2);
        assert!((p.size_x - 1600.0).abs() < 1e-2);
        // 新旧 y 映射均无偏移。
        assert!(p.min_y.abs() < 1e-3);
    }

    #[test]
    fn vertical_axes_swap_roles() {
        let old = uniforms(1, 0.1, 20.0, 30.0, 12.0, 0);
        let new = uniforms(1, 0.2, 44.0, 30.0, 18.0, 100);
        let p = placement(&old, &new);
        // pitch x：old.x = row*12-20；new.x = row*18-44 = 1.5*old.x + 1.5*20 - 44
        assert!((p.min_x - (30.0 - 44.0)).abs() < 1e-3);
        assert!((p.size_x - 1200.0).abs() < 1e-3);
        // time y：old.y = tick*0.1 - 30；new.y = (tick-100)*0.2 - 30 = 2*old.y + 2*30 - 20 - 30
        assert!((p.min_y - (60.0 - 20.0 - 30.0)).abs() < 1.0);
        assert!((p.size_y - 1200.0).abs() < 1e-2);
    }

    #[test]
    fn incompatible_layout_or_orientation_is_rejected() {
        let old = uniforms(0, 0.1, 0.0, 0.0, 12.0, 0);
        let mut vertical = old;
        vertical.orientation = 1;
        assert!(
            texture_placement(
                &ViewParams::from_uniforms(&old),
                &ViewParams::from_uniforms(&vertical),
                (1.0, 1.0)
            )
            .is_none()
        );
        let mut folded = old;
        folded.layout_hash ^= 1;
        assert!(
            texture_placement(
                &ViewParams::from_uniforms(&old),
                &ViewParams::from_uniforms(&folded),
                (1.0, 1.0)
            )
            .is_none()
        );
        let mut bad_ppu = old;
        bad_ppu.pixels_per_tick = 0.0;
        assert!(
            texture_placement(
                &ViewParams::from_uniforms(&old),
                &ViewParams::from_uniforms(&bad_ppu),
                (1.0, 1.0)
            )
            .is_none()
        );
    }

    #[test]
    fn tick_window_overlap_cancels_only_when_old_job_left_screen() {
        let old = uniforms(0, 0.1, 0.0, 0.0, 12.0, 0);
        let mut moved = old;
        moved.scroll_x = 100.0;
        assert!(tick_spans_overlap(&old, &moved), "小幅平移仍应保留锚定任务");
        let mut far = old;
        far.scroll_x = 100_000.0; // 10 万 tick 之外，窗口无交集
        assert!(!tick_spans_overlap(&old, &far), "旧视口完全离开屏幕应取消");
        let mut vertical_old = uniforms(1, 0.1, 0.0, 0.0, 12.0, 0);
        vertical_old.height = 600.0;
        let mut vertical_new = vertical_old;
        vertical_new.scroll_y = 120.0;
        assert!(tick_spans_overlap(&vertical_old, &vertical_new));
        vertical_new.scroll_y = 1_000_000.0;
        assert!(!tick_spans_overlap(&vertical_old, &vertical_new));
    }

    #[test]
    fn content_signature_changes_when_appearance_changes_but_not_on_pan() {
        let base = uniforms(0, 0.1, 0.0, 100.0, 12.0, 0);
        let mut a = ContentSignature::new();
        a.uniforms_content(&base);
        let mut b = ContentSignature::new();
        let mut panned = base;
        panned.scroll_x = 55.0;
        panned.scroll_y = 210.0;
        panned.pixels_per_tick = 0.25;
        panned.tick_origin = 777;
        b.uniforms_content(&panned);
        let base_hash = a.finish();
        assert_eq!(base_hash, b.finish(), "纯视口平移/缩放不改变内容指纹");

        let mut c = ContentSignature::new();
        let mut changed = base;
        changed.note_outline = 1 - base.note_outline;
        c.uniforms_content(&changed);
        let mut d = ContentSignature::new();
        d.uniforms_content(&base);
        assert_ne!(d.finish(), c.finish());
    }

    #[test]
    fn signature_accumulates_extra_content_fields() {
        let mut a = ContentSignature::new();
        a.u64(7);
        a.f32_slice(&[1.0, 2.0, 3.0]);
        let mut b = ContentSignature::new();
        b.u64(7);
        b.f32_slice(&[1.0, 2.0, 4.0]);
        assert_ne!(a.finish(), b.finish());
    }

    #[test]
    fn view_compatibility_ignores_window_size_but_keeps_layout_identity() {
        let old = uniforms(0, 0.1, 0.0, 0.0, 12.0, 0);
        let mut resized = old;
        resized.width = 1024.0;
        resized.height = 700.0;
        assert!(view_transform_compatible(&old, &resized));
        let mut swapped = old;
        swapped.orientation = 1;
        assert!(!view_transform_compatible(&old, &swapped));
    }
}
