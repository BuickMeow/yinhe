//! 选区右缘整体变速 / 右下角 Riff 重复状态机。

use eframe::egui;

use yinhe_editor_core::document::note_edit::{scale_selection_note_bounds, scale_selection_rect};
use yinhe_editor_core::quantize::QuantizePreset;
use yinhe_types::TimeSigEvent;

use super::feedback::{RiffDragFeedback, set_riff};
use super::interact::{clamped_local, drag_scroll_and_clamp};
use super::state::SelDragFrameState;
use crate::selection::drag::{main_cross_x_y, main_px_to_tick_dir};

fn snapped_main_tick(
    view: &yinhe_types::PianoRollView,
    local: egui::Pos2,
    quantize: QuantizePreset,
    ppq: u32,
    bar_line_data: Option<(u32, u8, u8, &[TimeSigEvent])>,
) -> (f64, f32) {
    let (main_px, cross_px) = main_cross_x_y(view, (local.x, local.y));
    let raw = main_px_to_tick_dir(view, main_px);
    let tick = crate::view_interaction::snap_tick(raw, quantize, ppq, bar_line_data);
    (tick, cross_px)
}

/// 变速提交跨度：拖拽预览与松手提交共用同一取整规则。
fn resolved_scale_span(raw_span: f64) -> f64 {
    raw_span.round().max(1.0)
}

/// 当前变速比例下的选框预览（与核心 scale_sel_ticks 共用映射）。
fn scale_preview_rects(
    sel_rect: &yinhe_editor_core::edit_state::SelRectState,
    t0: f64,
    old_span: f64,
    new_span: f64,
) -> Vec<(f64, f64, u8, u8)> {
    let factor = new_span / old_span;
    sel_rect
        .rects
        .iter()
        .map(|&r| scale_selection_rect(t0, factor, r))
        .collect()
}

/// 按最终跨度重建选区变速 ghost 与 hidden（拖拽帧与松手帧共用）。
#[allow(clippy::too_many_arguments)]
fn rebuild_scale_ghost(
    state: &mut SelDragFrameState,
    view: &yinhe_types::PianoRollView,
    content_rect: egui::Rect,
    music_rect: egui::Rect,
    t0: f64,
    old_span: f64,
    new_span: f64,
) {
    state.ghost_notes.clear();
    state.hidden_notes.clear();
    let Some(notes) = state.drag_notes.as_ref() else {
        return;
    };
    let factor = new_span / old_span;
    let (tick_lo, tick_hi) = view.visible_tick_range(music_rect.width());
    let (key_lo, key_hi) =
        view.visible_cross_range(view.cross_axis_len(content_rect.width(), content_rect.height()));
    for info in notes.iter() {
        if info.key < key_lo || info.key > key_hi {
            continue;
        }
        let (new_start, new_end) =
            scale_selection_note_bounds(t0, factor, info.start_tick, info.end_tick);
        if f64::from(new_start) >= tick_hi || f64::from(new_end) <= tick_lo {
            continue;
        }
        state
            .ghost_notes
            .push((new_start, new_end, info.key, info.track, info.velocity));
        if f64::from(info.start_tick) < tick_hi && f64::from(info.end_tick) > tick_lo {
            state
                .hidden_notes
                .push(yinhe_types::HiddenNoteEntry::from_note(
                    info.id,
                    info.key,
                    info.start_tick,
                    info.end_tick,
                    info.track,
                    info.velocity,
                ));
        }
    }
}

/// 选区右缘整体变速：左边界固定，右边界按量化跟随指针。
#[allow(clippy::too_many_arguments)]
pub(crate) fn sel_scale_frame(
    ui: &mut egui::Ui,
    state: &mut SelDragFrameState,
    view: &mut yinhe_types::PianoRollView,
    content_rect: egui::Rect,
    music_rect: egui::Rect,
    quantize: QuantizePreset,
    ppq: u32,
    bar_line_data: Option<(u32, u8, u8, &[TimeSigEvent])>,
    total_ticks: f64,
    sel_rect: &mut yinhe_editor_core::edit_state::SelRectState,
    selection_scale_delta: &mut Option<u64>,
    pointer: &egui::PointerState,
) {
    let Some((t0, t1)) = state.sel_scale_state else {
        return;
    };
    let interval = quantize.tick_interval(ppq).max(1) as f64;
    let old_span = (t1 - t0).max(1.0);
    let min_span = old_span.min(interval).max(1.0);

    if pointer.primary_down()
        && !pointer.primary_pressed()
        && let Some(pos) = pointer.hover_pos()
    {
        drag_scroll_and_clamp(ui, view, content_rect, music_rect, total_ticks, pos);
        let (local_x, local_y) = clamped_local(pos, content_rect, music_rect);
        let local = egui::pos2(local_x, local_y);
        let (tick, _) = snapped_main_tick(view, local, quantize, ppq, bar_line_data);
        let new_span = resolved_scale_span((tick - t0).max(min_span));
        let dt = (new_span - old_span).round() as i64;
        let preview = scale_preview_rects(sel_rect, t0, old_span, new_span);
        sel_rect.set_preview_rects(preview);

        // ghost：选中音符相对 t0 等比缩放，原位置隐藏。
        rebuild_scale_ghost(
            state,
            view,
            content_rect,
            music_rect,
            t0,
            old_span,
            new_span,
        );
        crate::widgets::tooltip::draw_hover_tooltip(
            ui.ctx(),
            &[crate::widgets::tooltip::drag_line_i(
                "span",
                new_span.round() as i64,
                dt,
            )],
            pos.x,
            pos.y,
        );
        ui.ctx().request_repaint();
    }

    if pointer.primary_released() {
        if let Some(pos) = pointer.hover_pos() {
            let (local_x, local_y) = clamped_local(pos, content_rect, music_rect);
            let local = egui::pos2(local_x, local_y);
            let (tick, _) = snapped_main_tick(view, local, quantize, ppq, bar_line_data);
            let committed_span = resolved_scale_span((tick - t0).max(min_span));
            *selection_scale_delta = Some(committed_span as u64);
            // 松手帧保留最终预览：ghost/hidden 按提交后的整数跨度生成，
            // 选框用 preview_rects 显示最终范围，等模型刷新后再撤掉。
            rebuild_scale_ghost(
                state,
                view,
                content_rect,
                music_rect,
                t0,
                old_span,
                committed_span,
            );
            let preview = scale_preview_rects(sel_rect, t0, old_span, committed_span);
            sel_rect.cancel_resize();
            sel_rect.set_preview_rects(preview);
        } else {
            sel_rect.cancel_resize();
        }
        state.sel_scale_state = None;
        state.drag_notes = None;
    }
}

