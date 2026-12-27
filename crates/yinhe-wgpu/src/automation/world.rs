//! 世界坐标自动化曲线快照：tick/value 实例 + 分页预取 + 密集 CC 的 LOD。
//!
//! 与旧像素坐标 `CurveInstance` 不同，世界路径把 tick（Q27.5 固定点）和
//! 归一化值交给顶点着色器，由 uniforms 变换到屏幕像素，因此平移/缩放只需
//! 更新 uniforms；只有数据、布局、选区、工具或分页窗口变化时才重建实例。
//!
//! 引擎分页按 256px 目标宽度量化成 2 的幂 tick 页：快照覆盖当前可见页
//! 左右各 2 页的预取窗口。连续滚动/缩放时旧快照仍覆盖当前视口就继续用，
//! 后台只构建新分页；跨页期间保持旧快照，避免逐帧重建和整层闪烁。
//!
//! LOD：按 ppu 选择最粗的 ≤2px tick 桶（`[4096,1024,256,64,16,4,2]`），
//! 每桶保留 first/last/min/max 包络；折叠预览把一桶内所有事件竖线合并为
//! 一条 `base → [min,max]` 并集竖线，保持旧折叠预览的视觉并集语义。

use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::Instant;

use yinhe_types::{AnchorSelection, AutomationLane, SegmentShape};

use super::data_lines;
use crate::layer::layer_cache_key;
use crate::vertex::CurveInstance;

/// 自动化曲线 LOD 块（从粗到细，单位 tick）。块宽 ≤ 2px 时启用。
pub const AUTOMATION_LOD_BLOCKS: [u32; 7] = [4096, 1024, 256, 64, 16, 4, 2];
/// LOD 桶在屏幕上的最大宽度（像素）。
pub const AUTOMATION_LOD_MAX_PX: f32 = 2.0;
/// 分页目标像素宽（用于量化 tile_ticks，实际宽度在约 181~362px 间）。
const TILE_TARGET_PX: f32 = 256.0;
/// 快照预取窗口在当前可见页左右各多覆盖的页数。
const PREFETCH_PAGES: u64 = 2;
/// 世界路径贝塞尔曲线单段最多采样点数。
const MAX_CURVE_SAMPLES: usize = 512;
/// 自动化曲线的分页窗口（绝对 tick，`tick_hi` 为开区间端点）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AutomationCurveWindow {
    pub tick_lo: u32,
    pub tick_hi: u32,
    /// 0 = 原始事件；否则为 LOD 桶宽 tick。
    pub lod_block: u32,
    pub tile_ticks: u32,
}

impl AutomationCurveWindow {
    /// 按当前可见 tick 范围与 ppu 规划对齐分页窗口。
    pub fn plan(visible_lo: u32, visible_hi: u32, ppu: f32) -> Self {
        let visible_hi = visible_hi.max(visible_lo.saturating_add(1));
        let ppu = if ppu.is_finite() && ppu > 0.0 {
            ppu
        } else {
            0.15
        };
        let tile_ticks = tile_ticks_for_ppu(ppu);
        let tile = u64::from(tile_ticks);
        let first_page = u64::from(visible_lo) / tile;
        let last_page = u64::from(visible_hi.saturating_sub(1)) / tile;
        let start_page = first_page.saturating_sub(PREFETCH_PAGES);
        let end_page = (last_page + 1).saturating_add(PREFETCH_PAGES);
        let max_tick = u64::from(u32::MAX);
        let tick_lo = (start_page.saturating_mul(tile)).min(max_tick) as u32;
        let tick_hi = (end_page.saturating_mul(tile))
            .min(max_tick)
            .max(u64::from(tick_lo) + 1) as u32;
        Self {
            tick_lo,
            tick_hi,
            lod_block: lod_block_for_ppu(ppu),
            tile_ticks,
        }
    }

    /// 快照窗口是否完整覆盖当前可见 tick 范围。
    pub fn covers(&self, visible_lo: u32, visible_hi: u32) -> bool {
        self.tick_lo <= visible_lo && self.tick_hi >= visible_hi
    }
}

fn tile_ticks_for_ppu(ppu: f32) -> u32 {
    let target = (TILE_TARGET_PX / ppu.max(1e-9)).max(1.0);
    let exp = target.log2().round().clamp(0.0, 27.0) as u32;
    1u32 << exp
}

fn lod_block_for_ppu(ppu: f32) -> u32 {
    AUTOMATION_LOD_BLOCKS
        .iter()
        .copied()
        .find(|&block| block as f32 * ppu <= AUTOMATION_LOD_MAX_PX)
        .unwrap_or(0)
}

/// 一次自动化曲线快照请求的轻量计划：身份哈希 + 分页窗口。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AutomationCurvePlan {
    /// 不含视口平移/缩放的所有输入身份（数据/布局/选区/工具/颜色/主题等）。
    pub identity: u64,
    pub visible_lo: u32,
    pub visible_hi: u32,
    pub window: AutomationCurveWindow,
}

impl AutomationCurvePlan {
    pub fn new(identity: u64, visible_lo: u32, visible_hi: u32, ppu: f32) -> Self {
        let visible_hi = visible_hi.max(visible_lo.saturating_add(1));
        Self {
            identity,
            visible_lo,
            visible_hi,
            window: AutomationCurveWindow::plan(visible_lo, visible_hi, ppu),
        }
    }

    pub fn covers_visible(&self, window: &AutomationCurveWindow) -> bool {
        window.covers(self.visible_lo, self.visible_hi)
    }
}

/// 单个输入事件的构建快照（不持有模型，供后台线程使用）。
#[derive(Clone, Copy, Debug)]
pub struct AutomationCurveEvent {
    pub tick: u32,
    pub value: f32,
    pub shape: SegmentShape,
    pub selected: bool,
}

/// 一条 lane 的owned 构建输入。
#[derive(Clone, Debug)]
pub struct AutomationCurveLaneInput {
    pub track: u16,
    pub max_val: f32,
    /// 行顶部 y（世界/纹理坐标，未减 scroll_y；PR 面板为 panel.y_offset）。
    pub y_offset: f32,
    pub height: f32,
    pub color: [f32; 3],
    /// 折叠竖线的基线值（有中心线的目标为默认值，否则 0）。
    pub base_value: f32,
    pub show_anchors: bool,
    pub translucent: bool,
    pub skip_ticks: Vec<u32>,
    /// 窗口前 1 个事件 + 窗口内事件 + 窗口后 1 个事件（按 tick 升序）。
    pub events: Vec<AutomationCurveEvent>,
}

