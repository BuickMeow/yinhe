use super::super::constants::ANCHOR_HIT_PX;
use super::hover::{ControlPointHit, CtrlEnd};
use eframe::egui;
use yinhe_types::{AutomationLane, AutomationPanelView, SegmentShape};

pub(crate) use yinhe_types::LineInsertion;

/// 计算在 `tick` 的线段上插点的结果（共享规则在 `AutomationLane::line_insertion`）。
pub(crate) fn line_insertion(lane: &AutomationLane, tick: u32) -> Option<LineInsertion> {
    lane.line_insertion(tick)
}

/// 兼容辅助：返回 tick 处插值 value 与可继承形状（左事件 shape）。
#[cfg(test)]
pub(crate) fn line_value_and_shape(
    lane: &AutomationLane,
    tick: u32,
) -> Option<(f32, SegmentShape)> {
    let ins = line_insertion(lane, tick)?;
    Some((ins.value, ins.left_shape))
}

/// 检测鼠标是否悬停在两个锚点之间的线段上。
///
/// 如果鼠标位置在插值线附近（阈值 8 像素），返回 `true`。
#[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
pub(crate) fn hit_line_on_lane(
    lane: &AutomationLane,
    tick: u32,
    value: f32,
    _ppu: f64,
    _scroll_x: f64,
    _grid_min_x: f32,
    _panel_min_y: f32,
    panel: &AutomationPanelView,
    max_val: f32,
) -> bool {
    // 找 bracket tick 的两个事件
    let idx = lane.events.partition_point(|e| e.tick <= tick);
    if idx == 0 || idx >= lane.events.len() {
        return false; // 左侧无事件或右侧无事件
    }
    let left = &lane.events[idx - 1];
    let right = &lane.events[idx];

    // 计算插值值
    let t = if right.tick == left.tick {
        0.0
    } else {
        (tick - left.tick) as f32 / (right.tick - left.tick) as f32
    };
    let interp = left.shape.interpolate(t);
    let interp_value = left.value + interp * (right.value - left.value);

    // 转换为像素坐标并检查距离
    let interp_y = panel.value_to_y(interp_value, max_val);
    let mouse_y = panel.value_to_y(value, max_val);
    (interp_y - mouse_y).abs() <= 8.0
}
/// 检测鼠标是否悬停在 Curve 段的两个空心圆控制点之一上。
///
/// 遍历所有 Curve 段（非直线），计算两个控制点屏幕位置（偏移量 *4 放大，
/// P1 相对 P0、P2 相对 P3），返回最近控制点所属段的前驱事件 tick + 端别 +
/// 该段的 4 个 ctrl 值 + 控制点像素位置。
#[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
pub(crate) fn hit_control_point_on_lane(
    lane: &AutomationLane,
    mouse: egui::Pos2,
    ppu: f64,
    scroll_x: f64,
    grid_area: egui::Rect,
    panel_rect: egui::Rect,
    panel: &AutomationPanelView,
    max_val: f32,
) -> Option<ControlPointHit> {
    let x_offset = f64::from(grid_area.min.x) - scroll_x;
    let hit_sq = ANCHOR_HIT_PX * ANCHOR_HIT_PX;
    let mut best: Option<ControlPointHit> = None;
    if lane.events.len() < 2 {
        return None;
    }
    // 控制点 x 始终落在所在段两端 tick 的像素跨度内（P1.x∈[0,0.25]、
    // P2.x∈[-0.25,0]），只需检查水平窗口相交的相邻事件段；事件按 tick
    // 升序，用像素单调性二分定位候选段，避免遍历整条 lane。
    let px = |tick: u32| (x_offset + f64::from(tick) * ppu) as f32;
    let lo_x = mouse.x - ANCHOR_HIT_PX;
    let hi_x = mouse.x + ANCHOR_HIT_PX;
    let first_i = lane.events.partition_point(|e| px(e.tick) < lo_x).max(1);
    let last_i = lane
        .events
        .partition_point(|e| px(e.tick) <= hi_x)
        .min(lane.events.len() - 1);
    if first_i > last_i {
        return None;
    }
    for i in first_i..=last_i {
        let prev = &lane.events[i - 1];
        let cur = &lane.events[i];
        let SegmentShape::Curve { x1, y1, x2, y2 } = prev.shape else {
            continue;
        };
        if prev.shape.is_linear() {
            continue;
        }

        let px0 = (x_offset + f64::from(prev.tick) * ppu) as f32;
        let py0 = panel_rect.min.y + panel.value_to_y(prev.value, max_val);
        let px3 = (x_offset + f64::from(cur.tick) * ppu) as f32;
        let py3 = panel_rect.min.y + panel.value_to_y(cur.value, max_val);

        // 两个控制点屏幕坐标（偏移量 *4：P1 相对 P0，P2 相对 P3）
        let c1x = px0 + (px3 - px0) * x1 * 4.0;
        let c1y = py0 + (py3 - py0) * y1 * 4.0;
        let c2x = px3 + (px3 - px0) * x2 * 4.0;
        let c2y = py3 + (py3 - py0) * y2 * 4.0;

        // 分别检测两个控制点
        let d1 = (c1x - mouse.x).powi(2) + (c1y - mouse.y).powi(2);
        let d2 = (c2x - mouse.x).powi(2) + (c2y - mouse.y).powi(2);
        if d1 <= hit_sq && best.as_ref().map(|b| d1 < b.dist_sq).unwrap_or(true) {
            best = Some(ControlPointHit {
                prev_tick: prev.tick,
                which: CtrlEnd::Out,
                x1,
                y1,
                x2,
                y2,
                pos: egui::pos2(c1x, c1y),
                dist_sq: d1,
            });
        }
        if d2 <= hit_sq && best.as_ref().map(|b| d2 < b.dist_sq).unwrap_or(true) {
            best = Some(ControlPointHit {
                prev_tick: prev.tick,
                which: CtrlEnd::In,
                x1,
                y1,
                x2,
                y2,
                pos: egui::pos2(c2x, c2y),
                dist_sq: d2,
            });
        }
    }
    best
}
/// 从鼠标屏幕位置反推 Curve 段某一端控制点的偏移量 `(x, y) ∈ [-0.5, 0.5]`。
///
/// 偏移量参数化（内部 *4 放大）：
/// - `Out`（P1）：相对 P0，`offset = (mouse - P0) / (P3 - P0) / 4`
/// - `In`（P2）：相对 P3，`offset = (mouse - P3) / (P3 - P0) / 4`
///
/// 段水平或竖直时（dx/dy ≈ 0），对应分量为 0（与直线控制点对齐）。
/// 返回 `None` 表示 `prev_tick` 不存在或没有下一个事件。
#[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
pub(crate) fn compute_ctrl_from_mouse(
    lane: &AutomationLane,
    prev_tick: u32,
    which: CtrlEnd,
    mouse: egui::Pos2,
    ppu: f64,
    scroll_x: f64,
    grid_area: egui::Rect,
    panel_rect: egui::Rect,
    panel: &AutomationPanelView,
    max_val: f32,
) -> Option<(f32, f32)> {
    let prev_idx = lane.events.iter().position(|e| e.tick == prev_tick)?;
    let prev = &lane.events[prev_idx];
    let next = lane.events.get(prev_idx + 1)?;
    let x_offset = f64::from(grid_area.min.x) - scroll_x;
    let px0 = (x_offset + f64::from(prev.tick) * ppu) as f32;
    let py0 = panel_rect.min.y + panel.value_to_y(prev.value, max_val);
    let px3 = (x_offset + f64::from(next.tick) * ppu) as f32;
    let py3 = panel_rect.min.y + panel.value_to_y(next.value, max_val);
    let dx = px3 - px0;
    let dy = py3 - py0;
    // 参考点：Out 用 P0，In 用 P3
    let (rx, ry) = match which {
        CtrlEnd::Out => (px0, py0),
        CtrlEnd::In => (px3, py3),
    };
    // offset = (mouse - ref) / seg / 4。
    // x 方向 clamp 到 CSS 单调区间：P1.x ∈ [0,1] → x1 ∈ [0, 0.25]；
    // P2.x ∈ [0,1] → x2 ∈ [-0.25, 0]。保证 x(u) 单调，渲染=音频=命中三者一致。
    let x_range = match which {
        CtrlEnd::Out => (0.0, 0.25),
        CtrlEnd::In => (-0.25, 0.0),
    };
    let new_x = if dx.abs() < 1e-3 {
        0.0
    } else {
        ((mouse.x - rx) / dx / 4.0).clamp(x_range.0, x_range.1)
    };
    // y 方向不限单调（automation 值可任意变化），clamp 到 [-0.5, 0.5]
    let new_y = if dy.abs() < 1e-3 {
        0.0
    } else {
        ((mouse.y - ry) / dy / 4.0).clamp(-0.5, 0.5)
    };
    Some((new_x, new_y))
}

