use eframe::egui;
use yinhe_types::{AutomationLane, AutomationPanelView, AutomationTarget, SegmentShape};
use yinhe_wgpu::{
    AutomationGhost, build_lane_multi_move, build_lane_override, build_lane_shape_override,
};

use super::hit_test::{compute_ctrl_from_mouse, merge_ctrl_shape};
use super::hover::CtrlEnd;

/// 拖拽状态（ghost）。存在 egui data 中，跨帧保持。
#[derive(Clone, Copy, Debug)]
pub(crate) enum AutoDrag {
    /// Pencil 拖拽锚点：`old_tick` 是原始位置，`start_tick/start_value` 是按下时的锚点原始值
    /// （用于判断是否实际移动过，避免单击时产生空 Move）
    MoveAnchor {
        old_tick: u32,
        start_tick: u32,
        start_value: f32,
    },
    /// 拖拽 Curve 段的某个控制点。
    /// `prev_tick`：被拖段的前驱事件 tick（段的起点，shape 存于此事件）。
    /// `which`：拖的是 P1（Out）还是 P2（In）。
    /// `start`：按下时该控制点的归一化 (x, y) 位置，用于判断是否实际移动过。
    DragControlPoint {
        prev_tick: u32,
        which: CtrlEnd,
        start_x: f32,
        start_y: f32,
    },
    /// Select 工具拖拽多个选中锚点。`start_tick/start_value` 是按下时鼠标的 snapped 位置，
    /// 用于计算 delta。`alt` = Option 拖拽（复制而非移动）。
    MoveAnchors {
        start_tick: u32,
        start_value: f32,
        alt: bool,
    },
    /// 拖动线段整体改变数值（横向拖动不改，纵向拖动偏移两端值；Step 只改左值）。
    DragSegment {
        left_tick: u32,
        right_tick: u32,
        start_mouse_value: f32,
        left_value: f32,
        right_value: f32,
        step: bool,
    },
    /// Alt+拖动线段改变曲率：记录起点屏幕 y 与段起点 tick。
    CurveSegment { prev_tick: u32, start_y: f32 },
    /// Select 工具框选锚点。
    /// `start_pos`：按下时的屏幕位置，用于 3px 阈值判断 + 框选矩形计算。
    MarqueeSelect { start_pos: egui::Pos2 },
    /// Eraser 工具框选删除锚点（矩形内锚点在释放时删除）。
    EraserMarquee { start_pos: egui::Pos2 },
}

/// 线段纵向拖动后的两端值：两端按同一增量平移并夹在 `[0, cap]`；
/// Step 段只改左事件（保持值）。
pub(crate) fn segment_drag_values(
    start_mouse_value: f32,
    current_mouse_value: f32,
    left_value: f32,
    right_value: f32,
    step: bool,
    cap: f32,
) -> (f32, f32) {
    let delta = current_mouse_value - start_mouse_value;
    let new_left = (left_value + delta).clamp(0.0, cap);
    let new_right = if step {
        right_value
    } else {
        (right_value + delta).clamp(0.0, cap)
    };
    (new_left, new_right)
}

/// Alt 拖动线段生成的曲率形状：按纵向像素位移换算弯曲幅度。
pub(crate) fn curve_drag_shape(
    prev_shape: SegmentShape,
    start_y: f32,
    current_y: f32,
    panel_height: f32,
    max_val: f32,
    left_value: f32,
    right_value: f32,
) -> SegmentShape {
    let dy_up = start_y - current_y;
    let bump_value = dy_up / panel_height.max(1.0) * max_val.max(f32::EPSILON);
    let seg_delta = right_value - left_value;
    if seg_delta.abs() < 1e-4 {
        return prev_shape;
    }
    let k = (bump_value / (3.0 * seg_delta)).clamp(-0.45, 0.45);
    SegmentShape::Curve {
        x1: 0.105,
        y1: k,
        x2: -0.105,
        y2: k,
    }
}

