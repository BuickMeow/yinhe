use crate::piano_view::automation_panel::constants::HOVER_DELAY;

use super::InteractionCtx;
use super::drag::AutoDrag;
use super::drag::{curve_drag_shape, segment_drag_values};
use super::hit_test::{compute_ctrl_from_mouse, merge_ctrl_shape};
use super::hover::{CtrlEnd, HoverTooltip};
use yinhe_types::SegmentShape;
use yinhe_wgpu::{AutomationGhost, build_lane_multi_copy, build_lane_multi_move};

pub(crate) fn compute_ghost(ctx: &mut InteractionCtx<'_>) -> Option<AutomationGhost> {
    let drag_now = ctx.egui_ctx.data(|d| d.get_temp::<AutoDrag>(ctx.drag_id));
    let (p, cur_tick, cur_value) = ctx.mouse_info?;
    let drag = drag_now?;
    match drag {
        AutoDrag::MoveAnchor {
            old_tick,
            start_tick: _,
            start_value: _,
        } => ctx.lane.map(|l| {
            let override_lane = yinhe_wgpu::build_lane_override(l, old_tick, cur_tick, cur_value);
            AutomationGhost::Move {
                lane: override_lane,
                color: ctx.track_color,
            }
        }),
        AutoDrag::DragControlPoint {
            prev_tick, which, ..
        } => ctx.lane.and_then(|l| {
            let new_ctrl = compute_ctrl_from_mouse(
                l,
                prev_tick,
                which,
                p,
                ctx.ppu,
                ctx.scroll_x,
                ctx.grid_area,
                ctx.panel_rect,
                ctx.panel,
                ctx.max_val,
            )?;
            let new_shape = merge_ctrl_shape(l, prev_tick, which, new_ctrl);
            let override_lane = yinhe_wgpu::build_lane_shape_override(l, prev_tick, new_shape);
            Some(AutomationGhost::Move {
                lane: override_lane,
                color: ctx.track_color,
            })
        }),
        AutoDrag::MoveAnchors {
            start_tick,
            start_value,
            alt,
            ..
        } => {
            let d_tick = cur_tick as i64 - start_tick as i64;
            let vertical_now = matches!(
                ctx.active_tool,
                crate::widgets::tools_panel::Tool::SelectVertical
            ) || ctx
                .panel
                .anchor_sel_rects
                .iter()
                .any(|r| r.value_range.is_none());
            let d_value = if vertical_now {
                0.0
            } else {
                cur_value - start_value
            };
            ctx.egui_ctx
                .data_mut(|d| d.insert_temp(ctx.move_offset_id, (d_tick, d_value)));
            if d_tick == 0 && d_value.abs() <= 1e-6 {
                return None;
            }
            ctx.lane.and_then(|l| {
                // 与松手提交同一套成员判定：选区既有“成员位图”形态（复制/粘贴、
                // 全选等）也有纯选框形态，只看 anchor_sel_rects 会漏掉位图选区，
                // 导致拖动时看不到 ghost。
                if ctx.panel.anchor_sel_rects.is_empty() && ctx.panel.anchor_members.is_none() {
                    return None;
                }
                let moves: Vec<(u32, u32, f32)> = l
                    .events
                    .iter()
                    .filter_map(|e| {
                        if !ctx.panel.accepts_anchor(e) {
                            return None;
                        }
                        let new_tick = (e.tick as i64 + d_tick).max(0) as u32;
                        let new_value = (e.value + d_value).clamp(0.0, ctx.value_cap);
                        Some((e.tick, new_tick, new_value))
                    })
                    .collect();
                if moves.is_empty() {
                    return None;
                }
                let override_lane = if alt {
                    build_lane_multi_copy(l, &moves)
                } else {
                    build_lane_multi_move(l, &moves)
                };
                Some(AutomationGhost::Move {
                    lane: override_lane,
                    color: ctx.track_color,
                })
            })
        }
        AutoDrag::DragSegment {
            left_tick,
            right_tick,
            start_mouse_value,
            left_value,
            right_value,
            step,
        } => {
            let delta = cur_value - start_mouse_value;
            if delta.abs() <= 1e-6 {
                return None;
            }
            let (nl, nr) = segment_drag_values(
                start_mouse_value,
                cur_value,
                left_value,
                right_value,
                step,
                ctx.value_cap,
            );
            if (nl - left_value).abs() <= 1e-6 && (nr - right_value).abs() <= 1e-6 {
                return None;
            }
            let mut moves = vec![(left_tick, left_tick, nl)];
            if !step {
                moves.push((right_tick, right_tick, nr));
            }
            ctx.lane.map(|l| AutomationGhost::Move {
                lane: build_lane_multi_move(l, &moves),
                color: ctx.track_color,
            })
        }
        AutoDrag::CurveSegment { prev_tick, start_y } => ctx.lane.and_then(|l| {
            let idx = l.events.iter().position(|e| e.tick == prev_tick)?;
            let next = l.events.get(idx + 1)?;
            let prev = &l.events[idx];
            let shape = curve_drag_shape(
                prev.shape,
                start_y,
                p.y,
                ctx.panel_rect.height(),
                ctx.max_val,
                prev.value,
                next.value,
            );
            if (start_y - p.y).abs() <= 1.0 || shape == prev.shape {
                return None;
            }
            Some(AutomationGhost::Move {
                lane: yinhe_wgpu::build_lane_shape_override(l, prev_tick, shape),
                color: ctx.track_color,
            })
        }),
        AutoDrag::MarqueeSelect { .. } | AutoDrag::EraserMarquee { .. } => None,
    }
}