/// 把拖拽出的控制点 (x, y) 按端别合并进 `prev_tick` 事件的 shape。
/// 释放提交与 ghost 预览共用，保证两者生成的 shape 完全一致。
pub(crate) fn merge_ctrl_shape(
    lane: &AutomationLane,
    prev_tick: u32,
    which: CtrlEnd,
    new_ctrl: (f32, f32),
) -> SegmentShape {
    lane.events
        .iter()
        .find(|e| e.tick == prev_tick)
        .map(|e| match e.shape {
            SegmentShape::Curve { x1, y1, x2, y2 } => match which {
                CtrlEnd::Out => SegmentShape::Curve {
                    x1: new_ctrl.0,
                    y1: new_ctrl.1,
                    x2,
                    y2,
                },
                CtrlEnd::In => SegmentShape::Curve {
                    x1,
                    y1,
                    x2: new_ctrl.0,
                    y2: new_ctrl.1,
                },
            },
            SegmentShape::Step => SegmentShape::Step,
        })
        .unwrap_or(SegmentShape::Step)
}

#[cfg(test)]
mod tests {
    use super::*;
    use yinhe_types::{AutomationEvent, AutomationLane, AutomationTarget};

    fn lane(shape: SegmentShape) -> AutomationLane {
        AutomationLane {
            target: AutomationTarget::CC { controller: 7 },
            track: 0,
            events: vec![
                AutomationEvent {
                    id: 1,
                    tick: 0,
                    value: 0.25,
                    shape,
                },
                AutomationEvent {
                    id: 2,
                    tick: 100,
                    value: 0.75,
                    shape: SegmentShape::Step,
                },
            ],
        }
    }

