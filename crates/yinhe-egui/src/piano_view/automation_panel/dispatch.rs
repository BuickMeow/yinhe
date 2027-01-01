use eframe::egui;

use yinhe_types::{AutomationLane, AutomationPanelView, AutomationTarget};

use crate::panel_state::{InfoContent, RightTab};
use crate::tool::Tool;

use super::interaction;
use super::types::{AutomationEditCtx, PanelInteractionOut};
use super::velocity;

/// 按面板模式分派编辑交互：Tempo / CC / PB / RPN / NRPN 走 lane 编辑；
/// Velocity 走铅笔笔划（改音符力度）。同时负责绘制 hover/drag tooltip。
#[allow(clippy::too_many_arguments)]
pub(crate) fn dispatch_edit_interaction(
    ui: &mut egui::Ui,
    grid_area: egui::Rect,
    panel_rect: egui::Rect,
    panel: &mut AutomationPanelView,
    max_val: f32,
    automation_lanes: &[AutomationLane],
    tempo_lane: &AutomationLane,
    midi: Option<&dyn yinhe_types::NoteSource>,
    track_visible: &[bool],
    edit_ctx: Option<&AutomationEditCtx<'_>>,
    panel_index: usize,
    track_colors: &[[f32; 4]],
    info_content: &mut Option<InfoContent>,
    right_tab: &mut Option<RightTab>,
    pr_sel_rect: &yinhe_editor_core::edit_state::SelRectState,
    pr_track_selected: &std::collections::HashSet<u16>,
    track_locked: &[bool],
    selected: &mut yinhe_core::Selection,
    markers: &[yinhe_wgpu::VelocityBarInstance],
    revision: u64,
    doc_id: u64,
    cursor_tick: &mut Option<f64>,
) -> PanelInteractionOut {
    let mut out = PanelInteractionOut {
        automation_edits: Vec::new(),
        velocity_edits: Vec::new(),
        velocity_hover: None,
        ghost: None,
        preview: None,
        anchor_drag: None,
        marquee_rect: None,
        sel_op: None,
        auto_scroll_x: 0.0,
    };
    let mut tooltip: Option<interaction::HoverTooltip> = None;
    if let Some(ctx) = edit_ctx {
        if panel.show_velocity {
            match ctx.active_tool {
                // Pencil / Draw Mode：保留笔划，扫过的音符按线段插值改力度。
                Tool::Pencil => {
                    if let Some(track) = ctx.active_track
                        && let Some(midi_src) = midi
                    {
                        let track_color = track_colors
                            .get(track as usize)
                            .copied()
                            .unwrap_or(yinhe_core::DEFAULT_TRACK_COLOR);
                        let (vel_edits, preview, tip, hover_note) =
                            velocity::handle_velocity_interaction(
                                ui,
                                grid_area,
                                panel_rect,
                                panel,
                                midi_src,
                                track_visible,
                                track,
                                track_color,
                                panel_index,
                                pr_sel_rect,
                                pr_track_selected,
                                selected,
                            );
                        out.velocity_edits = vel_edits;
                        out.preview = preview;
                        out.velocity_hover = hover_note;
                        tooltip = tip.map(|(tick, value, pos)| interaction::HoverTooltip::Anchor {
                            tick,
                            value,
                            pos,
                        });
                    }
                }
                // Select / SelectVertical：只选择 + 拖动 marker，不画笔划。
                Tool::Select | Tool::SelectVertical => {
                    let (vel_edits, preview, tip, hover_note, marquee_rect, auto_scroll_x) =
                        velocity::handle_velocity_marker_interaction(
                            ui,
                            grid_area,
                            panel_rect,
                            panel,
                            markers,
                            midi,
                            track_visible,
                            track_locked,
                            ctx.active_track,
                            ctx.active_tool,
                            selected,
                            track_colors,
                            panel_index,
                            pr_sel_rect,
                            pr_track_selected,
                            doc_id,
                            revision,
                        );
                    out.velocity_edits = vel_edits;
                    out.preview = preview;
                    out.velocity_hover = hover_note;
                    out.marquee_rect = marquee_rect;
                    out.auto_scroll_x = auto_scroll_x;
                    tooltip = tip.map(|(tick, value, pos)| interaction::HoverTooltip::Anchor {
                        tick,
                        value,
                        pos,
                    });
                }
                _ => {}
            }
        } else if panel.selected_target == AutomationTarget::Tempo {
            if !ctx.can_edit_tempo {
                out.automation_edits.clear();
            } else {
                // Tempo 只允许在存在主音轨选择时编辑（Master 选中例外允许 Tempo）。
                // document 层忽略 track_idx，直接操作 conductor.tempo，所以这里传 0。
                let (panel_edits, ghost, drag_info, hover_info, marquee_rect, sel_op, _blank_click) =
                    interaction::handle_automation_interaction(
                        ui,
                        grid_area,
                        panel_rect,
                        panel,
                        automation_lanes,
                        Some(tempo_lane),
                        max_val,
                        0,
                        None,
                        ctx,
                        ui.scope_id().with(panel_index),
                        track_colors,
                        info_content,
                        right_tab,
                        false,
                    );
                out.automation_edits = panel_edits;
                out.ghost = ghost;
                out.marquee_rect = marquee_rect;
                out.sel_op = sel_op;
                // anchor_drag 只跟锚点拖拽（InfoPanel 用它显示实时 tick/value）
                if let Some(interaction::HoverTooltip::Anchor { tick, value, .. }) = drag_info {
                    out.anchor_drag = Some((tick, value));
                }
                tooltip = drag_info.or(hover_info);
            }
        } else if let Some(track) = ctx.active_track {
            let (panel_edits, ghost, drag_info, hover_info, marquee_rect, sel_op, _blank_click) =
                interaction::handle_automation_interaction(
                    ui,
                    grid_area,
                    panel_rect,
                    panel,
                    automation_lanes,
                    Some(tempo_lane),
                    max_val,
                    track,
                    None,
                    ctx,
                    ui.scope_id().with(panel_index),
                    track_colors,
                    info_content,
                    right_tab,
                    false,
                );
            out.automation_edits = panel_edits;
            out.ghost = ghost;
            out.marquee_rect = marquee_rect;
            out.sel_op = sel_op;
            // anchor_drag 只跟锚点拖拽（InfoPanel 用它显示实时 tick/value）
            if let Some(interaction::HoverTooltip::Anchor { tick, value, .. }) = drag_info {
                out.anchor_drag = Some((tick, value));
            }
            tooltip = drag_info.or(hover_info);
        }
        // AM 面板右键菜单（复用 AR/PR 的 TimelineMenu 动作）。
        let track_idx = if panel.selected_target == AutomationTarget::Tempo {
            0
        } else {
            ctx.active_track.unwrap_or(0)
        };
        let menu_max_val = if panel.selected_target == AutomationTarget::Tempo {
            max_val
        } else {
            1.0
        };
        let allow_menu = if panel.show_velocity {
            ctx.active_track.is_some()
        } else if panel.selected_target == AutomationTarget::Tempo {
            ctx.can_edit_tempo
        } else {
            ctx.active_track.is_some()
        };
        if allow_menu {
            super::super::context_menu::show_am_context_menu(
                ui,
                panel,
                grid_area,
                panel_rect,
                menu_max_val,
                track_idx,
                ctx.quantize,
                ctx.ppq,
                ctx.bar_line_data,
                cursor_tick,
            );
        }
    }

    // tooltip：拖拽中显示 drag_info，否则 hover 锚点/控制点超时显示 hover_info。
    if let (Some(tip), Some(ctx)) = (tooltip, edit_ctx) {
        let (lines, pos) = interaction::tooltip_lines(
            &tip,
            &panel.selected_target,
            panel.show_velocity,
            ctx.bar_line_data,
        );
        crate::widgets::tooltip::draw_hover_tooltip(ui.ctx(), &lines, pos.x, pos.y);
    }
    out
}