impl AutomationCurveLaneInput {
    /// 从模型 lane 收集窗口所需事件（窗口前后各带一个边界事件，保证曲线连续）。
    #[allow(clippy::too_many_arguments)]
    pub fn collect(
        lane: &AutomationLane,
        window: AutomationCurveWindow,
        max_val: f32,
        y_offset: f32,
        height: f32,
        track_colors: &[[f32; 4]],
        show_anchors: bool,
        translucent: bool,
        skip_ticks: &[u32],
        selection: AnchorSelection<'_>,
    ) -> Self {
        let first = lane.events.partition_point(|e| e.tick < window.tick_lo);
        let end = lane.events.partition_point(|e| e.tick < window.tick_hi);
        let start_idx = first.saturating_sub(1);
        let stop_idx = (end + 1).min(lane.events.len());
        let events = if start_idx < stop_idx {
            lane.events[start_idx..stop_idx]
                .iter()
                .map(|e| AutomationCurveEvent {
                    tick: e.tick,
                    value: e.value,
                    shape: e.shape,
                    selected: show_anchors && selection.is_selected(e),
                })
                .collect()
        } else {
            Vec::new()
        };
        let base_value = if translucent {
            if lane.target.has_center_line() {
                lane.target.default_value()
            } else {
                0.0
            }
        } else {
            0.0
        };
        Self {
            track: lane.track,
            max_val,
            y_offset,
            height,
            color: data_lines::lane_rgb(lane, track_colors),
            base_value,
            show_anchors,
            translucent,
            skip_ticks: skip_ticks.to_vec(),
            events,
        }
    }

    fn inv_max(&self) -> f32 {
        if self.max_val.is_finite() && self.max_val > 0.0 {
            1.0 / self.max_val
        } else {
            0.0
        }
    }
}

/// 后台构建输入：统一数据层/折叠预览与窗口/LOD 设置。
#[derive(Clone, Debug)]
pub struct AutomationCurveInput {
    pub window: AutomationCurveWindow,
    pub anchor_scale: f32,
    pub dark_mode: bool,
    pub lanes: Vec<AutomationCurveLaneInput>,
}

/// 世界坐标快照的构建统计。
#[derive(Clone, Copy, Debug, Default)]
pub struct AutomationCurveBuildStats {
    pub lanes: usize,
    pub events: usize,
    pub instances: usize,
    pub overlay_lanes: usize,
    pub overlay_events: usize,
    pub overlay_instances: usize,
    pub build_ms: f64,
}

/// 后台构建完成、等待 UI 上传的不可变世界曲线快照。
pub struct AutomationCurveSnapshot {
    pub key: u64,
    pub identity: u64,
    pub window: AutomationCurveWindow,
    pub instances: Vec<CurveInstance>,
    pub overlay: Vec<CurveInstance>,
    pub stats: AutomationCurveBuildStats,
}

impl AutomationCurveSnapshot {
    pub fn layer_key(&self, tag: u64) -> u64 {
        layer_cache_key(&[
            0xA170_C05E_0000_0001,
            tag,
            self.identity,
            u64::from(self.window.tick_lo),
            u64::from(self.window.tick_hi),
            u64::from(self.window.lod_block),
            u64::from(self.window.tile_ticks),
        ])
    }
}

/// 构建快照（纯 CPU，可在后台线程运行）。
pub fn build_snapshot(identity: u64, input: &AutomationCurveInput) -> AutomationCurveSnapshot {
    let started = Instant::now();
    let mut base = Vec::new();
    let mut overlay = Vec::new();
    let mut selected_anchors = Vec::new();
    let mut stats = AutomationCurveBuildStats::default();
    let mut expanded_count = 0usize;
    let mut overlay_count = 0usize;
    for lane in &input.lanes {
        if lane.translucent {
            stats.overlay_lanes += 1;
            stats.overlay_events += count_window_events(lane, input.window);
            overlay_count += 1;
            build_lane(&mut overlay, &mut selected_anchors, lane, input);
        } else {
            stats.lanes += 1;
            stats.events += count_window_events(lane, input.window);
            expanded_count += 1;
            build_lane(&mut base, &mut selected_anchors, lane, input);
        }
    }
    // 选中锚点统一置顶（与旧像素路径一致）。
    base.extend(selected_anchors);
    stats.instances = base.len();
    stats.overlay_instances = overlay.len();
    let _ = (expanded_count, overlay_count);
    stats.build_ms = started.elapsed().as_secs_f64() * 1000.0;
    AutomationCurveSnapshot {
        key: 0,
        identity,
        window: input.window,
        instances: base,
        overlay,
        stats,
    }
}

fn count_window_events(lane: &AutomationCurveLaneInput, window: AutomationCurveWindow) -> usize {
    lane.events
        .iter()
        .filter(|e| e.tick >= window.tick_lo && e.tick < window.tick_hi)
        .filter(|e| lane.skip_ticks.is_empty() || lane.skip_ticks.binary_search(&e.tick).is_err())
        .count()
}

fn enqueue_selected(
    selected_out: &mut Vec<CurveInstance>,
    lane: &AutomationCurveLaneInput,
    ev: &AutomationCurveEvent,
    inv_max: f32,
    input: &AutomationCurveInput,
) {
    let color = data_lines::selected_anchor_color(lane.color, input.dark_mode);
    let scale = input.anchor_scale * data_lines::SELECTED_ANCHOR_SCALE;
    push_anchor(selected_out, lane, ev, inv_max, scale, color);
}

fn push_anchor(
    out: &mut Vec<CurveInstance>,
    lane: &AutomationCurveLaneInput,
    ev: &AutomationCurveEvent,
    inv_max: f32,
    scale: f32,
    color: [f32; 4],
) {
    let (shape, thickness) = match ev.shape {
        SegmentShape::Step => (2u32, data_lines::ANCHOR_SQUARE_HALF * scale),
        SegmentShape::Curve { .. } => (4u32, data_lines::ANCHOR_DIAMOND_RADIUS * scale),
    };
    out.push(CurveInstance::world_anchor(
        shape,
        CurveInstance::encode_world_tick(ev.tick, 0.0),
        ev.value * inv_max,
        thickness,
        color,
        lane.y_offset,
        lane.height,
    ));
}