    #[test]
    fn curve_insertion_returns_set_shape_and_add_preserving_curve() {
        use super::super::push_line_insertion;
        use yinhe_types::{AutomationEdit, AutomationTarget};
        let target = AutomationTarget::CC { controller: 7 };
        let mut lane = lane(SegmentShape::from_css_bezier(0.42, 0.0, 0.58, 1.0));
        lane.target = target.clone();
        let mut edits = Vec::new();
        let v =
            push_line_insertion(&mut edits, Some(3), 1, &target, &lane, 30).expect("应命中线段");
        assert_eq!(edits.len(), 2, "Curve 插点需要改左段形状并新增右段");
        match &edits[0] {
            AutomationEdit::SetShape {
                tick,
                shape,
                lane_idx,
                ..
            } => {
                assert_eq!(*tick, 0);
                assert_eq!(*lane_idx, 3);
                assert_ne!(*shape, SegmentShape::Step);
            }
            other => panic!("第一条应为 SetShape，实际 {other:?}"),
        }
        match &edits[1] {
            AutomationEdit::Add {
                tick, value, shape, ..
            } => {
                assert_eq!(*tick, 30);
                assert!((*value - v).abs() < 1e-6);
                assert!(*shape != SegmentShape::Step);
            }
            other => panic!("第二条应为 Add，实际 {other:?}"),
        }
    }

    /// 密集事件（每个 LOD 桶多事件）下，插点/命中仍按原始模型事件精确计算，
    /// 不受渲染摘要的桶中心/包络影响。
    #[test]
    fn dense_lane_insertion_uses_exact_model_value() {
        let events: Vec<AutomationEvent> = (0..=10u32)
            .map(|i| AutomationEvent {
                id: i + 1,
                tick: 100 + i * 2,
                value: 20.0 + i as f32 * 5.0,
                shape: SegmentShape::linear_curve(),
            })
            .collect();
        let target = AutomationTarget::Tempo;
        let lane = AutomationLane {
            target,
            track: 0,
            events,
        };
        // tick=103 位于原始事件 102(值 25) 与 104(值 30) 之间，线性插值 = 27.5。
        let (value, shape) = line_value_and_shape(&lane, 103).expect("应命中模型线段");
        assert!((value - 27.5).abs() < 1e-5, "实际 {value}");
        assert!(shape.is_linear());
        let insertion = line_insertion(&lane, 103).expect("应能插点");
        assert_eq!(insertion.prev_tick, 102);
        assert!((insertion.value - 27.5).abs() < 1e-5);
        assert!(insertion.left_shape.is_linear());
    }

