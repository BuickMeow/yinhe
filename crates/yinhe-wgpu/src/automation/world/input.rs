//! 自动化曲线构建输入：lane 事件窗口收集（含选区判定）。

use yinhe_types::{AnchorSelection, AutomationLane, SegmentShape};

use super::plan::AutomationCurveWindow;
use crate::automation::data_lines;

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

    pub(super) fn inv_max(&self) -> f32 {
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

/// 供 AM 引擎调用：创建空的曲线输入（便于无 lane 时直接构建空快照）。
pub fn empty_input(window: AutomationCurveWindow) -> AutomationCurveInput {
    AutomationCurveInput {
        window,
        anchor_scale: 1.0,
        dark_mode: false,
        lanes: Vec::new(),
    }
}