/// Riff 的延伸步数：横向 tick、纵向 key。`t0/t1/k0/k1` 是原始选区。
fn riff_extents_at(
    view: &yinhe_types::PianoRollView,
    local: egui::Pos2,
    quantize: QuantizePreset,
    ppq: u32,
    bar_line_data: Option<(u32, u8, u8, &[TimeSigEvent])>,
    rect: (f64, f64, u8, u8),
) -> (i64, i64) {
    let (t0, t1, k0, k1) = rect;
    let (tick, cross_px) = snapped_main_tick(view, local, quantize, ppq, bar_line_data);
    let extent = if tick > t1 {
        (tick - t1).round() as i64
    } else if tick < t0 {
        -((t0 - tick).round() as i64)
    } else {
        0
    };
    let key = i64::from(view.cross_px_to_key(cross_px));
    let extent_y = if key > i64::from(k1) {
        key - i64::from(k1)
    } else if key < i64::from(k0) {
        key - i64::from(k0)
    } else {
        0
    };
    (extent, extent_y)
}

/// 右下角 Riff：横向按量化延伸 tick，纵向按 key 延伸；拖动中实时预览
/// “原选区 + 重复范围”的总框，松手提交。
#[allow(clippy::too_many_arguments)]
pub(crate) fn sel_riff_frame(
    ui: &mut egui::Ui,
    state: &mut SelDragFrameState,
    view: &mut yinhe_types::PianoRollView,
    content_rect: egui::Rect,
    music_rect: egui::Rect,
    quantize: QuantizePreset,
    ppq: u32,
    bar_line_data: Option<(u32, u8, u8, &[TimeSigEvent])>,
    total_ticks: f64,
    riff_repeat: &mut Option<(i64, i64)>,
    sel_rect: &mut yinhe_editor_core::edit_state::SelRectState,
    pointer: &egui::PointerState,
) {
    let Some((t0, t1, k0, k1)) = state.sel_riff_state else {
        // 状态被兜底清理（失焦/指针丢失）时不要留下预览框。
        sel_rect.clear_preview_rects();
        return;
    };

    let period_ticks = (t1 - t0).round().max(1.0) as i64;
    let period_keys = i64::from(k1) + 1 - i64::from(k0);
    if pointer.primary_down()
        && !pointer.primary_pressed()
        && let Some(pos) = pointer.hover_pos()
    {
        drag_scroll_and_clamp(ui, view, content_rect, music_rect, total_ticks, pos);
        let (local_x, local_y) = clamped_local(pos, content_rect, music_rect);
        let local = egui::pos2(local_x, local_y);
        let (extent, extent_y) =
            riff_extents_at(view, local, quantize, ppq, bar_line_data, (t0, t1, k0, k1));
        set_riff(
            ui.ctx(),
            RiffDragFeedback {
                extent_ticks: extent,
                extent_keys: extent_y,
                period_ticks,
                period_keys,
            },
        );
        if extent == 0 && extent_y == 0 {
            sel_rect.clear_preview_rects();
        } else {
            let rect = yinhe_editor_core::selection_handle::riff_expanded_rect(
                t0, t1, k0, k1, extent, extent_y,
            );
            sel_rect.set_preview_rects(vec![rect]);
        }
        ui.ctx().request_repaint();
    }

    if pointer.primary_released() {
        let mut committed = false;
        if let Some(pos) = pointer.hover_pos() {
            let (local_x, local_y) = clamped_local(pos, content_rect, music_rect);
            let local = egui::pos2(local_x, local_y);
            let (extent, extent_y) =
                riff_extents_at(view, local, quantize, ppq, bar_line_data, (t0, t1, k0, k1));
            set_riff(
                ui.ctx(),
                RiffDragFeedback {
                    extent_ticks: extent,
                    extent_keys: extent_y,
                    period_ticks,
                    period_keys,
                },
            );
            if extent != 0 || extent_y != 0 {
                *riff_repeat = Some((extent, extent_y));
                committed = true;
            }
        }
        if !committed {
            // 零步长松手：预览回到原始选框。非零预览保留到本帧 overlay
            // 绘制之后，由 `handle_riff_repeat` 落成正式选区。
            sel_rect.clear_preview_rects();
        }
        state.sel_riff_state = None;
    }
}
