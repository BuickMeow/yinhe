use eframe::egui;

use yinhe_editor_core::quantize::QuantizePreset;
use yinhe_types::TimeSigEvent;

use crate::selection::drag::{main_cross_x_y, main_px_to_tick_dir};

/// 简单点击（无 marquee）时的播放指示器定位。
///
/// 点在 music_rect 外时返回 `None`。选择工具的浮动工具条已迁到 transport bar
/// （位于 music_rect 之外，不再需要防穿透判断）。
#[allow(clippy::too_many_arguments)]
pub(crate) fn cursor_tick_from_click(
    pos: egui::Pos2,
    content_rect: egui::Rect,
    music_rect: egui::Rect,
    view: &yinhe_types::PianoRollView,
    quantize: QuantizePreset,
    ppq: u32,
    bar_line_data: Option<(u32, u8, u8, &[TimeSigEvent])>,
) -> Option<f64> {
    if !music_rect.contains(pos) {
        return None;
    }
    let local = egui::pos2(pos.x - content_rect.min.x, pos.y - content_rect.min.y);
    let (main_px, _) = main_cross_x_y(view, (local.x, local.y));
    let tick = main_px_to_tick_dir(view, main_px);
    let snapped = crate::view_interaction::snap_tick(tick, quantize, ppq, bar_line_data);
    Some(snapped.max(0.0))
}

/// 拖拽推出屏幕时的 auto-scroll + 视口 clamp（4 个状态机共用）。
pub(crate) fn drag_scroll_and_clamp(
    ui: &mut egui::Ui,
    view: &mut yinhe_types::PianoRollView,
    content_rect: egui::Rect,
    music_rect: egui::Rect,
    total_ticks: f64,
    pos: egui::Pos2,
) {
    // auto-scroll：拖拽能推出屏幕（pos 未 clamp）。方向感知：clamp 按主轴/副轴
    // 拆分（纵向 scroll_x = 音高、scroll_y = 时间），由 view.clamp_scroll 统一处理。
    crate::selection::drag::auto_scroll_on_drag_dir(ui, view, music_rect, pos, |view, w, h| {
        view.clamp_scroll(w, h, total_ticks);
    });
    view.clamp_scroll(content_rect.width(), content_rect.height(), total_ticks);
}

/// 位置 clamp 到 music_rect（避免鼠标飞出后产生异常值）并换算 local 坐标。
pub(crate) fn clamped_local(
    pos: egui::Pos2,
    content_rect: egui::Rect,
    music_rect: egui::Rect,
) -> (f32, f32) {
    let clamped = pos.clamp(music_rect.min, music_rect.max);
    (
        clamped.x - content_rect.min.x,
        clamped.y - content_rect.min.y,
    )
}