/// Pencil 与 Select 工具共用的拖拽释放提交：单锚点移动（MoveAnchor）+ 控制点拖拽（DragControlPoint）。
/// 返回本帧需要显示的 ghost（防止松手瞬间旧曲线闪现）；无提交时返回 None。
/// Bug 10：Select 工具也要能像铅笔一样直接编辑锚点/控制点，提交逻辑与 Pencil 完全一致。
#[allow(clippy::too_many_arguments)]
pub(crate) fn commit_anchor_or_ctrl_release(
    drag: Option<AutoDrag>,
    lane: Option<&AutomationLane>,
    lane_idx: Option<usize>,
    track_idx: u16,
    target: &AutomationTarget,
    mouse_info: Option<(egui::Pos2, u32, f32)>,
    ppu: f64,
    scroll_x: f64,
    grid_area: egui::Rect,
    panel_rect: egui::Rect,
    panel: &AutomationPanelView,
    max_val: f32,
    value_cap: f32,
    edits: &mut Vec<yinhe_types::AutomationEdit>,
    track_color: [f32; 3],
) -> Option<AutomationGhost> {
    match drag {
        Some(AutoDrag::MoveAnchor {
            old_tick,
            start_tick,
            start_value,
        }) => {
            if let Some((_, new_tick, new_value)) = mouse_info {
                // 只有实际移动过才提交 Move（避免单击时锚点偏移到鼠标位置）
                if new_tick != start_tick || new_value != start_value {
                    if let Some(lidx) = lane_idx {
                        edits.push(yinhe_types::AutomationEdit::Move {
                            track_idx,
                            lane_idx: lidx,
                            target: target.clone(),
                            old_tick,
                            new_tick,
                            new_value,
                        });
                    }
                    // 构造 ghost 用于本帧渲染（防止松手瞬间旧线段闪现）
                    if let Some(l) = lane {
                        let override_lane = build_lane_override(l, old_tick, new_tick, new_value);
                        return Some(AutomationGhost::Move {
                            lane: override_lane,
                            color: track_color,
                        });
                    }
                }
            }
        }
        Some(AutoDrag::DragControlPoint {
            prev_tick,
            which,
            start_x,
            start_y,
        }) => {
            // 提交控制点拖拽：从鼠标位置反推新 (x, y)，并按端别合并到 shape
            if let Some(l) = lane
                && let Some((p, _, _)) = mouse_info
                && let Some(lidx) = lane_idx
                && let Some(new_ctrl) = compute_ctrl_from_mouse(
                    l, prev_tick, which, p, ppu, scroll_x, grid_area, panel_rect, panel, max_val,
                )
                && (new_ctrl.0 != start_x || new_ctrl.1 != start_y)
            {
                // 读取当前 shape，按端别更新对应分量
                let new_shape = merge_ctrl_shape(l, prev_tick, which, new_ctrl);
                edits.push(yinhe_types::AutomationEdit::SetShape {
                    track_idx,
                    lane_idx: lidx,
                    target: target.clone(),
                    tick: prev_tick,
                    shape: new_shape,
                });
                let override_lane = build_lane_shape_override(l, prev_tick, new_shape);
                return Some(AutomationGhost::Move {
                    lane: override_lane,
                    color: track_color,
                });
            }
        }
        Some(AutoDrag::DragSegment {
            left_tick,
            right_tick,
            start_mouse_value,
            left_value,
            right_value,
            step,
        }) => {
            if let Some((_, _, cur_value)) = mouse_info
                && (cur_value - start_mouse_value).abs() > 1e-6
                && let Some(lidx) = lane_idx
            {
                let (nl, nr) = segment_drag_values(
                    start_mouse_value,
                    cur_value,
                    left_value,
                    right_value,
                    step,
                    value_cap,
                );
                if (nl - left_value).abs() > 1e-6 || (nr - right_value).abs() > 1e-6 {
                    let mut moves: Vec<(u32, u32, f32)> = vec![(left_tick, left_tick, nl)];
                    if !step {
                        moves.push((right_tick, right_tick, nr));
                    }
                    edits.push(yinhe_types::AutomationEdit::MoveBatch {
                        track_idx,
                        lane_idx: lidx,
                        target: target.clone(),
                        moves: moves.clone(),
                    });
                    if let Some(l) = lane {
                        let override_lane = build_lane_multi_move(l, &moves);
                        return Some(AutomationGhost::Move {
                            lane: override_lane,
                            color: track_color,
                        });
                    }
                }
            }
        }
        Some(AutoDrag::CurveSegment { prev_tick, start_y }) => {
            if let Some((p, _, _)) = mouse_info
                && let Some(l) = lane
                && let Some(lidx) = lane_idx
                && let Some(idx) = l.events.iter().position(|e| e.tick == prev_tick)
                && let Some(next) = l.events.get(idx + 1)
            {
                let prev = &l.events[idx];
                let cur_shape = curve_drag_shape(
                    prev.shape,
                    start_y,
                    p.y,
                    panel_rect.height(),
                    max_val,
                    prev.value,
                    next.value,
                );
                let moved_px = (start_y - p.y).abs();
                if moved_px > 1.0 && cur_shape != prev.shape {
                    edits.push(yinhe_types::AutomationEdit::SetShape {
                        track_idx,
                        lane_idx: lidx,
                        target: target.clone(),
                        tick: prev_tick,
                        shape: cur_shape,
                    });
                    let override_lane = build_lane_shape_override(l, prev_tick, cur_shape);
                    return Some(AutomationGhost::Move {
                        lane: override_lane,
                        color: track_color,
                    });
                }
            }
        }
        _ => {}
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segment_drag_pan_translates_both_ends_and_clamps() {
        assert_eq!(
            segment_drag_values(0.2, 0.4, 0.3, 0.7, false, 1.0),
            (0.5, 0.9)
        );
        assert_eq!(
            segment_drag_values(0.2, 0.9, 0.8, 0.9, false, 1.0),
            (1.0, 1.0)
        );
        assert_eq!(
            segment_drag_values(0.5, 0.1, 0.2, 0.8, false, 1.0),
            (0.0, 0.4)
        );
    }

    #[test]
    fn step_segment_drag_only_moves_left_value() {
        assert_eq!(
            segment_drag_values(0.2, 0.5, 0.3, 0.7, true, 1.0),
            (0.6, 0.7)
        );
    }

    #[test]
    fn curve_drag_shape_reflects_vertical_motion_and_ignores_flat_segment() {
        let base = SegmentShape::linear_curve();
        let up = curve_drag_shape(base, 200.0, 150.0, 200.0, 1.0, 0.2, 0.6);
        let down = curve_drag_shape(base, 200.0, 250.0, 200.0, 1.0, 0.2, 0.6);
        assert_ne!(up, base);
        assert_ne!(up, down);
        assert_eq!(
            curve_drag_shape(base, 200.0, 150.0, 200.0, 1.0, 0.4, 0.4),
            base
        );
    }
}
