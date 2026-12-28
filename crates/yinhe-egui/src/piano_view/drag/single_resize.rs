//! 单音符边缘伸缩状态机（不用先选中，与铅笔一致）：release 复用铅笔的 `PencilNoteDrag` 通道提交。

use eframe::egui;

use yinhe_editor_core::ResizeSide;
use yinhe_editor_core::quantize::QuantizePreset;
use yinhe_types::TimeSigEvent;

use super::interact::{clamped_local, drag_scroll_and_clamp};
use super::state::SelDragFrameState;
use crate::selection::drag::{compute_resize_dt, main_cross_x_y, main_px_to_tick_dir};

/// 单音符单边伸缩后的 `(start, end)`：保证 gate >= 1，与核心 PencilNoteDrag 一致。
fn single_resize_bounds(
    side: ResizeSide,
    orig_start: u32,
    orig_end: u32,
    new_boundary: u32,
) -> (u32, u32) {
    match side {
        ResizeSide::Right => (orig_start, new_boundary.max(orig_start.saturating_add(1))),
        ResizeSide::Left => (new_boundary.min(orig_end.saturating_sub(1)), orig_end),
    }
}

/// 写入单音符伸缩 ghost 并隐藏原音符，返回实际 `(start, end)`。
#[allow(clippy::too_many_arguments)]
fn push_single_resize_ghost(
    state: &mut SelDragFrameState,
    side: ResizeSide,
    orig_start: u32,
    orig_end: u32,
    orig_key: u8,
    orig_id: u32,
    trk: u16,
    note_vel: u8,
    new_boundary: u32,
) -> (u32, u32) {
    let (new_start, new_end) = single_resize_bounds(side, orig_start, orig_end, new_boundary);
    state
        .ghost_notes
        .push((new_start, new_end, orig_key, trk, note_vel));
    state
        .hidden_notes
        .push(yinhe_types::HiddenNoteEntry::from_note(
            orig_id, orig_key, orig_start, orig_end, trk, note_vel,
        ));
    (new_start, new_end)
}

/// 单音符边缘伸缩状态机（不用先选中，与铅笔一致）：
/// release 复用铅笔的 `PencilNoteDrag` 通道提交。
#[allow(clippy::too_many_arguments)]
pub(crate) fn single_note_resize_frame(
    ui: &mut egui::Ui,
    state: &mut SelDragFrameState,
    view: &mut yinhe_types::PianoRollView,
    content_rect: egui::Rect,
    music_rect: egui::Rect,
    quantize: QuantizePreset,
    ppq: u32,
    bar_line_data: Option<(u32, u8, u8, &[TimeSigEvent])>,
    total_ticks: f64,
    pencil_note_drag: &mut Option<yinhe_types::PencilNoteDrag>,
    pointer: &egui::PointerState,
    midi: Option<&dyn yinhe_types::NoteSource>,
) {
    // ── Single-note edge resize: 直接伸缩音符（不用先选中，与铅笔一致）──
    if let Some((side, trk, orig_start, orig_end, orig_key, orig_id)) = state.sel_note_resize {
        let note_vel = crate::piano_view::pencil::note_velocity(midi, trk, orig_start, orig_key)
            .unwrap_or(100);
        let (boundary_tick, other_tick) = match side {
            ResizeSide::Right => (orig_end as f64, orig_start as f64),
            ResizeSide::Left => (orig_start as f64, orig_end as f64),
        };
        // Drag：实时显示 ghost + hidden
        if pointer.primary_down()
            && !pointer.primary_pressed()
            && let Some(pos) = pointer.hover_pos()
        {
            drag_scroll_and_clamp(ui, view, content_rect, music_rect, total_ticks, pos);

            let (local_x, local_y) = clamped_local(pos, content_rect, music_rect);
            let (main_px, _) = main_cross_x_y(view, (local_x, local_y));
            let raw_tick = main_px_to_tick_dir(view, main_px);
            let (new_boundary, _dt) = compute_resize_dt(
                raw_tick,
                side,
                boundary_tick,
                other_tick,
                quantize,
                ppq,
                bar_line_data,
            );

            // ghost = 新形状，hidden = 原音符
            let (new_start, new_end) = push_single_resize_ghost(
                state,
                side,
                orig_start,
                orig_end,
                orig_key,
                orig_id,
                trk,
                note_vel,
                new_boundary as u32,
            );

            // ── Tooltip：显示 ±gate ──
            let orig_gate = orig_end as i64 - orig_start as i64;
            let new_gate = i64::from(new_end) - i64::from(new_start);
            let lines = vec![crate::widgets::tooltip::drag_line_i(
                "gate",
                new_gate,
                new_gate - orig_gate,
            )];
            crate::widgets::tooltip::draw_hover_tooltip(ui.ctx(), &lines, pos.x, pos.y);
            ui.ctx().request_repaint();
        }
        // Release：提交单音符伸缩（复用铅笔的 PencilNoteDrag 通道）
        if pointer.primary_released() {
            if let Some(pos) = pointer.hover_pos() {
                let (local_x, local_y) = clamped_local(pos, content_rect, music_rect);
                let (main_px, _) = main_cross_x_y(view, (local_x, local_y));
                let raw_tick = main_px_to_tick_dir(view, main_px);
                let (new_boundary, _dt) = compute_resize_dt(
                    raw_tick,
                    side,
                    boundary_tick,
                    other_tick,
                    quantize,
                    ppq,
                    bar_line_data,
                );
                let (new_start, new_end) =
                    single_resize_bounds(side, orig_start, orig_end, new_boundary as u32);
                match side {
                    ResizeSide::Right => {
                        *pencil_note_drag = Some(yinhe_types::PencilNoteDrag::ResizeRight {
                            id: orig_id,
                            track: trk,
                            start_tick: orig_start,
                            key: orig_key,
                            new_end_tick: new_end,
                        });
                    }
                    ResizeSide::Left => {
                        *pencil_note_drag = Some(yinhe_types::PencilNoteDrag::ResizeLeft {
                            id: orig_id,
                            track: trk,
                            start_tick: orig_start,
                            key: orig_key,
                            new_start_tick: new_start,
                        });
                    }
                }
                // Keep ghost/hidden alive on the release frame
                push_single_resize_ghost(
                    state,
                    side,
                    orig_start,
                    orig_end,
                    orig_key,
                    orig_id,
                    trk,
                    note_vel,
                    new_boundary as u32,
                );
            }
            state.preview_reqs.push(crate::piano_view::PreviewReq::Stop);
            state.sel_note_resize = None;
        }
    }
}
