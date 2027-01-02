//! 选区整体移动状态机（note_drag）：拖拽中更新 ghost/预览/选框，release 提交变换。
//!
//! 音阶模式按音阶行等差移动（组拖/Alt 复制共用 `PitchShift::Rows`），
//! 半音模式沿用 `PitchShift::Semitones`；按下时冻结布局，每帧从原音符计算，
//! 并用整组可移动行范围约束位移，防止边界把多个音夹成同音。

use eframe::egui;

use yinhe_editor_core::document::note_edit::translate_note_tick;
use yinhe_editor_core::quantize::QuantizePreset;
use yinhe_types::{NoteSource, PitchLayout, PitchShift, ScaleViewMode, TimeSigEvent};

use super::interact::{clamped_local, drag_scroll_and_clamp};
use super::state::SelDragFrameState;
use crate::selection::drag::{
    collect_selected_notes_in_rect_range, main_cross_x_y, main_px_to_tick_dir,
};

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

/// 可见音符收集参数（组拖每帧只扫描视口内可见的选中音符）。
struct DragCollect<'a> {
    midi: Option<&'a dyn NoteSource>,
    /// 区域成员的生成音符只存在于模型区域流中（普通桶没有），收集时按
    /// 成员身份从模型生成，不经普通音符收集路径。
    model: Option<&'a yinhe_core::YinModel>,
    ppq: u32,
    selected: &'a yinhe_core::Selection,
    track_visible: &'a [bool],
    track_selected: &'a std::collections::HashSet<u16>,
    track_locked: &'a [bool],
}

/// 可见 ghost / hidden / 试听候选批次。
type VisibleDragBatch = (
    Vec<(u32, u32, u8, u16, u8)>,
    Vec<yinhe_types::HiddenNoteEntry>,
    Vec<(u8, u16, u32, u32, u8)>,
);

/// 当前范围内可参与拖动预览的区域成员（无模型/无成员时为空）。
fn member_regions<'m>(ctx: &DragCollect<'m>) -> Vec<&'m yinhe_types::MirinaeRegion> {
    let Some(model) = ctx.model else {
        return Vec::new();
    };
    if !ctx.selected.has_region_members() {
        return Vec::new();
    }
    ctx.selected
        .region_members()
        .iter()
        .filter_map(|id| model.region(*id))
        .filter(|region| {
            super::super::region_objects::region_in_scope(
                model,
                region,
                ctx.track_visible,
                ctx.track_locked,
                ctx.track_selected,
            )
        })
        .collect()
}

