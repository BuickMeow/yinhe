use std::collections::HashSet;

use eframe::egui;

use yinhe_types::{ArRowLayout, ArrangementView, HiddenNotes};

use super::types::GhostNote;
use crate::selection::drag::rect_main_edge_hit;

use super::types::{
    arrange_snapped_bounds, auto_scroll_arrange, build_ghosts_for_move, build_ghosts_for_scale,
    is_inside_sel_rect, is_on_am_row,
};

#[allow(clippy::too_many_arguments)]
pub(crate) fn sel_drag_frame_arrange(
    ui: &mut egui::Ui,
    content_rect: egui::Rect,
    hit_rect: egui::Rect,
    view: &mut ArrangementView,
    row_layout: &ArRowLayout,
    data: &crate::arrange::ArrangeData<'_>,
    edit: &mut crate::arrange::ArrangeEdit<'_>,
    vertical: bool,
    drag_mode: crate::widgets::selection_actions::SelectionDragMode,
) -> (Vec<GhostNote>, HiddenNotes, Option<egui::Rect>) {
    let mut ghost_notes: Vec<GhostNote> = Vec::new();
    let mut hidden_notes = HiddenNotes::default();
    let mut drag_rect: Option<egui::Rect> = None;
    let sel_id = ui.scope_id().with("sel_drag_arr");
    let mut drag: Option<((f64, f32), egui::Pos2)> =
        ui.data_mut(|d| d.get_persisted(sel_id)).unwrap_or(None);
    type ArrMoveDrag = ((f64, f32), (f64, f32), bool);
    let move_drag_id = ui.scope_id().with("arr_move_drag");
    let mut move_drag: Option<ArrMoveDrag> = ui
        .data_mut(|d| d.get_persisted(move_drag_id))
        .unwrap_or(None);
    let move_orig_id = ui.scope_id().with("arr_move_orig_sel");
    let mut move_orig_sel: Vec<(f64, f64, usize, usize)> = ui
        .data_mut(|d| d.get_persisted(move_orig_id))
        .unwrap_or_default();
    let move_had_moved_id = ui.scope_id().with("arr_move_had_moved");
    let mut move_had_moved: bool = ui
        .data_mut(|d| d.get_persisted(move_had_moved_id))
        .unwrap_or(false);
    // 拖拽启动时收集一次的选中音符（每帧只做视口裁剪，避免全选区重扫）。
    type ArrMoveNotes = std::sync::Arc<Vec<crate::selection::drag::CollectedNote>>;
    let move_notes_id = ui.scope_id().with("arr_move_notes");
    let mut move_notes: Option<ArrMoveNotes> = ui
        .data_mut(|d| d.get_persisted(move_notes_id))
        .unwrap_or(None);
    // 选区内容的最左 tick（音符 / 选框 / 自动化事件的下界）；拖拽时据此把
    // delta 截断，使内容不能越过 tick 0。启动时算一次，避免每帧全选区重扫。
    let move_min_tick_id = ui.scope_id().with("arr_move_min_tick");
    let mut move_min_tick: f64 = ui
        .data_mut(|d| d.get_persisted(move_min_tick_id))
        .unwrap_or(f64::INFINITY);
    let scale_state_id = ui.scope_id().with("arr_scale_state");
    let mut scale_state: Option<(f64, f64, usize, usize)> = ui
        .data_mut(|d| d.get_persisted(scale_state_id))
        .unwrap_or(None);
    let scale_notes_id = ui.scope_id().with("arr_scale_notes");
    let mut scale_notes: Option<ArrMoveNotes> = ui
        .data_mut(|d| d.get_persisted(scale_notes_id))
        .unwrap_or(None);
    let riff_state_id = ui.scope_id().with("arr_riff_state");
    let mut riff_state: Option<(f64, f64, usize, usize)> = ui
        .data_mut(|d| d.get_persisted(riff_state_id))
        .unwrap_or(None);
    let move_blank_id = ui.scope_id().with("arr_move_blank_selection");
    let mut move_blank: bool = ui
        .data_mut(|d| d.get_persisted(move_blank_id))
        .unwrap_or(false);
    if crate::app::escape::cancel_gesture_if_requested(
        ui.ctx(),
        drag.is_some() || move_drag.is_some() || scale_state.is_some() || riff_state.is_some(),
    ) {
        // 恢复拖动前的选框/缩放前选框，不提交任何命令。
        if !move_orig_sel.is_empty() {
            *edit.arr_sel_rect = move_orig_sel.clone();
        }
        if let Some((t0, t1, r0, r1)) = scale_state
            && let Some(rect) = edit.arr_sel_rect.first_mut()
        {
            *rect = (t0, t1, r0, r1);
        }
        drag = None;
        move_drag = None;
        move_orig_sel.clear();
        move_had_moved = false;
        move_blank = false;
        move_notes = None;
        move_min_tick = f64::INFINITY;
        scale_state = None;
        scale_notes = None;
        riff_state = None;
        ui.data_mut(|d| {
            d.insert_persisted(sel_id, drag);
            d.insert_persisted(move_drag_id, move_drag);
            d.insert_persisted(move_orig_id, move_orig_sel);
            d.insert_persisted(move_had_moved_id, move_had_moved);
            d.insert_persisted(move_blank_id, move_blank);
            d.insert_persisted(move_notes_id, move_notes);
            d.insert_persisted(move_min_tick_id, move_min_tick);
            d.insert_persisted(scale_state_id, scale_state);
            d.insert_persisted(scale_notes_id, scale_notes);
            d.insert_persisted(riff_state_id, riff_state);
        });
        view.base.dirty = true;
        return (Vec::new(), HiddenNotes::default(), None);
    }
    let pointer = ui.input(|i| i.pointer.clone());
    let cmd = ui.input(|i| i.modifiers.command || i.modifiers.ctrl);
    let additive = cmd || ui.input(|i| i.modifiers.shift);
    if drag.is_some() && !pointer.primary_down() && !pointer.primary_released() {
        drag = None;
    }
    if move_drag.is_some() && !pointer.primary_down() && !pointer.primary_released() {
        move_drag = None;
        move_orig_sel.clear();
        move_had_moved = false;
        move_blank = false;
        move_notes = None;
        move_min_tick = f64::INFINITY;
    }
    if scale_state.is_some() && !pointer.primary_down() && !pointer.primary_released() {
        scale_state = None;
        scale_notes = None;
    }
    if scale_state.is_none() {
        scale_notes = None;
    }
    if crate::view_interaction::pointer_over_popup(ui.ctx()) {
        ui.data_mut(|d| d.insert_persisted(sel_id, drag));
        ui.data_mut(|d| d.insert_persisted(move_drag_id, move_drag));
        ui.data_mut(|d| d.insert_persisted(move_orig_id, move_orig_sel));
        ui.data_mut(|d| d.insert_persisted(move_had_moved_id, move_had_moved));
        ui.data_mut(|d| d.insert_persisted(move_blank_id, move_blank));
        ui.data_mut(|d| d.insert_persisted(move_notes_id, move_notes));
        ui.data_mut(|d| d.insert_persisted(move_min_tick_id, move_min_tick));
        ui.data_mut(|d| d.insert_persisted(scale_state_id, scale_state));
        ui.data_mut(|d| d.insert_persisted(scale_notes_id, scale_notes));
        ui.data_mut(|d| d.insert_persisted(riff_state_id, riff_state));
        return (ghost_notes, hidden_notes, drag_rect);
    }
    let inside_sel_rect = is_inside_sel_rect(
        edit.arr_sel_rect,
        pointer.hover_pos(),
        content_rect,
        view,
        row_layout,
    );
    let edge_hover =
        if scale_state.is_none() && riff_state.is_none() && move_drag.is_none() && drag.is_none() {
            pointer.hover_pos().and_then(|pos| {
                let local = egui::pos2(pos.x - content_rect.min.x, pos.y - content_rect.min.y);
                arr_single_rect(edit.arr_sel_rect, view, row_layout)
                    .filter(|(rect, ..)| rect_main_edge_hit(*rect, local, false, 6.0))
            })
        } else {
            None
        };
    if edge_hover.is_some() {
        // Scale / Riff 都是左右拖动，统一用左右光标；Riff 的纵向是平铺，
        // 不需要斜向缩放光标。
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
    } else if inside_sel_rect && move_drag.is_none() && drag.is_none() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Move);
    }
    let on_am_row = is_on_am_row(
        pointer.hover_pos(),
        hit_rect,
        content_rect,
        view,
        row_layout,
        data.conductor_track_idx,
    );
    if pointer.primary_pressed()
        && !on_am_row
        && let Some(pos) = pointer.hover_pos()
        && hit_rect.contains(pos)
    {
        let local = egui::pos2(pos.x - content_rect.min.x, pos.y - content_rect.min.y);
        let click_tick = view.x_to_tick(local.x);
        let click_track_f = row_layout
            .hit_at_music_y(
                (f64::from(local.y) + view.base.scroll_y) as f32,
                view.lane_height(),
            )
            .and_then(|h| h.track_opt())
            .map(|t| t as f32)
            .unwrap_or_else(|| data.num_tracks.saturating_sub(1) as f32);
        let edge_hit = if scale_state.is_some() || riff_state.is_some() {
            None
        } else if !additive {
            arr_single_rect(edit.arr_sel_rect, view, row_layout)
                .filter(|(rect, ..)| rect_main_edge_hit(*rect, local, false, 6.0))
        } else {
            None
        };
        if let Some((_, t0, t1, r0, r1)) = edge_hit {
            match drag_mode {
                crate::widgets::selection_actions::SelectionDragMode::Riff => {
                    riff_state = Some((t0, t1, r0, r1));
                }
                // AR 没有 Gate：共享选择器里不会出现；兜底按 Scale。
                crate::widgets::selection_actions::SelectionDragMode::Gate
                | crate::widgets::selection_actions::SelectionDragMode::Scale => {
                    scale_state = Some((t0, t1, r0, r1));
                    // 变速 ghost 只收集一次选中音符；拖动中按 snapped new_t1 重算。
                    scale_notes = Some(std::sync::Arc::new(
                        crate::selection::drag::collect_selected_notes(
                            edit.selected,
                            data.midi,
                            data.track_visible,
                            &HashSet::new(),
                            &[],
                        ),
                    ));
                }
            }
        } else if inside_sel_rect && !additive {
            // 先按当前选区收集一次（下一行会清空选区）。
            move_notes = Some(std::sync::Arc::new(
                crate::selection::drag::collect_selected_notes(
                    edit.selected,
                    data.midi,
                    data.track_visible,
                    &HashSet::new(),
                    &[],
                ),
            ));
            move_orig_sel = edit.arr_sel_rect.clone();
            edit.arr_sel_rect.clear();
            // 内容最左 tick：选框左端（覆盖自动化事件下界）+ 选中音符的实际
            // 起始 tick（长音符可能早于选框左端）。
            let rect_min = move_orig_sel
                .iter()
                .map(|r| r.0)
                .fold(f64::INFINITY, f64::min);
            let notes_min = move_notes
                .as_deref()
                .map(|ns| {
                    ns.iter()
                        .map(|n| n.start_tick as f64)
                        .fold(f64::INFINITY, f64::min)
                })
                .unwrap_or(f64::INFINITY);
            move_min_tick = rect_min.min(notes_min);
            let origin = (click_tick, click_track_f);
            let alt = ui.input(|i| i.modifiers.alt);
            move_drag = Some((origin, origin, alt));
            // 选框内空白单击：松手未拖动时取消选择；命中已选音符保留选区。
            move_blank = !ar_pointer_hits_note(data, view, row_layout, local);
            move_had_moved = false;
            drag = None;
        } else {
            let start_track_y =
                (f64::from(local.y) + view.base.scroll_y) / f64::from(view.lane_height());
            drag = Some(((click_tick, start_track_y as f32), local));
            if !additive {
                edit.arr_sel_rect.clear();
                edit.selected.clear_rects();
            }
        }
    }
    if let Some((t0, t1, r0, r1)) = scale_state {
        if pointer.primary_down()
            && !pointer.primary_pressed()
            && let Some(pos) = pointer.hover_pos()
        {
            let local = egui::pos2(pos.x - content_rect.min.x, pos.y - content_rect.min.y);
            let raw = view.x_to_tick(local.x);
            let snapped = crate::view_interaction::snap_tick(
                raw,
                data.quantize,
                data.ppq,
                data.bar_line_data,
            );
            let min_span = (t1 - t0)
                .min(f64::from(data.quantize.tick_interval(data.ppq).max(1)))
                .max(1.0);
            let new_t1 = snapped.max(t0 + min_span);
            if let Some(r) = edit.arr_sel_rect.first_mut() {
                r.0 = t0;
                r.1 = new_t1;
                r.2 = r0;
                r.3 = r1;
            }
            if let Some(notes) = scale_notes.as_deref() {
                let (g, h) = build_ghosts_for_scale(
                    t0,
                    t1,
                    new_t1,
                    notes,
                    view.visible_tick_range(content_rect.width()),
                );
                ghost_notes.extend(g);
                hidden_notes.extend_from(&h);
            }
            view.base.dirty = true;
        }
        if pointer.primary_released() {
            if let Some(pos) = pointer.hover_pos() {
                let local = egui::pos2(pos.x - content_rect.min.x, pos.y - content_rect.min.y);
                let raw = view.x_to_tick(local.x);
                let snapped = crate::view_interaction::snap_tick(
                    raw,
                    data.quantize,
                    data.ppq,
                    data.bar_line_data,
                );
                let min_span = (t1 - t0)
                    .min(f64::from(data.quantize.tick_interval(data.ppq).max(1)))
                    .max(1.0);
                let new_span = (snapped - t0).max(min_span);
                *edit.arr_scale_span = Some(new_span.round().max(1.0) as u64);
                // 松手帧仍保留最终缩放 ghost，等模型刷新后再撤掉，避免闪回旧位置。
                if let Some(notes) = scale_notes.as_deref() {
                    let (g, h) = build_ghosts_for_scale(
                        t0,
                        t1,
                        t0 + new_span,
                        notes,
                        view.visible_tick_range(content_rect.width()),
                    );
                    ghost_notes.extend(g);
                    hidden_notes.extend_from(&h);
                }
            }
            if let Some(r) = edit.arr_sel_rect.first_mut() {
                *r = (t0, t1, r0, r1);
            }
            scale_state = None;
            scale_notes = None;
            view.base.dirty = true;
        }
    }

    if let Some((t0, t1, r0, r1)) = riff_state
        && pointer.primary_released()
    {
        if let Some(pos) = pointer.hover_pos() {
            let local = egui::pos2(pos.x - content_rect.min.x, pos.y - content_rect.min.y);
            let tick = crate::view_interaction::snap_tick(
                view.x_to_tick(local.x),
                data.quantize,
                data.ppq,
                data.bar_line_data,
            );
            let extent = if tick > t1 {
                (tick - t1).round() as i64
            } else if tick < t0 {
                -((t0 - tick).round() as i64)
            } else {
                0
            };
            let row = row_layout
                .hit_at_music_y(
                    (f64::from(local.y) + view.base.scroll_y) as f32,
                    view.lane_height(),
                )
                .and_then(|h| h.track_opt())
                .map(|t| t as i64)
                .unwrap_or_else(|| data.num_tracks.saturating_sub(1) as i64);
            let extent_y = if row > r1 as i64 {
                row - r1 as i64
            } else if row < r0 as i64 {
                row - r0 as i64
            } else {
                0
            };
            if extent != 0 || extent_y != 0 {
                *edit.arr_riff_steps = Some((extent, extent_y));
            }
        }
        riff_state = None;
    }

    // 释放帧先用释放点刷新 move_drag：快速拖动时最后一次移动与释放可能
    // 合并到同一帧，否则下面的 ghost 与提交都会停在上一帧的位置。
    if move_drag.is_some()
        && pointer.primary_released()
        && let Some(pos) = pointer.hover_pos()
        && let Some((origin, _, alt)) = move_drag
    {
        let current = arr_move_cursor_at(view, row_layout, content_rect, data.num_tracks, pos);
        move_drag = Some((origin, current, alt));
    }
    if let Some((origin, _, alt)) = move_drag
        && pointer.primary_down()
        && !pointer.primary_pressed()
        && let Some(pos) = pointer.hover_pos()
    {
        let (current_tick, current_track_f) =
            arr_move_cursor_at(view, row_layout, content_rect, data.num_tracks, pos);
        move_drag = Some((origin, (current_tick, current_track_f), alt));
        {
            let dt = super::types::snapped_selection_delta(
                move_min_tick,
                origin.0,
                current_tick,
                data.quantize,
                data.ppq,
                data.bar_line_data,
            );
            let dtr = super::types::delta_tracks(origin.1, current_track_f, vertical);
            if dt != 0 || dtr != 0 {
                move_had_moved = true;
            }
        }
        auto_scroll_arrange(
            ui,
            view,
            row_layout,
            hit_rect,
            content_rect,
            pos,
            data.total_ticks,
        );
    }
    if let Some(((origin_t, origin_tr), (current_t, current_tr), alt)) = move_drag
        && !move_orig_sel.is_empty()
    {
        let dt = super::types::snapped_selection_delta(
            move_min_tick,
            origin_t,
            current_t,
            data.quantize,
            data.ppq,
            data.bar_line_data,
        );
        // 不能拖到 tick 0 之前：按内容最左 tick 截断 delta（预览与提交一致）。
        let dt = super::types::clamp_delta_to_zero(dt, move_min_tick);
        let dtr = super::types::delta_tracks(origin_tr, current_tr, vertical);
        *edit.arr_sel_rect = move_orig_sel
            .iter()
            .map(|&(t_start, t_end, track_lo, track_hi)| {
                (
                    t_start + dt as f64,
                    t_end + dt as f64,
                    track_lo.saturating_add_signed(dtr as isize),
                    track_hi.saturating_add_signed(dtr as isize),
                )
            })
            .collect();
        if dt != 0 || dtr != 0 {
            move_had_moved = true;
        }
        {
            let notes = move_notes.as_deref().map(Vec::as_slice).unwrap_or(&[]);
            let tick_range = view.visible_tick_range(content_rect.width());
            let (g, h) =
                build_ghosts_for_move(dt, dtr, alt, notes, tick_range, data.num_tracks as u16);
            ghost_notes.extend(g);
            hidden_notes.extend_from(&h);
        }
    }
    if move_drag.is_some() && pointer.primary_released() {
        if let Some(((origin_t, origin_tr), (current_t, current_tr), alt)) = move_drag {
            let delta_ticks = super::types::snapped_selection_delta(
                move_min_tick,
                origin_t,
                current_t,
                data.quantize,
                data.ppq,
                data.bar_line_data,
            );
            // 不能拖到 tick 0 之前：按内容最左 tick 截断 delta。
            let delta_ticks = super::types::clamp_delta_to_zero(delta_ticks, move_min_tick);
            let delta_tracks = super::types::delta_tracks(origin_tr, current_tr, vertical);
            if delta_ticks != 0 || delta_tracks != 0 {
                move_had_moved = true;
            }
            let should_trigger = if alt {
                move_had_moved
            } else {
                delta_ticks != 0 || delta_tracks != 0
            };
            if should_trigger {
                *edit.arr_drag_delta = Some((delta_ticks, delta_tracks, alt));
                *edit.arr_sel_rect = move_orig_sel
                    .iter()
                    .map(|&(t_start, t_end, track_lo, track_hi)| {
                        (
                            t_start + delta_ticks as f64,
                            t_end + delta_ticks as f64,
                            track_lo.saturating_add_signed(delta_tracks as isize),
                            track_hi.saturating_add_signed(delta_tracks as isize),
                        )
                    })
                    .collect();
                view.base.dirty = true;
            } else if !alt && move_blank && !move_had_moved {
                // 选框内空白单击：松手取消当前编辑器选区。
                edit.selected.clear();
                edit.arr_sel_rect.clear();
                edit.selected_audio_clips.clear();
                view.base.dirty = true;
            } else {
                *edit.arr_sel_rect = move_orig_sel.clone();
            }
        }
        move_drag = None;
        move_orig_sel.clear();
        move_had_moved = false;
        move_blank = false;
        move_notes = None;
        move_min_tick = f64::INFINITY;
        drag_rect = None;
    }
    if let Some((start_music, _)) = drag {
        if pointer.primary_down()
            && !pointer.primary_pressed()
            && let Some(pos) = pointer.hover_pos()
        {
            let clamped = pos.clamp(hit_rect.min, hit_rect.max);
            let local = egui::pos2(
                clamped.x - content_rect.min.x,
                clamped.y - content_rect.min.y,
            );
            drag = Some((start_music, local));
            auto_scroll_arrange(
                ui,
                view,
                row_layout,
                hit_rect,
                content_rect,
                pos,
                data.total_ticks,
            );
        }
        let start_pixel = egui::pos2(
            view.tick_to_x(start_music.0),
            (f64::from(start_music.1) * f64::from(view.lane_height()) - view.base.scroll_y) as f32,
        );
        if let Some((_, end)) = drag
            && (end - start_pixel).length() >= 3.0
            && let Some(b) =
                arrange_snapped_bounds(start_pixel, end, view, row_layout, data, vertical)
        {
            drag_rect = Some(egui::Rect::from_min_max(
                egui::pos2(b.view_sx.min(b.view_ex), b.view_sy.min(b.view_ey)),
                egui::pos2(b.view_sx.max(b.view_ex), b.view_sy.max(b.view_ey)),
            ));
        }
        if pointer.primary_released() {
            // release 帧以释放点作为选框终点：否则快速拖拽时 egui 会把最后的
            // move+release 合并到同一帧，`drag` 的 end 仍停留在上一帧的中间位置，
            // 导致框选范围偏小（漏选右侧/下方的音符）。
            let release_end = pointer.hover_pos().map(|pos| {
                let clamped = pos.clamp(hit_rect.min, hit_rect.max);
                egui::pos2(
                    clamped.x - content_rect.min.x,
                    clamped.y - content_rect.min.y,
                )
            });
            if let (Some(_midi_ref), Some((_, end))) = (data.midi, drag) {
                let end = release_end.unwrap_or(end);
                let drag_dist = (end - start_pixel).length();
                if drag_dist < 3.0 {
                    let tick = view.x_to_tick(start_pixel.x);
                    let snapped = crate::view_interaction::snap_tick(
                        tick,
                        data.quantize,
                        data.ppq,
                        data.bar_line_data,
                    );
                    edit.selected.clear();
                    edit.arr_sel_rect.clear();
                    *edit.cursor_tick = Some(snapped.max(0.0));
                    let track_arr_idx = start_music.1.floor() as usize;
                    if track_arr_idx < data.num_tracks {
                        let track_idx = data.track_info[track_arr_idx].index;
                        edit.track_selected.clear();
                        edit.track_selected.insert(track_idx);
                        *edit.selection_anchor = Some(track_idx);
                        *edit.info_content = Some(crate::right_panel::InfoContent::Track);
                    }
                } else if let Some(b) =
                    arrange_snapped_bounds(start_pixel, end, view, row_layout, data, vertical)
                {
                    if !additive {
                        edit.selected.clear_rects();
                        edit.arr_sel_rect.clear();
                    }
                    edit.selected.add_rect_track(
                        b.t_start as u32,
                        b.t_end as u32,
                        0,
                        yinhe_types::MAX_KEY,
                        b.track_lo as u16,
                        b.track_hi as u16,
                    );
                    // AR 框选同样物化成员位图：音符成员稳定，
                    // 移动后再拖动不会把落点处的音符/选中范围外音符吸进来。
                    if let Some(midi) = data.midi {
                        edit.selected.materialize_pending(midi);
                    }
                    // 自动化事件同理（id 成员集）。
                    edit.selected.materialize_automation_pending(data.tracks);
                    edit.arr_sel_rect
                        .push((b.t_start, b.t_end, b.track_lo, b.track_hi));
                } else if !additive {
                    edit.selected.clear_rects();
                    edit.arr_sel_rect.clear();
                }
                view.base.dirty = true;
            }
            drag = None;
            drag_rect = None;
        }
    }
    ui.data_mut(|d| d.insert_persisted(sel_id, drag));
    ui.data_mut(|d| d.insert_persisted(move_drag_id, move_drag));
    ui.data_mut(|d| d.insert_persisted(move_orig_id, move_orig_sel));
    ui.data_mut(|d| d.insert_persisted(move_had_moved_id, move_had_moved));
    ui.data_mut(|d| d.insert_persisted(move_blank_id, move_blank));
    ui.data_mut(|d| d.insert_persisted(move_notes_id, move_notes));
    ui.data_mut(|d| d.insert_persisted(move_min_tick_id, move_min_tick));
    ui.data_mut(|d| d.insert_persisted(scale_state_id, scale_state));
    ui.data_mut(|d| d.insert_persisted(scale_notes_id, scale_notes));
    ui.data_mut(|d| d.insert_persisted(riff_state_id, riff_state));
    (ghost_notes, hidden_notes, drag_rect)
}

