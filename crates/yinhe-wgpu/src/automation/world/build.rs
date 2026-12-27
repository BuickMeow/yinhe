//! 自动化曲线快照构建入口与 lane 分发。

use std::time::Instant;

use yinhe_types::SegmentShape;

use super::input::{AutomationCurveEvent, AutomationCurveInput, AutomationCurveLaneInput};
use super::paths::{build_expanded_lod, build_expanded_raw, build_folded_lod, build_folded_raw};
use super::plan::AutomationCurveWindow;
use crate::automation::data_lines;
use crate::layer::layer_cache_key;
use crate::vertex::CurveInstance;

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

/// 相对快照窗口原点 `window_lo` 的 f32 tick（完整覆盖 u32 工程时间范围）。
#[inline]
pub(super) fn rel_tick(window_lo: u32, tick: u32, frac: f32) -> f32 {
    (i64::from(tick) - i64::from(window_lo)) as f32 + frac
}

pub(super) fn enqueue_selected(
    selected_out: &mut Vec<CurveInstance>,
    lane: &AutomationCurveLaneInput,
    ev: &AutomationCurveEvent,
    inv_max: f32,
    input: &AutomationCurveInput,
) {
    let color = data_lines::selected_anchor_color(lane.color, input.dark_mode);
    let scale = input.anchor_scale * data_lines::SELECTED_ANCHOR_SCALE;
    push_anchor(
        selected_out,
        lane,
        ev,
        inv_max,
        scale,
        color,
        input.window.tick_lo,
    );
}

#[allow(clippy::too_many_arguments)]
pub(super) fn push_anchor(
    out: &mut Vec<CurveInstance>,
    lane: &AutomationCurveLaneInput,
    ev: &AutomationCurveEvent,
    inv_max: f32,
    scale: f32,
    color: [f32; 4],
    window_lo: u32,
) {
    let (shape, thickness) = match ev.shape {
        SegmentShape::Step => (2u32, data_lines::ANCHOR_SQUARE_HALF * scale),
        SegmentShape::Curve { .. } => (4u32, data_lines::ANCHOR_DIAMOND_RADIUS * scale),
    };
    out.push(CurveInstance::world_anchor(
        shape,
        rel_tick(window_lo, ev.tick, 0.0),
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
            build_folded_raw(out, lane, window.tick_lo, inv_max, first, end);
        }
        return;
    }
    if window.lod_block > 0 {
        build_expanded_lod(out, selected_anchors, lane, input, inv_max, first, end);
    } else {
        build_expanded_raw(out, selected_anchors, lane, input, inv_max, first, end);
    }
}

pub(super) fn stream_events(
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