/// 按当前视口与音高变换收集可见 ghost / hidden / 试听候选。
fn collect_visible_drag(
    view: &yinhe_types::PianoRollView,
    layout: &PitchLayout,
    pitch: &PitchShift,
    dt: i64,
    alt: bool,
    content_rect: egui::Rect,
    ctx: &DragCollect<'_>,
) -> VisibleDragBatch {
    let main_len = view.main_axis_len(content_rect.width(), content_rect.height());
    let (tick_lo_f, tick_hi_f) = view.visible_main_range(main_len);
    let tick_lo_f = tick_lo_f.max(0.0);
    let tick_hi_f = tick_hi_f.max(tick_lo_f);
    let tick_lo = (tick_lo_f.floor().min(u32::MAX as f64)) as u32;
    let tick_hi = (tick_hi_f.ceil().min(u32::MAX as f64)) as u32;
    let cross_len = view.cross_axis_len(content_rect.width(), content_rect.height());
    let (key_lo, key_hi) = view.visible_cross_range(cross_len);
    if tick_lo >= tick_hi || key_lo > key_hi {
        return (Vec::new(), Vec::new(), Vec::new());
    }

    let mut ghosts = Vec::new();
    let mut hidden = Vec::new();
    let mut previews = Vec::new();

    // 原位置可见音符：非 Alt 模式隐藏原音符。
    if !alt {
        let originals = collect_selected_notes_in_rect_range(
            ctx.selected,
            ctx.midi,
            ctx.track_visible,
            ctx.track_selected,
            ctx.track_locked,
            tick_lo,
            tick_hi,
            key_lo,
            key_hi,
        );
        for info in originals {
            if (info.start_tick as f64) < tick_hi_f && (info.end_tick as f64) > tick_lo_f {
                hidden.push(yinhe_types::HiddenNoteEntry::from_note(
                    info.id,
                    info.key,
                    info.start_tick,
                    info.end_tick,
                    info.track,
                    info.velocity,
                ));
            }
        }
        // 区域成员原件同样隐藏：生成音符没有普通 id，按几何条目进入隐藏集合，
        // 只命中区域流（id=0），不影响同几何的普通音符。
        for region in member_regions(ctx) {
            for note in
                region.generated_notes_in_window(ctx.ppq, key_lo, key_hi, tick_lo, tick_hi)
            {
                hidden.push(yinhe_types::HiddenNoteEntry::from_note(
                    0,
                    note.key,
                    note.start_tick,
                    note.end_tick,
                    region.track,
                    note.velocity,
                ));
            }
        }
    }

    // 目标位置可见的源音符范围 = 目标可见窗口按变换反推。
    let dom_lo = layout.start as i32;
    let dom_hi = layout.end() as i32;
    let (src_key_lo, src_key_hi) = match pitch {
        PitchShift::Semitones(d) => {
            let raw_lo = i32::from(key_lo) - d;
            let raw_hi = i32::from(key_hi) - d;
            if raw_hi < dom_lo || raw_lo > dom_hi {
                return (ghosts, hidden, previews);
            }
            let lo = raw_lo.clamp(dom_lo, dom_hi) as u8;
            let hi = raw_hi.clamp(dom_lo, dom_hi) as u8;
            (lo.min(hi), lo.max(hi))
        }
        PitchShift::Rows {
            layout: l,
            delta_rows,
        } => {
            let Some(r0) = l.key_to_row(u16::from(key_lo)) else {
                return (ghosts, hidden, previews);
            };
            let Some(r1) = l.key_to_row(u16::from(key_hi)) else {
                return (ghosts, hidden, previews);
            };
            let max_row = l.row_count() as i32 - 1;
            let (r_lo, r_hi) = (r0 as i32, r1 as i32);
            let (r_lo, r_hi) = (r_lo.min(r_hi), r_lo.max(r_hi));
            let s_lo = r_lo - *delta_rows;
            let s_hi = r_hi - *delta_rows;
            if s_hi < 0 || s_lo > max_row {
                return (ghosts, hidden, previews);
            }
            let Some(k0) = l.row_to_key(s_lo.clamp(0, max_row) as u16) else {
                return (ghosts, hidden, previews);
            };
            let Some(k1) = l.row_to_key(s_hi.clamp(0, max_row) as u16) else {
                return (ghosts, hidden, previews);
            };
            (k0.min(k1) as u8, k0.max(k1) as u8)
        }
    };

    // 源 tick 窗口：目标可见区间按 -dt 平移。
    let src_lo = (i64::from(tick_lo) - dt).max(0);
    let src_hi = (i64::from(tick_hi) - dt).max(0);
    if src_hi <= src_lo {
        return (ghosts, hidden, previews);
    }
    let source_notes = collect_selected_notes_in_rect_range(
        ctx.selected,
        ctx.midi,
        ctx.track_visible,
        ctx.track_selected,
        ctx.track_locked,
        src_lo.min(i64::from(u32::MAX)) as u32,
        src_hi.min(i64::from(u32::MAX)) as u32,
        src_key_lo,
        src_key_hi,
    );
    for info in source_notes {
        // 与核心 move_selected_notes_pitch 同一平移/下限规则（越界夹到 0）。
        let new_tick = translate_note_tick(info.start_tick, dt);
        let new_key = pitch.map_key(info.key);
        let length = info.end_tick - info.start_tick;
        let new_end = new_tick.saturating_add(length);
        if new_key < key_lo
            || new_key > key_hi
            || (new_tick as f64) >= tick_hi_f
            || (new_end as f64) <= tick_lo_f
        {
            continue;
        }
        ghosts.push((new_tick, new_end, new_key, info.track, info.velocity));
        previews.push((new_key, info.track, new_tick, length, info.velocity));
    }

    // 区域成员生成音符与普通音符同规则平移出 ghost（Alt 复制时原件不隐藏，
    // 上面 hidden 已按 !alt 分流，这里 ghost 两种模式都需要）。
    for region in member_regions(ctx) {
        let generated = region.generated_notes_in_window(
            ctx.ppq,
            src_key_lo,
            src_key_hi,
            src_lo.min(i64::from(u32::MAX)) as u32,
            src_hi.min(i64::from(u32::MAX)) as u32,
        );
        for note in generated {
            let new_tick = translate_note_tick(note.start_tick, dt);
            let new_key = pitch.map_key(note.key);
            let length = note.end_tick - note.start_tick;
            let new_end = new_tick.saturating_add(length);
            if new_key < key_lo
                || new_key > key_hi
                || (new_tick as f64) >= tick_hi_f
                || (new_end as f64) <= tick_lo_f
            {
                continue;
            }
            ghosts.push((new_tick, new_end, new_key, region.track, note.velocity));
            previews.push((new_key, region.track, new_tick, length, note.velocity));
        }
    }
    (ghosts, hidden, previews)
}

