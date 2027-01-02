//! 钢琴卷帘交互逻辑：工具分发、hover 光标、键盘把手。
//!
//! 从 `piano_view.rs` 抽取，覆盖原 153-408 行的交互块。

use std::collections::HashSet;

use eframe::egui;

use yinhe_editor_core::audio_settings::QuickDeleteMode;
use yinhe_editor_core::quantize::QuantizePreset;
use yinhe_types::{HiddenNotes, HiddenNotesBuilder, PianoRollView, TimeSigEvent};

use crate::tool::Tool;

use super::types::{PianoViewEvent, PianoViewFeedback, PrBlockedEdit, PrEditBlock};

pub(crate) struct InteractionOutput {
    pub(crate) effective_tool: Tool,
    pub(crate) ghost_notes: Vec<(u32, u32, u8, u16, u8)>,
    /// ghost 是否为「选中态预览」（选择工具拖动）：渲染时按选中样式加深，
    /// 与选框/深色选区一起移动（铅笔/刷子预览保持原色）。
    pub(crate) ghost_selected: bool,
    pub(crate) hidden_notes: HiddenNotes,
    pub(crate) pencil_event: Option<PianoViewEvent>,
    pub(crate) eraser_event: Option<PianoViewEvent>,
    pub(crate) quick_delete_event: Option<PianoViewEvent>,
    pub(crate) quick_erase_event: Option<PianoViewEvent>,
    /// 右键擦除拖拽中的深色预览：`(start_tick, end_tick, key, track)`。
    pub(crate) erase_preview: Vec<(u32, u32, u8, u16)>,
    pub(crate) brush_event: Option<PianoViewEvent>,
    pub(crate) region_event: Option<PianoViewEvent>,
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
    region: &mut Option<yinhe_editor_core::region::Region>,
    region_links: &mut Vec<yinhe_types::EdgeLink>,
    active_region_id: &mut Option<yinhe_types::RegionId>,
    region_draft: &mut Option<yinhe_editor_core::region_draft::RegionDraft>,
    model: Option<&yinhe_core::YinModel>,
    write_velocity: u8,
    doc_id: u64,
    scissors_line: &mut Option<yinhe_editor_core::edit_state::AnchorLine>,
    track_selected: &HashSet<u16>,
    write_track: Option<u16>,
    conductor_idx: Option<u16>,
    active_tool: &Tool,
    quick_delete_mode: QuickDeleteMode,
    feedback: &mut PianoViewFeedback<'_>,
    default_gate: Option<u32>,
) -> InteractionOutput {
    let mut ghost_notes: Vec<(u32, u32, u8, u16, u8)> = Vec::new();
    let mut ghost_selected = false;
    let mut hidden_builder = HiddenNotesBuilder::new();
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
    // 无有效编辑目标时使用编辑工具：记录一次非阻塞提示（不拦截后续交互）。
    let edit_block = PrEditBlock::detect(
        track_selected,
        track_visible,
        track_locked,
        conductor_idx,
        write_track,
    );
    let tool_needs_target = !matches!(active_tool, Tool::Pan);
    if let Some(reason) = edit_block
        && tool_needs_target
        && ui.input(|i| i.pointer.primary_pressed())
        && ui
            .input(|i| i.pointer.hover_pos())
            .is_some_and(|p| music_rect.contains(p))
        && !crate::view_interaction::pointer_over_popup(ui.ctx())
    {
        *feedback.blocked_edit = Some(PrBlockedEdit {
            reason,
            tool: *active_tool,
        });
    }
    let mut quick_delete_event: Option<PianoViewEvent> = None;
    let mut pencil_event: Option<PianoViewEvent> = None;
    let mut eraser_event: Option<PianoViewEvent> = None;
    let mut brush_event: Option<PianoViewEvent> = None;
    let mut region_event: Option<PianoViewEvent> = None;
    if effective_tool.is_selection_tool() {
        let vertical = effective_tool == Tool::SelectVertical;
        let drag_mode =
            crate::widgets::selection_actions::SelectionDragMode::for_tool(effective_tool, false)
                .unwrap_or_default();
        let (sel_ghosts, sel_hidden, sel_previews, sel_note_event, sel_pencil_drag, sel_quick) =
            super::drag::sel_drag_frame(
                ui,
                content_rect,
                music_rect,
                view,
                midi,
                model,
                selected,
                quantize,
                ppq,
                bar_line_data,
                total_ticks,
                cursor_tick,
                feedback.note_drag_delta,
                feedback.note_resize_delta,
                feedback.selection_scale_delta,
                feedback.transform_delta,
                feedback.riff_repeat,
                feedback.selection_warp,
                feedback.selection_velocity_delta,
                feedback.velocity_ghost_notes,
                feedback.region_drag_preview,
                sel_rect,
                track_colors,
                track_visible,
                track_selected,
                track_locked,
                write_track,
                conductor_idx,
                vertical,
                drag_mode,
                effective_tool == Tool::Transform,
                quick_delete_mode,
                default_gate,
            );
        ghost_notes = sel_ghosts;
        ghost_selected = true;
        for entry in sel_hidden {
            hidden_builder.insert_entry(entry);
        }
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
        for entry in hidden {
            hidden_builder.insert_entry(entry);
        }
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
        let defaults = feedback.region_create_defaults.clone();
        ghost_notes = super::region_tool::frame_with_defaults(
            ui,
            content_rect,
            music_rect,
            view,
            region,
            region_links,
            active_region_id,
            region_draft,
            model,
            track_visible,
            track_locked,
            write_velocity,
            doc_id,
            quantize,
            ppq,
            bar_line_data,
            total_ticks,
            write_track,
            &defaults,
            &mut region_event,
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
    let (quick_erase_event, erase_preview) =
        if effective_tool.is_selection_tool() || effective_tool == Tool::Pencil {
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
        hidden_notes: hidden_builder.build(),
        pencil_event,
        eraser_event,
        quick_delete_event,
        quick_erase_event,
        erase_preview,
        brush_event,
        region_event,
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
    if effective_tool.is_selection_tool()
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
        let transform_tool = effective_tool == Tool::Transform;
        let handle_hit = transform_tool
            .then(|| {
                super::transform_handle::hit_test(
                    view,
                    &eff_rects,
                    local,
                    super::transform_handle::HANDLE_HIT_RADIUS,
                )
            })
            .flatten();
        if let Some(handle) = handle_hit {
            ui.ctx().set_cursor_icon(handle.cursor_icon());
        }
        if handle_hit.is_none()
            && can_hover_edit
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
        if handle_hit.is_none() && !hit_note {
            use crate::selection::drag::SelectionEdge;
            use crate::widgets::selection_actions::SelectionDragMode;
            let edge = (!transform_tool && eff_rects.len() == 1)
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
                    SelectionEdge::TimeEnd => {
                        match SelectionDragMode::for_tool(effective_tool, false).unwrap_or_default()
                        {
                            SelectionDragMode::Riff => egui::CursorIcon::ResizeHorizontal,
                            SelectionDragMode::Gate | SelectionDragMode::Scale => main_icon,
                        }
                    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::piano_view::types::{PianoViewFeedback, PrEditBlock};
    use std::collections::HashSet;

    fn blocked_on_press(
        selected_tracks: HashSet<u16>,
        visible: &[bool],
        locked: &[bool],
        write_track: Option<u16>,
        tool: Tool,
    ) -> Option<crate::piano_view::types::PrBlockedEdit> {
        let ctx = egui::Context::default();
        let mut view = PianoRollView {
            base: yinhe_types::TimelineViewBase {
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
            key_height: 10.0,
            viewport_h: 600.0,
            main_size: 0.0,
            orientation: yinhe_types::Orientation::Horizontal,
            layout: yinhe_types::PitchLayout::default(),
            scope_ticks: None,
            scope_viewport_w: 0.0,
            square_lock_ticks: None,
        };
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(400.0, 300.0));
        let pos = egui::pos2(100.0, 100.0);
        let raw = egui::RawInput {
            screen_rect: Some(rect),
            events: vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            ..Default::default()
        };
        let mut selected = yinhe_core::Selection::default();
        let mut cursor_tick = None;
        let mut sel_rect = yinhe_editor_core::edit_state::SelRectState::default();
        let mut region = None;
        let mut region_links = Vec::new();
        let mut active_region_id = None;
        let mut scissors_line = None;
        let mut auto_edit_events = Vec::new();
        let mut info_content = None;
        let mut right_tab = None;
        let mut automation_drag_ghost = None;
        let mut note_drag_delta = None;
        let mut pencil_note_drag = None;
        let mut note_resize_delta = None;
        let mut selection_scale_delta = None;
        let mut transform_delta = None;
        let mut riff_repeat = None;
        let mut selection_warp = None;
        let mut selection_velocity_delta = None;
        let mut velocity_ghost_notes = Vec::new();
        let mut region_drag_preview = None;
        let mut velocity_edits = Vec::new();
        let mut preview_reqs = Vec::new();
        let mut blocked_edit = None;
        let mut view_rect = egui::Rect::NOTHING;
        let region_create_defaults: yinhe_editor_core::edit_state::RegionCreateDefaults =
            Default::default();
        let mut out = ctx.run_ui(raw, |ui| {
            let mut feedback = PianoViewFeedback {
                auto_edit_events: &mut auto_edit_events,
                info_content: &mut info_content,
                right_tab: &mut right_tab,
                automation_drag_ghost: &mut automation_drag_ghost,
                note_drag_delta: &mut note_drag_delta,
                pencil_note_drag: &mut pencil_note_drag,
                note_resize_delta: &mut note_resize_delta,
                selection_scale_delta: &mut selection_scale_delta,
                transform_delta: &mut transform_delta,
                riff_repeat: &mut riff_repeat,
                selection_warp: &mut selection_warp,
                selection_velocity_delta: &mut selection_velocity_delta,
                velocity_ghost_notes: &mut velocity_ghost_notes,
                region_drag_preview: &mut region_drag_preview,
                velocity_edits: &mut velocity_edits,
                preview_reqs: &mut preview_reqs,
                blocked_edit: &mut blocked_edit,
                view_rect: &mut view_rect,
                region_create_defaults: region_create_defaults.clone(),
                task_preview: None,
            };
            let _ = dispatch(
                ui,
                &mut view,
                rect,
                rect,
                rect,
                None,
                &mut selected,
                visible,
                locked,
                &[[0.5, 0.5, 0.5, 1.0]],
                &mut cursor_tick,
                QuantizePreset::Fraction(1, 16),
                480,
                None,
                10000.0,
                &mut sel_rect,
                &mut region,
                &mut region_links,
                &mut active_region_id,
                &mut None,
                None,
                100,
                0,
                &mut scissors_line,
                &selected_tracks,
                write_track,
                Some(0),
                &tool,
                QuickDeleteMode::Off,
                &mut feedback,
                None,
            );
        });
        out.textures_delta.clear();
        blocked_edit
    }

    #[test]
    fn editing_tool_press_reports_blocked_target_reason() {
        let none = blocked_on_press(
            HashSet::new(),
            &[true, true],
            &[false, false],
            None,
            Tool::Pencil,
        )
        .expect("未选轨时铅笔应触发提示");
        assert_eq!(none.reason, PrEditBlock::NoSelection);

        let master = blocked_on_press(
            [0u16].into_iter().collect(),
            &[true, true],
            &[false, false],
            None,
            Tool::Select,
        )
        .expect("Master 轨应触发提示");
        assert_eq!(master.reason, PrEditBlock::Master);

        let hidden = blocked_on_press(
            [1u16].into_iter().collect(),
            &[true, false],
            &[false, false],
            None,
            Tool::Select,
        )
        .expect("隐藏轨应触发提示");
        assert_eq!(hidden.reason, PrEditBlock::Hidden);

        let locked = blocked_on_press(
            [1u16].into_iter().collect(),
            &[true, true],
            &[false, true],
            None,
            Tool::Brush,
        )
        .expect("锁定轨应触发提示");
        assert_eq!(locked.reason, PrEditBlock::Locked);

        assert!(
            blocked_on_press(
                [1u16].into_iter().collect(),
                &[true, true],
                &[false, false],
                Some(1),
                Tool::Pencil,
            )
            .is_none(),
            "有效目标不应触发提示"
        );
    }
}