/// 指针位置 → AR 移动/缩放使用的 (tick, 轨道浮点索引)。
fn arr_move_cursor_at(
    view: &ArrangementView,
    row_layout: &ArRowLayout,
    content_rect: egui::Rect,
    num_tracks: usize,
    pos: egui::Pos2,
) -> (f64, f32) {
    let local = egui::pos2(pos.x - content_rect.min.x, pos.y - content_rect.min.y);
    let tick = view.x_to_tick(local.x);
    let track = row_layout
        .hit_at_music_y(
            (f64::from(local.y) + view.base.scroll_y) as f32,
            view.lane_height(),
        )
        .and_then(|h| h.track_opt())
        .map(|t| t as f32)
        .unwrap_or_else(|| num_tracks.saturating_sub(1) as f32);
    (tick, track)
}

/// 指针（content-local）是否命中 AR 某个音符实体；用于区分选框内空白单击与点击音符。
fn ar_pointer_hits_note(
    data: &crate::arrange::ArrangeData<'_>,
    view: &ArrangementView,
    row_layout: &ArRowLayout,
    local: egui::Pos2,
) -> bool {
    let Some(midi) = data.midi else {
        return false;
    };
    let tick = view.x_to_tick(local.x).max(0.0) as u32;
    let Some(track) = row_layout
        .hit_at_music_y(
            (f64::from(local.y) + view.base.scroll_y) as f32,
            view.lane_height(),
        )
        .and_then(|h| h.track_opt())
    else {
        return false;
    };
    for key in 0u8..=yinhe_types::MAX_KEY {
        if midi
            .key_notes_in_range(key, tick, tick.saturating_add(1))
            .any(|n| n.track as usize == track && n.start_tick <= tick && n.end_tick > tick)
        {
            return true;
        }
    }
    false
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn eraser_drag_frame_arrange(
    ui: &mut egui::Ui,
    content_rect: egui::Rect,
    hit_rect: egui::Rect,
    view: &mut ArrangementView,
    row_layout: &ArRowLayout,
    data: &crate::arrange::ArrangeData<'_>,
    edit: &mut crate::arrange::ArrangeEdit<'_>,
) {
    let drag_id = ui.scope_id().with("eraser_drag_arr");
    let mut drag: Option<((f64, f32), egui::Pos2)> =
        ui.data_mut(|d| d.get_persisted(drag_id)).unwrap_or(None);
    if drag.is_some() && crate::app::escape::cancel_gesture_if_requested(ui.ctx(), true) {
        ui.data_mut(|d| d.insert_persisted(drag_id, Option::<((f64, f32), egui::Pos2)>::None));
        *edit.arr_eraser_rect = None;
        return;
    }
    let pointer = ui.input(|i| i.pointer.clone());
    if drag.is_some() && !pointer.primary_down() && !pointer.primary_released() {
        drag = None;
    }
    if crate::view_interaction::pointer_over_popup(ui.ctx()) {
        ui.data_mut(|d| d.insert_persisted(drag_id, drag));
        return;
    }
    if pointer.primary_pressed()
        && let Some(pos) = pointer.hover_pos()
        && hit_rect.contains(pos)
        && !is_on_am_row(
            Some(pos),
            hit_rect,
            content_rect,
            view,
            row_layout,
            data.conductor_track_idx,
        )
    {
        let local = egui::pos2(pos.x - content_rect.min.x, pos.y - content_rect.min.y);
        let start_tick = view.x_to_tick(local.x);
        let start_track_f =
            (f64::from(local.y) + view.base.scroll_y) / f64::from(view.lane_height());
        drag = Some(((start_tick, start_track_f as f32), local));
        *edit.arr_eraser_rect = None;
    }
    if let Some((start_music, _)) = drag {
        if pointer.primary_down()
            && !pointer.primary_pressed()
            && let Some(pos) = pointer.hover_pos()
        {
            let clamped = pos.clamp(hit_rect.min, hit_rect.max);
            let local = egui::pos2(
                clamped.x - content_rect.min.x,
                clamped.y - content_rect.min.y,
            );
            drag = Some((start_music, local));
            auto_scroll_arrange(
                ui,
                view,
                row_layout,
                hit_rect,
                content_rect,
                pos,
                data.total_ticks,
            );
        }
        let start_pixel = egui::pos2(
            view.tick_to_x(start_music.0),
            (f64::from(start_music.1) * f64::from(view.lane_height()) - view.base.scroll_y) as f32,
        );
        if pointer.primary_released() {
            if let Some((_, end)) = drag {
                if (end - start_pixel).length() >= 3.0
                    && let Some(b) =
                        arrange_snapped_bounds(start_pixel, end, view, row_layout, data, false)
                {
                    *edit.arr_eraser_rect = Some((b.t_start, b.t_end, b.track_lo, b.track_hi));
                }
                view.base.dirty = true;
            }
            drag = None;
        }
    }
    ui.data_mut(|d| d.insert_persisted(drag_id, drag));
}

/// 单选 AR 选框的局部像素矩形与 tick/track 范围。
fn arr_single_rect(
    rects: &[(f64, f64, usize, usize)],
    view: &ArrangementView,
    row_layout: &ArRowLayout,
) -> Option<(egui::Rect, f64, f64, usize, usize)> {
    let &(t0, t1, r0, r1) = rects.first()?;
    if rects.len() != 1 {
        return None;
    }
    let lh = view.lane_height();
    let scroll_y = view.base.scroll_y;
    let x0 = view.tick_to_x(t0);
    let x1 = view.tick_to_x(t1);
    let y0 = (f64::from(row_layout.track_y(r0, lh)) - scroll_y) as f32;
    let y1 = (f64::from(row_layout.track_y(r1, lh)) + f64::from(row_layout.track_height(r1, lh))
        - scroll_y) as f32;
    let rect = egui::Rect::from_min_max(
        egui::pos2(x0.min(x1), y0.min(y1)),
        egui::pos2(x0.max(x1), y0.max(y1)),
    );
    Some((rect, t0, t1, r0, r1))
}

#[cfg(test)]
mod tests {

    #[test]
    fn ar_tool_mode_mapping_has_no_gate() {
        use crate::widgets::selection_actions::SelectionDragMode as M;
        use crate::widgets::tools_panel::Tool;
        assert_eq!(M::for_tool(Tool::Select, true), Some(M::Scale));
        assert_eq!(M::for_tool(Tool::Transform, true), Some(M::Scale));
        assert_eq!(M::for_tool(Tool::Transform, false), None);
        assert_eq!(M::for_tool(Tool::Riff, true), Some(M::Riff));
        assert_eq!(M::for_tool(Tool::Select, false), Some(M::Gate));
    }
}
