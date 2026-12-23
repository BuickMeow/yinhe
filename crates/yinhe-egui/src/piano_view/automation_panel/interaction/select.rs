use crate::piano_view::automation_panel::constants::MARQUEE_THRESHOLD;

use super::drag::{AutoDrag, commit_anchor_or_ctrl_release};
use super::hit_test::hit_line_on_lane;
use super::hover::CtrlEnd;
use super::push_line_insertion;
use super::selection::{SelOp, SelRectOp, union_anchor_sel_rect};
use super::{InteractionCtx, ToolResult};
use crate::widgets::tools_panel::Tool;
use eframe::egui;
use yinhe_types::{AnchorSelRect, SegmentShape};

pub(crate) fn handle_select(
    ctx: &mut InteractionCtx<'_>,
    edits: &mut Vec<yinhe_types::AutomationEdit>,
) -> ToolResult {
    let vertical = matches!(ctx.active_tool, Tool::SelectVertical);

    if ctx.pointer_double_clicked && ctx.in_grid {
        // 双击立即结束任何按下态残留拖拽，避免加点后线段仍粘在鼠标上。
        ctx.egui_ctx.data_mut(|d| {
            d.remove::<AutoDrag>(ctx.drag_id);
            d.remove::<(i64, f32)>(ctx.move_offset_id);
        });
        if let Some((_, tick)) = ctx.hit_anchor {
            if let Some(lidx) = ctx.lane_idx {
                edits.push(yinhe_types::AutomationEdit::Delete {
                    track_idx: ctx.track_idx,
                    lane_idx: lidx,
                    target: ctx.target.clone(),
                    tick,
                });
            }
        } else if ctx.hit_ctrl.is_none()
            && let Some((_, tick, mouse_value)) = ctx.mouse_info
        {
            let inserted = ctx
                .lane
                .filter(|l| {
                    hit_line_on_lane(
                        l,
                        tick,
                        mouse_value,
                        ctx.ppu,
                        ctx.scroll_x,
                        ctx.grid_area.min.x,
                        ctx.panel_rect.min.y,
                        ctx.panel,
                        ctx.max_val,
                    )
                })
                .and_then(|l| {
                    push_line_insertion(edits, ctx.lane_idx, ctx.track_idx, &ctx.target, l, tick)
                });
            if inserted.is_none() {
                edits.push(yinhe_types::AutomationEdit::Add {
                    track_idx: ctx.track_idx,
                    target: ctx.target.clone(),
                    tick,
                    value: mouse_value,
                    shape: ctx.target.default_shape(),
                });
            }
        }
        return ToolResult::Break(None);
    }

    if ctx.pointer_pressed && ctx.in_grid {
        if let Some((event_idx, tick)) = ctx.hit_anchor {
            let anchor_value = ctx
                .lane
                .and_then(|l| l.events.get(event_idx))
                .map(|e| e.value)
                .unwrap_or(0.0);
            // 成员态按 id 判定（比几何判定精确）；矩形态回退选框几何。
            let anchor_evt = ctx.lane.and_then(|l| l.events.get(event_idx));
            let anchor_in_sel = anchor_evt.is_some_and(|e| ctx.panel.accepts_anchor(e));
            let anchor_id = anchor_evt.map(|e| e.id).unwrap_or(0);
            if (ctx.cmd || ctx.shift) && anchor_id != 0 {
                // 身份选择：Cmd 切换成员、Shift 追加成员，不顺带框住中间锚点。
                ctx.sel_op = Some(if ctx.cmd {
                    SelOp::ToggleMember(anchor_id)
                } else {
                    SelOp::AddMember(anchor_id)
                });
            } else if ctx.cmd || ctx.shift {
                let point_rect = AnchorSelRect {
                    tick_start: tick as f64,
                    tick_end: tick as f64,
                    value_range: if vertical {
                        None
                    } else {
                        Some((anchor_value, anchor_value))
                    },
                    include_tick_end: true,
                };
                let final_rect = match ctx.panel.anchor_sel_rects.last().copied() {
                    Some(existing) => union_anchor_sel_rect(existing, point_rect),
                    None => point_rect,
                };
                ctx.sel_op = Some(SelOp::Set(SelRectOp::Set(final_rect)));
            } else {
                if !anchor_in_sel {
                    let point_rect = AnchorSelRect {
                        tick_start: tick as f64,
                        tick_end: tick as f64,
                        value_range: if vertical {
                            None
                        } else {
                            Some((anchor_value, anchor_value))
                        },
                        include_tick_end: true,
                    };
                    ctx.sel_op = Some(SelOp::Set(SelRectOp::Set(point_rect)));
                }
                if let Some((_, _, value)) = ctx.mouse_info {
                    ctx.egui_ctx.data_mut(|d| {
                        d.insert_temp(
                            ctx.drag_id,
                            AutoDrag::MoveAnchors {
                                start_tick: tick,
                                start_value: value,
                                alt: ctx.alt,
                            },
                        );
                    });
                }
            }
        } else if ctx.in_sel_rect && !ctx.panel.anchor_sel_rects.is_empty() {
            if let Some((_, tick, value)) = ctx.mouse_info {
                ctx.egui_ctx.data_mut(|d| {
                    d.insert_temp(
                        ctx.drag_id,
                        AutoDrag::MoveAnchors {
                            start_tick: tick,
                            start_value: value,
                            alt: ctx.alt,
                        },
                    );
                });
            }
        } else if let Some(hit) = ctx.hit_ctrl {
            let (start_x, start_y) = match hit.which {
                CtrlEnd::Out => (hit.x1, hit.y1),
                CtrlEnd::In => (hit.x2, hit.y2),
            };
            ctx.egui_ctx.data_mut(|d| {
                d.insert_temp(
                    ctx.drag_id,
                    AutoDrag::DragControlPoint {
                        prev_tick: hit.prev_tick,
                        which: hit.which,
                        start_x,
                        start_y,
                    },
                );
            });
        } else if !(ctx.cmd || ctx.shift)
            && let Some(l) = ctx.lane
            && let Some((p, tick, value)) = ctx.mouse_info
            && hit_line_on_lane(
                l,
                tick,
                value,
                ctx.ppu,
                ctx.scroll_x,
                ctx.grid_area.min.x,
                ctx.panel_rect.min.y,
                ctx.panel,
                ctx.max_val,
            )
        {
            // 单击线段不再立即插点：纵向拖动改整段数值，Alt+拖动改曲率；
            // 插点走双击线段（保持原形状）。
            let idx = l.events.partition_point(|e| e.tick <= tick);
            if idx > 0 && idx < l.events.len() {
                let left = &l.events[idx - 1];
                let right = &l.events[idx];
                let drag = if ctx.alt {
                    AutoDrag::CurveSegment {
                        prev_tick: left.tick,
                        start_y: p.y,
                    }
                } else {
                    AutoDrag::DragSegment {
                        left_tick: left.tick,
                        right_tick: right.tick,
                        start_mouse_value: value,
                        left_value: left.value,
                        right_value: right.value,
                        step: left.shape == SegmentShape::Step,
                    }
                };
                ctx.egui_ctx.data_mut(|d| d.insert_temp(ctx.drag_id, drag));
            }
        } else if let Some((p, _, _)) = ctx.mouse_info {
            if ctx.suppress_blank_marquee {
            } else {
                ctx.egui_ctx.data_mut(|d| {
                    d.insert_temp(ctx.drag_id, AutoDrag::MarqueeSelect { start_pos: p })
                });
                if !ctx.cmd && !ctx.shift {
                    ctx.sel_op = Some(SelOp::ClearNoteSelection);
                }
            }
        }
    }

    if let Some(AutoDrag::MarqueeSelect { start_pos, .. }) = ctx.drag_state
        && let Some(p) = ctx.pos
    {
        let dist = (p - start_pos).length();
        if dist >= MARQUEE_THRESHOLD {
            let rect = egui::Rect::from_min_max(
                egui::pos2(start_pos.x.min(p.x), ctx.grid_area.min.y),
                egui::pos2(start_pos.x.max(p.x), ctx.grid_area.max.y),
            )
            .intersect(ctx.grid_area);
            ctx.marquee_rect = Some(rect);
            if !ctx.cmd && !ctx.shift {
                ctx.sel_op = Some(SelOp::Set(SelRectOp::Keep));
            }
        }
    }

    if ctx.pointer_released {
        let drag = ctx.egui_ctx.data(|d| d.get_temp::<AutoDrag>(ctx.drag_id));
        ctx.egui_ctx.data_mut(|d| d.remove::<AutoDrag>(ctx.drag_id));
        ctx.egui_ctx
            .data_mut(|d| d.remove::<(i64, f32)>(ctx.move_offset_id));
        let mut release_ghost: Option<yinhe_wgpu::AutomationGhost> = None;
        match drag {
            Some(AutoDrag::MarqueeSelect { start_pos, .. }) => {
                let dist = ctx.pos.map(|p| (p - start_pos).length()).unwrap_or(0.0);
                if dist >= MARQUEE_THRESHOLD {
                    if let Some((p, _, _)) = ctx.mouse_info {
                        let min_x = start_pos.x.min(p.x);
                        let max_x = start_pos.x.max(p.x);
                        let tick_from_x = |x: f32| -> f64 {
                            ((f64::from(x - ctx.grid_area.min.x) + ctx.scroll_x) / ctx.ppu).max(0.0)
                        };
                        let new_rect = AnchorSelRect {
                            tick_start: tick_from_x(min_x),
                            tick_end: tick_from_x(max_x),
                            value_range: None,
                            include_tick_end: false,
                        };
                        if ctx.cmd || ctx.shift {
                            ctx.sel_op = Some(SelOp::Set(SelRectOp::Append(new_rect)));
                        } else {
                            ctx.sel_op = Some(SelOp::Set(SelRectOp::Set(new_rect)));
                        }
                    }
                } else if !ctx.cmd && !ctx.shift {
                    ctx.sel_op = Some(SelOp::Clear);
                }
            }
            Some(AutoDrag::MoveAnchors {
                start_tick,
                start_value,
                alt,
                ..
            }) => {
                if let Some((_, cur_tick, cur_value)) = ctx.mouse_info
                    && let Some(l) = ctx.lane
                    && let Some(lidx) = ctx.lane_idx
                    && (!ctx.panel.anchor_sel_rects.is_empty()
                        || ctx
                            .panel
                            .anchor_members
                            .as_ref()
                            .is_some_and(|b| !b.is_empty()))
                {
                    let d_tick = cur_tick as i64 - start_tick as i64;
                    let d_value = if vertical
                        || ctx
                            .panel
                            .anchor_sel_rects
                            .iter()
                            .any(|r| r.value_range.is_none())
                    {
                        0.0
                    } else {
                        cur_value - start_value
                    };
                    if d_tick != 0 || d_value.abs() > 1e-6 {
                        let moves: Vec<(u32, u32, f32)> = l
                            .events
                            .iter()
                            .filter_map(|e| {
                                // 成员态按 id 判定；矩形态回退选框几何。
                                if !ctx.panel.accepts_anchor(e) {
                                    return None;
                                }
                                let new_tick = (e.tick as i64 + d_tick).max(0) as u32;
                                let new_value = (e.value + d_value).clamp(0.0, ctx.value_cap);
                                Some((e.tick, new_tick, new_value))
                            })
                            .collect();
                        if !moves.is_empty() {
                            let ghost_lane = if alt {
                                yinhe_wgpu::build_lane_multi_copy(l, &moves)
                            } else {
                                yinhe_wgpu::build_lane_multi_move(l, &moves)
                            };
                            release_ghost = Some(yinhe_wgpu::AutomationGhost::Move {
                                lane: ghost_lane,
                                color: ctx.track_color,
                            });
                            if alt {
                                for &(tick, new_tick, new_value) in &moves {
                                    let shape = l
                                        .events
                                        .iter()
                                        .find(|e| e.tick == tick)
                                        .map(|e| e.shape)
                                        .unwrap_or(ctx.target.default_shape());
                                    edits.push(yinhe_types::AutomationEdit::Add {
                                        track_idx: ctx.track_idx,
                                        target: ctx.target.clone(),
                                        tick: new_tick,
                                        value: new_value,
                                        shape,
                                    });
                                }
                            } else {
                                edits.push(yinhe_types::AutomationEdit::MoveBatch {
                                    track_idx: ctx.track_idx,
                                    lane_idx: lidx,
                                    target: ctx.target.clone(),
                                    moves,
                                });
                            }
                            let new_rects: Vec<AnchorSelRect> = ctx
                                .panel
                                .anchor_sel_rects
                                .iter()
                                .map(|sel_rect| AnchorSelRect {
                                    tick_start: (sel_rect.tick_start + d_tick as f64).max(0.0),
                                    tick_end: (sel_rect.tick_end + d_tick as f64).max(0.0),
                                    value_range: sel_rect.value_range.map(|(vmin, vmax)| {
                                        (
                                            (vmin + d_value).clamp(0.0, ctx.value_cap),
                                            (vmax + d_value).clamp(0.0, ctx.value_cap),
                                        )
                                    }),
                                    include_tick_end: sel_rect.include_tick_end,
                                })
                                .collect();
                            ctx.sel_op = Some(SelOp::Set(if alt {
                                // Alt 复制：原件保留，选区在视觉上平移到副本；
                                // 副本 id 在 core 分配，这里退回矩形态重采样落点选框。
                                SelRectOp::ReplaceAllResetMembers(new_rects)
                            } else {
                                // 普通拖动：成员 id 不变，选区平移后仍只命中原成员。
                                SelRectOp::ReplaceAll(new_rects)
                            }));
                        }
                    }
                }
            }
            drag @ (Some(AutoDrag::MoveAnchor { .. })
            | Some(AutoDrag::DragControlPoint { .. })
            | Some(AutoDrag::DragSegment { .. })
            | Some(AutoDrag::CurveSegment { .. })) => {
                release_ghost = commit_anchor_or_ctrl_release(
                    drag,
                    ctx.lane,
                    ctx.lane_idx,
                    ctx.track_idx,
                    &ctx.target,
                    ctx.mouse_info,
                    ctx.ppu,
                    ctx.scroll_x,
                    ctx.grid_area,
                    ctx.panel_rect,
                    ctx.panel,
                    ctx.max_val,
                    ctx.value_cap,
                    edits,
                    ctx.track_color,
                );
            }
            _ => {}
        }
        return ToolResult::Break(release_ghost);
    }

    ToolResult::Continue
}
