//! Automation panel mouse interaction logic (pencil tool, right-click).

mod double_click;
mod drag;
mod eraser;
mod ghost;
mod hit_test;
mod hover;
mod pencil;
mod select;
mod selection;

pub(crate) use drag::*;
pub(crate) use hit_test::*;
pub(crate) use hover::*;
pub(crate) use selection::*;

use super::constants::ANCHOR_HIT_PX;
use super::types::AutomationEditCtx;
use super::value::panel_max_val;
use crate::panel_state::{InfoContent, RightTab};
use crate::tool::Tool;
use eframe::egui;
use yinhe_types::{AutomationLane, AutomationPanelView, AutomationTarget, ChannelId};
use yinhe_wgpu::AutomationGhost;

pub(crate) enum ToolResult {
    Continue,
    Break(Option<AutomationGhost>),
}

pub(crate) struct InteractionCtx<'a> {
    pub grid_area: egui::Rect,
    pub panel_rect: egui::Rect,
    pub panel: &'a AutomationPanelView,
    pub target: AutomationTarget,
    pub lane: Option<&'a AutomationLane>,
    pub lane_idx: Option<usize>,
    pub track_idx: u16,
    pub active_tool: Tool,
    pub track_color: [f32; 3],
    pub max_val: f32,
    pub value_cap: f32,
    pub ppu: f64,
    pub scroll_x: f64,
    pub drag_id: egui::Id,
    pub move_offset_id: egui::Id,
    pub drag_state: Option<AutoDrag>,
    pub pointer_pressed: bool,
    pub pointer_released: bool,
    pub pointer_clicked: bool,
    pub pointer_double_clicked: bool,
    pub pointer_secondary_clicked: bool,
    pub mouse_info: Option<(egui::Pos2, u32, f32)>,
    pub pos: Option<egui::Pos2>,
    pub in_grid: bool,
    pub hit_anchor: Option<(usize, u32)>,
    pub hit_ctrl: Option<ControlPointHit>,
    pub suppress_blank_marquee: bool,
    pub cmd: bool,
    pub alt: bool,
    pub shift: bool,
    pub egui_ctx: egui::Context,
    pub marquee_rect: Option<egui::Rect>,
    pub sel_op: Option<SelOp>,
    pub in_sel_rect: bool,
    pub hover_anchor_id: egui::Id,
    pub hover_ctrl_id: egui::Id,
}

/// 在某条线段上插入锚点：写入所需 `SetShape`（仅 Curve 形状改变时）和 `Add`。
///
/// 返回新点 value（供调用方开始拖拽/放置 ghost）；不在两事件之间返回 `None`。
pub(crate) fn push_line_insertion(
    edits: &mut Vec<yinhe_types::AutomationEdit>,
    lane_idx: Option<usize>,
    track_idx: u16,
    target: &AutomationTarget,
    lane: &AutomationLane,
    tick: u32,
) -> Option<f32> {
    let ins = hit_test::line_insertion(lane, tick)?;
    if ins.left_shape != ins.prev_shape {
        let lane_idx = lane_idx?;
        edits.push(yinhe_types::AutomationEdit::SetShape {
            track_idx,
            lane_idx,
            target: target.clone(),
            tick: ins.prev_tick,
            shape: ins.left_shape,
        });
    }
    edits.push(yinhe_types::AutomationEdit::Add {
        track_idx,
        target: target.clone(),
        tick,
        value: ins.value,
        shape: ins.right_shape,
    });
    Some(ins.value)
}

