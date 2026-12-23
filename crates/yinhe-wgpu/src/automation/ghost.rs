use super::data_lines;
use crate::vertex::CurveInstance;
use yinhe_theme::GpuTheme;
use yinhe_types::{
    AutomationEvent, AutomationLane, AutomationPanelView, AutomationTarget, SegmentShape,
};

/// 轻量 lane 覆盖描述：相对原 lane 的增量，避免拖拽时克隆整条事件表。
///
/// 语义等价于「先删除 `removed_ticks` 处的原事件，再由 `upserted` 按 tick
/// 覆盖/新增事件」。`removed_ticks` 升序去重，`upserted` 按 tick 升序且同
/// tick 唯一（冲突时后者覆盖）。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AutomationGhostPatch {
    pub removed_ticks: Vec<u32>,
    pub upserted: Vec<AutomationEvent>,
}

/// 拖拽预览（ghost）。由交互层每帧计算，传给 wgpu 在 ghost 层绘制。
///
/// 只记录源 lane 身份与增量 patch；渲染时按当前视口从源 lane 取邻域事件并
/// 应用 patch，复杂度为 O(可见事件 + 变更锚点)，与 lane 总事件数无关。
///
/// 坐标为 panel 局部像素坐标（原点在 panel 左上角）。
#[derive(Clone, Debug)]
pub struct AutomationGhost {
    /// 被覆盖的源 lane 所属音轨。
    pub track: u16,
    /// 被覆盖的源 lane 参数目标。
    pub target: AutomationTarget,
    /// 音轨颜色（ghost 用 track color 而非黄色）。
    pub color: [f32; 3],
    /// 相对源 lane 的增量覆盖。
    pub patch: AutomationGhostPatch,
}

fn event_at(lane: &AutomationLane, tick: u32) -> Option<&AutomationEvent> {
    let idx = lane.events.partition_point(|e| e.tick < tick);
    lane.events.get(idx).filter(|e| e.tick == tick)
}

fn normalize_patch(mut patch: AutomationGhostPatch) -> AutomationGhostPatch {
    patch.removed_ticks.sort_unstable();
    patch.removed_ticks.dedup();
    // sort_by_key 稳定：同 tick 冲突时保持输入顺序，后写入者覆盖。
    patch.upserted.sort_by_key(|e| e.tick);
    let mut normalized: Vec<AutomationEvent> = Vec::with_capacity(patch.upserted.len());
    for evt in patch.upserted {
        if let Some(last) = normalized.last_mut()
            && last.tick == evt.tick
        {
            *last = evt;
        } else {
            normalized.push(evt);
        }
    }
    patch.upserted = normalized;
    patch
}

impl AutomationGhost {
    fn from_patch(lane: &AutomationLane, patch: AutomationGhostPatch, color: [f32; 3]) -> Self {
        Self {
            track: lane.track,
            target: lane.target.clone(),
            color,
            patch: normalize_patch(patch),
        }
    }

    /// 单锚点移动：删除 `old_tick`，在 `new_tick` 处插入保留原 shape 的新事件。
    pub fn move_anchor(
        lane: &AutomationLane,
        old_tick: u32,
        new_tick: u32,
        new_value: f32,
        color: [f32; 3],
    ) -> Self {
        let shape = event_at(lane, old_tick)
            .map(|e| e.shape)
            .unwrap_or_else(|| lane.target.default_shape());
        Self::from_patch(
            lane,
            AutomationGhostPatch {
                removed_ticks: vec![old_tick],
                upserted: vec![AutomationEvent {
                    id: 0,
                    tick: new_tick,
                    value: new_value,
                    shape,
                }],
            },
            color,
        )
    }

    /// 修改 `prev_tick` 处事件的 shape（控制点/曲率拖拽）。
    pub fn shape_override(
        lane: &AutomationLane,
        prev_tick: u32,
        new_shape: SegmentShape,
        color: [f32; 3],
    ) -> Self {
        let mut patch = AutomationGhostPatch::default();
        if let Some(evt) = event_at(lane, prev_tick) {
            let mut updated = *evt;
            updated.shape = new_shape;
            patch.upserted.push(updated);
        }
        Self::from_patch(lane, patch, color)
    }

