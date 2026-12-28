//! 自由变换工具：8 个手柄按像素边框缩放选区的时间轴与音高轴。
//!
//! 时间轴拖动吸附到当前量化格；音高轴按指针所在 key 取整。手势中始终从
//! 按下的原始包围盒一次计算目标比例，松手只提交一次 `transform_delta`。

use eframe::egui;

use yinhe_editor_core::document::note_edit::{
    map_transform_key, map_transform_rect, map_transform_tick,
};
use yinhe_editor_core::quantize::QuantizePreset;
use yinhe_types::{MAX_KEY, NoteSource, TimeSigEvent};

use super::interact::{clamped_local, drag_scroll_and_clamp};
use super::state::{SelDragFrameState, TransformDrag};
use crate::piano_view::TransformDelta;
use crate::piano_view::transform_handle::TransformHandle;
use crate::selection::drag::{
    collect_selected_notes_in_rect_range, main_cross_x_y, main_px_to_tick_dir, tick_to_main_px_dir,
};

type TimeTransform = (f64, f64);
type PitchTransform = (f32, f32);
type TransformMaps = (Option<TimeTransform>, Option<PitchTransform>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TimeEdge {
    Start,
    End,
}

impl TimeEdge {
    fn opposite(self) -> Self {
        match self {
            Self::Start => Self::End,
            Self::End => Self::Start,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KeyEdge {
    Low,
    High,
}

impl KeyEdge {
    fn opposite(self) -> Self {
        match self {
            Self::Low => Self::High,
            Self::High => Self::Low,
        }
    }
}

/// 像素 min 侧（左/上）对应的时间边界。
fn time_edge_for_pixel_side(
    view: &yinhe_types::PianoRollView,
    bounds: (f64, f64, u8, u8),
    pixel_high: bool,
) -> TimeEdge {
    let p0 = tick_to_main_px_dir(view, bounds.0);
    let p1 = tick_to_main_px_dir(view, bounds.1);
    let low = if p0 <= p1 {
        TimeEdge::Start
    } else {
        TimeEdge::End
    };
    if pixel_high { low.opposite() } else { low }
}

/// 像素 min 侧（左/上）对应的音高边界。
fn key_edge_for_pixel_side(
    view: &yinhe_types::PianoRollView,
    bounds: (f64, f64, u8, u8),
    pixel_high: bool,
) -> KeyEdge {
    let (k0, k1) = (bounds.2, bounds.3);
    let low = if k0 == k1 {
        // 单键选框：横向高音在上，像素上边是高键边界；纵向低键在左，像素左边是低键边界。
        if view.is_vertical() {
            KeyEdge::Low
        } else {
            KeyEdge::High
        }
    } else {
        let c0 = view.key_to_cross_px(k0);
        let c1 = view.key_to_cross_px(k1);
        if c0 < c1 {
            KeyEdge::Low
        } else if c0 > c1 {
            KeyEdge::High
        } else if view.is_vertical() {
            KeyEdge::Low
        } else {
            KeyEdge::High
        }
    };
    if pixel_high { low.opposite() } else { low }
}

/// 根据当前指针位置计算时间/音高缩放参数；不变或该轴不参与时返回 None。
fn compute_transform(
    view: &yinhe_types::PianoRollView,
    bounds: (f64, f64, u8, u8),
    handle: TransformHandle,
    local: egui::Pos2,
    quantize: QuantizePreset,
    ppq: u32,
    bar_line_data: Option<(u32, u8, u8, &[TimeSigEvent])>,
) -> TransformMaps {
    let (t0, t1, k0, k1) = bounds;
    let vertical = view.is_vertical();
    let (main_px, cross_px) = main_cross_x_y(view, (local.x, local.y));
    let raw_tick = main_px_to_tick_dir(view, main_px).max(0.0);
    let pointer_tick =
        crate::view_interaction::snap_tick(raw_tick, quantize, ppq, bar_line_data).max(0.0);
    let pointer_key = view.cross_px_to_key(cross_px);

    let time_edge = if vertical {
        handle
            .affects_y()
            .then(|| time_edge_for_pixel_side(view, bounds, handle.y_high()))
    } else {
        handle
            .affects_x()
            .then(|| time_edge_for_pixel_side(view, bounds, handle.x_high()))
    };
    let key_edge = if vertical {
        handle
            .affects_x()
            .then(|| key_edge_for_pixel_side(view, bounds, handle.x_high()))
    } else {
        handle
            .affects_y()
            .then(|| key_edge_for_pixel_side(view, bounds, handle.y_high()))
    };

    let time = time_edge.and_then(|edge| {
        let old_span = t1 - t0;
        if old_span <= 0.0 {
            return None;
        }
        let interval = quantize.tick_interval(ppq).max(1) as f64;
        let min_span = old_span.min(interval).max(1.0);
        let (anchor, factor) = match edge {
            TimeEdge::Start => {
                let new_t0 = pointer_tick.min(t1 - min_span).max(0.0);
                (t1, (t1 - new_t0) / old_span)
            }
            TimeEdge::End => {
                let new_t1 = pointer_tick.max(t0 + min_span);
                (t0, (new_t1 - t0) / old_span)
            }
        };
        ((factor - 1.0).abs() > 1e-9).then_some((anchor, factor))
    });

    let pitch = key_edge.and_then(|edge| {
        if k1 <= k0 {
            return None;
        }
        let span = f32::from(k1 - k0);
        let (anchor, factor) = match edge {
            KeyEdge::Low => {
                let new_k0 = pointer_key.min(k1);
                (f32::from(k1), f32::from(k1 - new_k0) / span)
            }
            KeyEdge::High => {
                let new_k1 = pointer_key.max(k0);
                (f32::from(k0), f32::from(new_k1 - k0) / span)
            }
        };
        ((factor - 1.0).abs() > 1e-6).then_some((anchor, factor))
    });

    (time, pitch)
}

/// 手势中的音符预览：只收集变换后落入当前视口的源音符。
#[allow(clippy::too_many_arguments)]
fn fill_transform_ghost(
    state: &mut SelDragFrameState,
    view: &yinhe_types::PianoRollView,
    content_rect: egui::Rect,
    bounds: (f64, f64, u8, u8),
    time: Option<TimeTransform>,
    pitch: Option<PitchTransform>,
    midi: Option<&dyn NoteSource>,
    selected: &yinhe_core::Selection,
    track_visible: &[bool],
    track_selected: &std::collections::HashSet<u16>,
    track_locked: &[bool],
) {
    state.ghost_notes.clear();
    state.hidden_notes.clear();
    if time.is_none() && pitch.is_none() {
        return;
    }
    let main = view.main_axis_len(content_rect.width(), content_rect.height());
    let (vis_t0_f, vis_t1_f) = view.visible_main_range(main);
    let vis_t0_f = vis_t0_f.max(0.0);
    let vis_t1_f = vis_t1_f.max(vis_t0_f);
    let (vis_k0, vis_k1) =
        view.visible_cross_range(view.cross_axis_len(content_rect.width(), content_rect.height()));
    if vis_t1_f <= vis_t0_f || vis_k0 > vis_k1 {
        return;
    }

    // 原位置隐藏：只收集当前屏幕内可见的选中音符。
    let hidden_lo = (vis_t0_f.floor().min(f64::from(u32::MAX))) as u32;
    let hidden_hi = (vis_t1_f.ceil().min(f64::from(u32::MAX))) as u32;
    for info in collect_selected_notes_in_rect_range(
        selected,
        midi,
        track_visible,
        track_selected,
        track_locked,
        hidden_lo,
        hidden_hi,
        vis_k0,
        vis_k1,
    ) {
        if f64::from(info.start_tick) < vis_t1_f
            && f64::from(info.end_tick) > vis_t0_f
            && info.key >= vis_k0
            && info.key <= vis_k1
        {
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

    // 反推源窗口：目标可见窗口经逆变换后与原始包围盒求交。
    let sel_t_lo = bounds.0.max(0.0);
    let sel_t_hi = bounds.1.max(sel_t_lo + 1.0);
    let (src_t0, src_t1) = match time {
        Some((anchor, factor)) if factor.abs() > 1e-6 => {
            let a = anchor + (vis_t0_f - anchor) / factor;
            let b = anchor + (vis_t1_f - anchor) / factor;
            if a.is_finite() && b.is_finite() {
                (a.min(b), a.max(b))
            } else {
                (sel_t_lo, sel_t_hi)
            }
        }
        Some(_) => (sel_t_lo, sel_t_hi),
        None => (vis_t0_f, vis_t1_f),
    };
    let src_t_lo = src_t0.max(sel_t_lo).floor().clamp(0.0, f64::from(u32::MAX)) as u32;
    let src_t_hi = src_t1.min(sel_t_hi).ceil().clamp(0.0, f64::from(u32::MAX)) as u32;
    if src_t_lo >= src_t_hi {
        return;
    }

    let (src_k0, src_k1) = match pitch {
        Some((anchor, factor)) if factor.abs() > 1e-6 => {
            let a = anchor + (f32::from(vis_k0) - anchor) / factor;
            let b = anchor + (f32::from(vis_k1) - anchor) / factor;
            if a.is_finite() && b.is_finite() {
                (
                    a.min(b).floor().clamp(0.0, f32::from(MAX_KEY)) as u8,
                    a.max(b).ceil().clamp(0.0, f32::from(MAX_KEY)) as u8,
                )
            } else {
                (bounds.2, bounds.3)
            }
        }
        Some(_) => (bounds.2, bounds.3),
        None => (vis_k0, vis_k1),
    };
    let src_k_lo = src_k0.max(bounds.2);
    let src_k_hi = src_k1.min(bounds.3);
    if src_k_lo > src_k_hi {
        return;
    }

    let source_notes = collect_selected_notes_in_rect_range(
        selected,
        midi,
        track_visible,
        track_selected,
        track_locked,
        src_t_lo,
        src_t_hi,
        src_k_lo,
        src_k_hi,
    );
    for info in source_notes {
        let new_start = map_transform_tick(f64::from(info.start_tick), time) as u32;
        let new_end = (map_transform_tick(f64::from(info.end_tick), time) as u32)
            .max(new_start.saturating_add(1));
        let new_key = map_transform_key(info.key, pitch);
        if new_key < vis_k0
            || new_key > vis_k1
            || f64::from(new_start) >= vis_t1_f
            || f64::from(new_end) <= vis_t0_f
        {
            continue;
        }
        state
            .ghost_notes
            .push((new_start, new_end, new_key, info.track, info.velocity));
    }
}

/// 指针位置对应的变换参数；无指针或无变化时返回 (None, None)。
#[allow(clippy::too_many_arguments)]
fn transform_at_pos(
    view: &yinhe_types::PianoRollView,
    content_rect: egui::Rect,
    music_rect: egui::Rect,
    pos: egui::Pos2,
    drag: TransformDrag,
    quantize: QuantizePreset,
    ppq: u32,
    bar_line_data: Option<(u32, u8, u8, &[TimeSigEvent])>,
) -> TransformMaps {
    let (lx, ly) = clamped_local(pos, content_rect, music_rect);
    let local = egui::pos2(lx, ly);
    compute_transform(
        view,
        drag.bounds,
        drag.handle,
        local,
        quantize,
        ppq,
        bar_line_data,
    )
}

/// 应用本次变换的选框与音符 ghost 预览（拖动帧与松手帧共用同一映射）。
#[allow(clippy::too_many_arguments)]
fn apply_transform_preview(
    state: &mut SelDragFrameState,
    view: &yinhe_types::PianoRollView,
    content_rect: egui::Rect,
    drag: TransformDrag,
    time: Option<TimeTransform>,
    pitch: Option<PitchTransform>,
    sel_rect: &mut yinhe_editor_core::edit_state::SelRectState,
    midi: Option<&dyn NoteSource>,
    selected: &yinhe_core::Selection,
    track_visible: &[bool],
    track_selected: &std::collections::HashSet<u16>,
    track_locked: &[bool],
) {
    if time.is_none() && pitch.is_none() {
        sel_rect.clear_preview_rects();
    } else {
        let preview = sel_rect
            .rects
            .iter()
            .map(|&r| map_transform_rect(r, time, pitch))
            .collect();
        sel_rect.set_preview_rects(preview);
    }
    fill_transform_ghost(
        state,
        view,
        content_rect,
        drag.bounds,
        time,
        pitch,
        midi,
        selected,
        track_visible,
        track_selected,
        track_locked,
    );
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn transform_frame(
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
    transform_delta: &mut Option<TransformDelta>,
    pointer: &egui::PointerState,
    midi: Option<&dyn NoteSource>,
    selected: &yinhe_core::Selection,
    track_visible: &[bool],
    track_selected: &std::collections::HashSet<u16>,
    track_locked: &[bool],
) {
    let Some(drag) = state.transform_state else {
        return;
    };

    if pointer.primary_down()
        && !pointer.primary_pressed()
        && let Some(pos) = pointer.hover_pos()
    {
        drag_scroll_and_clamp(ui, view, content_rect, music_rect, total_ticks, pos);
        let (time, pitch) = transform_at_pos(
            view,
            content_rect,
            music_rect,
            pos,
            drag,
            quantize,
            ppq,
            bar_line_data,
        );
        apply_transform_preview(
            state,
            view,
            content_rect,
            drag,
            time,
            pitch,
            sel_rect,
            midi,
            selected,
            track_visible,
            track_selected,
            track_locked,
        );

        let mut lines = Vec::new();
        if let Some((_, factor)) = time {
            let new_span = ((drag.bounds.1 - drag.bounds.0) * factor).round() as i64;
            lines.push(crate::widgets::tooltip::drag_line(
                "span",
                new_span,
                format!("×{factor:.2}"),
            ));
        }
        if let Some((_, factor)) = pitch {
            let new_keys = (f32::from(drag.bounds.3 - drag.bounds.2) * factor).round() as i64;
            lines.push(crate::widgets::tooltip::drag_line(
                "keys",
                new_keys,
                format!("×{factor:.2}"),
            ));
        }
        crate::widgets::tooltip::draw_hover_tooltip(ui.ctx(), &lines, pos.x, pos.y);
        ui.ctx().request_repaint();
    }

    if pointer.primary_released() {
        let (time, pitch) = pointer
            .hover_pos()
            .map(|pos| {
                transform_at_pos(
                    view,
                    content_rect,
                    music_rect,
                    pos,
                    drag,
                    quantize,
                    ppq,
                    bar_line_data,
                )
            })
            .unwrap_or((None, None));
        // 松手帧保留最终预览：模型尚未刷新，不重建 ghost 会闪回旧位置。
        apply_transform_preview(
            state,
            view,
            content_rect,
            drag,
            time,
            pitch,
            sel_rect,
            midi,
            selected,
            track_visible,
            track_selected,
            track_locked,
        );
        // 即使无变化也发出 Some：调用方需要清预览并阻止松手帧触发点击寻址。
        *transform_delta = Some(TransformDelta { time, pitch });
        state.transform_state = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(vertical: bool) -> yinhe_types::PianoRollView {
        yinhe_types::PianoRollView {
            base: yinhe_types::TimelineViewBase {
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
            },
            key_height: 10.0,
            viewport_h: 600.0,
            main_size: 600.0,
            orientation: if vertical {
                yinhe_types::Orientation::Vertical
            } else {
                yinhe_types::Orientation::Horizontal
            },
            layout: yinhe_types::PitchLayout::default(),
            scope_ticks: None,
            scope_viewport_w: 0.0,
            square_lock_ticks: None,
        }
    }

    fn bounds() -> (f64, f64, u8, u8) {
        (100.0, 300.0, 60, 70)
    }

    #[test]
    fn horizontal_right_drag_scales_time_around_t0() {
        let v = view(false);
        // 选框 x=100..300，右缘中点拖到 tick 500 → span 200→400，×2。
        let (time, pitch) = compute_transform(
            &v,
            bounds(),
            TransformHandle::Right,
            egui::pos2(500.0, 100.0),
            QuantizePreset::Off,
            480,
            None,
        );
        let (anchor, factor) = time.expect("时间轴应缩放");
        assert_eq!(anchor, 100.0);
        assert!((factor - 2.0).abs() < 1e-9);
        assert!(pitch.is_none(), "右缘中点只改时间轴");
    }

    #[test]
    fn horizontal_left_drag_scales_time_around_t1() {
        let v = view(false);
        // 左缘中点拖到 tick 0 → 锚点 t1=300，factor=(300-0)/200=1.5。
        let (time, _) = compute_transform(
            &v,
            bounds(),
            TransformHandle::Left,
            egui::pos2(0.0, 100.0),
            QuantizePreset::Off,
            480,
            None,
        );
        let (anchor, factor) = time.expect("时间轴应缩放");
        assert_eq!(anchor, 300.0);
        assert!((factor - 1.5).abs() < 1e-9);
    }

    #[test]
    fn horizontal_top_drag_scales_pitch_around_low_key() {
        let v = view(false);
        // key 70 的顶边 y = (127-70)*10 = 570；拖到 key 66 → y=610，
        // 但页面高 600 不影响纯映射。factor=(66-60)/(70-60)=0.6，锚点 k0=60。
        let (_, pitch) = compute_transform(
            &v,
            bounds(),
            TransformHandle::Top,
            egui::pos2(200.0, 610.0),
            QuantizePreset::Off,
            480,
            None,
        );
        let (anchor, factor) = pitch.expect("音高轴应缩放");
        assert_eq!(anchor, 60.0);
        assert!((factor - 0.6).abs() < 1e-5);
    }

    #[test]
    fn horizontal_bottom_drag_anchors_high_key() {
        let v = view(false);
        // 下边是 key 60 底部 y = (128-60)*10 = 680；拖到 key 64 中心 → y=(127-64)*10=630。
        let (_, pitch) = compute_transform(
            &v,
            bounds(),
            TransformHandle::Bottom,
            egui::pos2(200.0, 630.0),
            QuantizePreset::Off,
            480,
            None,
        );
        let (anchor, factor) = pitch.expect("音高轴应缩放");
        assert_eq!(anchor, 70.0);
        assert!((factor - 0.6).abs() < 1e-5);
    }

    #[test]
    fn corner_drag_scales_both_axes_and_single_key_skips_pitch() {
        let v = view(false);
        let (time, pitch) = compute_transform(
            &v,
            bounds(),
            TransformHandle::BottomRight,
            egui::pos2(500.0, 620.0),
            QuantizePreset::Off,
            480,
            None,
        );
        assert!(time.is_some());
        assert!(pitch.is_some());

        let (_, pitch) = compute_transform(
            &v,
            (100.0, 300.0, 60, 60),
            TransformHandle::Top,
            egui::pos2(200.0, 200.0),
            QuantizePreset::Off,
            480,
            None,
        );
        assert!(pitch.is_none(), "单键选框没有音高缩放跨度");
    }

    #[test]
    fn vertical_axis_mapping_swaps_time_and_pitch() {
        let v = view(true);
        // 纵向：tick 0 在底部 y=600，pixels_per_tick=1 → tick 100 y=500，tick 300 y=300。
        // Top 是像素上边 = 时间终点 t1，向下拖到 y=100（tick 500）→ 拉长 ×2。
        let (time, pitch) = compute_transform(
            &v,
            bounds(),
            TransformHandle::Top,
            egui::pos2(200.0, 100.0),
            QuantizePreset::Off,
            480,
            None,
        );
        let (anchor, factor) = time.expect("纵向顶边应缩放时间");
        assert_eq!(anchor, 100.0);
        assert!((factor - 2.0).abs() < 1e-9);
        assert!(pitch.is_none());

        // 纵向 Right 是像素右边 = 音高轴高键边界（key 70 在 x=70*10=700 区域）；
        // 选框 x=600..700，拖到 x=660 → new_k1=66，factor=0.6，锚点 60。
        let (time, pitch) = compute_transform(
            &v,
            bounds(),
            TransformHandle::Right,
            egui::pos2(660.0, 400.0),
            QuantizePreset::Off,
            480,
            None,
        );
        assert!(time.is_none());
        let (anchor, factor) = pitch.expect("纵向右边应缩放音高");
        assert_eq!(anchor, 60.0);
        assert!((factor - 0.6).abs() < 1e-5);
    }

    #[test]
    fn preview_rect_mapping_matches_core_rounding() {
        let rect = (100.0, 301.0, 60, 72);
        let mapped = map_transform_rect(rect, Some((100.0, 2.0)), Some((60.0, 0.5)));
        assert_eq!(mapped, (100.0, 502.0, 60, 66));
    }
}
