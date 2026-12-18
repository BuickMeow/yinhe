//! 选区整体移动状态机（note_drag）：拖拽中更新 ghost/预览/选框，release 提交变换。
//!
//! 音阶模式按音阶行等差移动（组拖/Alt 复制共用 `PitchShift::Rows`），
//! 半音模式沿用 `PitchShift::Semitones`；按下时冻结布局，每帧从原音符计算，
//! 并用整组可移动行范围约束位移，防止边界把多个音夹成同音。

use eframe::egui;

use yinhe_editor_core::quantize::QuantizePreset;
use yinhe_types::{PitchLayout, PitchShift, ScaleViewMode, TimeSigEvent};

use super::interact::{clamped_local, drag_scroll_and_clamp};
use super::state::SelDragFrameState;
use crate::selection::drag::{main_cross_x_y, main_px_to_tick_dir};

/// 当前指针位置对应的音高变换（冻结布局 + 整组行范围约束）。
fn pitch_for_drag(
    layout: &PitchLayout,
    row_range: Option<(i32, i32)>,
    origin_key: f64,
    current_key: u8,
    lock_vertical: bool,
) -> PitchShift {
    if lock_vertical {
        return PitchShift::Semitones(0);
    }
    if layout.mode == ScaleViewMode::Scale {
        let origin_key = origin_key.round().clamp(0.0, 255.0) as u16;
        let origin_row = layout.key_to_row(origin_key).unwrap_or(0) as i32;
        let current_row = layout
            .key_to_row(u16::from(current_key))
            .map(|r| r as i32)
            .unwrap_or(origin_row);
        let desired = current_row - origin_row;
        let delta_rows = match row_range {
            Some((min_row, max_row)) => {
                let d_min = -min_row;
                let d_max = layout.row_count() as i32 - 1 - max_row;
                if d_min <= d_max {
                    desired.clamp(d_min, d_max)
                } else {
                    0
                }
            }
            None => desired,
        };
        PitchShift::Rows {
            layout: layout.clone(),
            delta_rows,
        }
    } else {
        let dk = i32::from(current_key) - origin_key.round() as i32;
        PitchShift::Semitones(dk)
    }
}

