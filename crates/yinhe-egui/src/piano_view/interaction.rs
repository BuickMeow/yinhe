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
    // 按下归属已确定（HUD/滚动条/弹层/其它控件）：整个手势内画布不处理
    // 按压/移动/释放，尤其释放帧不得把松手位置当成画布点击。
    if crate::view_interaction::canvas_pointer_blocked(ui.ctx()) {
        return InteractionOutput {
            effective_tool,
            ghost_notes: Vec::new(),
            ghost_selected: false,
            hidden_notes: HiddenNotes::default(),
            pencil_event: None,
            eraser_event: None,
            quick_delete_event: None,
            quick_erase_event: None,
            erase_preview: Vec::new(),
            brush_event: None,
            region_event: None,
        };
    }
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
        let (region_ghosts, region_hidden) = super::region_tool::frame_with_defaults(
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
        ghost_notes = region_ghosts;
        // 编辑已提交区域时同步隐藏原件生成音符，避免 ghost 与原件双份显示。
        for entry in region_hidden {
            hidden_builder.insert_entry(entry);
        }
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

#[cfg(test)]
mod followup_input_tests {
    use super::*;
    use crate::edit_hud::{EditHudHost, HudContext, show_panel};
    use crate::view_interaction::{
        PointerGestureOwner, begin_pr_pointer_frame, canvas_pointer_blocked, pointer_gesture_owner,
        register_hud_rect,
    };
    use yinhe_editor_core::audio_settings::layout::EditHudPreferences;
    use yinhe_editor_core::edit_state::SelRectState;

    const SCREEN: egui::Rect = egui::Rect {
        min: egui::Pos2 { x: 0.0, y: 0.0 },
        max: egui::Pos2 { x: 800.0, y: 600.0 },
    };
    const MUSIC: egui::Rect = egui::Rect {
        min: egui::Pos2 { x: 0.0, y: 0.0 },
        max: egui::Pos2 { x: 760.0, y: 550.0 },
    };

    #[derive(Clone, Copy, Default)]
    struct FrameOpts {
        show_hud: bool,
        horizontal_sb: bool,
        vertical_sb: bool,
        focused: bool,
    }

    struct InputHarness {
        ctx: egui::Context,
        view: PianoRollView,
        midi: yinhe_test_helpers::MockMidi,
        selected: yinhe_core::Selection,
        sel_rect: SelRectState,
        cursor_tick: Option<f64>,
        note_drag_delta: Option<crate::piano_view::NoteDragDelta>,
        time: f64,
        doc_id: u64,
        hud_rect: egui::Rect,
        prefs: EditHudPreferences,
        host: EditHudHost,
        last_owner: Option<PointerGestureOwner>,
        last_blocked: bool,
    }

    impl InputHarness {
        fn new(notes: Vec<(u8, u32, u32, u16, u8)>) -> Self {
            let ctx = egui::Context::default();
            crate::fonts::install(&ctx, crate::fonts::WEIGHT_MEDIUM, "zh-CN");
            crate::theme::apply_to_ctx(&ctx);
            let view = PianoRollView {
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
                viewport_h: 550.0,
                main_size: 760.0,
                orientation: yinhe_types::Orientation::Horizontal,
                layout: yinhe_types::PitchLayout::default(),
                scope_ticks: None,
                scope_viewport_w: 0.0,
                square_lock_ticks: None,
            };
            Self {
                ctx,
                view,
                midi: yinhe_test_helpers::make_midi(notes),
                selected: yinhe_core::Selection::default(),
                sel_rect: SelRectState::default(),
                cursor_tick: None,
                note_drag_delta: None,
                time: 0.0,
                doc_id: 1,
                hud_rect: egui::Rect::NOTHING,
                prefs: EditHudPreferences::default(),
                host: EditHudHost::default(),
                last_owner: None,
                last_blocked: false,
            }
        }

        fn step(&mut self, events: Vec<egui::Event>, opts: FrameOpts) {
            self.time += 0.05;
            let raw = egui::RawInput {
                screen_rect: Some(SCREEN),
                time: Some(self.time),
                focused: opts.focused,
                events,
                ..Default::default()
            };
            let ctx = self.ctx.clone();
            let doc_id = self.doc_id;
            let current_hud_rect = self.hud_rect;
            let mut out = ctx.run_ui(raw, |ui| {
                begin_pr_pointer_frame(ui.ctx(), doc_id, MUSIC);
                self.last_owner = pointer_gesture_owner(ui.ctx());
                self.last_blocked = canvas_pointer_blocked(ui.ctx());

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
                let mut region = None;
                let mut region_links = Vec::new();
                let mut active_region_id = None;
                let mut scissors_line = None;
                let selected_tracks: std::collections::HashSet<u16> = [0u16].into_iter().collect();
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
                    region_create_defaults: Default::default(),
                    task_preview: None,
                };
                let _ = dispatch(
                    ui,
                    &mut self.view,
                    MUSIC,
                    MUSIC,
                    MUSIC,
                    Some(&self.midi),
                    &mut self.selected,
                    &[true],
                    &[false],
                    &[[0.5, 0.5, 0.5, 1.0]],
                    &mut self.cursor_tick,
                    QuantizePreset::Fraction(1, 16),
                    480,
                    None,
                    10000.0,
                    &mut self.sel_rect,
                    &mut region,
                    &mut region_links,
                    &mut active_region_id,
                    &mut None,
                    None,
                    100,
                    doc_id,
                    &mut scissors_line,
                    &selected_tracks,
                    Some(0),
                    None,
                    &Tool::Select,
                    QuickDeleteMode::Off,
                    &mut feedback,
                    None,
                );
                self.note_drag_delta = note_drag_delta;
                if opts.horizontal_sb {
                    let sb_rect =
                        egui::Rect::from_min_max(egui::pos2(0.0, 550.0), egui::pos2(760.0, 566.0));
                    let _ = crate::widgets::scrollbar::show(
                        ui,
                        sb_rect,
                        760.0,
                        &mut self.view.base.scroll_x,
                        &mut self.view.base.pixels_per_tick,
                        10000.0,
                        None,
                        None,
                        &mut self.view.base.dirty,
                        yinhe_types::Orientation::Horizontal,
                    );
                }
                if opts.vertical_sb {
                    let vsb_rect =
                        egui::Rect::from_min_max(egui::pos2(760.0, 0.0), egui::pos2(776.0, 550.0));
                    let _ = crate::widgets::scrollbar::show_vertical(
                        ui,
                        vsb_rect,
                        550.0,
                        &mut self.view.base.scroll_y,
                        &mut self.view.key_height,
                        128.0,
                        4.0,
                        80.0,
                        None,
                        &mut self.view.base.dirty,
                        yinhe_types::Orientation::Horizontal,
                    );
                }
                if opts.show_hud {
                    let _ = current_hud_rect;
                    let context = HudContext::Resting { project_notes: 7 };
                    let result = show_panel(
                        ui.ctx(),
                        MUSIC,
                        &context,
                        None,
                        &mut self.prefs,
                        &mut self.host,
                    );
                    if result.rect.is_positive() {
                        register_hud_rect(ui.ctx(), result.rect);
                        self.hud_rect = result.rect;
                    } else {
                        crate::view_interaction::clear_hud_rect(ui.ctx());
                    }
                }
            });
            out.textures_delta.clear();
        }
    }

    fn moved(pos: egui::Pos2) -> egui::Event {
        egui::Event::PointerMoved(pos)
    }
    fn button(pos: egui::Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }
    fn opts_hud() -> FrameOpts {
        FrameOpts {
            show_hud: true,
            focused: true,
            ..Default::default()
        }
    }

    #[test]
    fn hud_press_and_release_never_leaks_to_canvas_click_or_next_click() {
        let mut h = InputHarness::new(vec![(60, 0, 480, 0, 100)]);
        let o = opts_hud();
        h.step(vec![], o);
        h.step(vec![], o);
        let hud = h.hud_rect;
        assert!(hud.is_positive());
        let hud_pos = hud.center();
        let canvas_pos = egui::pos2(200.0, 250.0);

        // 悬停 HUD：不改变占位，不属于按住手势。
        h.step(vec![moved(hud_pos)], o);
        h.step(vec![button(hud_pos, true)], o);
        assert_eq!(h.last_owner, Some(PointerGestureOwner::Hud));
        h.step(vec![moved(canvas_pos)], o);
        assert_eq!(h.last_owner, Some(PointerGestureOwner::Hud));
        assert!(h.cursor_tick.is_none(), "拖出 HUD 不得定位播放头");
        h.step(vec![button(canvas_pos, false)], o);
        assert_eq!(h.last_owner, Some(PointerGestureOwner::Hud));
        assert!(h.last_blocked, "释放帧继续归 HUD");
        assert!(h.cursor_tick.is_none(), "HUD 松手落入画布不得定位播放头");

        // 下一次画布正常点击应立即生效，不吞点击。
        h.step(vec![moved(canvas_pos)], o);
        h.step(vec![button(canvas_pos, true)], o);
        assert_eq!(h.last_owner, Some(PointerGestureOwner::Canvas));
        h.step(vec![button(canvas_pos, false)], o);
        assert!(h.cursor_tick.is_some(), "正常画布点击应定位播放头");
        let first = h.cursor_tick;

        // 同帧按下松开在 HUD 上同样不穿透。
        let hud_pos = h.hud_rect.center();
        h.step(vec![moved(hud_pos)], o);
        h.step(vec![button(hud_pos, true), button(hud_pos, false)], o);
        assert_eq!(h.last_owner, Some(PointerGestureOwner::Hud));
        assert_eq!(h.cursor_tick, first, "同帧 HUD 点击不得改变播放头");
    }

    #[test]
    fn collapsed_hud_only_blocks_small_button_and_frees_old_panel_area() {
        let mut h = InputHarness::new(vec![]);
        h.prefs.collapsed = true;
        let o = opts_hud();
        for _ in 0..3 {
            h.step(vec![], o);
        }
        let small = h.hud_rect;
        assert!(
            small.width() < 50.0 && small.height() < 50.0,
            "收起后应为小按钮: {small:?}"
        );
        let freed = egui::pos2(680.0, 100.0);
        assert!(!small.contains(freed));
        h.step(vec![moved(freed)], o);
        h.step(vec![button(freed, true)], o);
        assert_eq!(h.last_owner, Some(PointerGestureOwner::Canvas));
        h.step(vec![button(freed, false)], o);
        assert!(h.cursor_tick.is_some(), "收起后空出区域应可编辑画布");
        // 小按钮自身点击归 HUD 并展开。
        let center = small.center();
        h.step(vec![moved(center)], o);
        h.step(vec![button(center, true)], o);
        assert_eq!(h.last_owner, Some(PointerGestureOwner::Hud));
        h.step(vec![button(center, false)], o);
        assert!(h.last_blocked);
        for _ in 0..8 {
            h.step(vec![], o);
        }
        assert!(!h.prefs.collapsed, "点击小按钮原位展开");
    }

    #[test]
    fn scrollbar_drag_released_over_pr_scrolls_without_seek() {
        let mut h = InputHarness::new(vec![]);
        let o = FrameOpts {
            horizontal_sb: true,
            focused: true,
            ..Default::default()
        };
        h.step(vec![], o);
        let press = egui::pos2(20.0, 558.0);
        let inside = egui::pos2(250.0, 250.0);
        h.step(vec![moved(press)], o);
        h.step(vec![button(press, true)], o);
        assert_eq!(h.last_owner, Some(PointerGestureOwner::Other));
        let before = h.view.base.scroll_x;
        h.step(vec![moved(inside)], o);
        h.step(vec![button(inside, false)], o);
        assert_eq!(h.last_owner, Some(PointerGestureOwner::Other));
        assert!(h.last_blocked);
        assert!(
            h.view.base.scroll_x > before,
            "水平滚动条拖入画布应保留横向滚动: {} -> {}",
            before,
            h.view.base.scroll_x
        );
        assert!(h.cursor_tick.is_none(), "滚动条松手不得定位播放头");

        // 下一次正常画布点击仍生效。
        h.step(vec![moved(inside)], o);
        h.step(vec![button(inside, true)], o);
        h.step(vec![button(inside, false)], o);
        assert_eq!(h.last_owner, Some(PointerGestureOwner::Canvas));
        assert!(h.cursor_tick.is_some());
    }

    #[test]
    fn vertical_scrollbar_drag_released_over_pr_scrolls_without_seek() {
        let mut h = InputHarness::new(vec![]);
        let o = FrameOpts {
            vertical_sb: true,
            focused: true,
            ..Default::default()
        };
        h.step(vec![], o);
        let press = egui::pos2(768.0, 50.0);
        let inside = egui::pos2(250.0, 250.0);
        h.step(vec![moved(press)], o);
        h.step(vec![button(press, true)], o);
        assert_eq!(h.last_owner, Some(PointerGestureOwner::Other));
        let before = h.view.base.scroll_y;
        h.step(vec![moved(inside)], o);
        h.step(vec![button(inside, false)], o);
        assert_eq!(h.last_owner, Some(PointerGestureOwner::Other));
        assert!(h.last_blocked);
        assert!(
            h.view.base.scroll_y > before,
            "垂直滚动条拖入画布应保留纵向滚动: {} -> {}",
            before,
            h.view.base.scroll_y
        );
        assert!(h.cursor_tick.is_none(), "滚动条松手不得定位播放头");
    }

    #[test]
    fn canvas_drag_crosses_hud_and_focus_loss_or_doc_switch_blocks_stale_release() {
        let mut h = InputHarness::new(vec![]);
        let o = opts_hud();
        h.step(vec![], o);
        h.step(vec![], o);
        let hud_pos = h.hud_rect.center();
        let start = egui::pos2(150.0, 300.0);

        // 画布起手拖动穿过 HUD：归属 Canvas，释放不被 HUD 截断/不误点。
        h.step(vec![moved(start)], o);
        h.step(vec![button(start, true)], o);
        assert_eq!(h.last_owner, Some(PointerGestureOwner::Canvas));
        h.step(vec![moved(hud_pos)], o);
        assert_eq!(h.last_owner, Some(PointerGestureOwner::Canvas));
        h.step(vec![button(hud_pos, false)], o);
        assert_eq!(h.last_owner, Some(PointerGestureOwner::Canvas));
        assert!(!h.last_blocked);
        assert!(h.cursor_tick.is_none(), "拖动释放不得定位播放头");

        // 失焦：旧松手不得投到画布，下一次正常点击立即生效。
        h.step(vec![moved(start)], o);
        h.step(vec![button(start, true)], o);
        assert_eq!(h.last_owner, Some(PointerGestureOwner::Canvas));
        h.step(
            vec![],
            FrameOpts {
                show_hud: true,
                focused: false,
                ..Default::default()
            },
        );
        h.step(vec![button(hud_pos, false)], o);
        assert!(h.cursor_tick.is_none(), "失焦后的旧松手不得定位播放头");
        h.step(vec![moved(start)], o);
        h.step(vec![button(start, true)], o);
        h.step(vec![button(start, false)], o);
        assert!(h.cursor_tick.is_some(), "失焦后下一次正常点击应生效");
        h.cursor_tick = None;

        // 切文档时仍按住的旧手势释放不得投到新文档。
        h.step(vec![moved(hud_pos)], o);
        h.step(vec![button(hud_pos, true)], o);
        h.doc_id = 2;
        h.step(vec![button(start, false)], o);
        assert!(h.cursor_tick.is_none(), "切文档后的旧松手不得投到新视图");
        h.step(vec![moved(start)], o);
        h.step(vec![button(start, true)], o);
        h.step(vec![button(start, false)], o);
        assert!(h.cursor_tick.is_some(), "切文档后的下一次正常点击应生效");
    }
}