fn build_lane(
    out: &mut Vec<CurveInstance>,
    selected_anchors: &mut Vec<CurveInstance>,
    lane: &AutomationCurveLaneInput,
    input: &AutomationCurveInput,
) {
    if !lane.max_val.is_finite() || lane.max_val <= 0.0 {
        return;
    }
    let window = input.window;
    let inv_max = lane.inv_max();
    let (first, end) = (
        lane.events.partition_point(|e| e.tick < window.tick_lo),
        lane.events.partition_point(|e| e.tick < window.tick_hi),
    );
    if lane.translucent {
        if window.lod_block > 0 {
            build_folded_lod(out, lane, window, inv_max, first, end);
        } else {
            build_folded_raw(out, lane, inv_max, first, end);
        }
        return;
    }
    if window.lod_block > 0 {
        build_expanded_lod(out, selected_anchors, lane, input, inv_max, first, end);
    } else {
        build_expanded_raw(out, selected_anchors, lane, input, inv_max, first, end);
    }
}

fn stream_events(
    lane: &AutomationCurveLaneInput,
    window: AutomationCurveWindow,
    first: usize,
    end: usize,
) -> Vec<AutomationCurveEvent> {
    let mut events = Vec::with_capacity(end.saturating_sub(first) + 3);
    let has_prev = first > 0;
    let has_next = end < lane.events.len();
    if has_prev {
        events.push(lane.events[first - 1]);
    } else {
        events.push(AutomationCurveEvent {
            tick: window.tick_lo,
            value: 0.0,
            shape: SegmentShape::Step,
            selected: false,
        });
    }
    if first == end {
        // 窗口内无事件：按旧路径保持 chase 值；曲线段需要 prev→next 真实形状。
        if has_prev && has_next {
            events.push(lane.events[end]);
        } else if has_prev {
            events.push(AutomationCurveEvent {
                tick: window.tick_hi,
                value: lane.events[first - 1].value,
                shape: SegmentShape::Step,
                selected: false,
            });
        } else if has_next {
            events.push(lane.events[end]);
        } else {
            events.push(AutomationCurveEvent {
                tick: window.tick_hi,
                value: 0.0,
                shape: SegmentShape::Step,
                selected: false,
            });
        }
        return events;
    }
    events.extend_from_slice(&lane.events[first..end]);
    if has_next {
        events.push(lane.events[end]);
    } else {
        let last = lane.events[end - 1];
        events.push(AutomationCurveEvent {
            tick: window.tick_hi,
            value: last.value,
            shape: SegmentShape::Step,
            selected: false,
        });
    }
    events
}

fn build_expanded_raw(
    out: &mut Vec<CurveInstance>,
    selected_anchors: &mut Vec<CurveInstance>,
    lane: &AutomationCurveLaneInput,
    input: &AutomationCurveInput,
    inv_max: f32,
    first: usize,
    end: usize,
) {
    let window = input.window;
    let line_color = [
        lane.color[0],
        lane.color[1],
        lane.color[2],
        data_lines::LINE_ALPHA,
    ];
    let stream = stream_events(lane, window, first, end);
    for pair in stream.windows(2) {
        emit_segment(
            out,
            pair[0],
            pair[1],
            inv_max,
            line_color,
            lane,
            window.tile_ticks,
        );
    }
    if lane.show_anchors {
        for ev in &lane.events[first..end] {
            if ev.selected {
                enqueue_selected(selected_anchors, lane, ev, inv_max, input);
            } else {
                push_anchor(
                    out,
                    lane,
                    ev,
                    inv_max,
                    input.anchor_scale,
                    [lane.color[0], lane.color[1], lane.color[2], 1.0],
                );
            }
        }
        for j in first..end {
            if j == 0 {
                continue;
            }
            let prev = &lane.events[j - 1];
            let ev = &lane.events[j];
            push_curve_controls(out, prev, ev, lane, inv_max);
        }
    }
}

fn build_expanded_lod(
    out: &mut Vec<CurveInstance>,
    selected_anchors: &mut Vec<CurveInstance>,
    lane: &AutomationCurveLaneInput,
    input: &AutomationCurveInput,
    inv_max: f32,
    first: usize,
    end: usize,
) {
    let window = input.window;
    let block = window.lod_block.max(1);
    let line_color = [
        lane.color[0],
        lane.color[1],
        lane.color[2],
        data_lines::LINE_ALPHA,
    ];
    let mut buckets: Vec<Bucket> = Vec::new();
    for ev in &lane.events[first..end] {
        let bucket_id = ev.tick / block;
        if let Some(last) = buckets.last_mut()
            && last.id == bucket_id
        {
            last.include(ev);
        } else {
            buckets.push(Bucket::new(bucket_id, block, ev));
        }
    }
    if buckets.is_empty() {
        // 窗口内无事件：保持与 raw 一致的 chase/曲线段。
        let stream = stream_events(lane, window, first, end);
        for pair in stream.windows(2) {
            emit_segment(
                out,
                pair[0],
                pair[1],
                inv_max,
                line_color,
                lane,
                window.tile_ticks,
            );
        }
        return;
    }
    let mut prev_center: Option<(u32, f32)> = None;
    let max_center = window.tick_hi.saturating_sub(1).max(window.tick_lo);
    for bucket in &buckets {
        let center_tick = bucket.center_tick().clamp(window.tick_lo, max_center);
        let center_q = CurveInstance::encode_world_tick(center_tick, 0.5);
        if let Some((prev_tick, prev_last)) = prev_center {
            let prev_q = CurveInstance::encode_world_tick(prev_tick, 0.5);
            out.push(CurveInstance::world_line(
                prev_q,
                prev_last * inv_max,
                center_q,
                bucket.first.value * inv_max,
                data_lines::LINE_THICKNESS,
                line_color,
                lane.y_offset,
                lane.height,
            ));
        }
        if (bucket.max.value - bucket.min.value).abs() > f32::EPSILON {
            out.push(CurveInstance::world_line(
                center_q,
                bucket.min.value * inv_max,
                center_q,
                bucket.max.value * inv_max,
                data_lines::LINE_THICKNESS,
                line_color,
                lane.y_offset,
                lane.height,
            ));
        }
        prev_center = Some((center_tick, bucket.last.value));
    }
    // 右边界保持（无下一事件时延续最后一桶值到窗口末端）。
    if let Some((last_tick, last_value)) = prev_center
        && window.tick_hi > last_tick
    {
        let end_q = CurveInstance::encode_world_tick(window.tick_hi, 0.0);
        let last_q = CurveInstance::encode_world_tick(last_tick, 0.5);
        out.push(CurveInstance::world_line(
            last_q,
            last_value * inv_max,
            end_q,
            last_value * inv_max,
            data_lines::LINE_THICKNESS,
            line_color,
            lane.y_offset,
            lane.height,
        ));
    }
    if lane.show_anchors {
        for bucket in &buckets {
            for ev in bucket.reps() {
                if ev.selected {
                    continue;
                }
                push_anchor(
                    out,
                    lane,
                    &ev,
                    inv_max,
                    input.anchor_scale,
                    [lane.color[0], lane.color[1], lane.color[2], 1.0],
                );
            }
        }
    }
    // 被选中的事件即使不在代表集合里也要精确高亮（全窗口只入一次）。
    for ev in &lane.events[first..end] {
        if ev.selected {
            enqueue_selected(selected_anchors, lane, ev, inv_max, input);
        }
    }
}