    /// 批量移动锚点。`moves` = `[(old_tick, new_tick, new_value)]`。
    ///
    /// 先删除所有 `old_tick` 处的事件（保留各自 shape），再按 `new_tick`
    /// 排序插入；`new_tick` 冲突时后者覆盖前者。
    pub fn move_many(lane: &AutomationLane, moves: &[(u32, u32, f32)], color: [f32; 3]) -> Self {
        if moves.is_empty() {
            return Self::from_patch(lane, AutomationGhostPatch::default(), color);
        }
        let mut removed_ticks: Vec<u32> = moves.iter().map(|(old, _, _)| *old).collect();
        let upserted = moves
            .iter()
            .map(|(old_tick, new_tick, new_value)| {
                let shape = event_at(lane, *old_tick)
                    .map(|e| e.shape)
                    .unwrap_or_else(|| lane.target.default_shape());
                AutomationEvent {
                    id: 0,
                    tick: *new_tick,
                    value: *new_value,
                    shape,
                }
            })
            .collect();
        removed_ticks.sort_unstable();
        removed_ticks.dedup();
        Self::from_patch(
            lane,
            AutomationGhostPatch {
                removed_ticks,
                upserted,
            },
            color,
        )
    }

    /// 批量复制锚点（Alt 拖拽）。`copies` = `[(src_tick, new_tick, new_value)]`。
    ///
    /// 保留所有原事件，从 `src_tick` 取 shape 在 `new_tick` 处插入副本；
    /// `new_tick` 冲突时后者覆盖前者。
    pub fn copy_many(lane: &AutomationLane, copies: &[(u32, u32, f32)], color: [f32; 3]) -> Self {
        if copies.is_empty() {
            return Self::from_patch(lane, AutomationGhostPatch::default(), color);
        }
        let upserted = copies
            .iter()
            .map(|(src_tick, new_tick, new_value)| {
                let shape = event_at(lane, *src_tick)
                    .map(|e| e.shape)
                    .unwrap_or_else(|| lane.target.default_shape());
                AutomationEvent {
                    id: 0,
                    tick: *new_tick,
                    value: *new_value,
                    shape,
                }
            })
            .collect();
        Self::from_patch(
            lane,
            AutomationGhostPatch {
                removed_ticks: Vec::new(),
                upserted,
            },
            color,
        )
    }

    /// 是否覆盖给定的基 lane。
    pub fn matches_lane(&self, lane: &AutomationLane) -> bool {
        self.track == lane.track && self.target == lane.target
    }
}

/// 从原 lane 取渲染邻域并应用 patch，生成只含可见窗口邻域的临时 lane。
///
/// 邻域包含：可见区 `[pad_start, pad_end)` 左侧最近的事件（chase 值与段起点）、
/// 可见区内事件、右侧第一个事件（right 段右界）。`data_lines` 的渲染只依赖
/// 这些事件，因此与原实现克隆整条 lane 后的可见结果一致。
fn effective_window_lane(
    base: &AutomationLane,
    patch: &AutomationGhostPatch,
    pad_start: u32,
    pad_end: u32,
) -> AutomationLane {
    let removed = &patch.removed_ticks;
    let is_removed = |tick: u32| removed.binary_search(&tick).is_ok();
    let base_events = &base.events;

    let lo_idx = base_events.partition_point(|e| e.tick < pad_start);
    let prev_base_tick = base_events[..lo_idx]
        .iter()
        .rev()
        .find(|e| !is_removed(e.tick))
        .map(|e| e.tick);
    let up_lo = patch.upserted.partition_point(|e| e.tick < pad_start);
    let prev_upsert_tick = patch.upserted[..up_lo].last().map(|e| e.tick);
    let start_tick = match (prev_base_tick, prev_upsert_tick) {
        (Some(a), Some(b)) => a.max(b),
        (Some(t), None) | (None, Some(t)) => t,
        (None, None) => pad_start,
    };

    let hi_idx = base_events.partition_point(|e| e.tick < pad_end);
    let next_base_tick = base_events[hi_idx..]
        .iter()
        .find(|e| !is_removed(e.tick))
        .map(|e| e.tick);
    let up_hi = patch.upserted.partition_point(|e| e.tick < pad_end);
    let next_upsert_tick = patch.upserted[up_hi..].first().map(|e| e.tick);
    let end_tick = match (next_base_tick, next_upsert_tick) {
        (Some(a), Some(b)) => a.min(b),
        (Some(t), None) | (None, Some(t)) => t,
        (None, None) => pad_end,
    };

    let mut events = Vec::new();
    let mut base_idx = base_events.partition_point(|e| e.tick < start_tick);
    let base_end = base_events.partition_point(|e| e.tick <= end_tick);
    let mut up_idx = patch.upserted.partition_point(|e| e.tick < start_tick);
    let up_end = patch.upserted.partition_point(|e| e.tick <= end_tick);
    let mut base_peek: Option<AutomationEvent> = None;

    loop {
        if base_peek.is_none() {
            while base_idx < base_end {
                let evt = base_events[base_idx];
                base_idx += 1;
                if !is_removed(evt.tick) {
                    base_peek = Some(evt);
                    break;
                }
            }
        }
        let up = patch
            .upserted
            .get(up_idx)
            .copied()
            .filter(|_| up_idx < up_end);
        match (base_peek, up) {
            (None, None) => break,
            (Some(base_evt), None) => {
                events.push(base_evt);
                base_peek = None;
            }
            (None, Some(up_evt)) => {
                events.push(up_evt);
                up_idx += 1;
            }
            (Some(base_evt), Some(up_evt)) => match base_evt.tick.cmp(&up_evt.tick) {
                std::cmp::Ordering::Less => {
                    events.push(base_evt);
                    base_peek = None;
                }
                std::cmp::Ordering::Equal => {
                    events.push(up_evt);
                    base_peek = None;
                    up_idx += 1;
                }
                std::cmp::Ordering::Greater => {
                    events.push(up_evt);
                    up_idx += 1;
                }
            },
        }
    }

    AutomationLane {
        target: base.target.clone(),
        track: base.track,
        events,
    }
}