/// 返回 `(edits, ghost, drag_info, hover_info, marquee, sel_op, blank_click_tick)`。
/// `blank_click_tick`：空白单击（无拖动、未命中锚点/控制点）的吸附 tick，
/// AR 用它移动播放光标（与点击非自动化区域一致）；PR 忽略。锚点点击不产生
/// 该输出，保证移动锚点等已有交互不受影响。
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(crate) fn handle_automation_interaction(
    ui: &mut egui::Ui,
    grid_area: egui::Rect,
    panel_rect: egui::Rect,
    panel: &AutomationPanelView,
    automation_lanes: &[AutomationLane],
    tempo_lane: Option<&AutomationLane>,
    track_idx: u16,
    node: Option<ChannelId>,
    ctx: &AutomationEditCtx<'_>,
    id_base: egui::Id,
    track_colors: &[[f32; 4]],
    info_content: &mut Option<InfoContent>,
    right_tab: &mut Option<RightTab>,
    suppress_blank_marquee: bool,
) -> (
    Vec<yinhe_types::AutomationEdit>,
    Option<AutomationGhost>,
    Option<HoverTooltip>,
    Option<HoverTooltip>,
    Option<egui::Rect>,
    Option<SelOp>,
    Option<u32>,
) {
    let mut edits = Vec::new();
    let target = panel.selected_target.clone();
    if target == AutomationTarget::Tempo && tempo_lane.is_none() {
        return (edits, None, None, None, None, None, None);
    }
    let max_val = match tempo_lane {
        Some(tl) => panel_max_val(panel, tl),
        // AR 非 Tempo 子行不传 tempo_lane：非 Tempo 值空间统一归一化 0..1。
        None => 1.0,
    };
    if max_val == 0.0 {
        return (edits, None, None, None, None, None, None);
    }
    let value_cap = if target == yinhe_types::AutomationTarget::Tempo {
        AutomationTarget::TEMPO_DISPLAY_MAX
    } else {
        max_val
    };

    let ppu = panel.base.pixels_per_tick;
    let scroll_x = panel.base.scroll_x;
    let drag_id = ui.scope_id().with("auto_drag").with(id_base);
    let move_offset_id = ui.scope_id().with("auto_move_offset").with(id_base);
    let track_color4 = track_colors
        .get(track_idx as usize)
        .copied()
        .unwrap_or([0.8, 0.8, 0.8, 1.0]);
    let track_color = [track_color4[0], track_color4[1], track_color4[2]];

    let drag_state = ui.ctx().data(|d| d.get_temp::<AutoDrag>(drag_id));
    if drag_state.is_some() && crate::escape::cancel_gesture_if_requested(ui.ctx(), true) {
        ui.ctx().data_mut(|d| {
            d.remove::<AutoDrag>(drag_id);
            d.remove::<(i64, f32)>(move_offset_id);
        });
        return (Vec::new(), None, None, None, None, None, None);
    }

    let pointer_hover_pos = ui.input(|i| i.pointer.hover_pos());
    let pointer_pressed = ui.input(|i| i.pointer.primary_pressed());
    let pointer_released = ui.input(|i| i.pointer.primary_released());
    let pointer_clicked = ui.input(|i| i.pointer.primary_clicked());
    let pointer_double_clicked = ui.input(|i| {
        i.pointer
            .button_double_clicked(egui::PointerButton::Primary)
    });
    let pointer_secondary_clicked =
        ui.input(|i| i.pointer.button_clicked(egui::PointerButton::Secondary));

    let pos = pointer_hover_pos;
    let mouse_info = pos.map(|p| {
        let x_in_grid = f64::from(p.x - grid_area.min.x);
        let raw_tick = ((x_in_grid + scroll_x) / ppu).max(0.0);
        let snapped_tick =
            crate::view_interaction::snap_tick(raw_tick, ctx.quantize, ctx.ppq, ctx.bar_line_data)
                .max(0.0) as u32;
        let y_in_panel = p.y - panel_rect.min.y;
        let value = panel.y_to_value(y_in_panel, max_val).clamp(0.0, value_cap);
        (p, snapped_tick, value)
    });

    let in_grid = pos.is_some_and(|p| grid_area.contains(p));

    let (lane_idx, lane): (Option<usize>, Option<&AutomationLane>) =
        if target == yinhe_types::AutomationTarget::Tempo {
            (Some(0), tempo_lane)
        } else {
            let idx = automation_lanes.iter().position(|l| l.target == target);
            (idx, idx.and_then(|i| automation_lanes.get(i)))
        };

    let hit_anchor = lane.and_then(|l| {
        let (p, snapped_tick, _) = mouse_info?;
        let events = &l.events;
        // 事件按 tick 升序：最近 tick 只在 snapped 前后两个邻点中，
        // 等距时保留原 min_by_key 的靠前（较小 tick）语义。
        let next = events.partition_point(|e| e.tick <= snapped_tick);
        let prev_tick = next.checked_sub(1).map(|i| events[i].tick);
        let next_tick = events.get(next).map(|e| e.tick);
        let target_tick = match (prev_tick, next_tick) {
            (Some(a), Some(b)) => {
                let da = i64::from(snapped_tick) - i64::from(a);
                let db = i64::from(b) - i64::from(snapped_tick);
                if da <= db { a } else { b }
            }
            (Some(t), None) | (None, Some(t)) => t,
            (None, None) => return None,
        };
        let idx = events.partition_point(|e| e.tick < target_tick);
        let e = events.get(idx)?;
        let ex = (f64::from(grid_area.min.x) + f64::from(e.tick) * ppu - scroll_x) as f32;
        let ey = panel_rect.min.y + panel.value_to_y(e.value, max_val);
        let dist = ((ex - p.x).powi(2) + (ey - p.y).powi(2)).sqrt();
        if dist <= ANCHOR_HIT_PX {
            Some((idx, e.tick))
        } else {
            None
        }
    });

    let hit_ctrl = if matches!(
        ctx.active_tool,
        Tool::Pencil | Tool::Select | Tool::SelectVertical
    ) && drag_state.is_none()
        && hit_anchor.is_none()
        && in_grid
    {
        lane.and_then(|l| {
            let (p, _, _) = mouse_info?;
            hit_control_point_on_lane(l, p, ppu, scroll_x, grid_area, panel_rect, panel, max_val)
        })
    } else {
        None
    };

    let egui_ctx = ui.ctx().clone();
    let (cmd, alt, shift) = egui_ctx.input(|i| {
        (
            i.modifiers.command || i.modifiers.ctrl,
            i.modifiers.alt,
            i.modifiers.shift,
        )
    });
    let in_sel_rect = panel.anchor_sel_rects.iter().any(|r| {
        let Some((_, tick, value)) = mouse_info else {
            return false;
        };
        r.contains(tick, value)
    });
    let hover_anchor_id = ui.scope_id().with("auto_hover_anchor").with(id_base);
    let hover_ctrl_id = ui.scope_id().with("auto_hover_ctrl").with(id_base);

    // 空白单击（无拖动、未命中锚点/控制点）→ 输出点击 tick（AR 移动播放光标用）。
    // 各工具在空白处的原有语义不受影响：Pencil 新建锚点、Select 清空锚点选框照旧。
    let blank_click_tick =
        if pointer_clicked && in_grid && hit_anchor.is_none() && hit_ctrl.is_none() {
            mouse_info.map(|(_, tick, _)| tick)
        } else {
            None
        };

    // 拖拽中/悬停光标
    if let Some(drag) = drag_state {
        match drag {
            AutoDrag::MoveAnchors { .. } => {
                egui_ctx.set_cursor_icon(egui::CursorIcon::Move);
            }
            AutoDrag::MarqueeSelect { .. } | AutoDrag::EraserMarquee { .. } => {}
            _ => {
                egui_ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
            }
        }
    } else if (hit_anchor.is_some() || hit_ctrl.is_some()) && in_grid {
        egui_ctx.set_cursor_icon(egui::CursorIcon::Grab);
    } else if matches!(ctx.active_tool, Tool::Select | Tool::SelectVertical)
        && hit_anchor.is_none()
        && in_grid
        && !panel.anchor_sel_rects.is_empty()
        && in_sel_rect
    {
        egui_ctx.set_cursor_icon(egui::CursorIcon::Move);
    }

    let mut ictx = InteractionCtx {
        grid_area,
        panel_rect,
        panel,
        target,
        lane,
        lane_idx,
        track_idx,
        active_tool: ctx.active_tool,
        track_color,
        max_val,
        value_cap,
        ppu,
        scroll_x,
        drag_id,
        move_offset_id,
        drag_state,
        pointer_pressed,
        pointer_released,
        pointer_clicked,
        pointer_double_clicked,
        pointer_secondary_clicked,
        mouse_info,
        pos,
        in_grid,
        hit_anchor,
        hit_ctrl,
        suppress_blank_marquee,
        cmd,
        alt,
        shift,
        egui_ctx: egui_ctx.clone(),
        marquee_rect: None,
        sel_op: None,
        in_sel_rect,
        hover_anchor_id,
        hover_ctrl_id,
    };

    match ictx.active_tool {
        Tool::Pencil => match pencil::handle_pencil(&mut ictx, &mut edits, info_content, right_tab)
        {
            ToolResult::Break(g) => {
                return (
                    edits,
                    g,
                    None,
                    None,
                    ictx.marquee_rect,
                    ictx.sel_op,
                    blank_click_tick,
                );
            }
            ToolResult::Continue => {}
        },
        Tool::Select | Tool::SelectVertical => match select::handle_select(&mut ictx, &mut edits) {
            ToolResult::Break(g) => {
                return (
                    edits,
                    g,
                    None,
                    None,
                    ictx.marquee_rect,
                    ictx.sel_op,
                    blank_click_tick,
                );
            }
            ToolResult::Continue => {}
        },
        Tool::Eraser => match eraser::handle_eraser(&mut ictx, &mut edits) {
            ToolResult::Break(g) => {
                return (
                    edits,
                    g,
                    None,
                    None,
                    ictx.marquee_rect,
                    ictx.sel_op,
                    blank_click_tick,
                );
            }
            ToolResult::Continue => {}
        },
        _ => {}
    }

    // 右键点击锚点 → 打开锚点编辑 popup（AR / AM 共用）。
    let mut anchor_requested = false;
    if ictx.pointer_secondary_clicked
        && ictx.in_grid
        && let Some((_, tick)) = ictx.hit_anchor
        && let Some(lidx) = ictx.lane_idx
        && let Some(l) = ictx.lane
        && l.events.iter().any(|e| e.tick == tick)
    {
        anchor_requested = true;
        let pos = ictx
            .pos
            .unwrap_or_else(|| egui::pos2(panel_rect.min.x, panel_rect.min.y));
        crate::anchor_popup::request(
            &egui_ctx,
            crate::anchor_popup::make_request(
                &egui_ctx,
                track_idx,
                lidx,
                node,
                ictx.target.clone(),
                tick,
                pos,
            ),
        );
    }
    // 右键点击线段 → 保持/直线/曲线形状菜单。
    if !anchor_requested
        && ictx.pointer_secondary_clicked
        && ictx.in_grid
        && ictx.hit_anchor.is_none()
        && ictx.hit_ctrl.is_none()
        && let Some(l) = ictx.lane
        && let Some(lidx) = ictx.lane_idx
        && let Some((_, tick, value)) = ictx.mouse_info
        && hit_line_on_lane(
            l,
            tick,
            value,
            ictx.ppu,
            ictx.scroll_x,
            ictx.grid_area.min.x,
            ictx.panel_rect.min.y,
            ictx.panel,
            ictx.max_val,
        )
    {
        let idx = l.events.partition_point(|e| e.tick <= tick);
        if idx > 0 && idx < l.events.len() {
            let pos = ictx
                .pos
                .unwrap_or_else(|| egui::pos2(panel_rect.min.x, panel_rect.min.y));
            crate::widgets::segment_popup::request(
                &egui_ctx,
                crate::widgets::segment_popup::SegmentPopupRequest {
                    doc_id: crate::context_menu_target::active_doc_identity(&egui_ctx).doc_id,
                    pos,
                    opened_frame: egui_ctx.cumulative_frame_nr(),
                    track_idx,
                    lane_idx: lidx,
                    target: ictx.target.clone(),
                    tick: l.events[idx - 1].tick,
                    insert_tick: tick,
                },
            );
        }
    }

    let ghost = ghost::compute_ghost(&mut ictx);
    let drag_info = ghost::compute_drag_info(&ictx, ghost.is_some());
    let hover_info = ghost::compute_hover_info(&ictx, drag_info.is_some());

    (
        edits,
        ghost,
        drag_info,
        hover_info,
        ictx.marquee_rect,
        ictx.sel_op,
        blank_click_tick,
    )
}

#[cfg(test)]
mod tests;