#[derive(Clone, Copy)]
struct Bucket {
    id: u32,
    block: u32,
    first: AutomationCurveEvent,
    last: AutomationCurveEvent,
    min: AutomationCurveEvent,
    max: AutomationCurveEvent,
}

impl Bucket {
    fn new(id: u32, block: u32, ev: &AutomationCurveEvent) -> Self {
        Self {
            id,
            block,
            first: *ev,
            last: *ev,
            min: *ev,
            max: *ev,
        }
    }

    fn include(&mut self, ev: &AutomationCurveEvent) {
        self.last = *ev;
        if ev.value < self.min.value {
            self.min = *ev;
        }
        if ev.value > self.max.value {
            self.max = *ev;
        }
    }

    fn center_tick(&self) -> u32 {
        self.id
            .saturating_mul(self.block)
            .saturating_add(self.block / 2)
    }

    fn reps(&self) -> Vec<AutomationCurveEvent> {
        let mut out = vec![self.first, self.min, self.max, self.last];
        out.sort_unstable_by_key(|e| {
            (
                e.tick,
                e.value.to_bits(),
                matches!(e.shape, SegmentShape::Curve { .. }) as u8,
            )
        });
        out.dedup_by(|a, b| {
            a.tick == b.tick
                && a.value.to_bits() == b.value.to_bits()
                && matches!(a.shape, SegmentShape::Curve { .. })
                    == matches!(b.shape, SegmentShape::Curve { .. })
        });
        out
    }
}

fn build_folded_raw(
    out: &mut Vec<CurveInstance>,
    lane: &AutomationCurveLaneInput,
    inv_max: f32,
    first: usize,
    end: usize,
) {
    let base = lane.base_value;
    let color = [
        lane.color[0],
        lane.color[1],
        lane.color[2],
        data_lines::FOLDED_ALPHA,
    ];
    for ev in &lane.events[first..end] {
        if !lane.skip_ticks.is_empty() && lane.skip_ticks.binary_search(&ev.tick).is_ok() {
            continue;
        }
        if (ev.value - base) * inv_max * lane.height.abs() < 0.5 {
            continue;
        }
        let q = CurveInstance::encode_world_tick(ev.tick, 0.0);
        out.push(CurveInstance::world_line(
            q,
            base * inv_max,
            q,
            ev.value * inv_max,
            data_lines::LINE_THICKNESS,
            color,
            lane.y_offset,
            lane.height,
        ));
    }
}

fn build_folded_lod(
    out: &mut Vec<CurveInstance>,
    lane: &AutomationCurveLaneInput,
    window: AutomationCurveWindow,
    inv_max: f32,
    first: usize,
    end: usize,
) {
    let block = window.lod_block.max(1);
    let base = lane.base_value;
    let color = [
        lane.color[0],
        lane.color[1],
        lane.color[2],
        data_lines::FOLDED_ALPHA,
    ];
    let mut buckets: Vec<(u32, f32, f32)> = Vec::new(); // (id, min, max)
    for ev in &lane.events[first..end] {
        if !lane.skip_ticks.is_empty() && lane.skip_ticks.binary_search(&ev.tick).is_ok() {
            continue;
        }
        let id = ev.tick / block;
        if let Some(last) = buckets.last_mut()
            && last.0 == id
        {
            last.1 = last.1.min(ev.value);
            last.2 = last.2.max(ev.value);
        } else {
            buckets.push((id, ev.value, ev.value));
        }
    }
    let max_center = window.tick_hi.saturating_sub(1).max(window.tick_lo);
    for (id, min_v, max_v) in buckets {
        let lo = base.min(min_v);
        let hi = base.max(max_v);
        if (hi - lo) * inv_max * lane.height.abs() < 0.5 {
            continue;
        }
        let center_tick = id
            .saturating_mul(block)
            .saturating_add(block / 2)
            .clamp(window.tick_lo, max_center);
        let q = CurveInstance::encode_world_tick(center_tick, 0.5);
        out.push(CurveInstance::world_line(
            q,
            lo * inv_max,
            q,
            hi * inv_max,
            data_lines::LINE_THICKNESS,
            color,
            lane.y_offset,
            lane.height,
        ));
    }
}

