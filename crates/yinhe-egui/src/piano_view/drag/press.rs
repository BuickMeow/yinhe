//! 选择工具 press 分发：音符 hit-test → 单音符伸缩/移动；选框边缘 → 选区缩放；选框内 → 选区整体移动。

use eframe::egui;

use yinhe_editor_core::ResizeSide;
use yinhe_editor_core::quantize::QuantizePreset;
use yinhe_types::TimeSigEvent;

use super::hit::{hit_test_note_detail_with_preferred, stacked_note_candidates_at};
use super::state::{EdgeGestureState, SelDragFrameState};
use crate::selection::drag::{
    SelectionEdge, collect_selected_notes, collect_selected_notes_in_range,
    collect_selected_notes_in_rect_range, main_cross_x_y, main_px_to_tick_dir, selection_edge_hit,
};
use crate::widgets::selection_actions::SelectionDragMode;

/// 进入选区整体拖动（音符 + 区域对象共用）：记录起点/冻结布局，不物化全量音符。
#[allow(clippy::too_many_arguments)]
fn begin_group_drag(
    ui: &mut egui::Ui,
    state: &mut SelDragFrameState,
    view: &yinhe_types::PianoRollView,
    content_rect: egui::Rect,
    midi: Option<&dyn yinhe_types::NoteSource>,
    selected: &yinhe_core::Selection,
    sel_rect: &mut yinhe_editor_core::edit_state::SelRectState,
    local: egui::Pos2,
    quantize: QuantizePreset,
    ppq: u32,
    bar_line_data: Option<(u32, u8, u8, &[TimeSigEvent])>,
    track_visible: &[bool],
    track_selected: &std::collections::HashSet<u16>,
    track_locked: &[bool],
    blank_in_selection: bool,
) {
    let (main_px, cross_px) = main_cross_x_y(view, (local.x, local.y));
    let raw_tick = main_px_to_tick_dir(view, main_px);
    let tick = crate::view_interaction::snap_tick(raw_tick, quantize, ppq, bar_line_data);
    let key = view.cross_px_to_key(cross_px) as f64;
    // Alt（Option）按下时进入复制模式：原音符保留，拖出副本。
    // press 时锁定 alt 状态，拖拽中切换不影响本次操作。
    super::free_quant::begin(ui, "free_quant_note_drag", raw_tick, main_px);
    let alt = ui.input(|i| i.modifiers.alt);
    state.note_drag_origin = Some((tick, key, alt));
    // 选框内空白按下：松手未拖动则取消选择；命中已选音符/区域仍保留原逻辑。
    state.note_drag_blank_in_selection = blank_in_selection;
    sel_rect.start_drag();
    // 不在按下时全量收集选中音符：组拖每帧只按当前视口收集可见音符，
    // 避免 1 亿全选时按下/拖动扫描并分配 GB 级列表。
    state.drag_notes = None;
    let layout = view.layout.clone();
    let row_range = if layout.mode == yinhe_types::ScaleViewMode::Scale {
        let mut min_row = u16::MAX;
        let mut max_row = 0u16;
        let mut any = false;
        for (idx, &(_, _, kl, kh, _, _)) in selected.rects.iter().enumerate() {
            for key in layout.visible_keys_in(kl, kh) {
                if !selected.key_allowed(idx, key as u8) {
                    continue;
                }
                if let Some(row) = layout.key_to_row(key) {
                    any = true;
                    min_row = min_row.min(row);
                    max_row = max_row.max(row);
                }
            }
        }
        any.then_some((i32::from(min_row), i32::from(max_row)))
    } else {
        None
    };
    state.note_drag_layout = Some(layout);
    state.note_drag_row_range = row_range;
    state.preview_last_dk = 0;
    state.note_drag_had_moved = false;
    ui.data_mut(|d| {
        d.insert_persisted(
            ui.scope_id().with("note_drag_preview_dk"),
            state.preview_last_dk,
        )
    });
    // 点击选中对象出声：立即预览当前可见的选中音符（dk=0）。
    // 力度阈值统一在 `send_note_previews` 按设置过滤。
    let main_len = view.main_axis_len(content_rect.width(), content_rect.height());
    let (tick_lo_f, tick_hi_f) = view.visible_main_range(main_len);
    let tick_lo = tick_lo_f.max(0.0).floor().min(u32::MAX as f64) as u32;
    let tick_hi = tick_hi_f.max(0.0).ceil().min(u32::MAX as f64) as u32;
    let cross_len = view.cross_axis_len(content_rect.width(), content_rect.height());
    let (key_lo, key_hi) = view.visible_cross_range(cross_len);
    if tick_lo < tick_hi && key_lo <= key_hi {
        let visible_notes = collect_selected_notes_in_rect_range(
            selected,
            midi,
            track_visible,
            track_selected,
            track_locked,
            tick_lo,
            tick_hi,
            key_lo,
            key_hi,
        );
        state.preview_reqs = visible_notes
            .into_iter()
            .map(|info| {
                crate::piano_view::PreviewReq::Note(crate::piano_view::NotePreview {
                    track: info.track,
                    key: info.key,
                    velocity: Some(info.velocity),
                    target_tick: info.start_tick,
                    duration_ticks: info.end_tick - info.start_tick,
                })
            })
            .collect();
    }
}

