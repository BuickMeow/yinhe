use eframe::egui;

use yinhe_types::{ArRowLayout, ArrangementView, HiddenNotes};

use super::types::GhostNote;
use crate::selection::drag::rect_main_edge_hit;

use super::types::{
    arrange_snapped_bounds, auto_scroll_arrange, build_ghosts_for_move_selected,
    build_ghosts_for_scale_selected, is_inside_sel_rect, is_on_am_row,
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
    *edit.region_preview = None;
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
    let riff_state_id = ui.scope_id().with("arr_riff_state");
    let mut riff_state: Option<(f64, f64, usize, usize)> = ui
        .data_mut(|d| d.get_persisted(riff_state_id))
        .unwrap_or(None);
    let move_blank_id = ui.scope_id().with("arr_move_blank_selection");
    let mut move_blank: bool = ui
        .data_mut(|d| d.get_persisted(move_blank_id))
        .unwrap_or(false);
    if crate::escape::cancel_gesture_if_requested(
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
        move_min_tick = f64::INFINITY;
        scale_state = None;
        riff_state = None;
        ui.data_mut(|d| {
            d.insert_persisted(sel_id, drag);
            d.insert_persisted(move_drag_id, move_drag);
            d.insert_persisted(move_orig_id, move_orig_sel);
            d.insert_persisted(move_had_moved_id, move_had_moved);
            d.insert_persisted(move_blank_id, move_blank);
            d.insert_persisted(move_min_tick_id, move_min_tick);
            d.insert_persisted(scale_state_id, scale_state);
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
        move_min_tick = f64::INFINITY;
    }
    if scale_state.is_some() && !pointer.primary_down() && !pointer.primary_released() {
        scale_state = None;
    }
    if crate::view_interaction::pointer_over_popup(ui.ctx()) {
        ui.data_mut(|d| d.insert_persisted(sel_id, drag));
        ui.data_mut(|d| d.insert_persisted(move_drag_id, move_drag));
        ui.data_mut(|d| d.insert_persisted(move_orig_id, move_orig_sel));
        ui.data_mut(|d| d.insert_persisted(move_had_moved_id, move_had_moved));
        ui.data_mut(|d| d.insert_persisted(move_blank_id, move_blank));
        ui.data_mut(|d| d.insert_persisted(move_min_tick_id, move_min_tick));
        ui.data_mut(|d| d.insert_persisted(scale_state_id, scale_state));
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
                }
            }
        } else if inside_sel_rect && !additive {
            move_orig_sel = edit.arr_sel_rect.clone();
            edit.arr_sel_rect.clear();
            // 内容最左 tick：选框左端（覆盖自动化事件下界；AR 物化按音符起点
            // 采样，选中音符起点不会早于选框左端）。
            move_min_tick = move_orig_sel
                .iter()
                .map(|r| r.0)
                .fold(f64::INFINITY, f64::min);
            // 选区含区域对象时，拖动左界还要受区域几何最早 tick 约束。
            if let Some(model) = data.model {
                for id in edit.selected.region_members() {
                    if let Some(region) = model.region(*id)
                        && let Some((min_t, _, _, _)) = region.geometry.rough_bounds()
                        && min_t.is_finite()
                    {
                        move_min_tick = move_min_tick.min(min_t);
                    }
                }
            }
            let origin = (click_tick, click_track_f);
            let alt = ui.input(|i| i.modifiers.alt);
            move_drag = Some((origin, origin, alt));
            // 选框内空白单击：松手未拖动时取消选择；命中已选音符/区域保留选区。
            move_blank = !ar_pointer_hits_note(data, view, row_layout, local)
                && !ar_pointer_hits_region(
                    data,
                    edit.selected,
                    view,
                    row_layout,
                    content_rect,
                    local,
                );
            move_had_moved = false;
            drag = None;
        } else {
            let start_track_y = row_layout
                .uniform_row_at_music_y(local.y + view.base.scroll_y as f32, view.lane_height());
            drag = Some(((click_tick, start_track_y), local));
            if !additive {
                edit.arr_sel_rect.clear();
                edit.selected.clear_rects();
                edit.selected.clear_region_selection();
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
            let (g, h) = build_ghosts_for_scale_selected(
                view,
                content_rect.width(),
                t0,
                t1,
                new_t1,
                edit.selected,
                data.midi,
                data.track_visible,
            );
            ghost_notes.extend(g);
            hidden_notes.extend_from(&h);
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
                let (g, h) = build_ghosts_for_scale_selected(
                    view,
                    content_rect.width(),
                    t0,
                    t1,
                    t0 + new_span,
                    edit.selected,
                    data.midi,
                    data.track_visible,
                );
                ghost_notes.extend(g);
                hidden_notes.extend_from(&h);
            }
            if let Some(r) = edit.arr_sel_rect.first_mut() {
                *r = (t0, t1, r0, r1);
            }
            scale_state = None;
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
        *edit.region_preview = Some((dt, dtr));
        {
            let (g, h) = build_ghosts_for_move_selected(
                view,
                content_rect.width(),
                dt,
                dtr,
                alt,
                edit.selected,
                data.midi,
                data.track_visible,
                data.num_tracks as u16,
            );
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
                *edit.region_preview = Some((delta_ticks, delta_tracks));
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
                        *edit.info_content = Some(crate::panel_state::InfoContent::Track);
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
                    // 区域对象：按首锚点 tick 与所属轨道行判定（显式 RegionId 成员）。
                    if let Some(model) = data.model {
                        let ids =
                            yinhe_editor_core::document::region_objects::regions_in_start_rect(
                                model,
                                b.t_start,
                                b.t_end,
                                0,
                                yinhe_types::MAX_KEY,
                                b.track_lo as u16,
                                b.track_hi as u16,
                                data.track_visible,
                                data.track_locked,
                            );
                        edit.selected.add_region_members(ids);
                    }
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
    ui.data_mut(|d| d.insert_persisted(move_min_tick_id, move_min_tick));
    ui.data_mut(|d| d.insert_persisted(scale_state_id, scale_state));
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

/// 指针是否落在某个已选区域的 AR 占用范围内（行对应轨道、x 对应 tick 范围）。
fn ar_pointer_hits_region(
    data: &crate::arrange::ArrangeData<'_>,
    selected: &yinhe_core::Selection,
    view: &ArrangementView,
    row_layout: &ArRowLayout,
    content_rect: egui::Rect,
    local: egui::Pos2,
) -> bool {
    let Some(model) = data.model else {
        return false;
    };
    if selected.region_members().is_empty() {
        return false;
    }
    let tick = view.x_to_tick(local.x);
    let Some(track) = row_layout
        .hit_at_music_y(
            (f64::from(local.y) + view.base.scroll_y) as f32,
            view.lane_height(),
        )
        .and_then(|h| h.track_opt())
    else {
        return false;
    };
    let _ = content_rect;
    selected.region_members().iter().any(|id| {
        model.region(*id).is_some_and(|region| {
            region.track as usize == track
                && region
                    .geometry
                    .rough_bounds()
                    .is_some_and(|(min_t, max_t, _, _)| tick >= min_t && tick <= max_t)
        })
    })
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
    if drag.is_some() && crate::escape::cancel_gesture_if_requested(ui.ctx(), true) {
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
        let start_track_f = row_layout
            .uniform_row_at_music_y(local.y + view.base.scroll_y as f32, view.lane_height());
        drag = Some(((start_tick, start_track_f), local));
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
    use super::sel_drag_frame_arrange;
    use eframe::egui;
    use yinhe_core::Selection;
    use yinhe_editor_core::quantize::QuantizePreset;
    use yinhe_types::ArrangementView;

    #[test]
    fn ar_tool_mode_mapping_has_no_gate() {
        use crate::tool::Tool;
        use crate::widgets::selection_actions::SelectionDragMode as M;
        assert_eq!(M::for_tool(Tool::Select, true), Some(M::Scale));
        assert_eq!(M::for_tool(Tool::Transform, true), Some(M::Scale));
        assert_eq!(M::for_tool(Tool::Transform, false), None);
        assert_eq!(M::for_tool(Tool::Riff, true), Some(M::Riff));
        assert_eq!(M::for_tool(Tool::Select, false), Some(M::Gate));
    }

    fn region_arrange_fixture() -> (yinhe_core::YinModel, YinheArrangeTestData) {
        use std::sync::Arc;
        use yinhe_core::{TrackData, YinModel};
        use yinhe_types::{MirinaeRegion, Region, RegionId};
        let mut model = YinModel::new_empty_with_16_tracks();
        model.meta.ppq = 480;
        model.tracks = vec![
            Arc::new(TrackData::new(0, 0)),
            Arc::new(TrackData::new(0, 1)),
        ];
        assert!(model.insert_region(MirinaeRegion::new(
            RegionId(1),
            0,
            Region::swept_line((100.0, 60.0), (200.0, 60.0), 60.0),
            100,
        )));
        model.bump_region_revision();
        model.rebuild_region_stats();
        (model, YinheArrangeTestData::new())
    }

    struct YinheArrangeTestData {
        visible: [bool; 2],
        locked: [bool; 2],
        colors: [[f32; 4]; 2],
        tracks_info: Vec<yinhe_core::TrackInfo>,
        tempo_lane: yinhe_types::AutomationLane,
        tempo_map: yinhe_core::TempoMap,
        library: crate::audio_library::AudioLibrary,
    }

    impl YinheArrangeTestData {
        fn new() -> Self {
            Self {
                visible: [true, true],
                locked: [false, false],
                colors: [[0.8, 0.8, 0.8, 1.0]; 2],
                tracks_info: vec![
                    yinhe_core::TrackInfo {
                        index: 0,
                        name: "T0".into(),
                        note_count: 0,
                        event_count: 0,
                        port: 0,
                        channel: 0,
                    },
                    yinhe_core::TrackInfo {
                        index: 1,
                        name: "T1".into(),
                        note_count: 0,
                        event_count: 0,
                        port: 1,
                        channel: 1,
                    },
                ],
                tempo_lane: yinhe_types::AutomationLane {
                    target: yinhe_types::AutomationTarget::Tempo,
                    track: 0,
                    events: Vec::new(),
                },
                tempo_map: yinhe_core::TempoMap::default(),
                library: crate::audio_library::AudioLibrary::new(),
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn region_arrange_frame(
        ctx: &egui::Context,
        raw: egui::RawInput,
        view: &mut ArrangementView,
        row_layout: &yinhe_types::ArRowLayout,
        model: &yinhe_core::YinModel,
        fixture: &YinheArrangeTestData,
        selected: &mut yinhe_core::Selection,
        arr_sel_rect: &mut Vec<(f64, f64, usize, usize)>,
        arr_drag_delta: &mut Option<crate::arrange::ArrDragDelta>,
        region_preview: &mut Option<(i64, i32)>,
    ) {
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        let mut cursor_tick = None;
        let mut arr_eraser_rect = None;
        let mut arr_scale_span = None;
        let mut arr_riff_steps = None;
        let mut track_selected = std::collections::HashSet::new();
        let mut selection_anchor = None;
        let mut info_content = None;
        let mut arr_am_views = std::collections::HashMap::new();
        let mut am_edits = Vec::new();
        let mut right_tab = None;
        let mut selected_audio_clips = std::collections::HashSet::new();
        let mut audio_commands = Vec::new();
        let mut clip_commands = Vec::new();
        let mut menu_actions = Vec::new();
        ctx.run_ui(raw, |ui| {
            let data = crate::arrange::ArrangeData {
                midi: Some(model as &dyn yinhe_types::NoteSource),
                model: Some(model),
                model_arc: None,
                track_visible: &fixture.visible,
                track_locked: &fixture.locked,
                track_colors: &fixture.colors,
                track_info: &fixture.tracks_info,
                quantize: QuantizePreset::Off,
                ppq: 480,
                bar_line_data: None,
                total_ticks: 1000.0,
                num_tracks: 2,
                tracks: &model.tracks,
                tempo_lane: &fixture.tempo_lane,
                tempo_max_val: crate::arrange::am_lanes::lane_max_val(&fixture.tempo_lane),
                track_mixer_lanes: &[],
                conductor_track_idx: None,
                tempo_map: &fixture.tempo_map,
                audio_library: &fixture.library,
                audio_sources: &[],
                clip_enabled: false,
            };
            let mut edit = crate::arrange::ArrangeEdit {
                selected,
                cursor_tick: &mut cursor_tick,
                arr_sel_rect,
                arr_drag_delta,
                arr_eraser_rect: &mut arr_eraser_rect,
                arr_scale_span: &mut arr_scale_span,
                arr_riff_steps: &mut arr_riff_steps,
                track_selected: &mut track_selected,
                selection_anchor: &mut selection_anchor,
                info_content: &mut info_content,
                arr_am_views: &mut arr_am_views,
                am_edits: &mut am_edits,
                right_tab: &mut right_tab,
                selected_audio_clips: &mut selected_audio_clips,
                audio_commands: &mut audio_commands,
                clip_commands: &mut clip_commands,
                menu_actions: &mut menu_actions,
                region_preview,
            };
            let _ = sel_drag_frame_arrange(
                ui,
                rect,
                rect,
                view,
                row_layout,
                &data,
                &mut edit,
                false,
                crate::widgets::selection_actions::SelectionDragMode::Scale,
            );
        })
        .textures_delta
        .clear();
    }

    #[test]
    fn arrange_box_selects_region_by_start_and_drag_previews_move() {
        use yinhe_types::RegionId;
        let ctx = egui::Context::default();
        let (model, fixture) = region_arrange_fixture();
        let mut view = ArrangementView::with_base(yinhe_types::TimelineViewBase {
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
        });
        let row_layout = yinhe_types::ArRowLayout::new(vec![0u32, 0u32]);
        let mut selected = Selection::default();
        let mut arr_sel_rect = Vec::new();
        let mut arr_drag_delta = None;
        let mut region_preview = None;
        let press = |pos| {
            let mut raw = egui::RawInput::default();
            raw.events.push(egui::Event::PointerMoved(pos));
            raw.events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            });
            raw
        };
        let move_to = |pos| {
            let mut raw = egui::RawInput::default();
            raw.events.push(egui::Event::PointerMoved(pos));
            raw
        };
        let release = |pos| {
            let mut raw = egui::RawInput::default();
            raw.events.push(egui::Event::PointerMoved(pos));
            raw.events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            });
            raw
        };
        // 框选：tick 50..150 覆盖起点 tick=100、轨 0；不覆盖轨道 1。
        region_arrange_frame(
            &ctx,
            press(egui::pos2(50.0, 10.0)),
            &mut view,
            &row_layout,
            &model,
            &fixture,
            &mut selected,
            &mut arr_sel_rect,
            &mut arr_drag_delta,
            &mut region_preview,
        );
        region_arrange_frame(
            &ctx,
            move_to(egui::pos2(150.0, 30.0)),
            &mut view,
            &row_layout,
            &model,
            &fixture,
            &mut selected,
            &mut arr_sel_rect,
            &mut arr_drag_delta,
            &mut region_preview,
        );
        region_arrange_frame(
            &ctx,
            release(egui::pos2(150.0, 30.0)),
            &mut view,
            &row_layout,
            &model,
            &fixture,
            &mut selected,
            &mut arr_sel_rect,
            &mut arr_drag_delta,
            &mut region_preview,
        );
        assert!(
            selected.region_members_contains(RegionId(1)),
            "AR 框选应按起点 tick 与轨道选中区域"
        );
        assert_eq!(arr_sel_rect.len(), 1);

        // 选区内部拖动：提交 delta 并通过区域预览偏移跟随。
        region_arrange_frame(
            &ctx,
            press(egui::pos2(100.0, 20.0)),
            &mut view,
            &row_layout,
            &model,
            &fixture,
            &mut selected,
            &mut arr_sel_rect,
            &mut arr_drag_delta,
            &mut region_preview,
        );
        region_arrange_frame(
            &ctx,
            move_to(egui::pos2(150.0, 20.0)),
            &mut view,
            &row_layout,
            &model,
            &fixture,
            &mut selected,
            &mut arr_sel_rect,
            &mut arr_drag_delta,
            &mut region_preview,
        );
        assert_eq!(region_preview, Some((50, 0)));
        region_arrange_frame(
            &ctx,
            release(egui::pos2(150.0, 20.0)),
            &mut view,
            &row_layout,
            &model,
            &fixture,
            &mut selected,
            &mut arr_sel_rect,
            &mut arr_drag_delta,
            &mut region_preview,
        );
        let delta = arr_drag_delta.expect("AR 松手应提交位移");
        assert_eq!((delta.0, delta.1, delta.2), (50, 0, false));
    }
}