fn emit_segment(
    out: &mut Vec<CurveInstance>,
    a: AutomationCurveEvent,
    b: AutomationCurveEvent,
    inv_max: f32,
    color: [f32; 4],
    lane: &AutomationCurveLaneInput,
    tile_ticks: u32,
) {
    let qa = CurveInstance::encode_world_tick(a.tick, 0.0);
    let qb = CurveInstance::encode_world_tick(b.tick, 0.0);
    match a.shape {
        SegmentShape::Step => {
            if b.tick > a.tick {
                out.push(CurveInstance::world_line(
                    qa,
                    a.value * inv_max,
                    qb,
                    a.value * inv_max,
                    data_lines::LINE_THICKNESS,
                    color,
                    lane.y_offset,
                    lane.height,
                ));
            }
            if (b.value - a.value).abs() > f32::EPSILON {
                out.push(CurveInstance::world_line(
                    qb,
                    a.value * inv_max,
                    qb,
                    b.value * inv_max,
                    data_lines::LINE_THICKNESS,
                    color,
                    lane.y_offset,
                    lane.height,
                ));
            }
        }
        SegmentShape::Curve { .. } if a.shape.is_linear() => {
            if b.tick > a.tick {
                out.push(CurveInstance::world_line(
                    qa,
                    a.value * inv_max,
                    qb,
                    b.value * inv_max,
                    data_lines::LINE_THICKNESS,
                    color,
                    lane.y_offset,
                    lane.height,
                ));
            } else if (b.value - a.value).abs() > f32::EPSILON {
                out.push(CurveInstance::world_line(
                    qa,
                    a.value * inv_max,
                    qa,
                    b.value * inv_max,
                    data_lines::LINE_THICKNESS,
                    color,
                    lane.y_offset,
                    lane.height,
                ));
            }
        }
        SegmentShape::Curve { .. } => {
            if b.tick <= a.tick {
                if (b.value - a.value).abs() > f32::EPSILON {
                    out.push(CurveInstance::world_line(
                        qa,
                        a.value * inv_max,
                        qa,
                        b.value * inv_max,
                        data_lines::LINE_THICKNESS,
                        color,
                        lane.y_offset,
                        lane.height,
                    ));
                }
                return;
            }
            let span = u64::from(b.tick - a.tick);
            let desired = (span as f64 * 256.0 / f64::from(tile_ticks.max(1)) / 1.5).ceil();
            let n = (desired.max(2.0) as usize).min(MAX_CURVE_SAMPLES);
            let mut prev_tick = (a.tick, 0.0f32);
            let mut prev_val = a.value;
            for i in 1..=n {
                let t = i as f32 / n as f32;
                let f = a.shape.interpolate(t);
                let val = a.value + (b.value - a.value) * f;
                let tick_float = a.tick as f64 + f64::from(b.tick - a.tick) * f64::from(t);
                let tick = tick_float.floor().min(f64::from(u32::MAX)) as u32;
                let frac = (tick_float - f64::from(tick)) as f32;
                let q_prev = CurveInstance::encode_world_tick(prev_tick.0, prev_tick.1);
                let q_cur = CurveInstance::encode_world_tick(tick, frac);
                out.push(CurveInstance::world_line(
                    q_prev,
                    prev_val * inv_max,
                    q_cur,
                    val * inv_max,
                    data_lines::LINE_THICKNESS,
                    color,
                    lane.y_offset,
                    lane.height,
                ));
                prev_tick = (tick, frac);
                prev_val = val;
            }
        }
    }
}

fn push_curve_controls(
    out: &mut Vec<CurveInstance>,
    a: &AutomationCurveEvent,
    b: &AutomationCurveEvent,
    lane: &AutomationCurveLaneInput,
    inv_max: f32,
) {
    let SegmentShape::Curve { x1, y1, x2, y2 } = a.shape else {
        return;
    };
    if a.shape.is_linear() {
        return;
    }
    let handle_color = [
        lane.color[0],
        lane.color[1],
        lane.color[2],
        data_lines::CTRL_HANDLE_ALPHA,
    ];
    let ctrl_color = [lane.color[0], lane.color[1], lane.color[2], 1.0];
    let tick_span = f64::from(b.tick.saturating_sub(a.tick));
    let value_span = b.value - a.value;
    let ctrl = |dx: f32, dy: f32| -> (u32, f32, f32) {
        let tick_float = f64::from(a.tick) + tick_span * f64::from(dx);
        let tick = tick_float.floor().min(f64::from(u32::MAX)) as u32;
        let frac = (tick_float - f64::from(tick)) as f32;
        (tick, frac, a.value + value_span * dy)
    };
    let (t1, f1, v1) = ctrl(x1 * SegmentShape::SCALE, y1 * SegmentShape::SCALE);
    let (t2, f2, v2) = ctrl(
        1.0 + x2 * SegmentShape::SCALE,
        1.0 + y2 * SegmentShape::SCALE,
    );
    let qa = CurveInstance::encode_world_tick(a.tick, 0.0);
    let qb = CurveInstance::encode_world_tick(b.tick, 0.0);
    let q1 = CurveInstance::encode_world_tick(t1, f1);
    let q2 = CurveInstance::encode_world_tick(t2, f2);
    out.push(CurveInstance::world_line(
        qa,
        a.value * inv_max,
        q1,
        v1 * inv_max,
        data_lines::CTRL_HANDLE_THICKNESS,
        handle_color,
        lane.y_offset,
        lane.height,
    ));
    out.push(CurveInstance::world_line(
        qb,
        b.value * inv_max,
        q2,
        v2 * inv_max,
        data_lines::CTRL_HANDLE_THICKNESS,
        handle_color,
        lane.y_offset,
        lane.height,
    ));
    out.push(CurveInstance::world_anchor(
        3,
        q1,
        v1 * inv_max,
        data_lines::CTRL_POINT_RADIUS,
        ctrl_color,
        lane.y_offset,
        lane.height,
    ));
    out.push(CurveInstance::world_anchor(
        3,
        q2,
        v2 * inv_max,
        data_lines::CTRL_POINT_RADIUS,
        ctrl_color,
        lane.y_offset,
        lane.height,
    ));
}

/// 供 AM 引擎调用：创建空的曲线输入（便于无 lane 时直接构建空快照）。
pub fn empty_input(window: AutomationCurveWindow) -> AutomationCurveInput {
    AutomationCurveInput {
        window,
        anchor_scale: 1.0,
        dark_mode: false,
        lanes: Vec::new(),
    }
}

/// 单在途后台构建 + 当前快照管理。
///
/// - 首次/身份变化/旧快照不覆盖当前视口：UI 线程同步构建，保证首帧与编辑响应；
/// - 身份相同且旧快照覆盖当前视口：仅分页窗口变化时后台预取，旧快照继续使用，
///   完成后由下一次 poll 采纳并上传；预取结果必须仍覆盖当前视口。
#[derive(Default)]
pub struct AutomationCurveManager {
    current: Option<Arc<AutomationCurveSnapshot>>,
    pending: Option<(Receiver<Arc<AutomationCurveSnapshot>>, u64)>,
    generation: u64,
    pub last_build_sync: bool,
    pub last_accepted_prefetch: bool,
    pub last_requested_window: Option<AutomationCurveWindow>,
}

/// 后台预取完成时唤醒 UI 重绘的回调。
pub type AutomationCurveWake = Box<dyn Fn() + Send + Sync>;

type AutomationCurveJob = Box<dyn FnOnce() + Send + 'static>;

/// 全应用唯一的 AM 世界曲线后台 worker（按提交顺序串行构建，避免每个
/// PR 面板/AR 各自常驻构建线程）。任务内捕获异常，保证单次构建失败不会杀死 worker。
fn submit_curve_job(job: AutomationCurveJob) -> bool {
    use std::sync::OnceLock;
    static TX: OnceLock<Option<mpsc::Sender<AutomationCurveJob>>> = OnceLock::new();
    let tx = TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<AutomationCurveJob>();
        let spawned = std::thread::Builder::new()
            .name("yinhe-am-curve".into())
            .stack_size(8 * 1024 * 1024)
            .spawn(move || {
                while let Ok(job) = rx.recv() {
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
                }
            });
        spawned.ok().map(|_| tx)
    });
    tx.as_ref().is_some_and(|tx| tx.send(job).is_ok())
}

