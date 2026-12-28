//! 单音符移动状态机（不用先选中，与铅笔一致）：release 提交 `PencilNoteDrag::Move`，Alt 复制走 `note_drag_delta` 通道。

use eframe::egui;

use yinhe_editor_core::document::note_edit::translate_note_tick;
use yinhe_editor_core::quantize::QuantizePreset;
use yinhe_types::TimeSigEvent;

use super::interact::{clamped_local, drag_scroll_and_clamp};
use super::state::SelDragFrameState;
use crate::selection::drag::{main_cross_x_y, main_px_to_tick_dir};

/// 单音符移动的目标结果：有效位移与吸附后的新位置。
#[derive(Clone, Copy)]
struct SingleMoveTarget {
    new_start: u32,
    new_key: u8,
    eff_dt: i64,
    eff_dk: i32,
}

/// 指针位置对应的单音符移动目标（预览与提交共用同一套吸附/边界规则）。
#[allow(clippy::too_many_arguments)]
fn resolve_single_move_target(
    ui: &egui::Ui,
    view: &yinhe_types::PianoRollView,
    content_rect: egui::Rect,
    music_rect: egui::Rect,
    pos: egui::Pos2,
    quantize: QuantizePreset,
    ppq: u32,
    bar_line_data: Option<(u32, u8, u8, &[TimeSigEvent])>,
    orig_start: u32,
    orig_key: u8,
    press_tick: f64,
    vertical: bool,
) -> SingleMoveTarget {
    let (local_x, local_y) = clamped_local(pos, content_rect, music_rect);
    let (main_px, cross_px) = main_cross_x_y(view, (local_x, local_y));
    let raw_tick = main_px_to_tick_dir(view, main_px);
    let snapped_tick = crate::view_interaction::snap_tick(raw_tick, quantize, ppq, bar_line_data);
    let raw_dt = super::free_quant::delta(
        ui,
        "free_quant_sel_note",
        raw_tick,
        press_tick,
        snapped_tick,
        quantize,
        ppq,
        main_px,
    );
    let raw_dk = if vertical {
        0
    } else {
        i32::from(view.cross_px_to_key(cross_px)) - i32::from(orig_key)
    };
    let new_start = translate_note_tick(orig_start, raw_dt);
    let new_key = (i32::from(orig_key) + raw_dk).clamp(0, yinhe_types::MAX_KEY as i32) as u8;
    SingleMoveTarget {
        new_start,
        new_key,
        eff_dt: i64::from(new_start) - i64::from(orig_start),
        eff_dk: i32::from(new_key) - i32::from(orig_key),
    }
}

/// 写入单音符移动 ghost；`hide_original` 为 true 时同时隐藏原音符。
#[allow(clippy::too_many_arguments)]
fn push_single_move_ghost(
    state: &mut SelDragFrameState,
    trk: u16,
    orig_start: u32,
    orig_end: u32,
    orig_key: u8,
    orig_id: u32,
    note_vel: u8,
    target: SingleMoveTarget,
    hide_original: bool,
) {
    state.ghost_notes.push((
        target.new_start,
        target.new_start + (orig_end - orig_start),
        target.new_key,
        trk,
        note_vel,
    ));
    if hide_original {
        state
            .hidden_notes
            .push(yinhe_types::HiddenNoteEntry::from_note(
                orig_id, orig_key, orig_start, orig_end, trk, note_vel,
            ));
    }
}