    #[test]
    fn line_insertion_inherits_shape_and_evaluates_value() {
        let step = lane(SegmentShape::Step);
        let (v, shape) = line_value_and_shape(&step, 50).unwrap();
        assert!((v - 0.25).abs() < 1e-6, "Step 段中间保持左值");
        assert_eq!(shape, SegmentShape::Step);

        let linear = lane(SegmentShape::linear_curve());
        let (v, shape) = line_value_and_shape(&linear, 50).unwrap();
        assert!((v - 0.5).abs() < 1e-6, "直线段中间取线性插值");
        assert!(shape.is_linear());
    }

    #[test]
    fn control_point_hit_skips_non_crossing_segments_and_handles_span() {
        use yinhe_types::AutomationPanelView;
        let panel = AutomationPanelView {
            panel_height: 100.0,
            value_zoom: 1.0,
            ..Default::default()
        };
        let grid = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1200.0, 100.0));
        let panel_rect = grid;
        let curve = SegmentShape::Curve {
            x1: 0.1,
            y1: 0.05,
            x2: -0.1,
            y2: -0.05,
        };
        // 单事件无段可命中。
        let one = AutomationLane {
            target: AutomationTarget::CC { controller: 7 },
            track: 0,
            events: vec![AutomationEvent {
                id: 1,
                tick: 0,
                value: 0.25,
                shape: curve,
            }],
        };
        assert!(
            hit_control_point_on_lane(
                &one,
                egui::pos2(40.0, 65.0),
                1.0,
                0.0,
                grid,
                panel_rect,
                &panel,
                1.0,
            )
            .is_none(),
            "单事件 lane 无控制点"
        );

        // 第一段 0..100 的 Out 控制点在 (40,65)，后面远端段不参与。
        let lane = AutomationLane {
            target: AutomationTarget::CC { controller: 7 },
            track: 0,
            events: vec![
                AutomationEvent {
                    id: 1,
                    tick: 0,
                    value: 0.25,
                    shape: curve,
                },
                AutomationEvent {
                    id: 2,
                    tick: 100,
                    value: 0.75,
                    shape: SegmentShape::Step,
                },
                AutomationEvent {
                    id: 3,
                    tick: 10_000,
                    value: 0.5,
                    shape: curve,
                },
            ],
        };
        let hit = hit_control_point_on_lane(
            &lane,
            egui::pos2(40.0, 65.0),
            1.0,
            0.0,
            grid,
            panel_rect,
            &panel,
            1.0,
        )
        .expect("应命中第一段 Out 控制点");
        assert_eq!(hit.prev_tick, 0);
        assert_eq!(hit.which, CtrlEnd::Out);

        // 跨越整个可见窗口的长段（端点都在鼠标窗口外）仍要命中：
        // x1=0.25 → P1 与 P3 同 x = 100000；鼠标贴近该点。
        let span_curve = SegmentShape::Curve {
            x1: 0.25,
            y1: 0.0,
            x2: -0.25,
            y2: 0.0,
        };
        let span = AutomationLane {
            target: AutomationTarget::CC { controller: 7 },
            track: 0,
            events: vec![
                AutomationEvent {
                    id: 1,
                    tick: 0,
                    value: 0.25,
                    shape: span_curve,
                },
                AutomationEvent {
                    id: 2,
                    tick: 100_000,
                    value: 0.75,
                    shape: SegmentShape::Step,
                },
            ],
        };
        let hit = hit_control_point_on_lane(
            &span,
            egui::pos2(100_000.0, 75.0),
            1.0,
            0.0,
            grid,
            panel_rect,
            &panel,
            1.0,
        )
        .expect("跨窗口长段也应参与控制点命中");
        assert_eq!(hit.prev_tick, 0);
        assert_eq!(hit.which, CtrlEnd::Out);
    }
}