/// Marquee 框选与简单点击的后续处理（选择工具）。
///
/// 有 note 拖拽/缩放时仅清理 marquee 持久化状态；否则尝试 marquee 框选，
/// 无框选且为简单点击时更新 `cursor_tick`。
#[allow(clippy::too_many_arguments)]
pub(crate) fn handle_sel_marquee(
    ui: &mut egui::Ui,
    state: &super::state::SelDragFrameState,
    // 未选音轨（false）时禁止框选：不启动 marquee，仅保留 release 的
    // 点击定位/清空分支（与"不允许选择与拖拽"的规则一致）。
    can_marquee: bool,
    content_rect: egui::Rect,
    music_rect: egui::Rect,
    view: &mut yinhe_types::PianoRollView,
    quantize: QuantizePreset,
    ppq: u32,
    bar_line_data: Option<(u32, u8, u8, &[TimeSigEvent])>,
    total_ticks: f64,
    cursor_tick: &mut Option<f64>,
    note_drag_delta: &Option<crate::piano_view::NoteDragDelta>,
    note_resize_delta: &Option<(yinhe_editor_core::ResizeSide, i64)>,
    selection_scale_delta: &Option<u64>,
    transform_delta: &Option<crate::piano_view::TransformDelta>,
    riff_repeat: &Option<(i64, i64)>,
    selection_warp: &Option<(f64, f64, f32)>,
    selection_velocity_delta: &Option<i16>,
    pencil_note_drag: &Option<yinhe_types::PencilNoteDrag>,
    selected: &mut yinhe_core::Selection,
    sel_rect: &mut yinhe_editor_core::edit_state::SelRectState,
    midi: Option<&dyn yinhe_types::NoteSource>,
    model: Option<&yinhe_core::YinModel>,
    track_visible: &[bool],
    track_selected: &std::collections::HashSet<u16>,
    track_locked: &[bool],
    vertical: bool,
) {
    // 选框右侧控制点（Riff / 变速 / 批量 gate）拖拽期间不得再启动 marquee：
    // 否则同一次按下既拖控制点又拉出一个新选框，松手后选区里会多出第二个框。
    if state.is_dragging() {
        let sel_id = ui.scope_id().with("sel_drag");
        ui.data_mut(|d| {
            d.insert_persisted(sel_id, Option::<((f64, f32), egui::Pos2, egui::Pos2)>::None)
        });
        return;
    }
    let release_was_drag = note_drag_delta.is_some()
        || note_resize_delta.is_some()
        || selection_scale_delta.is_some()
        || transform_delta.is_some()
        || riff_repeat.is_some()
        || selection_warp.is_some()
        || selection_velocity_delta.is_some()
        || pencil_note_drag.is_some();
    if can_marquee
        && let Some(result) = crate::piano_view::marquee::marquee_drag_frame(
            ui,
            content_rect,
            music_rect,
            view,
            quantize,
            ppq,
            bar_line_data,
            total_ticks,
            "sel_drag",
            false,
        )
    {
        let (track_lo, track_hi) = crate::selection::drag::pr_track_range(track_selected);
        let editable = Some(view.layout.editable_keys());
        let (additive, subtract) = ui.input(|i| {
            let cmd = i.modifiers.command || i.modifiers.ctrl;
            let subtract = i.modifiers.shift && cmd;
            let additive = !subtract && (i.modifiers.shift || cmd);
            (additive, subtract)
        });
        // 减选只移除框内起点命中的区域对象，不追加音符选框。
        if subtract {
            if let Some(model) = model {
                let ids = crate::piano_view::region_objects::regions_in_rect(
                    model,
                    result.t_start,
                    result.t_end,
                    result.key_lo,
                    result.key_hi,
                    track_visible,
                    track_locked,
                    track_selected,
                );
                selected.remove_region_members(ids);
            }
            return;
        }
        let prelim_regions = model.is_some_and(|model| {
            !crate::piano_view::region_objects::regions_in_rect(
                model,
                result.t_start,
                result.t_end,
                result.key_lo,
                result.key_hi,
                track_visible,
                track_locked,
                track_selected,
            )
            .is_empty()
        });
        let auto_vertical = !vertical
            && !prelim_regions
            && !super::hit::rect_has_notes(
                midi,
                result.t_start as u32,
                result.t_end as u32,
                result.key_lo,
                result.key_hi,
                track_lo,
                track_hi,
                editable,
            );
        let (key_lo, key_hi) = if vertical || auto_vertical {
            let first = view.layout.start.min(255) as u8;
            let last = view.layout.end().min(255) as u8;
            (first, last)
        } else {
            (result.key_lo, result.key_hi)
        };
        // 区域对象按起点框选：与音符共同进入同一选区（显式 RegionId + 音符矩形）。
        if let Some(model) = model {
            let ids = crate::piano_view::region_objects::regions_in_rect(
                model,
                result.t_start,
                result.t_end,
                key_lo,
                key_hi,
                track_visible,
                track_locked,
                track_selected,
            );
            if !additive {
                selected.clear_region_selection();
            }
            selected.add_region_members(ids);
        }
        crate::selection::drag::add_pr_selection_rect(
            selected,
            result.t_start as u32,
            result.t_end as u32,
            key_lo,
            key_hi,
            track_selected,
            midi,
            track_locked,
            editable,
        );
        sel_rect.push_rect(
            (result.t_start, result.t_end, key_lo, key_hi),
            auto_vertical,
        );
    } else if ui.input(|i| i.pointer.primary_released())
        && !release_was_drag
        && let Some(pos) = ui.input(|i| i.pointer.hover_pos())
        && let Some(tick) = cursor_tick_from_click(
            pos,
            content_rect,
            music_rect,
            view,
            quantize,
            ppq,
            bar_line_data,
        )
    {
        *cursor_tick = Some(tick);
    }
}