/// 单音符移动状态机（不用先选中，与铅笔一致）：
/// release 提交 `PencilNoteDrag::Move`，Alt 拖拽复制走 `note_drag_delta` 通道。
#[allow(clippy::too_many_arguments)]
pub(crate) fn single_note_move_frame(
    ui: &mut egui::Ui,
    state: &mut SelDragFrameState,
    view: &mut yinhe_types::PianoRollView,
    content_rect: egui::Rect,
    music_rect: egui::Rect,
    quantize: QuantizePreset,
    ppq: u32,
    bar_line_data: Option<(u32, u8, u8, &[TimeSigEvent])>,
    total_ticks: f64,
    midi: Option<&dyn yinhe_types::NoteSource>,
    selected: &mut yinhe_core::Selection,
    vertical: bool,
    note_drag_delta: &mut Option<crate::piano_view::NoteDragDelta>,
    pencil_note_drag: &mut Option<yinhe_types::PencilNoteDrag>,
    pointer: &egui::PointerState,
) {
    // ── Single-note move: 直接拖动未选中音符（不用先选中，与铅笔一致）──
    if let Some((trk, orig_start, orig_key, orig_end, press_tick, last_dk, alt, orig_id)) =
        state.sel_note_move
    {
        let note_vel = crate::piano_view::pencil::note_velocity(midi, trk, orig_start, orig_key)
            .unwrap_or(100);
        // Drag：实时显示 ghost + hidden + tooltip
        if pointer.primary_down()
            && !pointer.primary_pressed()
            && let Some(pos) = pointer.hover_pos()
        {
            drag_scroll_and_clamp(ui, view, content_rect, music_rect, total_ticks, pos);
            let target = resolve_single_move_target(
                ui,
                view,
                content_rect,
                music_rect,
                pos,
                quantize,
                ppq,
                bar_line_data,
                orig_start,
                orig_key,
                press_tick,
                vertical,
            );
            let new_start = target.new_start;
            let new_key = target.new_key;
            let eff_dt = target.eff_dt;
            let eff_dk = target.eff_dk;
            if eff_dt != 0 || eff_dk != 0 {
                state.single_note_had_moved = true;
            }
            // Alt（复制模式）：原音符保留可见，不 push hidden_notes。
            push_single_move_ghost(
                state, trk, orig_start, orig_end, orig_key, orig_id, note_vel, target, !alt,
            );

            // 音符预览：每变化 1 key 触发一次（gate 长度，原力度）。
            // 力度阈值过滤统一在 `send_note_previews`。
            if eff_dk != last_dk {
                state.sel_note_move = Some((
                    trk, orig_start, orig_key, orig_end, press_tick, eff_dk, alt, orig_id,
                ));
                if let Some(vel) =
                    crate::piano_view::pencil::note_velocity(midi, trk, orig_start, orig_key)
                {
                    state.preview_reqs.push(crate::piano_view::PreviewReq::Note(
                        crate::piano_view::NotePreview {
                            track: trk,
                            key: new_key,
                            velocity: Some(vel),
                            target_tick: new_start,
                            duration_ticks: orig_end - orig_start,
                        },
                    ));
                }
            }

            // ── Tooltip：有效绝对值 + 相对变化量 ──
            let lines = vec![
                crate::widgets::tooltip::drag_line_i("tick", i64::from(new_start), eff_dt),
                crate::widgets::tooltip::drag_line_i("key", i64::from(new_key), i64::from(eff_dk)),
            ];
            crate::widgets::tooltip::draw_hover_tooltip(ui.ctx(), &lines, pos.x, pos.y);
            ui.ctx().request_repaint();
        }
        // Release：提交单音符移动（复用铅笔的 PencilNoteDrag 通道）
        if pointer.primary_released() {
            let mut dt = 0i64;
            let mut dk = 0i32;
            let mut release_target = None;
            if let Some(pos) = pointer.hover_pos() {
                let target = resolve_single_move_target(
                    ui,
                    view,
                    content_rect,
                    music_rect,
                    pos,
                    quantize,
                    ppq,
                    bar_line_data,
                    orig_start,
                    orig_key,
                    press_tick,
                    vertical,
                );
                dt = target.eff_dt;
                dk = target.eff_dk;
                release_target = Some(target);
                if dt != 0 || dk != 0 {
                    state.single_note_had_moved = true;
                }
            }
            let had_moved = state.single_note_had_moved;
            // 单击未拖动 → 选中该音符（回归“单击选中音符”）。
            if !had_moved && !alt {
                selected.clear();
                selected.add_rect_track(orig_start, orig_end, orig_key, orig_key, trk, trk);
                if orig_id != 0 {
                    selected.set_members([orig_id]);
                }
                state.preview_reqs.push(crate::piano_view::PreviewReq::Stop);
                super::free_quant::clear(ui, "free_quant_sel_note");
                state.sel_note_move = None;
                state.single_note_had_moved = false;
                return;
            }
            if alt {
                if had_moved {
                    // Alt = 复制：先把该音符置为唯一选中，再走选区复制通道
                    // （duplicate_selected_to 复制后选区跟随副本，便于连续 Alt+拖动）。
                    selected.clear();
                    selected.add_rect_track(orig_start, orig_end, orig_key, orig_key, trk, trk);
                    if orig_id != 0 {
                        selected.set_members([orig_id]);
                    }
                    *note_drag_delta =
                        Some(crate::piano_view::NoteDragDelta::chromatic(dt, dk, true));
                    // Keep ghost alive on the release frame
                    if let Some(target) = release_target {
                        push_single_move_ghost(
                            state, trk, orig_start, orig_end, orig_key, orig_id, note_vel, target,
                            false,
                        );
                    }
                }
            } else {
                *pencil_note_drag = Some(yinhe_types::PencilNoteDrag::Move {
                    id: orig_id,
                    track: trk,
                    start_tick: orig_start,
                    key: orig_key,
                    delta_ticks: dt,
                    delta_keys: dk,
                });
                // Keep ghost/hidden alive on the release frame
                if let Some(target) = release_target {
                    push_single_move_ghost(
                        state, trk, orig_start, orig_end, orig_key, orig_id, note_vel, target, true,
                    );
                }
            }
            state.preview_reqs.push(crate::piano_view::PreviewReq::Stop);
            super::free_quant::clear(ui, "free_quant_sel_note");
            state.sel_note_move = None;
            state.single_note_had_moved = false;
        }
    }
}