pub(crate) fn compute_drag_info(ctx: &InteractionCtx<'_>, has_ghost: bool) -> Option<HoverTooltip> {
    if !has_ghost {
        return None;
    }
    let drag_now = ctx.egui_ctx.data(|d| d.get_temp::<AutoDrag>(ctx.drag_id));
    match drag_now {
        Some(AutoDrag::DragControlPoint {
            prev_tick, which, ..
        }) => ctx.lane.and_then(|l| {
            let (p, _, _) = ctx.mouse_info?;
            let new_ctrl = compute_ctrl_from_mouse(
                l,
                prev_tick,
                which,
                p,
                ctx.ppu,
                ctx.scroll_x,
                ctx.grid_area,
                ctx.panel_rect,
                ctx.panel,
                ctx.max_val,
            )?;
            let (x1, y1, x2, y2) =
                l.events
                    .iter()
                    .find(|e| e.tick == prev_tick)
                    .map(|e| match e.shape {
                        SegmentShape::Curve { x1, y1, x2, y2 } => (x1, y1, x2, y2),
                        SegmentShape::Step => (0.0, 0.0, 0.0, 0.0),
                    })?;
            let (x1, y1, x2, y2) = match which {
                CtrlEnd::Out => (new_ctrl.0, new_ctrl.1, x2, y2),
                CtrlEnd::In => (x1, y1, new_ctrl.0, new_ctrl.1),
            };
            Some(HoverTooltip::ControlPoint {
                x1,
                y1,
                x2,
                y2,
                pos: p,
            })
        }),
        _ => ctx.mouse_info.map(|(p, tick, value)| HoverTooltip::Anchor {
            tick,
            value,
            pos: p,
        }),
    }
}

pub(crate) fn compute_hover_info(
    ctx: &InteractionCtx<'_>,
    has_drag_info: bool,
) -> Option<HoverTooltip> {
    if has_drag_info || !ctx.in_grid {
        return None;
    }
    let hover_anchor_id = ctx.hover_anchor_id;
    let hover_ctrl_id = ctx.hover_ctrl_id;
    let now = ctx.egui_ctx.input(|i| i.time);
    if let Some((_, anchor_tick)) = ctx.hit_anchor {
        ctx.egui_ctx
            .data_mut(|d| d.remove::<(u32, f64)>(hover_ctrl_id));
        let prev: Option<(u32, f64)> = ctx
            .egui_ctx
            .data(|d| d.get_temp::<(u32, f64)>(hover_anchor_id));
        let entry = match prev {
            Some(e) if e.0 == anchor_tick => e,
            _ => {
                let new_entry = (anchor_tick, now);
                ctx.egui_ctx
                    .data_mut(|d| d.insert_temp(hover_anchor_id, new_entry));
                new_entry
            }
        };
        if now - entry.1 >= HOVER_DELAY {
            let anchor_value = ctx
                .lane
                .and_then(|l| l.events.iter().find(|e| e.tick == anchor_tick))
                .map(|e| e.value);
            if let Some(v) = anchor_value {
                let ax = (f64::from(ctx.grid_area.min.x) + f64::from(anchor_tick) * ctx.ppu
                    - ctx.scroll_x) as f32;
                let ay = ctx.panel_rect.min.y + ctx.panel.value_to_y(v, ctx.max_val);
                Some(HoverTooltip::Anchor {
                    tick: anchor_tick,
                    value: v,
                    pos: eframe::egui::pos2(ax, ay),
                })
            } else {
                None
            }
        } else {
            ctx.egui_ctx.request_repaint();
            None
        }
    } else if let Some(hit) = ctx.hit_ctrl {
        ctx.egui_ctx
            .data_mut(|d| d.remove::<(u32, f64)>(hover_anchor_id));
        let prev: Option<(u32, f64)> = ctx
            .egui_ctx
            .data(|d| d.get_temp::<(u32, f64)>(hover_ctrl_id));
        let entry = match prev {
            Some(e) if e.0 == hit.prev_tick => e,
            _ => {
                let new_entry = (hit.prev_tick, now);
                ctx.egui_ctx
                    .data_mut(|d| d.insert_temp(hover_ctrl_id, new_entry));
                new_entry
            }
        };
        if now - entry.1 >= HOVER_DELAY {
            Some(HoverTooltip::ControlPoint {
                x1: hit.x1,
                y1: hit.y1,
                x2: hit.x2,
                y2: hit.y2,
                pos: hit.pos,
            })
        } else {
            ctx.egui_ctx.request_repaint();
            None
        }
    } else {
        ctx.egui_ctx.data_mut(|d| {
            d.remove::<(u32, f64)>(hover_anchor_id);
            d.remove::<(u32, f64)>(hover_ctrl_id);
        });
        None
    }
}