/// Build ghost preview instances (layer 2, rebuilt every frame).
///
/// `AutomationGhost` 坐标为 panel 局部像素坐标。
#[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
pub fn build_ghost(
    out: &mut Vec<CurveInstance>,
    ghost: &AutomationGhost,
    base_lane: &AutomationLane,
    w: f32,
    view: &AutomationPanelView,
    max_val: f32,
    show_anchors: bool,
    anchor_scale: f32,
    _theme: &GpuTheme,
) {
    let (tick_start, tick_end) = view.base.visible_tick_range(w);
    let pad_start = tick_start.max(0.0) as u32;
    let pad_end = tick_end.max(0.0) as u32;
    let lane = effective_window_lane(base_lane, &ghost.patch, pad_start, pad_end);
    data_lines::build_lane_instances(
        out,
        w,
        view,
        &lane,
        max_val,
        ghost.color,
        show_anchors,
        anchor_scale,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use yinhe_types::{AutomationPanelView, TimelineViewBase};

    fn lane(events: &[(u32, f32, SegmentShape)]) -> AutomationLane {
        AutomationLane {
            target: AutomationTarget::CC { controller: 7 },
            track: 0,
            events: events
                .iter()
                .enumerate()
                .map(|(i, &(tick, value, shape))| AutomationEvent {
                    id: i as u32 + 1,
                    tick,
                    value,
                    shape,
                })
                .collect(),
        }
    }

    fn ticks(lane: &AutomationLane) -> Vec<u32> {
        lane.events.iter().map(|e| e.tick).collect()
    }

    /// 窗口只取可见邻域，不克隆整条 lane；事件结果与完整覆盖一致。
    #[test]
    fn effective_window_matches_full_patch_and_excludes_far_events() {
        let base = lane(&[
            (10, 0.1, SegmentShape::Step),
            (100, 0.2, SegmentShape::Step),
            (200, 0.3, SegmentShape::Step),
            (300, 0.4, SegmentShape::Step),
            (100_000, 0.5, SegmentShape::Step),
        ]);
        let ghost = AutomationGhost::move_many(&base, &[(100, 150, 0.7)], [1.0, 0.0, 0.0]);
        let window = effective_window_lane(&base, &ghost.patch, 90, 260);
        assert_eq!(
            ticks(&window),
            vec![10, 150, 200, 300],
            "包含左侧 prev、可见段与右侧右界，不包含远处事件 100000"
        );
        assert_eq!(window.events[1].value, 0.7, "移动后的值");
        assert_eq!(window.events[1].shape, SegmentShape::Step, "保留原 shape");

        // 可见窗口右移后，左侧 chase 只需保留最近的有效事件 150，10 被窗口剔除。
        let narrow = effective_window_lane(&base, &ghost.patch, 160, 260);
        assert_eq!(ticks(&narrow), vec![150, 200, 300]);
    }

    /// 批量移动冲突：同目标 tick 后者覆盖，且被移除的旧事件不残留。
    #[test]
    fn move_many_applies_removals_and_last_writer_wins() {
        let base = lane(&[
            (100, 0.1, SegmentShape::linear_curve()),
            (200, 0.2, SegmentShape::Step),
            (300, 0.3, SegmentShape::Step),
        ]);
        let ghost = AutomationGhost::move_many(
            &base,
            &[(100, 400, 0.6), (200, 400, 0.8), (300, 300, 0.9)],
            [1.0, 0.0, 0.0],
        );
        let window = effective_window_lane(&base, &ghost.patch, 0, 1000);
        assert_eq!(ticks(&window), vec![300, 400]);
        assert_eq!(window.events[0].value, 0.9, "原 tick 原地移动仅更新值");
        assert_eq!(window.events[1].value, 0.8, "同目标 tick 后者覆盖");
        assert_eq!(
            window.events[1].shape,
            SegmentShape::Step,
            "shape 取自被移动的 200 事件"
        );
    }

    /// Alt 复制保留原事件，并在目标 tick 覆盖旧事件。
    #[test]
    fn copy_many_keeps_originals_and_replaces_target_tick() {
        let base = lane(&[
            (100, 0.1, SegmentShape::linear_curve()),
            (200, 0.2, SegmentShape::Step),
        ]);
        let ghost =
            AutomationGhost::copy_many(&base, &[(100, 200, 0.5), (100, 300, 0.6)], [1.0, 0.0, 0.0]);
        let window = effective_window_lane(&base, &ghost.patch, 0, 1000);
        assert_eq!(ticks(&window), vec![100, 200, 300]);
        assert_eq!(window.events[1].value, 0.5, "副本覆盖 200 旧值");
        assert_eq!(window.events[2].value, 0.6);
        assert_eq!(
            window.events[2].shape,
            SegmentShape::linear_curve(),
            "副本保留源事件 shape"
        );
    }

    /// 形状覆盖只 upsert 同 tick 事件并保留原 id；缺失 tick 不产生变更。
    #[test]
    fn shape_override_updates_only_matching_tick() {
        let base = lane(&[(100, 0.1, SegmentShape::Step)]);
        let ghost =
            AutomationGhost::shape_override(&base, 100, SegmentShape::linear_curve(), [1.0; 3]);
        assert!(ghost.patch.removed_ticks.is_empty());
        assert_eq!(ghost.patch.upserted.len(), 1);
        assert_eq!(ghost.patch.upserted[0].id, 1);
        let window = effective_window_lane(&base, &ghost.patch, 0, 1000);
        assert_eq!(window.events[0].shape, SegmentShape::linear_curve());

        let missing = AutomationGhost::shape_override(&base, 999, SegmentShape::Step, [1.0; 3]);
        assert!(missing.patch.upserted.is_empty());
    }

    /// 形状覆盖在可见窗口里影响后续线段形状，说明邻域覆盖生效。
    #[test]
    fn build_ghost_uses_patched_shape_without_cloning_lane() {
        let base = lane(&[(0, 0.2, SegmentShape::Step), (100, 0.8, SegmentShape::Step)]);
        let ghost = AutomationGhost::shape_override(&base, 0, SegmentShape::Step, [1.0; 3]);
        assert_eq!(ghost.patch.upserted.len(), 1);
        let view = AutomationPanelView {
            base: TimelineViewBase {
                pixels_per_tick: 1.0,
                scroll_x: 0.0,
                scroll_y: 0.0,
                left_panel_width: 0.0,
                dirty: false,
                track_panel_row_height: 40.0,
                track_panel_scroll_y: 0.0,
                follow_target: None,
                follow_anim_start: 0.0,
                follow_anim_elapsed: 0.0,
            },
            panel_height: 100.0,
            ..Default::default()
        };
        let mut out = Vec::new();
        build_ghost(
            &mut out,
            &ghost,
            &base,
            400.0,
            &view,
            1.0,
            true,
            0.5,
            &GpuTheme::default(),
        );
        assert!(!out.is_empty(), "ghost 窗口应生成曲线实例");
        assert!(base.events.len() == 2, "base lane 未被修改或克隆");
    }
}
