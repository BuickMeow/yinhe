//! 选区边缘缩放状态机（sel_resize）：拖拽中更新 ghost/选框，release 提交 `note_resize_delta`。

use eframe::egui;

use yinhe_editor_core::ResizeSide;
use yinhe_editor_core::document::note_edit::resize_note_bounds;
use yinhe_editor_core::quantize::QuantizePreset;
use yinhe_types::TimeSigEvent;

use super::interact::{clamped_local, drag_scroll_and_clamp};
use super::state::SelDragFrameState;
use crate::selection::drag::{compute_resize_dt, main_cross_x_y, main_px_to_tick_dir};

/// 选区边缘伸缩预览：每个音符按核心同一夹紧规则生成 ghost，并隐藏原位置。
/// 拖动帧与松手帧共用，避免边界规则或裁剪条件分叉。
#[allow(clippy::too_many_arguments)]
fn push_resize_ghost(
    state: &mut SelDragFrameState,
    notes: &[super::SelDragNoteInfo],
    side: ResizeSide,
    dt: i64,
    min_gate: u32,
    tick_lo: f64,
    tick_hi: f64,
    key_lo: u8,
    key_hi: u8,
) {
    for info in notes.iter() {
        if info.key < key_lo || info.key > key_hi {
            continue;
        }
        let (new_start, new_end) =
            resize_note_bounds(side, info.start_tick, info.end_tick, dt, min_gate);
        if (new_end as f64) > tick_lo && (new_start as f64) < tick_hi {
            state
                .ghost_notes
                .push((new_start, new_end, info.key, info.track, info.velocity));
        }
        if (info.start_tick as f64) < tick_hi && (info.end_tick as f64) > tick_lo {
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

/// 选区边缘缩放状态机（sel_resize）：拖拽中更新 ghost/选框，
/// release 提交 `note_resize_delta`。
#[allow(clippy::too_many_arguments)]
pub(crate) fn sel_resize_frame(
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
    note_resize_delta: &mut Option<(ResizeSide, i64)>,
    pointer: &egui::PointerState,
) {
    // ── Resize drag: 边缘拖动伸缩选中音符 ──
    if let Some((side, origin_boundary_tick, other_boundary_tick)) = state.sel_resize_state
        && let Some(notes) = state.drag_notes.clone()
    {
        let min_gate = quantize.tick_interval(ppq).max(1);
        // Drag：实时显示 ghost + 更新 sel_rect
        if pointer.primary_down()
            && !pointer.primary_pressed()
            && let Some(pos) = pointer.hover_pos()
        {
            drag_scroll_and_clamp(ui, view, content_rect, music_rect, total_ticks, pos);

            let (local_x, local_y) = clamped_local(pos, content_rect, music_rect);
            let (main_px, _) = main_cross_x_y(view, (local_x, local_y));
            let raw_tick = main_px_to_tick_dir(view, main_px);
            let (_new_boundary, dt) = compute_resize_dt(
                raw_tick,
                side,
                origin_boundary_tick,
                other_boundary_tick,
                quantize,
                ppq,
                bar_line_data,
            );

            // 生成 ghost/hidden：每个音符独立 clamp（end > start + 1）。
            // 视口裁剪：视口外的 ghost/hidden 不影响渲染（每帧重建）。
            let main_len = view.main_axis_len(content_rect.width(), content_rect.height());
            let (tick_lo, tick_hi) = view.visible_main_range(main_len);
            let cross_len = view.cross_axis_len(content_rect.width(), content_rect.height());
            let (key_lo, key_hi) = view.visible_cross_range(cross_len);
            push_resize_ghost(
                state, &notes, side, dt, min_gate, tick_lo, tick_hi, key_lo, key_hi,
            );

            sel_rect.update_resize(dt);

            // ── Tooltip：首个选中音符的有效 gate + 变化量（Left 时 gate 变化 = -dt）──
            let gate_delta = match side {
                ResizeSide::Left => -dt,
                ResizeSide::Right => dt,
            };
            let lines = vec![if let Some(info) = notes.first() {
                let orig_gate = i64::from(info.end_tick) - i64::from(info.start_tick);
                let (new_start, new_end) =
                    resize_note_bounds(side, info.start_tick, info.end_tick, dt, min_gate);
                let new_gate = i64::from(new_end) - i64::from(new_start);
                crate::widgets::tooltip::drag_line_i("gate", new_gate, new_gate - orig_gate)
            } else {
                crate::widgets::tooltip::drag_line("gate", gate_delta, gate_delta)
            }];
            crate::widgets::tooltip::draw_hover_tooltip(ui.ctx(), &lines, pos.x, pos.y);
            ui.ctx().request_repaint();
        }
        // Release：提交 dt
        if pointer.primary_released() {
            if let Some(pos) = pointer.hover_pos() {
                let (local_x, local_y) = clamped_local(pos, content_rect, music_rect);
                let (main_px, _) = main_cross_x_y(view, (local_x, local_y));
                let raw_tick = main_px_to_tick_dir(view, main_px);
                let (_new_boundary, dt) = compute_resize_dt(
                    raw_tick,
                    side,
                    origin_boundary_tick,
                    other_boundary_tick,
                    quantize,
                    ppq,
                    bar_line_data,
                );
                *note_resize_delta = Some((side, dt));
                sel_rect.update_resize(dt);

                // Keep ghost/hidden alive on the release frame（同样视口裁剪）
                let main_len = view.main_axis_len(content_rect.width(), content_rect.height());
                let (tick_lo, tick_hi) = view.visible_main_range(main_len);
                let cross_len = view.cross_axis_len(content_rect.width(), content_rect.height());
                let (key_lo, key_hi) = view.visible_cross_range(cross_len);
                push_resize_ghost(
                    state, &notes, side, dt, min_gate, tick_lo, tick_hi, key_lo, key_hi,
                );
            }
            sel_rect.end_resize();
            state.sel_resize_state = None;
            state.drag_notes = None;
        }
    }
}
