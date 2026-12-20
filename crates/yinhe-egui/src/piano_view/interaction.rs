//! 钢琴卷帘交互逻辑：工具分发、hover 光标、键盘把手。
//!
//! 从 `piano_view.rs` 抽取，覆盖原 153-408 行的交互块。

use std::collections::HashSet;

use eframe::egui;

use yinhe_editor_core::audio_settings::QuickDeleteMode;
use yinhe_editor_core::quantize::QuantizePreset;
use yinhe_types::{PianoRollView, TimeSigEvent};

use crate::widgets::tools_panel::Tool;

use super::types::{PianoViewEvent, PianoViewFeedback};

pub(crate) struct InteractionOutput {
    pub(crate) effective_tool: Tool,
    pub(crate) ghost_notes: Vec<(u32, u32, u8, u16)>,
    /// ghost 是否为「选中态预览」（选择工具拖动）：渲染时按选中样式加深，
    /// 与选框/深色选区一起移动（铅笔/刷子预览保持原色）。
    pub(crate) ghost_selected: bool,
    pub(crate) hidden_notes: HashSet<(u16, u32, u8)>,
    pub(crate) pencil_event: Option<PianoViewEvent>,
    pub(crate) eraser_event: Option<PianoViewEvent>,
    pub(crate) quick_delete_event: Option<PianoViewEvent>,
    pub(crate) quick_erase_event: Option<PianoViewEvent>,
    /// 右键擦除拖拽中的深色预览：`(start_tick, end_tick, key, track)`。
    pub(crate) erase_preview: Vec<(u32, u32, u8, u16)>,
    pub(crate) brush_event: Option<PianoViewEvent>,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn dispatch(
    ui: &mut egui::Ui,
    view: &mut PianoRollView,
    _rect: egui::Rect,
    content_rect: egui::Rect,
    music_rect: egui::Rect,
    midi: Option<&dyn yinhe_types::NoteSource>,
    selected: &mut yinhe_core::Selection,
    track_visible: &[bool],
    track_locked: &[bool],
    track_colors: &[[f32; 4]],
    cursor_tick: &mut Option<f64>,
    quantize: QuantizePreset,
    ppq: u32,
    bar_line_data: Option<(u32, u8, u8, &[TimeSigEvent])>,
    total_ticks: f64,
    sel_rect: &mut yinhe_editor_core::edit_state::SelRectState,
    pen_path: &mut Option<yinhe_editor_core::pen::PenPath>,
    scissors_line: &mut Option<yinhe_editor_core::edit_state::AnchorLine>,
    track_selected: &HashSet<u16>,
    write_track: Option<u16>,
    conductor_idx: Option<u16>,
    active_tool: &Tool,
    quick_delete_mode: QuickDeleteMode,
    feedback: &mut PianoViewFeedback<'_>,
    default_gate: Option<u32>,
) -> InteractionOutput {
    let mut ghost_notes: Vec<(u32, u32, u8, u16)> = Vec::new();
    let mut ghost_selected = false;
    let mut hidden_notes: HashSet<(u16, u32, u8)> = HashSet::new();
    let effective_tool = super::tool::effective_tool(
        ui,
        *active_tool,
        midi,
        view,
        content_rect,
        music_rect,
        track_visible,
        track_selected,
        track_locked,
        sel_rect,
        write_track,
        conductor_idx,
    );
    let mut quick_delete_event: Option<PianoViewEvent> = None;
    let mut pencil_event: Option<PianoViewEvent> = None;
    let mut eraser_event: Option<PianoViewEvent> = None;
    let mut brush_event: Option<PianoViewEvent> = None;
    if effective_tool == Tool::Select || effective_tool == Tool::SelectVertical {
        let vertical = effective_tool == Tool::SelectVertical;
        let (sel_ghosts, sel_hidden, sel_previews, sel_note_event, sel_pencil_drag, sel_quick) =
            super::drag::sel_drag_frame(
                ui,
                content_rect,
                music_rect,
                view,
                midi,
                selected,
                quantize,
                ppq,
                bar_line_data,
                total_ticks,
                cursor_tick,
                feedback.note_drag_delta,
                feedback.note_resize_delta,
                feedback.selection_scale_delta,
                feedback.riff_repeat,
                feedback.selection_warp,
                feedback.selection_velocity_delta,
                feedback.velocity_ghost_notes,
                sel_rect,
                track_colors,
                track_visible,
                track_selected,
                track_locked,
                write_track,
                conductor_idx,
                vertical,
                quick_delete_mode,
                default_gate,
            );
        ghost_notes = sel_ghosts;
        ghost_selected = true;
        hidden_notes = sel_hidden.into_iter().collect();
        feedback.preview_reqs.extend(sel_previews);
        if let Some((track, start_tick, key)) = sel_quick {
            quick_delete_event = Some(PianoViewEvent::QuickDelete {
                track,
                start_tick,
                key,
            });
        }
        if let Some((note, track)) = sel_note_event {
            pencil_event = Some(PianoViewEvent::AddNote { track, note });
        }
        *feedback.pencil_note_drag = sel_pencil_drag;
    } else if effective_tool == Tool::Pencil {
        let (note_event, ghost, hidden, pencil_drag, preview, pencil_quick) =
            super::pencil::pencil_frame(
                ui,
                content_rect,
                music_rect,
                view,
                quantize,
                ppq,
                bar_line_data,
                write_track,
                track_visible,
                conductor_idx,
                midi,
                track_colors,
                total_ticks,
                quick_delete_mode,
                default_gate,
            );
        ghost_notes = ghost;
        hidden_notes.extend(hidden);
        *feedback.pencil_note_drag = pencil_drag;
        if let Some(p) = preview {
            feedback.preview_reqs.push(p);
        }
        if let Some((track, start_tick, key)) = pencil_quick {
            quick_delete_event = Some(PianoViewEvent::QuickDelete {
                track,
                start_tick,
                key,
            });
        }
        if let Some(note) = note_event
            && let Some(track) =
                super::pencil::valid_pencil_track(write_track, track_visible, conductor_idx)
        {
            pencil_event = Some(PianoViewEvent::AddNote { track, note });
        }
    } else if effective_tool == Tool::Eraser {
        eraser_event = super::marquee::eraser_drag_frame(
            ui,
            content_rect,
            music_rect,
            view,
            quantize,
            ppq,
            bar_line_data,
            total_ticks,
            track_selected,
        );
    } else if effective_tool == Tool::Scissors {
        super::anchor_line::frame(
            ui,
            content_rect,
            music_rect,
            view,
            scissors_line,
            quantize,
            ppq,
            bar_line_data,
            total_ticks,
            "scissors_drag",
        );
    } else if effective_tool == Tool::Line {
        ghost_notes = super::pen_tool::frame(
            ui,
            content_rect,
            music_rect,
            view,
            pen_path,
            quantize,
            ppq,
            bar_line_data,
            total_ticks,
            write_track,
        );
    } else if effective_tool == Tool::Brush {
        let (ghosts, event) = super::brush::brush_frame(
            ui,
            content_rect,
            music_rect,
            view,
            write_track,
            track_visible,
            conductor_idx,
            quantize,
            ppq,
            total_ticks,
        );
        ghost_notes = ghosts;
        brush_event = event;
    }
    // 右键拖拽批量擦除（Select/SelectVertical/Pencil 工具；右键菜单与擦除由
    // quick_delete_mode + Shift 决定，按下瞬间锁定本次手势语义）。
    let (quick_erase_event, erase_preview) = if matches!(
        effective_tool,
        Tool::Select | Tool::SelectVertical | Tool::Pencil
    ) {
        let out = super::quick_erase::frame(
            ui,
            view,
            content_rect,
            music_rect,
            midi,
            track_visible,
            track_selected,
            track_locked,
            quick_delete_mode,
        );
        (
            out.commit.map(|notes| PianoViewEvent::QuickErase { notes }),
            out.preview,
        )
    } else {
        (None, Vec::new())
    };

    InteractionOutput {
        effective_tool,
        ghost_notes,
        ghost_selected,
        hidden_notes,
        pencil_event,
        eraser_event,
        quick_delete_event,
        quick_erase_event,
        erase_preview,
        brush_event,
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn update_hover_cursor(
    ui: &egui::Ui,
    view: &PianoRollView,
    content_rect: egui::Rect,
    music_rect: egui::Rect,
    midi: Option<&dyn yinhe_types::NoteSource>,
    track_visible: &[bool],
    track_selected: &HashSet<u16>,
    track_locked: &[bool],
    sel_rect: &yinhe_editor_core::edit_state::SelRectState,
    write_track: Option<u16>,
    conductor_idx: Option<u16>,
    effective_tool: Tool,
) {
    if (effective_tool == Tool::Select || effective_tool == Tool::SelectVertical)
        && !crate::view_interaction::pointer_over_popup(ui.ctx())
        && let Some(pos) = ui.input(|i| i.pointer.hover_pos())
        && music_rect.contains(pos)
    {
        let local = egui::pos2(pos.x - content_rect.min.x, pos.y - content_rect.min.y);
        let eff_rects = sel_rect.effective_rects();
        let can_hover_edit =
            super::pencil::valid_pencil_track(write_track, track_visible, conductor_idx).is_some();
        let mut hit_note = false;
        let has_selection = !sel_rect.is_empty();
        if can_hover_edit
            && !has_selection
            && let Some((mode, _, _, _, _)) = super::drag::hit_test_note(
                midi,
                view,
                local,
                track_visible,
                track_selected,
                track_locked,
            )
        {
            use super::pencil::HitMode;
            match mode {
                HitMode::ResizeLeft => ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeWest),
                HitMode::ResizeRight => ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeEast),
                HitMode::Move => ui.ctx().set_cursor_icon(egui::CursorIcon::Move),
            }
            hit_note = true;
        }
        if !hit_note {
            use crate::selection::drag::SelectionEdge;
            use crate::widgets::selection_actions::{SelectionDragMode, load_drag_mode};
            let edge = (eff_rects.len() == 1)
                .then(|| crate::selection::drag::selection_edge_hit(view, eff_rects[0], local, 6.0))
                .flatten();
            if let Some(edge) = edge {
                let main_icon = if view.is_vertical() {
                    egui::CursorIcon::ResizeVertical
                } else {
                    egui::CursorIcon::ResizeHorizontal
                };
                let cross_icon = if view.is_vertical() {
                    egui::CursorIcon::ResizeHorizontal
                } else {
                    egui::CursorIcon::ResizeVertical
                };
                let icon = match edge {
                    // Riff 也用左右光标：它的纵向只是平铺，不再暗示斜向缩放。
                    SelectionEdge::TimeEnd => match load_drag_mode(ui.ctx()) {
                        SelectionDragMode::Riff => egui::CursorIcon::ResizeHorizontal,
                        SelectionDragMode::Gate | SelectionDragMode::Scale => main_icon,
                    },
                    // 时间起点只有纵向渐变；力度边只有副轴拖动。
                    SelectionEdge::TimeStart | SelectionEdge::Velocity => cross_icon,
                };
                ui.ctx().set_cursor_icon(icon);
            } else {
                let in_sel_rect = eff_rects.iter().any(|&(t_start, t_end, key_lo, key_hi)| {
                    let pixel_rect = crate::selection::drag::music_sel_to_pixel_rect(
                        view, t_start, t_end, key_lo, key_hi,
                    );
                    pixel_rect.contains(local)
                });
                if in_sel_rect {
                    let icon =
                        if effective_tool == Tool::SelectVertical || sel_rect.has_auto_vertical() {
                            egui::CursorIcon::ResizeHorizontal
                        } else {
                            egui::CursorIcon::Move
                        };
                    ui.ctx().set_cursor_icon(icon);
                }
            }
        }
    }

    if (effective_tool == Tool::Scissors
        || effective_tool == Tool::Line
        || effective_tool == Tool::Brush)
        && !crate::view_interaction::pointer_over_popup(ui.ctx())
        && let Some(pos) = ui.input(|i| i.pointer.hover_pos())
        && music_rect.contains(pos)
    {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
    }
}
