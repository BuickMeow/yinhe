//! PR GPU Cull 渐进式渲染调度。
//!
//! - 前缓冲用一张离屏纹理；平移通过纹理重投影/环形覆盖区复用旧画面，缩放或
//!   数据变化超预算时按需使用后缓冲隐藏重建，完成后原子交换。
//! - 工作量预算由提交完成耗时实测校准；同一时刻最多一个提交在途。
//! - 普通音符编辑与样式变化优先局部矩形刷新；横向平移补新增列（无新像素可复用
//!   切到二维环补齐），其余走整帧/原地渐进。
//! - UI 帧与后台推进器共用本状态机；性能指标统一记录在 [`metrics::PrMetrics`]。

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
mod metrics;
mod partial;
mod placement;
mod pump;
mod state;

pub(crate) use metrics::ProgressivePerfSnapshot;
use metrics::{DiagState, PrMetrics};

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

impl RenderedQuality {
    /// 完整可复用质量对应的 GPU 层；Partial 不能作为缓存种子。
    fn layer(self) -> Option<yinhe_wgpu::ProgressiveLayer> {
        match self {
            RenderedQuality::Raw => Some(yinhe_wgpu::ProgressiveLayer::Raw),
            RenderedQuality::Partial => None,
            RenderedQuality::Summary(level) => Some(yinhe_wgpu::ProgressiveLayer::Summary(level)),
        }
    }

    fn from_layer(layer: yinhe_wgpu::ProgressiveLayer) -> Self {
        match layer {
            yinhe_wgpu::ProgressiveLayer::Raw => RenderedQuality::Raw,
            yinhe_wgpu::ProgressiveLayer::Summary(level) => RenderedQuality::Summary(level),
        }
    }
}

/// 内容/数据/样式三层内容指纹的单一组合；同时承担局部同帧比较。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ContentVersion {
    pub content: u64,
    pub data: u64,
    pub style: u64,
}

impl ContentVersion {
    pub(crate) fn new(content: u64, data: u64, style: u64) -> Self {
        Self {
            content,
            data,
            style,
        }
    }
}

#[derive(Clone, Copy)]
struct FrontInfo {
    version: ContentVersion,
    scene: SceneKey,
    quality: RenderedQuality,
    uv_max: (f32, f32),
}

/// 一次完整绘制任务的目标/内容描述；后缓冲渐进、待交换结果与整帧绘制共用。
#[derive(Clone, Copy)]
struct RenderJob {
    version: ContentVersion,
    scene: SceneKey,
    uniforms: Uniforms,
    uv_max: (f32, f32),
    requested: (u32, u32),
    layer: yinhe_wgpu::ProgressiveLayer,
}

impl RenderJob {
    fn from_ctx(ctx: &FrameCtx, uniforms: Uniforms, layer: yinhe_wgpu::ProgressiveLayer) -> Self {
        Self {
            version: ctx.version,
            scene: SceneKey::new(&ctx.uniforms),
            uniforms,
            uv_max: ctx.uv_max,
            requested: ctx.requested_physical,
            layer,
        }
    }

    fn front(self) -> FrontInfo {
        FrontInfo {
            version: self.version,
            scene: self.scene,
            quality: RenderedQuality::from_layer(self.layer),
            uv_max: self.uv_max,
        }
    }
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
    /// 本任务锚定的视口（开始时的 scene/uniforms）；视口移动不清空任务，
    /// 继续按锚定视口分批绘制，完成后通过纹理重投影显示在最新视口。
    job: RenderJob,
    /// 本任务的写入目标：可见前缓冲，或按需创建的后缓冲。
    target: wgpu::TextureView,
    /// true = 直接画到前缓冲（没有可复用旧画面）；false = 隐藏画到后缓冲。
    visible: bool,
    work: yinhe_wgpu::ProgressiveWork,
    cursor: yinhe_wgpu::ProgressiveCursor,
    /// 存在选中轨道时先画全部未选中、再画全部选中，保持跨批选中置顶。
    selected_phase: bool,
    phase: yinhe_wgpu::ProgressivePhase,
}

/// 隐藏渐进已提交最后一批，等待 GPU 完成后在 UI 线程再次校验并交换。
struct SwapPending {
    job: RenderJob,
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
    /// 内容/数据/样式三层进程；身份只维护这一份，局部刷新/整帧缓存共用。
    pub version: ContentVersion,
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
    pub version: ContentVersion,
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
            version: req.version,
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

/// 渐进式 GPU Cull 调度器（随 PR 渲染宿主常驻）。
#[derive(Default)]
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
    metrics: PrMetrics,
    diag: DiagState,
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
        self.metrics.snapshot()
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
        let version = ContentVersion {
            content: content_sig,
            data: data_sig,
            style: style_sig,
        };
        if front.version != version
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
        self.metrics = PrMetrics::default();
        self.diag.reset_window(&self.metrics);
        self.last_submit_at = None;
        self.last_frame_had_pending = false;
        self.front_changed_at = Some(Instant::now());
    }

    /// 局部矩形刷新统计：(成功次数, 重绘矩形数, 提交 chunk 数, 跳过/回退次数)。
    #[cfg_attr(not(test), allow(dead_code))]
    #[allow(dead_code)]
    pub(crate) fn partial_refresh_stats(&self) -> (u64, u64, u64, u64) {
        (
            self.metrics.partial_refreshes,
            self.metrics.partial_refresh_rects,
            self.metrics.partial_refresh_chunks,
            self.metrics.partial_refresh_skipped,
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
            self.metrics.horizontal_seed_ok,
            self.metrics.horizontal_seed_rejects,
            self.metrics.horizontal_invalidations,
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
        self.metrics.texture_updates = self.metrics.texture_updates.saturating_add(1);
    }

    pub(super) fn note_progressive_start(&mut self) {
        self.metrics.progressive_starts = self.metrics.progressive_starts.saturating_add(1);
    }

    pub(super) fn note_clear_only_frame(&mut self) {
        self.metrics.clear_only_frames = self.metrics.clear_only_frames.saturating_add(1);
    }

    pub(super) fn note_partial_frame(&mut self) {
        self.metrics.partial_frames = self.metrics.partial_frames.saturating_add(1);
    }

    pub(super) fn note_preview_age(&mut self, age_ms: f64) {
        self.metrics.record_preview_age(age_ms);
        if age_ms.is_finite() && age_ms >= 0.0 {
            self.diag.preview_age_ms_max = self.diag.preview_age_ms_max.max(age_ms);
        }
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