/// 指针位置对应的组拖位移与音高变换（拖动帧与松手帧共用同一目标查询）。
#[allow(clippy::too_many_arguments)]
fn note_drag_pointer(
    ui: &egui::Ui,
    view: &yinhe_types::PianoRollView,
    content_rect: egui::Rect,
    music_rect: egui::Rect,
    pos: egui::Pos2,
    quantize: QuantizePreset,
    ppq: u32,
    bar_line_data: Option<(u32, u8, u8, &[TimeSigEvent])>,
    layout: &PitchLayout,
    row_range: Option<(i32, i32)>,
    origin_tick: f64,
    origin_key: f64,
    lock_vertical: bool,
) -> (i64, PitchShift) {
    let (local_x, local_y) = clamped_local(pos, content_rect, music_rect);
    let (main_px, cross_px) = main_cross_x_y(view, (local_x, local_y));
    let raw_tick = main_px_to_tick_dir(view, main_px);
    let snapped_tick = crate::view_interaction::snap_tick(raw_tick, quantize, ppq, bar_line_data);
    let current_key = view.cross_px_to_key(cross_px);
    let dt = super::free_quant::delta(
        ui,
        "free_quant_note_drag",
        raw_tick,
        origin_tick,
        snapped_tick,
        quantize,
        ppq,
        main_px,
    );
    let pitch = pitch_for_drag(layout, row_range, origin_key, current_key, lock_vertical);
    (dt, pitch)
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
    region_drag_preview: &mut Option<(f64, f64)>,
    pointer: &egui::PointerState,
    midi: Option<&dyn NoteSource>,
    model: Option<&yinhe_core::YinModel>,
    selected: &mut yinhe_core::Selection,
    track_visible: &[bool],
    track_selected: &std::collections::HashSet<u16>,
    track_locked: &[bool],
) {
    // Note drag: use pre-computed data for ghost/hidden, store delta only on release
    if let Some((origin_tick, origin_key, alt)) = state.note_drag_origin {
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
            // 垂直选框（垂直工具或空区域框选自动生成的全键选框）：只能水平移动。
            let lock_vertical = vertical || sel_rect.has_auto_vertical();
            let (dt, pitch) = note_drag_pointer(
                ui,
                view,
                content_rect,
                music_rect,
                pos,
                quantize,
                ppq,
                bar_line_data,
                &layout,
                row_range,
                origin_tick,
                origin_key,
                lock_vertical,
            );

            if dt != 0 || !pitch.is_zero() {
                state.note_drag_had_moved = true;
            }
            *region_drag_preview = if selected.has_region_members() {
                Some((dt as f64, f64::from(pitch.amount())))
            } else {
                None
            };

            let collect_ctx = DragCollect {
                midi,
                model,
                ppq,
                selected: &*selected,
                track_visible,
                track_selected,
                track_locked,
            };
            let (ghosts, hidden, visible_previews) =
                collect_visible_drag(view, &layout, &pitch, dt, alt, content_rect, &collect_ctx);
            state.ghost_notes.extend(ghosts);
            state.hidden_notes.extend(hidden);

            sel_rect.update_drag_pitch(dt, &pitch);

            // 音符听觉预览：每变化一个音级/半音触发一次可见音符整组试听，
            // 沿用原试听通道/力度/时长规则；只构建可见窗口，避免全选拖动
            // 每帧扫描/物化整首。
            let amount = pitch.amount();
            if amount != state.preview_last_dk {
                state.preview_last_dk = amount;
                state.preview_reqs = visible_previews
                    .into_iter()
                    .map(|(key, track, target_tick, duration_ticks, velocity)| {
                        crate::piano_view::PreviewReq::Note(crate::piano_view::NotePreview {
                            track,
                            key,
                            velocity: Some(velocity),
                            target_tick,
                            duration_ticks,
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

            // ── Tooltip：有效绝对值 + 相对变化量（以首个选中音符为锚点）──
            let pitch_label = match &pitch {
                PitchShift::Rows { .. } => "音级",
                PitchShift::Semitones(_) => "半音",
            };
            let anchor = state.drag_notes.as_ref().and_then(|notes| notes.first());
            let abs_tick = anchor.map(|n| i64::from(n.start_tick) + dt).unwrap_or(dt);
            let abs_pitch = anchor
                .map(|n| i64::from(pitch.map_key(n.key)))
                .unwrap_or(i64::from(amount));
            let lines = vec![
                crate::widgets::tooltip::drag_line_i("tick", abs_tick, dt),
                crate::widgets::tooltip::drag_line_i(pitch_label, abs_pitch, i64::from(amount)),
            ];
            crate::widgets::tooltip::draw_hover_tooltip(ui.ctx(), &lines, pos.x, pos.y);
            ui.ctx().request_repaint();
        }
        if pointer.primary_released() {
            let mut dt = 0i64;
            let mut pitch = PitchShift::Semitones(0);
            if let Some(pos) = pointer.hover_pos() {
                let lock_vertical = vertical || sel_rect.has_auto_vertical();
                (dt, pitch) = note_drag_pointer(
                    ui,
                    view,
                    content_rect,
                    music_rect,
                    pos,
                    quantize,
                    ppq,
                    bar_line_data,
                    &layout,
                    row_range,
                    origin_tick,
                    origin_key,
                    lock_vertical,
                );
                if dt != 0 || !pitch.is_zero() {
                    state.note_drag_had_moved = true;
                }
            }
            let had_moved = state.note_drag_had_moved;
            let blank_in_selection = state.note_drag_blank_in_selection && !alt;
            if blank_in_selection && !had_moved {
                // 选框内空白单击（未拖动）→ 松手取消选择。
                sel_rect.cancel_drag();
                sel_rect.clear();
                selected.clear();
                state.preview_reqs.push(crate::piano_view::PreviewReq::Stop);
            } else if alt && !had_moved {
                // 纯点击不复制：取消拖动并停止按下时的持续试听。
                sel_rect.cancel_drag();
                state.preview_reqs.push(crate::piano_view::PreviewReq::Stop);
            } else {
                *note_drag_delta = Some(crate::piano_view::NoteDragDelta {
                    delta_ticks: dt,
                    pitch: pitch.clone(),
                    alt,
                });
                if selected.has_region_members() {
                    *region_drag_preview = Some((dt as f64, f64::from(pitch.amount())));
                }
                sel_rect.update_drag_pitch(dt, &pitch);
                let collect_ctx = DragCollect {
                    midi,
                    model,
                    ppq,
                    selected: &*selected,
                    track_visible,
                    track_selected,
                    track_locked,
                };
                let (ghosts, hidden, _previews) = collect_visible_drag(
                    view,
                    &layout,
                    &pitch,
                    dt,
                    alt,
                    content_rect,
                    &collect_ctx,
                );
                state.ghost_notes.extend(ghosts);
                state.hidden_notes.extend(hidden);
                // 手势结束必须结束本次试听，与松手帧是否仍能查到可见 ghost 无关。
                state.preview_reqs.push(crate::piano_view::PreviewReq::Stop);
                sel_rect.end_drag();
            }
            super::free_quant::clear(ui, "free_quant_note_drag");
            state.note_drag_origin = None;
            state.note_drag_layout = None;
            state.note_drag_row_range = None;
            state.drag_notes = None;
            state.note_drag_had_moved = false;
            state.note_drag_blank_in_selection = false;
        }
    }
}
