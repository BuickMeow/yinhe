//! 选择工具编排器：`sel_drag_frame` 为 press → 各状态机 → 双击写音符 → marquee 的总调度。

use eframe::egui;

use yinhe_editor_core::ResizeSide;
use yinhe_editor_core::audio_settings::QuickDeleteMode;
use yinhe_editor_core::quantize::QuantizePreset;
use yinhe_types::TimeSigEvent;

use super::edge_gesture::edge_gesture_frame;
use super::group_move::note_drag_frame;
use super::group_resize::sel_resize_frame;
use super::group_scale::{sel_riff_frame, sel_scale_frame};
use super::hit::{handle_double_click_create, quick_delete_early};
use super::interact::handle_sel_marquee;
use super::press::sel_press;
use super::single_move::single_note_move_frame;
use super::single_resize::single_note_resize_frame;
use super::state::SelDragFrameState;
use super::types::{SelFrameOut, SelNoteEvent};

#[allow(clippy::too_many_arguments)]
pub(crate) fn sel_drag_frame(
    ui: &mut egui::Ui,
    content_rect: egui::Rect,
    music_rect: egui::Rect,
    view: &mut yinhe_types::PianoRollView,
    midi: Option<&dyn yinhe_types::NoteSource>,
    model: Option<&yinhe_core::YinModel>,
    selected: &mut yinhe_core::Selection,
    quantize: QuantizePreset,
    ppq: u32,
    bar_line_data: Option<(u32, u8, u8, &[TimeSigEvent])>,
    total_ticks: f64,
    cursor_tick: &mut Option<f64>,
    note_drag_delta: &mut Option<crate::piano_view::NoteDragDelta>,
    note_resize_delta: &mut Option<(ResizeSide, i64)>,
    selection_scale_delta: &mut Option<u64>,
    transform_delta: &mut Option<crate::piano_view::TransformDelta>,
    riff_repeat: &mut Option<(i64, i64)>,
    selection_warp: &mut Option<(f64, f64, f32)>,
    selection_velocity_delta: &mut Option<i16>,
    velocity_ghost_notes: &mut Vec<crate::piano_view::VelocityGhostNote>,
    region_drag_preview: &mut Option<(f64, f64)>,
    sel_rect: &mut yinhe_editor_core::edit_state::SelRectState,
    _track_colors: &[[f32; 4]],
    track_visible: &[bool],
    track_selected: &std::collections::HashSet<u16>,
    track_locked: &[bool],
    write_track: Option<u16>,
    conductor_idx: Option<u16>,
    vertical: bool,
    drag_mode: crate::widgets::selection_actions::SelectionDragMode,
    transform_tool: bool,
    quick_delete_mode: QuickDeleteMode,
    default_gate: Option<u32>,
) -> SelFrameOut {
    let mut pencil_note_drag: Option<yinhe_types::PencilNoteDrag> = None;
    *region_drag_preview = None;
    let mut state = SelDragFrameState::load(ui);
    let pointer = ui.input(|i| i.pointer.clone());
    let marquee_active = ui.data_mut(|d| {
        d.get_persisted::<Option<((f64, f32), egui::Pos2, egui::Pos2)>>(
            ui.scope_id().with("sel_drag"),
        )
        .is_some_and(|drag| drag.is_some())
    });
    if crate::app::escape::cancel_gesture_if_requested(
        ui.ctx(),
        state.is_dragging() || marquee_active,
    ) {
        state.cancel_all(ui, sel_rect);
        return (
            Vec::new(),
            Vec::new(),
            vec![crate::piano_view::PreviewReq::Stop],
            None,
            None,
            None,
        );
    }
    // Shift/Cmd 加选；Shift+Cmd/Ctrl 减选（不再同时按加选处理）。
    let (additive, subtract) = ui.input(|i| {
        let cmd = i.modifiers.command || i.modifiers.ctrl;
        let subtract = i.modifiers.shift && cmd;
        let additive = !subtract && (i.modifiers.shift || cmd);
        (additive, subtract)
    });
    if state.clear_stale(sel_rect, &pointer) {
        state.preview_reqs.push(crate::piano_view::PreviewReq::Stop);
    }
    if crate::view_interaction::pointer_over_popup(ui.ctx()) {
        return (Vec::new(), Vec::new(), Vec::new(), None, None, None);
    }
    let eff_rects = sel_rect.effective_rects();
    let can_edit =
        crate::piano_view::pencil::valid_pencil_track(write_track, track_visible, conductor_idx)
            .is_some();
    let has_region_object = model.is_some_and(|m| {
        super::super::region_objects::has_selectable_region(
            m,
            track_visible,
            track_locked,
            track_selected,
        )
    });
    let can_marquee = can_edit || has_region_object;
    let quick_delete = if transform_tool {
        None
    } else {
        quick_delete_early(
            ui,
            &pointer,
            music_rect,
            content_rect,
            view,
            midi,
            track_visible,
            track_selected,
            track_locked,
            quick_delete_mode,
        )
    };
    sel_press(
        ui,
        &mut state,
        content_rect,
        music_rect,
        view,
        midi,
        model,
        selected,
        sel_rect,
        quantize,
        ppq,
        bar_line_data,
        &eff_rects,
        track_visible,
        track_selected,
        track_locked,
        additive,
        subtract,
        &pointer,
        can_edit,
        drag_mode,
        transform_tool,
    );
    edge_gesture_frame(
        ui,
        &mut state,
        view,
        content_rect,
        sel_rect,
        selection_warp,
        selection_velocity_delta,
        velocity_ghost_notes,
        &pointer,
    );
    note_drag_frame(
        ui,
        &mut state,
        view,
        content_rect,
        music_rect,
        quantize,
        ppq,
        bar_line_data,
        total_ticks,
        vertical,
        sel_rect,
        note_drag_delta,
        region_drag_preview,
        &pointer,
        midi,
        selected,
        track_visible,
        track_selected,
        track_locked,
    );
    sel_resize_frame(
        ui,
        &mut state,
        view,
        content_rect,
        music_rect,
        quantize,
        ppq,
        bar_line_data,
        total_ticks,
        sel_rect,
        note_resize_delta,
        &pointer,
    );
    sel_riff_frame(
        ui,
        &mut state,
        view,
        content_rect,
        music_rect,
        quantize,
        ppq,
        bar_line_data,
        total_ticks,
        riff_repeat,
        sel_rect,
        &pointer,
    );
    // 放在 Riff 之后：Riff 无状态时会清理 preview_rects，不能清掉变速/变换预览。
    sel_scale_frame(
        ui,
        &mut state,
        view,
        content_rect,
        music_rect,
        quantize,
        ppq,
        bar_line_data,
        total_ticks,
        sel_rect,
        selection_scale_delta,
        &pointer,
    );
    super::transform::transform_frame(
        ui,
        &mut state,
        view,
        content_rect,
        music_rect,
        quantize,
        ppq,
        bar_line_data,
        total_ticks,
        sel_rect,
        transform_delta,
        &pointer,
        midi,
        selected,
        track_visible,
        track_selected,
        track_locked,
    );
    if can_edit {
        single_note_resize_frame(
            ui,
            &mut state,
            view,
            content_rect,
            music_rect,
            quantize,
            ppq,
            bar_line_data,
            total_ticks,
            &mut pencil_note_drag,
            &pointer,
            midi,
        );
        single_note_move_frame(
            ui,
            &mut state,
            view,
            content_rect,
            music_rect,
            quantize,
            ppq,
            bar_line_data,
            total_ticks,
            midi,
            selected,
            vertical,
            note_drag_delta,
            &mut pencil_note_drag,
            &pointer,
        );
    }
    let note_event: SelNoteEvent = if transform_tool {
        None
    } else {
        handle_double_click_create(
            ui,
            &pointer,
            &mut state,
            &quick_delete,
            music_rect,
            content_rect,
            view,
            midi,
            write_track,
            track_visible,
            conductor_idx,
            quantize,
            ppq,
            bar_line_data,
            default_gate,
        )
    };
    handle_sel_marquee(
        ui,
        &state,
        can_marquee,
        content_rect,
        music_rect,
        view,
        quantize,
        ppq,
        bar_line_data,
        total_ticks,
        cursor_tick,
        note_drag_delta,
        note_resize_delta,
        selection_scale_delta,
        transform_delta,
        riff_repeat,
        selection_warp,
        selection_velocity_delta,
        &pencil_note_drag,
        selected,
        sel_rect,
        midi,
        model,
        track_visible,
        track_selected,
        track_locked,
        vertical,
    );
    state.save(ui);
    (
        state.ghost_notes,
        state.hidden_notes,
        state.preview_reqs,
        note_event,
        pencil_note_drag,
        quick_delete,
    )
}