/// Press 帧分发：音符 hit-test → 单音符伸缩/移动；选框边缘 → 选区缩放；
/// 选框内 → 选区整体移动；选框外（非加选）→ 清空选框与选区。
/// marquee 的启动在共享的 `marquee_drag_frame`，不在此处。
#[allow(clippy::too_many_arguments)]
pub(crate) fn sel_press(
    ui: &mut egui::Ui,
    state: &mut SelDragFrameState,
    content_rect: egui::Rect,
    music_rect: egui::Rect,
    view: &mut yinhe_types::PianoRollView,
    midi: Option<&dyn yinhe_types::NoteSource>,
    model: Option<&yinhe_core::YinModel>,
    selected: &mut yinhe_core::Selection,
    sel_rect: &mut yinhe_editor_core::edit_state::SelRectState,
    quantize: QuantizePreset,
    ppq: u32,
    bar_line_data: Option<(u32, u8, u8, &[TimeSigEvent])>,
    eff_rects: &[(f64, f64, u8, u8)],
    track_visible: &[bool],
    track_selected: &std::collections::HashSet<u16>,
    track_locked: &[bool],
    additive: bool,
    subtract: bool,
    pointer: &egui::PointerState,
    can_edit: bool,
    drag_mode: SelectionDragMode,
    transform_tool: bool,
) {
    // Start drag (note drag only — marquee is handled by shared function below)
    if pointer.primary_pressed()
        && let Some(pos) = pointer.hover_pos()
        && music_rect.contains(pos)
    {
        let local = egui::pos2(pos.x - content_rect.min.x, pos.y - content_rect.min.y);
        // 点击位置是否在某个选框内（音符 hit-test 与选区移动共用）。
        let in_sel_rect = eff_rects.iter().any(|&(t_start, t_end, key_lo, key_hi)| {
            let pixel_rect = crate::selection::drag::music_sel_to_pixel_rect(
                view, t_start, t_end, key_lo, key_hi,
            );
            pixel_rect.contains(local)
        });

        // Cmd/Ctrl 点击重叠音符：在覆盖同一点的全部候选间循环，精确单选后
        // 后续拖拽按成员 id 命中与提交，不误改同位置其他音符。
        if can_edit && !subtract && ui.input(|i| i.modifiers.command || i.modifiers.ctrl) {
            let candidates = stacked_note_candidates_at(
                midi,
                view,
                local,
                track_visible,
                track_selected,
                track_locked,
            );
            if candidates.len() > 1 {
                let current = selected.single_explicit_member();
                let next_idx = current
                    .and_then(|id| candidates.iter().position(|(n, _)| n.id == id))
                    .map(|i| (i + 1) % candidates.len())
                    .unwrap_or(0);
                let (note, key) = candidates[next_idx];
                let locked = track_locked
                    .get(note.track as usize)
                    .copied()
                    .unwrap_or(false);
                if !locked && note.id != 0 {
                    selected.clear();
                    selected.add_rect_track(
                        note.start_tick,
                        note.end_tick.max(note.start_tick.saturating_add(1)),
                        key,
                        key,
                        note.track,
                        note.track,
                    );
                    selected.set_members([note.id]);
                    sel_rect.clear();
                    crate::widgets::hint::set(
                        ui.ctx(),
                        format!(
                            "{} {}/{} · {} {}",
                            rust_i18n::t!("event_browser.filter.notes"),
                            next_idx + 1,
                            candidates.len(),
                            rust_i18n::t!("event_browser.header.velocity"),
                            note.velocity
                        ),
                    );
                    state.preview_reqs.push(crate::piano_view::PreviewReq::Note(
                        crate::piano_view::NotePreview {
                            track: note.track,
                            key,
                            velocity: Some(note.velocity),
                            target_tick: note.start_tick,
                            duration_ticks: note.end_tick.saturating_sub(note.start_tick),
                        },
                    ));
                    ui.ctx().request_repaint();
                    return;
                }
            }
        }

        // ── 永久 MIRINAE 区域对象：单击起点/派生音符选中整个区域；
        // Shift/Cmd 加选，Shift+Cmd/Ctrl 减选；选中后可直接整体拖动 ──
        let raw_note_under_pointer = can_edit
            && hit_test_note_detail_with_preferred(
                midi,
                view,
                local,
                track_visible,
                track_selected,
                track_locked,
                selected.single_explicit_member(),
            )
            .is_some();
        if !transform_tool && let Some(model) = model {
            if !raw_note_under_pointer
                && let Some(rid) = crate::piano_view::region_objects::hit_region(
                    model,
                    view,
                    content_rect,
                    local,
                    ppq,
                    track_visible,
                    track_locked,
                    track_selected,
                )
            {
                if subtract {
                    selected.remove_region_members([rid]);
                    return;
                }
                if additive {
                    selected.add_region_members([rid]);
                    return;
                }
                if !selected.region_members_contains(rid) {
                    selected.clear();
                    sel_rect.clear();
                    selected.add_region_members([rid]);
                }
                begin_group_drag(
                    ui,
                    state,
                    view,
                    content_rect,
                    midi,
                    selected,
                    sel_rect,
                    local,
                    quantize,
                    ppq,
                    bar_line_data,
                    track_visible,
                    track_selected,
                    track_locked,
                    false,
                );
                return;
            }
            // 选中区域内部/起点按下：整体拖动，不依赖音符选框。
            if !raw_note_under_pointer
                && !additive
                && !subtract
                && crate::piano_view::region_objects::selected_region_at_point(
                    model,
                    selected.region_members(),
                    view,
                    content_rect,
                    local,
                    ppq,
                    track_visible,
                    track_locked,
                    track_selected,
                )
                .is_some()
            {
                begin_group_drag(
                    ui,
                    state,
                    view,
                    content_rect,
                    midi,
                    selected,
                    sel_rect,
                    local,
                    quantize,
                    ppq,
                    bar_line_data,
                    track_visible,
                    track_selected,
                    track_locked,
                    false,
                );
                return;
            }
        }

        if !can_edit {
            // 未选音轨（无编辑目标）：按规则不允许选择/拖拽/缩放——
            // 不启动框选、不拖动选框；仅保留点击空白清空选区。
            if !in_sel_rect && !additive && !subtract {
                selected.clear();
                sel_rect.clear();
            }
        } else {
            // 变换工具：先命中 8 个缩放手柄，优先于音符 hit-test 与选框边缘。
            if transform_tool
                && let Some(handle) = crate::piano_view::transform_handle::hit_test(
                    view,
                    eff_rects,
                    local,
                    crate::piano_view::transform_handle::HANDLE_HIT_RADIUS,
                )
                && let Some(bounds) = crate::piano_view::transform_handle::union_bounds(eff_rects)
            {
                state.transform_state = Some(super::state::TransformDrag { handle, bounds });
                return;
            }

            // ── 音符 hit-test（不用先选中，与铅笔一致）──
            // 轨道作用域 = track_selected（空 = 全部）∩ track_visible。
            // 边缘 → 单音符伸缩；中部（未选中）→ 单音符移动。
            // 已选中音符命中时交给下方的选区整体移动/缩放；未选中音符命中时
            // 切换选择目标（先清旧选区）走单音符路径。
            let has_selection = !sel_rect.is_empty();
            let note_hit = hit_test_note_detail_with_preferred(
                midi,
                view,
                local,
                track_visible,
                track_selected,
                track_locked,
                selected.single_explicit_member(),
            );
            let hit_selected_note = note_hit
                .as_ref()
                .is_some_and(|hit| selected.accepts_note(&hit.note, hit.key));
            // 只有「存在可视选框且命中选框内已选音符」才交给选区整体移动；
            // 无选框（含 Cmd 循环出的显式单选成员）或命中未选音符走单音符路径。
            if let Some(hit) = note_hit
                .as_ref()
                .filter(|_| !hit_selected_note || !has_selection)
            {
                if has_selection && !hit_selected_note {
                    selected.clear();
                    sel_rect.clear();
                }
                let mode = hit.mode.clone();
                let track = hit.note.track;
                let start_tick = hit.note.start_tick;
                let end_tick = hit.note.end_tick;
                let key = hit.key;
                let note_id = hit.note.id;
                match mode {
                    crate::piano_view::pencil::HitMode::ResizeLeft
                    | crate::piano_view::pencil::HitMode::ResizeRight => {
                        let side = match mode {
                            crate::piano_view::pencil::HitMode::ResizeLeft => ResizeSide::Left,
                            _ => ResizeSide::Right,
                        };
                        state.sel_note_resize =
                            Some((side, track, start_tick, end_tick, key, note_id));
                    }
                    crate::piano_view::pencil::HitMode::Move => {
                        let (main_px, _) = main_cross_x_y(view, (local.x, local.y));
                        let raw_tick = main_px_to_tick_dir(view, main_px);
                        let tick = crate::view_interaction::snap_tick(
                            raw_tick,
                            quantize,
                            ppq,
                            bar_line_data,
                        );
                        super::free_quant::begin(ui, "free_quant_sel_note", raw_tick, main_px);
                        // press 时锁定 alt（复制模式），拖拽中切换不影响本次操作。
                        let alt = ui.input(|i| i.modifiers.alt);
                        state.sel_note_move =
                            Some((track, start_tick, key, end_tick, tick, 0, alt, note_id));
                        state.single_note_had_moved = false;
                    }
                }
                // 点击音符出声（gate 长度，原力度）。力度阈值过滤统一在
                // `send_note_previews` 做（忽略力度设置可变）。
                if let Some(vel) =
                    crate::piano_view::pencil::note_velocity(midi, track, start_tick, key)
                {
                    state.preview_reqs.push(crate::piano_view::PreviewReq::Note(
                        crate::piano_view::NotePreview {
                            track,
                            key,
                            velocity: Some(vel),
                            target_tick: start_tick,
                            duration_ticks: end_tick - start_tick,
                        },
                    ));
                }
            }

            // ── 选框边缘：时间起点/终点纵向渐变，下缘纵向批量力度 ──
            // 时间终点边横向仍按选择器走 Gate/Scale/Riff；Riff 本身要用
            // 上下拖动平铺，因此 Riff 模式不参与纵向渐变，按下即进入 Riff。
            // 已命中音符（伸缩/移动）时跳过——单音符操作优先于选框整体操作。
            let edge_hit = if !transform_tool
                && state.sel_note_resize.is_none()
                && state.sel_note_move.is_none()
                && eff_rects.len() == 1
            {
                selection_edge_hit(view, eff_rects[0], local, 6.0)
            } else {
                None
            };

            if let Some(edge) = edge_hit {
                let (t0, t1, k0, k1) = eff_rects[0];
                let mode = drag_mode;
                if edge == SelectionEdge::TimeEnd && mode == SelectionDragMode::Riff {
                    // Riff 的纵向拖动是平铺，不参与渐变轴锁定。
                    state.sel_riff_state = Some((t0, t1, k0, k1));
                    state.drag_notes = None;
                } else {
                    if matches!(edge, SelectionEdge::TimeStart | SelectionEdge::TimeEnd) {
                        state.drag_notes = Some(std::sync::Arc::new(collect_selected_notes(
                            selected,
                            midi,
                            track_visible,
                            track_selected,
                            track_locked,
                        )));
                    } else {
                        // 力度 ghost 只需要可见音符：按当前主轴视口裁剪，
                        // 避免 1 亿音符全选时为了预览把整组物化。
                        let main = view.main_axis_len(content_rect.width(), content_rect.height());
                        let (raw_lo, raw_hi) = view.visible_main_range(main);
                        let tick_lo = raw_lo.max(0.0).floor() as u32;
                        let tick_hi = raw_hi.max(0.0).ceil() as u32;
                        state.drag_notes =
                            Some(std::sync::Arc::new(collect_selected_notes_in_range(
                                selected,
                                midi,
                                track_visible,
                                track_selected,
                                track_locked,
                                tick_lo,
                                tick_hi,
                            )));
                    }
                    state.edge_gesture = Some(EdgeGestureState {
                        edge,
                        t0,
                        t1,
                        k0,
                        k1,
                        press: pos,
                        mode,
                        lock: None,
                    });
                }
            } else if state.sel_note_resize.is_none() && state.sel_note_move.is_none() {
                if in_sel_rect {
                    begin_group_drag(
                        ui,
                        state,
                        view,
                        content_rect,
                        midi,
                        selected,
                        sel_rect,
                        local,
                        quantize,
                        ppq,
                        bar_line_data,
                        track_visible,
                        track_selected,
                        track_locked,
                        !hit_selected_note && note_hit.is_none(),
                    );
                } else if !additive {
                    // 单击选框外（非加选模式）→ 立即清空选框与选区（含筛选边界）。
                    // 比 on_press 回调更早触发，覆盖 click（< 3px）的场景。
                    selected.clear();
                    sel_rect.clear();
                }
            }
        }
    }
}