/// 选区整体移动状态机（note_drag）：拖拽中更新 ghost/预览/选框，
/// release 提交 delta（普通移动与 Alt 复制共用 `note_drag_delta` 通道）。
#[allow(clippy::too_many_arguments)]
pub(crate) fn note_drag_frame(
    ui: &mut egui::Ui,
    state: &mut SelDragFrameState,
    view: &mut yinhe_types::PianoRollView,
    content_rect: egui::Rect,
    music_rect: egui::Rect,
    quantize: QuantizePreset,
    ppq: u32,
    bar_line_data: Option<(u32, u8, u8, &[TimeSigEvent])>,
    total_ticks: f64,
    vertical: bool,
    sel_rect: &mut yinhe_editor_core::edit_state::SelRectState,
    note_drag_delta: &mut Option<crate::piano_view::NoteDragDelta>,
    pointer: &egui::PointerState,
) {
    // Note drag: use pre-computed data for ghost/hidden, store delta only on release
    if let Some((origin_tick, origin_key, alt)) = state.note_drag_origin
        && let Some(ref notes) = state.drag_notes
    {
        let layout = state
            .note_drag_layout
            .clone()
            .unwrap_or_else(|| view.layout.clone());
        let row_range = state.note_drag_row_range;
        if pointer.primary_down()
            && !pointer.primary_pressed()
            && let Some(pos) = pointer.hover_pos()
        {
            drag_scroll_and_clamp(ui, view, content_rect, music_rect, total_ticks, pos);

            let (local_x, local_y) = clamped_local(pos, content_rect, music_rect);
            let (main_px, cross_px) = main_cross_x_y(view, (local_x, local_y));
            let raw_tick = main_px_to_tick_dir(view, main_px);
            let snapped_tick =
                crate::view_interaction::snap_tick(raw_tick, quantize, ppq, bar_line_data);
            let current_key = view.cross_px_to_key(cross_px);
            let dt = super::free_quant::delta(
                ui,
                "free_quant_note_drag",
                raw_tick,
                origin_tick,
                snapped_tick,
                quantize,
                ppq,
            );
            // 垂直选框（垂直工具或空区域框选自动生成的全键选框）：只能水平移动。
            let lock_vertical = vertical || sel_rect.has_auto_vertical();
            let pitch = pitch_for_drag(&layout, row_range, origin_key, current_key, lock_vertical);

            if dt != 0 || !pitch.is_zero() {
                state.note_drag_had_moved = true;
            }

            // O(N) — just apply transform to pre-computed data, no midi lookup.
            // 视口裁剪：视口外的 ghost/hidden 不影响渲染，不构建
            //（全选拖拽每帧从 GB 级降到可见音符数）。每帧重建，滚动后
            // 新进入视口的音符在当帧即被纳入。
            // Alt（复制模式）：原音符保留可见，不 push hidden_notes。
            let main_len = view.main_axis_len(content_rect.width(), content_rect.height());
            let (tick_lo, tick_hi) = view.visible_main_range(main_len);
            let cross_len = view.cross_axis_len(content_rect.width(), content_rect.height());
            let (key_lo, key_hi) = view.visible_cross_range(cross_len);
            for info in notes.iter() {
                let new_tick = (info.start_tick as i64 + dt).max(0) as u32;
                let new_key = pitch.map_key(info.key);
                let length = info.end_tick - info.start_tick;
                let new_end = new_tick + length;
                if new_key >= key_lo
                    && new_key <= key_hi
                    && (new_tick as f64) < tick_hi
                    && (new_end as f64) > tick_lo
                {
                    state
                        .ghost_notes
                        .push((new_tick, new_end, new_key, info.track));
                }
                if !alt
                    && info.key >= key_lo
                    && info.key <= key_hi
                    && (info.start_tick as f64) < tick_hi
                    && (info.end_tick as f64) > tick_lo
                {
                    state
                        .hidden_notes
                        .push((info.track, info.start_tick, info.key));
                }
            }

            sel_rect.update_drag_pitch(dt, &pitch);

            // 音符听觉预览：每变化一个音级/半音触发一次整组选中音符。
            // 哑音（vel ≤ 1）不参与预览：精确力度阈值过滤在 `send_note_previews`，
            // 这里先剔除 99% 以上的隐藏音符，避免全选拖拽构建 GB 级预览列表。
            let amount = pitch.amount();
            if amount != state.preview_last_dk || (!pitch.is_zero() && state.preview_last_dk == 0) {
                state.preview_last_dk = amount;
                state.preview_reqs = notes
                    .iter()
                    .filter(|info| info.velocity > 1)
                    .map(|info| {
                        crate::piano_view::PreviewReq::Note(crate::piano_view::NotePreview {
                            track: info.track,
                            key: pitch.map_key(info.key),
                            velocity: Some(info.velocity),
                            target_tick: (info.start_tick as i64 + dt).max(0) as u32,
                            duration_ticks: info.end_tick - info.start_tick,
                        })
                    })
                    .collect();
                ui.data_mut(|d| {
                    d.insert_persisted(
                        ui.scope_id().with("note_drag_preview_dk"),
                        state.preview_last_dk,
                    )
                });
            }

            // ── Tooltip：显示 ±tick / ±音级(或半音) ──
            let lines = vec![
                crate::view_interaction::format_signed("tick", dt),
                crate::view_interaction::format_signed("key", i64::from(amount)),
            ];
            crate::widgets::tooltip::draw_hover_tooltip(ui.ctx(), &lines, pos.x, pos.y);
            ui.ctx().request_repaint();
        }
        if pointer.primary_released() {
            let mut dt = 0i64;
            let mut pitch = PitchShift::Semitones(0);
            if let Some(pos) = pointer.hover_pos() {
                let (local_x, local_y) = clamped_local(pos, content_rect, music_rect);
                let (main_px, cross_px) = main_cross_x_y(view, (local_x, local_y));
                let raw_tick = main_px_to_tick_dir(view, main_px);
                let snapped_tick =
                    crate::view_interaction::snap_tick(raw_tick, quantize, ppq, bar_line_data);
                let current_key = view.cross_px_to_key(cross_px);
                dt = super::free_quant::delta(
                    ui,
                    "free_quant_note_drag",
                    raw_tick,
                    origin_tick,
                    snapped_tick,
                    quantize,
                    ppq,
                );
                let lock_vertical = vertical || sel_rect.has_auto_vertical();
                pitch = pitch_for_drag(&layout, row_range, origin_key, current_key, lock_vertical);
                if dt != 0 || !pitch.is_zero() {
                    state.note_drag_had_moved = true;
                }
            }
            let had_moved = state.note_drag_had_moved;
            if alt && !had_moved {
                // 纯点击不复制：取消拖动并停止按下时的持续试听。
                sel_rect.cancel_drag();
                state.preview_reqs.push(crate::piano_view::PreviewReq::Stop);
            } else {
                *note_drag_delta = Some(crate::piano_view::NoteDragDelta {
                    delta_ticks: dt,
                    pitch: pitch.clone(),
                    alt,
                });
                sel_rect.update_drag_pitch(dt, &pitch);
                let has_notes = !notes.is_empty();
                if has_notes {
                    let main_len = view.main_axis_len(content_rect.width(), content_rect.height());
                    let (tick_lo, tick_hi) = view.visible_main_range(main_len);
                    let cross_len =
                        view.cross_axis_len(content_rect.width(), content_rect.height());
                    let (key_lo, key_hi) = view.visible_cross_range(cross_len);
                    for info in notes.iter() {
                        let new_tick = (info.start_tick as i64 + dt).max(0) as u32;
                        let new_key = pitch.map_key(info.key);
                        let length = info.end_tick - info.start_tick;
                        let new_end = new_tick + length;
                        if new_key >= key_lo
                            && new_key <= key_hi
                            && (new_tick as f64) < tick_hi
                            && (new_end as f64) > tick_lo
                        {
                            state
                                .ghost_notes
                                .push((new_tick, new_end, new_key, info.track));
                        }
                        if !alt
                            && info.key >= key_lo
                            && info.key <= key_hi
                            && (info.start_tick as f64) < tick_hi
                            && (info.end_tick as f64) > tick_lo
                        {
                            state
                                .hidden_notes
                                .push((info.track, info.start_tick, info.key));
                        }
                    }
                    state.preview_reqs.push(crate::piano_view::PreviewReq::Stop);
                }
                sel_rect.end_drag();
            }
            super::free_quant::clear(ui, "free_quant_note_drag");
            state.note_drag_origin = None;
            state.note_drag_layout = None;
            state.note_drag_row_range = None;
            state.drag_notes = None;
            state.note_drag_had_moved = false;
        }
    }
}