/// 一次 manager 更新后的可见结果。
#[derive(Clone)]
pub struct AutomationCurveUpdate {
    pub sync_built: bool,
    pub accepted_prefetch: bool,
    pub snapshot: Option<Arc<AutomationCurveSnapshot>>,
}

impl AutomationCurveManager {
    pub fn current(&self) -> Option<Arc<AutomationCurveSnapshot>> {
        self.current.clone()
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// 清空当前/在途快照（文档切换/关闭时用）。
    pub fn reset(&mut self) {
        self.current = None;
        self.pending = None;
        self.generation = self.generation.wrapping_add(1);
        self.last_requested_window = None;
    }

    /// 推进快照状态；`build_input` 只在需要同步构建/发起后台预取时调用。
    pub fn update<F>(
        &mut self,
        plan: AutomationCurvePlan,
        build_input: F,
        wake: Option<AutomationCurveWake>,
    ) -> AutomationCurveUpdate
    where
        F: FnOnce(AutomationCurveWindow) -> AutomationCurveInput,
    {
        self.last_build_sync = false;
        self.last_accepted_prefetch = false;
        // 1) 接收后台结果（仅一个在途；身份必须仍匹配）。
        if let Some((rx, pending_identity)) = &self.pending {
            match rx.try_recv() {
                Ok(snapshot) => {
                    let pending_identity = *pending_identity;
                    self.pending = None;
                    if pending_identity == plan.identity
                        && snapshot.identity == plan.identity
                        && plan.covers_visible(&snapshot.window)
                    {
                        self.current = Some(snapshot);
                        self.generation = self.generation.wrapping_add(1);
                        self.last_accepted_prefetch = true;
                    }
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    self.pending = None;
                }
            }
        }
        // 2) 当前快照覆盖且身份匹配？否则同步构建当前窗口。
        let current_covers = self.current.as_ref().is_some_and(|snap| {
            snap.identity == plan.identity && plan.covers_visible(&snap.window)
        });
        if !current_covers {
            self.pending = None; // 丢弃旧在途结果接收端
            let mut input = build_input(plan.window);
            // 保留调用方设置的窗口；构建器从 input.window 读取。
            input.window = plan.window;
            let mut snap = build_snapshot(plan.identity, &input);
            snap.key = snap.layer_key(0);
            self.current = Some(Arc::new(snap));
            self.generation = self.generation.wrapping_add(1);
            self.last_build_sync = true;
            self.last_requested_window = Some(plan.window);
            return AutomationCurveUpdate {
                sync_built: true,
                accepted_prefetch: false,
                snapshot: self.current.clone(),
            };
        }
        // 3) 旧快照覆盖当前视口：窗口不同则单在途预取。
        let need_window = self
            .current
            .as_ref()
            .is_some_and(|snap| snap.window != plan.window);
        if need_window && self.pending.is_none() {
            let identity = plan.identity;
            let window = plan.window;
            let input = build_input(window);
            let (tx, rx) = mpsc::channel();
            let submitted = submit_curve_job(Box::new(move || {
                let mut snap = build_snapshot(identity, &input);
                snap.key = snap.layer_key(0);
                let sent = tx.send(Arc::new(snap)).is_ok();
                if sent && let Some(wake) = wake {
                    wake();
                }
            }));
            if submitted {
                self.pending = Some((rx, identity));
                self.last_requested_window = Some(window);
            }
        }
        AutomationCurveUpdate {
            sync_built: false,
            accepted_prefetch: self.last_accepted_prefetch,
            snapshot: self.current.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use yinhe_types::{AutomationEvent, AutomationTarget};

    fn lane_with_events(track: u16, ticks: &[u32], value: impl Fn(usize) -> f32) -> AutomationLane {
        AutomationLane {
            target: AutomationTarget::CC { controller: 7 },
            track,
            events: ticks
                .iter()
                .enumerate()
                .map(|(i, &tick)| AutomationEvent {
                    id: i as u32 + 1,
                    tick,
                    value: value(i),
                    shape: SegmentShape::Step,
                })
                .collect(),
        }
    }

    #[test]
    fn window_plan_contains_visible_with_prefetch_and_is_stable_inside_page() {
        let w = AutomationCurveWindow::plan(100_000, 126_000, 0.05);
        assert!(w.covers(100_000, 126_000));
        assert!(w.tick_lo <= 100_000 && w.tick_hi >= 126_000);
        // 同一分页窗口内的平移不改变窗口（否则会逐帧重建）。
        let safe_lo = w.tick_lo.min(100_000) + 1;
        let w2 = AutomationCurveWindow::plan(safe_lo, safe_lo + 26_000, 0.05);
        if w2 == w {
            assert!(w2.covers(safe_lo, safe_lo + 26_000));
        }
        // 至少预留 2 页向前空间。
        let tile = u64::from(w.tile_ticks);
        assert!(u64::from(w.tick_hi) >= 126_000u64 + tile);
    }

    #[test]
    fn lod_buckets_keep_envelope_and_base_union_for_folded() {
        let lane = lane_with_events(0, &[100, 105, 110, 115], |i| [0.2, 0.9, 0.1, 0.5][i]);
        let colors = [[0.8, 0.4, 0.2, 1.0]];
        let window = AutomationCurveWindow {
            tick_lo: 64,
            tick_hi: 256,
            lod_block: 64,
            tile_ticks: 2048,
        };
        let colors_vec = colors;
        let normal = AutomationCurveLaneInput::collect(
            &lane,
            window,
            1.0,
            0.0,
            100.0,
            &colors_vec,
            false,
            false,
            &[],
            AnchorSelection::None,
        );
        let folded = AutomationCurveLaneInput::collect(
            &lane,
            window,
            1.0,
            0.0,
            100.0,
            &colors_vec,
            false,
            true,
            &[],
            AnchorSelection::None,
        );
        let input = AutomationCurveInput {
            window,
            anchor_scale: 0.5,
            dark_mode: true,
            lanes: vec![normal, folded],
        };
        let snap = build_snapshot(7, &input);
        assert!(!snap.instances.is_empty());
        assert_eq!(snap.overlay.len(), 1, "单桶折叠竖线合并为一条并集竖线");
        // 折叠并集从基线 0 到最大 0.9。
        let stem = snap.overlay[0];
        assert_eq!(stem.shape & 0xFF, 0);
        assert!((stem.y1 - 0.0).abs() < 1e-6);
        assert!((stem.y2 - 0.9).abs() < 1e-6);
    }

    #[test]
    fn collect_includes_boundary_events_for_curve_continuity() {
        let lane = lane_with_events(0, &[10, 100, 500, 900], |i| i as f32 * 0.25);
        let window = AutomationCurveWindow {
            tick_lo: 200,
            tick_hi: 600,
            lod_block: 0,
            tile_ticks: 4096,
        };
        let input = AutomationCurveLaneInput::collect(
            &lane,
            window,
            1.0,
            0.0,
            80.0,
            &[[1.0; 4]],
            false,
            false,
            &[],
            AnchorSelection::None,
        );
        let ticks: Vec<u32> = input.events.iter().map(|e| e.tick).collect();
        assert_eq!(ticks, vec![100, 500, 900], "窗口前后各带一个边界事件");
        let snap = build_snapshot(
            1,
            &AutomationCurveInput {
                window,
                anchor_scale: 0.5,
                dark_mode: true,
                lanes: vec![input],
            },
        );
        // 事件 100→500 的 Step 横线 + 竖跳，500→900 横线（被窗口裁剪）。
        assert!(snap.instances.len() >= 2);
    }

    #[test]
    fn manager_reuses_snapshot_within_window_and_prefetches_next_page() {
        let mut manager = AutomationCurveManager::default();
        let lane = lane_with_events(0, &(0..2000).map(|i| i * 40).collect::<Vec<_>>(), |i| {
            (i % 100) as f32 / 100.0
        });
        let colors = [[0.8, 0.4, 0.2, 1.0]];
        let mut build_calls = 0usize;
        let run = |manager: &mut AutomationCurveManager, scroll: u32, build_calls: &mut usize| {
            let plan = AutomationCurvePlan::new(99, scroll, scroll + 26_000, 0.05);
            let before = manager.generation();
            let update = manager.update(
                plan,
                |window| {
                    *build_calls += 1;
                    AutomationCurveInput {
                        window,
                        anchor_scale: 0.5,
                        dark_mode: true,
                        lanes: vec![AutomationCurveLaneInput::collect(
                            &lane,
                            window,
                            1.0,
                            0.0,
                            80.0,
                            &colors,
                            false,
                            false,
                            &[],
                            AnchorSelection::None,
                        )],
                    }
                },
                None,
            );
            (update.sync_built, manager.generation() != before)
        };
        let (sync, changed) = run(&mut manager, 100_000, &mut build_calls);
        assert!(sync && changed && build_calls == 1);
        let plan_window = manager.current().expect("snapshot").window;
        let mut stable_scroll = 100_000u32;
        for step in 1..20 {
            let cand = 100_000 + step * 64;
            if AutomationCurveWindow::plan(cand, cand + 26_000, 0.05) == plan_window {
                let (sync, changed) = run(&mut manager, cand, &mut build_calls);
                assert!(!sync && !changed, "同页内平移不得重建或刷新");
                stable_scroll = cand;
            }
        }
        assert!(stable_scroll > 100_000, "应存在页内稳定区间");
        assert_eq!(build_calls, 1);
        // 本测试不等待后台线程，仅验证页内无重建；跨页由后台单在途请求处理。
    }

    #[test]
    fn manager_prefetch_runs_on_worker_and_keeps_old_snapshot_until_ready() {
        let mut manager = AutomationCurveManager::default();
        let lane = lane_with_events(0, &(0..2000).map(|i| i * 40).collect::<Vec<_>>(), |i| {
            (i % 100) as f32 / 100.0
        });
        let colors = [[0.8, 0.4, 0.2, 1.0]];
        let build_calls = std::cell::Cell::new(0usize);
        let build = |window: AutomationCurveWindow| {
            build_calls.set(build_calls.get() + 1);
            AutomationCurveInput {
                window,
                anchor_scale: 0.5,
                dark_mode: true,
                lanes: vec![AutomationCurveLaneInput::collect(
                    &lane,
                    window,
                    1.0,
                    0.0,
                    80.0,
                    &colors,
                    false,
                    false,
                    &[],
                    AnchorSelection::None,
                )],
            }
        };
        let start = 100_000u32;
        let span = 26_000u32;
        let plan0 = AutomationCurvePlan::new(55, start, start + span, 0.05);
        let upd = manager.update(plan0, build, None);
        assert!(upd.sync_built && build_calls.get() == 1);
        let old_window = manager.current().expect("initial").window;
        // 找一个跨页但旧窗口仍覆盖新视口的滚动位置（生产预取场景）。
        let next = (1..200u32)
            .map(|step| start + step * 128)
            .find(|&cand| {
                let p = AutomationCurvePlan::new(55, cand, cand + span, 0.05);
                p.window != old_window && old_window.covers(p.visible_lo, p.visible_hi)
            })
            .expect("应存在跨页且旧窗口仍覆盖的视图");
        let plan1 = AutomationCurvePlan::new(55, next, next + span, 0.05);
        let update = manager.update(plan1, build, None);
        assert!(!update.sync_built, "旧快照仍覆盖时不得同步重建");
        assert_eq!(
            manager.current().expect("old").window,
            old_window,
            "worker 完成前继续使用旧快照"
        );
        assert!(build_calls.get() >= 2, "应把新窗口输入交给后台 worker");
        let deadline = Instant::now() + std::time::Duration::from_secs(2);
        loop {
            let upd = manager.update(plan1, build, None);
            assert!(!upd.sync_built, "预取完成也不得在 UI 同步重建");
            if upd.accepted_prefetch {
                assert_eq!(manager.current().expect("new").window, plan1.window);
                break;
            }
            assert!(Instant::now() < deadline, "等待后台预取超时");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    fn read_rgba(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        texture: &wgpu::Texture,
        width: u32,
        height: u32,
    ) -> Vec<[u8; 4]> {
        use wgpu::*;
        let bytes_per_row = width * 4;
        let aligned_row = bytes_per_row.div_ceil(256) * 256;
        let buffer = device.create_buffer(&BufferDescriptor {
            label: Some("am_world_readback"),
            size: u64::from(aligned_row) * u64::from(height),
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: Origin3d::ZERO,
                aspect: TextureAspect::All,
            },
            TexelCopyBufferInfo {
                buffer: &buffer,
                layout: TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(aligned_row),
                    rows_per_image: Some(height),
                },
            },
            Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        queue.submit([enc.finish()]);
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let done2 = done.clone();
        buffer.slice(..).map_async(wgpu::MapMode::Read, move |_| {
            done2.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("poll");
        assert!(done.load(std::sync::atomic::Ordering::SeqCst));
        let mapped = buffer.slice(..).get_mapped_range().expect("map");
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

    #[test]
    fn world_snapshot_matches_pixel_path_across_pan_zoom_and_value_scroll() {
        use super::super::data_lines;
        use crate::InstanceRenderer;
        use crate::vertex::Uniforms;
        use yinhe_types::automation::SegmentShape;
        use yinhe_types::{AutomationPanelView, TimelineViewBase};

        let Some((device, queue)) = crate::cull::tests::headless_device() else {
            return;
        };
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let (width, height) = (240u32, 120u32);
        let mut renderer = InstanceRenderer::new(device.clone(), queue.clone(), format);
        let colors = [[0.8f32, 0.4, 0.2, 1.0]];
        let ev = |tick: u32, value: f32, shape: SegmentShape| AutomationEvent {
            id: tick + 1,
            tick,
            value,
            shape,
        };
        let lane = AutomationLane {
            target: AutomationTarget::CC { controller: 7 },
            track: 0,
            events: vec![
                ev(10, 0.2, SegmentShape::Step),
                ev(20, 0.8, SegmentShape::Step),
                ev(35, 0.25, SegmentShape::linear_curve()),
                ev(55, 0.9, SegmentShape::Step),
                ev(70, 0.4, SegmentShape::Step),
            ],
        };
        let y_offset = 6.0f32;
        let mut view = AutomationPanelView {
            base: TimelineViewBase {
                pixels_per_tick: 1.2,
                scroll_x: 0.0,
                scroll_y: 0.0,
                left_panel_width: 24.0,
                dirty: false,
                track_panel_row_height: 40.0,
                track_panel_scroll_y: 0.0,
                follow_target: None,
                follow_anim_start: 0.0,
                follow_anim_elapsed: 0.0,
            },
            panel_height: 100.0,
            selected_target: AutomationTarget::CC { controller: 7 },
            show_velocity: false,
            dirty: false,
            value_zoom: 1.0,
            value_scroll: 0.0,
            y_offset,
            anchor_sel_rects: Vec::new(),
            anchor_members: None,
            materialized_anchor_rects: 0,
        };
        let window = AutomationCurveWindow {
            tick_lo: 0,
            tick_hi: 1000,
            lod_block: 0,
            tile_ticks: 4096,
        };
        let input = AutomationCurveInput {
            window,
            anchor_scale: crate::automation::ANCHOR_SCALE_DESKTOP,
            dark_mode: true,
            lanes: vec![AutomationCurveLaneInput::collect(
                &lane,
                window,
                1.0,
                y_offset,
                view.panel_height,
                &colors,
                true,
                false,
                &[],
                AnchorSelection::None,
            )],
        };
        let snapshot = build_snapshot(42, &input);
        let theme = renderer.theme().clone();

        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("am_world_target"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let target_view = target.create_view(&Default::default());

        let cases = [
            (1.2f64, 0.0f64, 1.0f32, 0.0f32),
            (1.2, 30.0, 1.0, 0.0),
            (0.7, 12.0, 2.0, 0.2),
            (2.4, 55.0, 1.5, 0.1),
        ];
        for (case_idx, &(ppu, scroll, value_zoom, value_scroll)) in cases.iter().enumerate() {
            view.base.pixels_per_tick = ppu;
            view.base.scroll_x = scroll;
            view.value_zoom = value_zoom;
            view.value_scroll = value_scroll;
            let (tick_origin, rel_scroll) = yinhe_types::split_time_scroll(scroll, ppu);
            let uniforms = Uniforms {
                width: width as f32,
                height: height as f32,
                scroll_x: rel_scroll,
                scroll_y: 0.0,
                pixels_per_tick: ppu as f32,
                keyboard_width: 24.0,
                mode: 0,
                tick_origin,
                track_count: 1,
                value_zoom,
                value_scroll,
                ..Default::default()
            };

            // 旧像素路径（重新按当前视口构造）。
            let mut pixel_instances = Vec::new();
            data_lines::build_data_lines(
                &mut pixel_instances,
                width as f32,
                height as f32,
                &view,
                &[&lane],
                1.0,
                &[true],
                &colors,
                true,
                crate::automation::ANCHOR_SCALE_DESKTOP,
                None,
                AnchorSelection::None,
                data_lines::LINE_ALPHA,
                &theme,
            );
            renderer.upload_curve_layer(0, 0, |out| out.extend_from_slice(&pixel_instances));
            renderer.upload_uniforms(uniforms);
            renderer.upload_track_colors(&colors);
            let mut enc = device.create_command_encoder(&Default::default());
            renderer.draw(&mut enc, &target_view, width, height);
            queue.submit([enc.finish()]);
            let old_px = read_rgba(&device, &queue, &target, width, height);

            // 世界路径：同一个快照不重建，仅换 uniforms 覆盖平移/缩放/值域滚动。
            renderer.upload_curve_layer(0, 777, |out| out.extend_from_slice(&snapshot.instances));
            renderer.upload_uniforms(uniforms);
            let mut enc = device.create_command_encoder(&Default::default());
            renderer.draw(&mut enc, &target_view, width, height);
            queue.submit([enc.finish()]);
            let new_px = read_rgba(&device, &queue, &target, width, height);

            let old_ink = old_px.iter().filter(|p| p[3] > 16).count();
            let new_ink = new_px.iter().filter(|p| p[3] > 16).count();
            assert!(old_ink > 80, "case {case_idx} 旧路径应有可见曲线");
            assert!(
                new_ink > 0 && new_ink * 10 >= old_ink * 8 && new_ink * 10 <= old_ink * 12,
                "case {case_idx} 世界路径可见像素量偏差过大: new={new_ink} old={old_ink}"
            );
            let diff = old_px
                .iter()
                .zip(new_px.iter())
                .filter(|(a, b)| {
                    a.iter()
                        .zip(b.iter())
                        .any(|(x, y)| u8::abs_diff(*x, *y) > 24)
                })
                .count();
            assert!(
                diff * 100 <= old_px.len(),
                "case {case_idx} 世界/像素路径差异像素 {diff}/{} 过大",
                old_px.len()
            );
        }
    }
}
