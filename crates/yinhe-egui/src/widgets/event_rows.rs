//! 全局事件行：固定显示在时间标尺与音轨/钢琴卷帘之间。
//!
//! 行本身不是音轨行，不进入 `ArRowLayout`，不随 track panel 的 scroll_y 滚动。
//! v1：Marker 支持完整的点击/拖动/重命名/删除；其余行走只读展示 + 点击定位播放头。

use eframe::egui;

use yinhe_types::{
    AutomationEvent, ChordEvent, EventRowKind, EventRowsState, KeySigEvent, LyricsEvent,
    NOTE_NAMES, ScaleType, TimeSigEvent, time_format::format_bpm_compact,
};

use super::event_rows_edit::{EventRowEdit, EventRowValue, parse_event_row_value};

use crate::widgets::time_ruler::TimeRulerView;
use yinhe_editor_core::PlaybackState;
use yinhe_editor_core::quantize::QuantizePreset;

/// 全局事件行需要的数据。AR / 通道 AR / PR 共用。
pub(crate) struct EventRowsData<'a> {
    pub markers: &'a [yinhe_types::MarkerEvent],
    pub time_sig: &'a [TimeSigEvent],
    pub key_sig: &'a [KeySigEvent],
    pub chords: &'a [ChordEvent],
    pub lyrics: &'a [LyricsEvent],
    /// Tempo lane（`value` = BPM）。
    pub tempos: &'a [AutomationEvent],
    /// Conductor 没有 tick 0 的 Tempo 事件时的兜底 BPM。
    pub default_bpm: f32,
}

pub(crate) struct EventRowsOutcome {
    pub event_edit: Option<EventRowEdit>,
    pub jumped: bool,
    /// LOOP 行拖动或显隐发生变化（调用方需要把状态推给音频引擎）。
    pub loop_changed: bool,
}

#[derive(Clone, Default)]
struct RowDragPreview {
    origin: u32,
    delta: i64,
    ticks: Vec<u32>,
}

fn shift_tick(preview: &Option<RowDragPreview>, tick: u32) -> u32 {
    match preview {
        Some(p) if p.ticks.contains(&tick) => (i64::from(tick) + p.delta).max(0) as u32,
        _ => tick,
    }
}

fn clear_other_row_selections(ui: &egui::Ui, id_salt: &str, keep: EventRowKind) {
    for other in EventRowKind::ALL {
        if other != keep {
            let id = ui.scope_id().with((id_salt, "row_selected", other.label()));
            ui.data_mut(|d| d.remove::<Vec<u32>>(id));
        }
    }
}

#[derive(Clone)]
struct RowInlineEdit {
    tick: u32,
    is_new: bool,
    value: EventRowValue,
    buf: String,
    focus: bool,
}

fn event_value_at(
    kind: EventRowKind,
    tick: u32,
    data: &EventRowsData<'_>,
) -> Option<EventRowValue> {
    match kind {
        EventRowKind::Meter => data
            .time_sig
            .iter()
            .find(|e| e.tick == tick)
            .map(|e| EventRowValue::Meter(e.numerator, e.denominator)),
        EventRowKind::Key => data
            .key_sig
            .iter()
            .find(|e| e.tick == tick)
            .map(|e| EventRowValue::Key(e.root, e.scale)),
        EventRowKind::Tempo => data
            .tempos
            .iter()
            .find(|e| e.tick == tick)
            .map(|e| EventRowValue::Tempo(e.value)),
        EventRowKind::Chord => data
            .chords
            .iter()
            .find(|e| e.tick == tick)
            .map(|e| EventRowValue::Text(e.text.clone())),
        EventRowKind::Lyrics => data
            .lyrics
            .iter()
            .find(|e| e.tick == tick)
            .map(|e| EventRowValue::Text(e.text.clone())),
        EventRowKind::Marker => data
            .markers
            .iter()
            .find(|e| e.tick == tick)
            .map(|e| EventRowValue::Text(e.text.clone())),
        EventRowKind::Loop => None,
    }
}

fn default_value_for_new_event(
    kind: EventRowKind,
    tick: u32,
    data: &EventRowsData<'_>,
    default_num: u8,
    default_den: u8,
) -> Option<EventRowValue> {
    match kind {
        EventRowKind::Meter => {
            let cur = data
                .time_sig
                .iter()
                .rev()
                .find(|e| e.tick <= tick)
                .map(|e| (e.numerator, e.denominator))
                .unwrap_or((default_num, default_den));
            Some(EventRowValue::Meter(cur.0, cur.1))
        }
        EventRowKind::Key => {
            let cur = data
                .key_sig
                .iter()
                .rev()
                .find(|e| e.tick <= tick)
                .map(|e| (e.root % 12, e.scale))
                .unwrap_or((0, ScaleType::Major));
            Some(EventRowValue::Key(cur.0, cur.1))
        }
        EventRowKind::Tempo => {
            let bpm = data
                .tempos
                .iter()
                .rev()
                .find(|e| e.tick <= tick)
                .map(|e| e.value)
                .unwrap_or(data.default_bpm);
            Some(EventRowValue::Tempo(bpm))
        }
        EventRowKind::Chord | EventRowKind::Lyrics | EventRowKind::Marker => {
            Some(EventRowValue::Text(String::new()))
        }
        EventRowKind::Loop => None,
    }
}

/// 绘制并交互固定事件行。
///
/// `full_rect`：包含左侧行头列与右侧时间内容区的完整区域；
/// `view`：负责 tick↔px 换算；`snap`：点击/拖动时的量化。
#[allow(clippy::too_many_arguments)]
pub(crate) fn show(
    ui: &mut egui::Ui,
    state: &mut EventRowsState,
    playback: &mut PlaybackState,
    data: EventRowsData<'_>,
    view: &mut impl TimeRulerView,
    full_rect: egui::Rect,
    _tpb: u32,
    default_num: u8,
    default_den: u8,
    _time_sig_events: &[TimeSigEvent],
    snap: &impl Fn(f64) -> f64,
    id_salt: &str,
    cursor_tick: &mut Option<f64>,
) -> EventRowsOutcome {
    // LOOP 行是走带循环的镜像：循环开启自动出现；关闭自动隐藏。
    state.sync_loop(playback.loop_enabled());
    if state.visible_count() == 0 || full_rect.height() <= 0.0 {
        return EventRowsOutcome {
            event_edit: None,
            jumped: false,
            loop_changed: false,
        };
    }

    let painter = ui.painter_at(full_rect);
    painter.rect_filled(full_rect, 0.0, crate::theme::island_bg());

    let content_left = (full_rect.min.x + view.content_left()).min(full_rect.max.x);
    let header_rect =
        egui::Rect::from_min_max(full_rect.min, egui::pos2(content_left, full_rect.max.y));
    painter.rect_filled(header_rect, 0.0, crate::theme::island_bg());

    let mut outcome = EventRowsOutcome {
        event_edit: None,
        jumped: false,
        loop_changed: false,
    };

    for (row_idx, kind) in state.visible_rows().enumerate() {
        let y0 = full_rect.min.y + row_idx as f32 * state.row_height;
        let y1 = (y0 + state.row_height).min(full_rect.max.y);
        if y1 <= y0 {
            break;
        }
        let full_row = egui::Rect::from_min_max(
            egui::pos2(full_rect.min.x, y0),
            egui::pos2(full_rect.max.x, y1),
        );
        let header = egui::Rect::from_min_max(
            egui::pos2(full_rect.min.x, y0),
            egui::pos2(content_left, y1),
        );
        let content = egui::Rect::from_min_max(
            egui::pos2(content_left, y0),
            egui::pos2(full_rect.max.x, y1),
        );

        // 事件行与标尺同用浅色岛表面，避免在岛内再切出一层深色。
        let content_bg = if row_idx.is_multiple_of(2) {
            crate::theme::app_bg()
        } else {
            crate::theme::island_bg()
        };
        painter.rect_filled(full_row, 0.0, content_bg);
        painter.rect_filled(header, 0.0, crate::theme::island_bg());
        painter.hline(
            full_row.x_range(),
            y1 - 0.5,
            egui::Stroke::new(1.0, crate::theme::line_fg()),
        );
        painter.text(
            egui::pos2(header.min.x + 8.0, header.center().y),
            egui::Align2::LEFT_CENTER,
            kind.label(),
            egui::FontId::proportional(crate::theme::SMALL_LABEL_FONT),
            crate::theme::text_muted(),
        );

        // 行空白处点击 = 定位播放头。Marker 行在 marker_band 之前注册，
        // 标签交互后注册，从而标签优先。
        let row_resp = ui.interact(
            content,
            ui.scope_id().with((id_salt, "row", kind.label())),
            egui::Sense::click(),
        );

        let sel_id = ui.scope_id().with((id_salt, "row_selected", kind.label()));
        let edit_id = ui.scope_id().with((id_salt, "row_edit", kind.label()));
        let preview_id = ui
            .scope_id()
            .with((id_salt, "row_drag_preview", kind.label()));
        let mut selected_ticks: Vec<u32> = ui
            .data(|d| d.get_temp::<Vec<u32>>(sel_id))
            .unwrap_or_default();
        let drag_preview = ui.data(|d| d.get_temp::<RowDragPreview>(preview_id));
        let mut pointer_over_label = false;
        let mut row_hits: Vec<TextEventHit> = Vec::new();
        if kind == EventRowKind::Loop {
            let (start_tick, end_tick) = playback.loop_range();
            // 用真实 tick 坐标画，只做裁剪，不把端点夹到视口再补 1px 宽：
            // 整个区间在屏幕外时不会在边缘长出假循环带/假手柄。
            let x0 = content.min.x + view.tick_to_main_px(start_tick as f64);
            let x1 = content.min.x + view.tick_to_main_px(end_tick as f64);
            let band_span = x1.max(x0 + 1.0);
            let visible = band_span > content.min.x && x0 < content.max.x;
            if visible {
                let content_painter = ui.painter_at(content);
                let band = egui::Rect::from_min_max(
                    egui::pos2(x0.max(content.min.x), content.min.y),
                    egui::pos2(band_span.min(content.max.x), content.max.y),
                );
                let accent = crate::theme::accent_active();
                if band.width() > 0.0 {
                    content_painter.rect_filled(band, 2.0, accent.gamma_multiply(0.18));
                    content_painter.rect_stroke(
                        band,
                        2.0,
                        egui::Stroke::new(1.0, accent),
                        egui::StrokeKind::Inside,
                    );
                }

                // 手柄只在真实边界位于视口内时注册/响应，off-screen 边界不产生假手柄。
                let handle_w = 5.0;
                // 整条循环带按住拖动 = 平移整个区间（长度不变）；
                // 两端手柄在下方后注册，命中时优先，继续负责改边界。
                let band_id = ui.scope_id().with((id_salt, "loop_band"));
                let origin_id = band_id.with("origin");
                let band_resp = ui.interact(band, band_id, egui::Sense::click_and_drag());
                if band_resp.secondary_clicked() {
                    pointer_over_label = true;
                    let pos = band_resp
                        .interact_pointer_pos()
                        .or_else(|| ui.input(|i| i.pointer.hover_pos()))
                        .unwrap_or(content.left_top());
                    crate::widgets::event_row_popup::request(
                        ui.ctx(),
                        crate::widgets::event_row_popup::EventRowPopupRequest {
                            doc_id: crate::context_menu_target::active_doc_identity(ui.ctx())
                                .doc_id,
                            pos,
                            opened_frame: 0,
                            kind: EventRowKind::Loop,
                            tick: start_tick,
                            ticks: Vec::new(),
                            tick_input: String::new(),
                            value_input: String::new(),
                            loop_start_input: String::new(),
                            loop_end_input: String::new(),
                            initialized: false,
                            is_new: false,
                            base_value: None,
                        },
                    );
                }
                if band_resp.hovered() || band_resp.dragged() {
                    pointer_over_label = true;
                    ui.ctx().set_cursor_icon(if band_resp.dragged() {
                        egui::CursorIcon::Grabbing
                    } else {
                        egui::CursorIcon::Grab
                    });
                }
                if band_resp.drag_started() {
                    ui.data_mut(|d| d.insert_temp(origin_id, playback.loop_range()));
                }
                if band_resp.dragged()
                    && let Some((orig_start, orig_end)) =
                        ui.data_mut(|d| d.get_temp::<(u32, u32)>(origin_id))
                    && let Some(delta) = band_resp.total_drag_delta()
                {
                    let (start, end) = loop_drag_range(
                        orig_start,
                        orig_end,
                        delta.x,
                        view.pixels_per_tick(),
                        snap,
                    );
                    if playback.set_loop_range(start, end) {
                        outcome.loop_changed = true;
                        ui.ctx().request_repaint();
                    }
                }
                if band_resp.drag_stopped() {
                    ui.data_mut(|d| d.remove::<(u32, u32)>(origin_id));
                }

                for (which, x) in [("left", x0), ("right", x1)] {
                    if x < content.min.x || x > content.max.x {
                        continue;
                    }
                    let handle_rect = egui::Rect::from_min_max(
                        egui::pos2(x - handle_w, content.min.y),
                        egui::pos2(x + handle_w, content.max.y),
                    );
                    let resp = ui.interact(
                        handle_rect.expand2(egui::vec2(2.0, 0.0)),
                        ui.scope_id().with((id_salt, "loop_handle", which)),
                        egui::Sense::drag(),
                    );
                    if resp.hovered() || resp.dragged() {
                        pointer_over_label = true;
                        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                    }
                    if resp.dragged()
                        && let Some(pos) = resp.interact_pointer_pos()
                    {
                        let tick = snap(view.x_to_tick(pos.x - full_rect.min.x))
                            .clamp(0.0, u32::MAX as f64) as u32;
                        let (mut s0, mut s1) = playback.loop_range();
                        if which == "left" {
                            s0 = tick.min(s1.saturating_sub(1));
                        } else {
                            s1 = tick.max(s0.saturating_add(1));
                        }
                        if playback.set_loop_range(s0, s1) {
                            outcome.loop_changed = true;
                            ui.ctx().request_repaint();
                        }
                    }
                }
                // 点击循环带内不跳动播放头（拖拽手柄优先）。
                if band.contains(ui.input(|i| i.pointer.hover_pos().unwrap_or(egui::Pos2::ZERO))) {
                    pointer_over_label = true;
                }
            }
        } else {
            let editing_tick = ui
                .data(|d| d.get_temp::<RowInlineEdit>(edit_id))
                .map(|e| e.tick);
            let priority_tick = drag_preview.as_ref().map(|p| p.origin).or(editing_tick);
            match kind {
                EventRowKind::Meter => {
                    row_hits = paint_text_events(
                        &painter,
                        content,
                        view,
                        data.time_sig,
                        |e| e.tick,
                        format_meter,
                        None,
                        crate::theme::text_secondary(),
                        |t| shift_tick(&drag_preview, t),
                        true,
                        priority_tick,
                    );
                }
                EventRowKind::Key => {
                    row_hits = paint_text_events(
                        &painter,
                        content,
                        view,
                        data.key_sig,
                        |e| e.tick,
                        format_key,
                        None,
                        crate::theme::text_secondary(),
                        |t| shift_tick(&drag_preview, t),
                        true,
                        priority_tick,
                    );
                }
                EventRowKind::Tempo => {
                    let head = (!data.tempos.first().is_some_and(|e| e.tick == 0))
                        .then(|| (0u32, format_bpm_compact(data.default_bpm)));
                    row_hits = paint_text_events(
                        &painter,
                        content,
                        view,
                        data.tempos,
                        |e| e.tick,
                        |e| format_bpm_compact(e.value),
                        head,
                        crate::theme::text_secondary(),
                        |t| shift_tick(&drag_preview, t),
                        true,
                        priority_tick,
                    );
                }
                EventRowKind::Marker => {
                    row_hits = paint_text_events(
                        &painter,
                        content,
                        view,
                        data.markers,
                        |e| e.tick,
                        |e| e.text.clone(),
                        None,
                        crate::theme::text_secondary(),
                        |t| shift_tick(&drag_preview, t),
                        false,
                        priority_tick,
                    );
                }
                EventRowKind::Chord => {
                    row_hits = paint_text_events(
                        &painter,
                        content,
                        view,
                        data.chords,
                        |e| e.tick,
                        |e| e.text.clone(),
                        None,
                        crate::theme::text_muted(),
                        |t| shift_tick(&drag_preview, t),
                        false,
                        priority_tick,
                    );
                }
                EventRowKind::Lyrics => {
                    row_hits = paint_text_events(
                        &painter,
                        content,
                        view,
                        data.lyrics,
                        |e| e.tick,
                        |e| e.text.clone(),
                        None,
                        crate::theme::text_muted(),
                        |t| shift_tick(&drag_preview, t),
                        false,
                        priority_tick,
                    );
                }
                EventRowKind::Loop => {}
            }
        }

        if kind == EventRowKind::Loop && row_resp.secondary_clicked() {
            pointer_over_label = true;
            let pos = row_resp
                .interact_pointer_pos()
                .or_else(|| ui.input(|i| i.pointer.hover_pos()))
                .unwrap_or(content.left_top());
            crate::widgets::event_row_popup::request(
                ui.ctx(),
                crate::widgets::event_row_popup::EventRowPopupRequest {
                    doc_id: crate::context_menu_target::active_doc_identity(ui.ctx()).doc_id,
                    pos,
                    opened_frame: 0,
                    kind: EventRowKind::Loop,
                    tick: playback.loop_range().0,
                    ticks: Vec::new(),
                    tick_input: String::new(),
                    value_input: String::new(),
                    loop_start_input: String::new(),
                    loop_end_input: String::new(),
                    initialized: false,
                    is_new: false,
                    base_value: None,
                },
            );
        }

        // ── 文本事件行交互：多选、双击编辑/新增、整体拖动 ghost、右键菜单/Delete ──
        if matches!(
            kind,
            EventRowKind::Meter
                | EventRowKind::Key
                | EventRowKind::Tempo
                | EventRowKind::Chord
                | EventRowKind::Lyrics
                | EventRowKind::Marker
        ) {
            let modifiers = ui.input(|i| i.modifiers);
            let row_event_ticks: Vec<u32> = row_hits.iter().map(|h| h.original_tick).collect();
            for hit in &row_hits {
                let original_tick = hit.original_tick;
                if selected_ticks.contains(&original_tick) {
                    painter.rect_filled(
                        hit.rect.expand(1.0),
                        2.0,
                        crate::theme::accent_active().gamma_multiply(0.18),
                    );
                }
                let resp = ui.interact(
                    hit.rect,
                    ui.scope_id()
                        .with((id_salt, "row_event", kind.label(), original_tick)),
                    egui::Sense::click_and_drag(),
                );
                if resp.clicked() {
                    if modifiers.command || modifiers.ctrl {
                        if let Some(pos) = selected_ticks.iter().position(|&t| t == original_tick) {
                            selected_ticks.remove(pos);
                        } else {
                            selected_ticks.push(original_tick);
                            selected_ticks.sort_unstable();
                        }
                    } else if modifiers.shift {
                        let anchor = selected_ticks.last().copied().unwrap_or(original_tick);
                        let (lo, hi) = (anchor.min(original_tick), anchor.max(original_tick));
                        for &t in &row_event_ticks {
                            if (lo..=hi).contains(&t) && !selected_ticks.contains(&t) {
                                selected_ticks.push(t);
                            }
                        }
                        if !selected_ticks.contains(&original_tick) {
                            selected_ticks.push(original_tick);
                        }
                        selected_ticks.sort_unstable();
                    } else {
                        selected_ticks = vec![original_tick];
                    }
                    clear_other_row_selections(ui, id_salt, kind);
                    ui.data_mut(|d| d.insert_temp(sel_id, selected_ticks.clone()));
                    if kind == EventRowKind::Marker {
                        *cursor_tick = Some(original_tick as f64);
                        outcome.jumped = true;
                    }
                    pointer_over_label = true;
                }
                if resp.double_clicked() {
                    clear_other_row_selections(ui, id_salt, kind);
                    if let Some(value) = event_value_at(kind, original_tick, &data) {
                        let edit = RowInlineEdit {
                            tick: original_tick,
                            is_new: false,
                            buf: value.edit_text(),
                            value,
                            focus: true,
                        };
                        selected_ticks = vec![original_tick];
                        ui.data_mut(|d| {
                            d.insert_temp(sel_id, selected_ticks.clone());
                            d.insert_temp(edit_id, edit);
                        });
                        pointer_over_label = true;
                    }
                }
                if resp.drag_started() {
                    if !selected_ticks.contains(&original_tick) {
                        selected_ticks = vec![original_tick];
                    }
                    clear_other_row_selections(ui, id_salt, kind);
                    ui.data_mut(|d| {
                        d.insert_temp(sel_id, selected_ticks.clone());
                        d.insert_temp(
                            preview_id,
                            RowDragPreview {
                                origin: original_tick,
                                delta: 0,
                                ticks: selected_ticks.clone(),
                            },
                        );
                    });
                    pointer_over_label = true;
                }
                if resp.dragged()
                    && let Some(mut preview) = ui.data(|d| d.get_temp::<RowDragPreview>(preview_id))
                    && let Some(delta) = resp.total_drag_delta()
                {
                    let min_tick = preview
                        .ticks
                        .iter()
                        .copied()
                        .min()
                        .unwrap_or(preview.origin);
                    let target = snap(
                        f64::from(preview.origin)
                            + f64::from(delta.x)
                                / f64::from(view.pixels_per_tick().max(f32::EPSILON)),
                    );
                    let mut new_origin = target.max(0.0) as i64;
                    if new_origin - i64::from(preview.origin) < -i64::from(min_tick) {
                        new_origin = i64::from(preview.origin) - i64::from(min_tick);
                    }
                    preview.delta = new_origin - i64::from(preview.origin);
                    ui.data_mut(|d| d.insert_temp(preview_id, preview));
                    ui.ctx().request_repaint();
                    pointer_over_label = true;
                }
                if resp.drag_stopped()
                    && let Some(preview) =
                        ui.data_mut(|d| d.remove_temp::<RowDragPreview>(preview_id))
                {
                    if preview.delta != 0 {
                        let moves: Vec<(u32, u32)> = preview
                            .ticks
                            .iter()
                            .map(|&t| (t, (i64::from(t) + preview.delta).max(0) as u32))
                            .collect();
                        outcome.event_edit = Some(EventRowEdit::Move { kind, moves });
                        selected_ticks = preview
                            .ticks
                            .iter()
                            .map(|&t| (i64::from(t) + preview.delta).max(0) as u32)
                            .collect();
                        selected_ticks.sort_unstable();
                        ui.data_mut(|d| d.insert_temp(sel_id, selected_ticks.clone()));
                    }
                    pointer_over_label = true;
                }
                if resp.secondary_clicked() {
                    pointer_over_label = true;
                    if !selected_ticks.contains(&original_tick) {
                        selected_ticks = vec![original_tick];
                        ui.data_mut(|d| d.insert_temp(sel_id, selected_ticks.clone()));
                    }
                    let pos = resp
                        .interact_pointer_pos()
                        .or_else(|| ui.input(|i| i.pointer.hover_pos()))
                        .unwrap_or(content.left_top());
                    crate::widgets::event_row_popup::request(
                        ui.ctx(),
                        crate::widgets::event_row_popup::EventRowPopupRequest {
                            doc_id: crate::context_menu_target::active_doc_identity(ui.ctx())
                                .doc_id,
                            pos,
                            opened_frame: 0,
                            kind,
                            tick: original_tick,
                            ticks: selected_ticks.clone(),
                            tick_input: String::new(),
                            value_input: String::new(),
                            loop_start_input: String::new(),
                            loop_end_input: String::new(),
                            initialized: false,
                            is_new: false,
                            base_value: None,
                        },
                    );
                }
            }

            // 右键空白：在点击位置插入（复用对象编辑弹层，默认值继承左侧生效事件）。
            if row_resp.secondary_clicked()
                && let Some(pos) = row_resp.interact_pointer_pos()
                && !row_hits.iter().any(|h| h.rect.contains(pos))
            {
                let tick = snap(view.x_to_tick(pos.x - full_rect.min.x)).max(0.0) as u32;
                if let Some(value) =
                    default_value_for_new_event(kind, tick, &data, default_num, default_den)
                {
                    pointer_over_label = true;
                    crate::widgets::event_row_popup::request(
                        ui.ctx(),
                        crate::widgets::event_row_popup::EventRowPopupRequest {
                            doc_id: crate::context_menu_target::active_doc_identity(ui.ctx())
                                .doc_id,
                            pos,
                            opened_frame: 0,
                            kind,
                            tick,
                            ticks: Vec::new(),
                            tick_input: tick.to_string(),
                            value_input: value.edit_text(),
                            loop_start_input: String::new(),
                            loop_end_input: String::new(),
                            initialized: true,
                            is_new: true,
                            base_value: Some(value),
                        },
                    );
                }
            }

            // Delete：删除当前行选中事件（输入框聚焦时不拦截）。
            let editing = ui.data(|d| d.get_temp::<RowInlineEdit>(edit_id)).is_some();
            let text_focused = ui.ctx().memory(|m| m.focused().is_some());
            if !editing
                && !text_focused
                && !selected_ticks.is_empty()
                && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Delete))
            {
                outcome.event_edit = Some(EventRowEdit::Delete {
                    kind,
                    ticks: selected_ticks.clone(),
                });
                selected_ticks.clear();
                ui.data_mut(|d| d.insert_temp(sel_id, Vec::<u32>::new()));
                pointer_over_label = true;
            }

            // 双击空白：在当前位置新增（打开行内编辑框，Enter/失焦提交，Esc 取消）。
            if row_resp.double_clicked()
                && !pointer_over_label
                && let Some(pos) = row_resp.interact_pointer_pos()
            {
                let tick = snap(view.x_to_tick(pos.x - full_rect.min.x)).max(0.0) as u32;
                if let Some(value) =
                    default_value_for_new_event(kind, tick, &data, default_num, default_den)
                {
                    clear_other_row_selections(ui, id_salt, kind);
                    selected_ticks = vec![tick];
                    ui.data_mut(|d| {
                        d.insert_temp(
                            edit_id,
                            RowInlineEdit {
                                tick,
                                is_new: true,
                                buf: value.edit_text(),
                                value,
                                focus: true,
                            },
                        );
                        d.insert_temp(sel_id, selected_ticks.clone());
                    });
                }
            }

            // 行内编辑框：覆盖事件标签区域，提交后生成 Add/Set 编辑。
            if let Some(mut edit) = ui.data(|d| d.get_temp::<RowInlineEdit>(edit_id)) {
                let rect = row_hits
                    .iter()
                    .find(|h| h.original_tick == edit.tick)
                    .map(|h| h.rect)
                    .unwrap_or_else(|| {
                        let x = content.min.x + view.tick_to_main_px(edit.tick as f64);
                        egui::Rect::from_min_size(
                            egui::pos2(x, content.min.y + 1.0),
                            egui::vec2(96.0, (content.height() - 2.0).max(1.0)),
                        )
                    })
                    .expand2(egui::vec2(2.0, 0.0))
                    .intersect(content);
                if rect.width() > 2.0 {
                    painter.rect_filled(rect, 2.0, crate::theme::app_bg());
                    let input_id = edit_id.with("text");
                    let input_rect = egui::Rect::from_min_max(
                        rect.min,
                        egui::pos2(
                            rect.max.x.max(rect.min.x + 96.0).min(content.max.x),
                            rect.max.y,
                        ),
                    );
                    let resp = ui.put(
                        input_rect,
                        egui::TextEdit::singleline(&mut edit.buf)
                            .id(input_id)
                            .font(egui::FontId::proportional(crate::theme::SMALL_LABEL_FONT))
                            .frame(egui::Frame::NONE)
                            .text_color(crate::theme::text_primary())
                            .desired_width(input_rect.width()),
                    );
                    if edit.focus {
                        resp.request_focus();
                        edit.focus = false;
                    }
                    let escape = resp.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape));
                    let enter = resp.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    let lost = resp.lost_focus();
                    if escape {
                        ui.data_mut(|d| d.remove::<RowInlineEdit>(edit_id));
                    } else if enter || lost {
                        if let Some(parsed) = parse_event_row_value(kind, &edit.buf, &edit.value) {
                            if edit.is_new {
                                outcome.event_edit = Some(EventRowEdit::Add {
                                    kind,
                                    tick: edit.tick,
                                    value: parsed,
                                });
                            } else if parsed != edit.value {
                                outcome.event_edit = Some(EventRowEdit::Set {
                                    kind,
                                    tick: edit.tick,
                                    new_tick: edit.tick,
                                    value: parsed,
                                });
                            }
                        }
                        ui.data_mut(|d| d.remove::<RowInlineEdit>(edit_id));
                    } else {
                        ui.data_mut(|d| d.insert_temp(edit_id, edit));
                    }
                    pointer_over_label = true;
                } else {
                    ui.data_mut(|d| d.remove::<RowInlineEdit>(edit_id));
                }
            }
        }

        if row_resp.clicked()
            && !pointer_over_label
            && let Some(pos) = row_resp.interact_pointer_pos()
        {
            let tick = view.x_to_tick(pos.x - full_rect.min.x);
            *cursor_tick = Some(snap(tick).max(0.0));
            ui.data_mut(|d| d.insert_temp(sel_id, Vec::<u32>::new()));
            ui.ctx().request_repaint();
            outcome.jumped = true;
        }
    }

    outcome
}

/// 事件行区域输入阶段：在视口确定前收集滚轮/捏合，绘制阶段只读这份视口。
///
/// 调用方必须在绘制时间标尺/GPU 内容之前调用，并在随后统一夹紧滚动范围，
/// 保证同一帧内标尺、事件行和主体共享同一份视口。
pub(crate) fn handle_input(ui: &egui::Ui, full_rect: egui::Rect, view: &mut impl TimeRulerView) {
    handle_row_input(ui, full_rect, view);
}

/// 事件行区域内的滚轮 / 捏合处理。
///
/// 语义与 PR/AR 保持完全一致（复用 `view_interaction` 的判定口径）：
/// - Ctrl/⌘ + 滚轮、触控板捏合 → 主轴（时间轴）缩放，锚在指针；
/// - 纯滚轮 → 沿时间轴平移。
///
/// 事件行在 `handle_input` 的命中区之外（它铺在标尺与音轨之间），
/// 所以必须在这里单独接管，否则鼠标停在这一排上滚轮毫无反应。
///
/// `full_rect` 覆盖「左侧行头 + 右侧时间内容」整行；与钢琴键盘/音轨面板
/// 一样，行头属于表头不参与缩放，命中与主轴锚点都必须扣除 `content_left`。
/// 否则不仅行头上滚轮会缩放，主轴锚点还会多算一次表头宽度，与标尺/卷帘错位。
fn handle_row_input(ui: &egui::Ui, full_rect: egui::Rect, view: &mut impl TimeRulerView) {
    let content_left = (full_rect.min.x + view.content_left()).min(full_rect.max.x);
    let content_rect =
        egui::Rect::from_min_max(egui::pos2(content_left, full_rect.min.y), full_rect.max);
    if content_rect.width() <= 0.0 {
        return;
    }
    // 指针必须真的在右侧时间内容区，且没有被 popup/菜单遮挡。
    let Some(pointer) = ui.input(|i| i.pointer.hover_pos()) else {
        return;
    };
    if !content_rect.contains(pointer) {
        return;
    }
    if crate::view_interaction::pointer_over_popup(ui.ctx()) {
        return;
    }

    let pointer_main = pointer.x - content_rect.min.x;
    let zoom = ui.input(|i| i.zoom_delta());
    if (zoom - 1.0).abs() > 0.001 {
        view.zoom_main_around(pointer_main, zoom, content_rect.width());
        view.mark_dirty();
        ui.ctx().request_repaint();
        return;
    }

    let cmd = ui.input(|i| i.modifiers.command || i.modifiers.ctrl);
    let scroll = ui.input(|i| i.smooth_scroll_delta);
    if scroll == egui::Vec2::ZERO {
        return;
    }
    if cmd {
        // Ctrl/⌘ + 滚轮：主轴缩放（上滚 = 放大）。
        if scroll.y.abs() > 0.5 {
            let factor = if scroll.y > 0.0 { 1.0 / 1.1 } else { 1.1 };
            view.zoom_main_around(pointer_main, factor, content_rect.width());
            view.mark_dirty();
            ui.ctx().request_repaint();
        }
    } else {
        // 纯滚轮：沿时间轴平移（与 AR 的纯滚轮语义一致）。
        *view.scroll_main_mut() -= scroll.x;
        *view.scroll_main_mut() -= scroll.y;
        view.mark_dirty();
        ui.ctx().request_repaint();
    }
}

/// 文本事件的可交互命中区（tick 线附近 + 绘制成功的标签区域）。
#[derive(Debug)]
struct TextEventHit {
    original_tick: u32,
    rect: egui::Rect,
}

#[allow(clippy::too_many_arguments)]
fn paint_text_events<T>(
    painter: &egui::Painter,
    rect: egui::Rect,
    view: &impl TimeRulerView,
    events: &[T],
    tick_of: impl Fn(&T) -> u32,
    text_of: impl Fn(&T) -> String,
    fallback: Option<(u32, String)>,
    text_color: egui::Color32,
    display_tick: impl Fn(u32) -> u32,
    pin_left_effective: bool,
    priority_tick: Option<u32>,
) -> Vec<TextEventHit> {
    let painter = painter.with_clip_rect(rect.intersect(painter.clip_rect()));
    let font_id = egui::FontId::proportional(crate::theme::SMALL_LABEL_FONT);
    let mut hits: Vec<TextEventHit> = Vec::new();
    let mut hit_labels: Vec<(u32, egui::Rect)> = Vec::new();

    let layout_label = |text: &str,
                        max_width: f32|
     -> Option<(std::sync::Arc<egui::Galley>, egui::Vec2)> {
        if text.is_empty() || max_width <= 1.0 {
            return None;
        }
        let mut job =
            egui::text::LayoutJob::simple(text.to_owned(), font_id.clone(), text_color, max_width);
        job.wrap = egui::text::TextWrapping {
            max_width,
            max_rows: 1,
            break_anywhere: true,
            overflow_character: Some('…'),
        };
        let galley = painter.layout_job(job);
        let size = galley.size();
        (size.x <= max_width + 0.5 && size.x > 1.0).then_some((galley, size))
    };

    let draw_label = |x: f32,
                      text: &str,
                      right_limit: f32,
                      origin: u32,
                      hit_labels: &mut Vec<(u32, egui::Rect)>|
     -> Option<egui::Rect> {
        let text_x = (x + 4.0).max(rect.min.x + 4.0);
        let max_w = right_limit - 6.0 - text_x;
        let (galley, size) = layout_label(text, max_w)?;
        let aligned =
            egui::Align2::LEFT_CENTER.anchor_size(egui::pos2(text_x, rect.center().y), size);
        painter.galley(aligned.min, galley, text_color);
        let label_rect = egui::Rect::from_min_max(aligned.min, aligned.max);
        hit_labels.push((origin, label_rect));
        Some(label_rect)
    };

    if events.is_empty() && fallback.is_none() {
        return hits;
    }
    let (a, b) = (
        view.main_px_to_tick(0.0),
        view.main_px_to_tick(rect.width().max(0.0)),
    );
    let tick_lo = a.min(b);
    let tick_hi = a.max(b);
    let start = events.partition_point(|e| (tick_of(e) as f64) < tick_lo);

    // 所有可见事件都先画时间刻度（文字隐藏也不丢刻度）。
    let mut visible: Vec<(u32, u32, f32, String)> = Vec::new();
    for (idx, event) in events.iter().enumerate().skip(start) {
        let tick = tick_of(event);
        if (tick as f64) > tick_hi {
            break;
        }
        let shown_tick = display_tick(tick);
        let x = rect.min.x + view.tick_to_main_px(shown_tick as f64);
        if x < rect.min.x || x > rect.max.x {
            continue;
        }
        painter.line_segment(
            [
                egui::pos2(x, rect.min.y + 2.0),
                egui::pos2(x, rect.max.y - 2.0),
            ],
            egui::Stroke::new(1.0, crate::theme::line_fg()),
        );
        let text = text_of(event);
        if !text.is_empty() {
            visible.push((idx as u32, tick, x, text));
        }
    }

    // 左侧固定显示当前生效事件（仅 Meter/Key/Tempo），占用最左空间。
    let mut left_limit = rect.min.x + 4.0;
    if pin_left_effective {
        let pinned = if start > 0 {
            let prev = &events[start - 1];
            Some((tick_of(prev), text_of(prev)))
        } else {
            fallback
        };
        if let Some((origin, text)) = pinned
            && let Some(label_rect) =
                draw_label(rect.min.x, &text, rect.max.x, origin, &mut hit_labels)
        {
            left_limit = label_rect.max.x + 6.0;
        }
    }

    // 优先绘制正在拖动/编辑的事件，其余从右向左排布：后面的（右侧）事件优先保留文字，
    // 靠左事件空间不足时截短或隐藏；命中矩形只覆盖实际绘制出来的标签。
    let mut placed_rects: Vec<egui::Rect> = hit_labels.iter().map(|(_, r)| *r).collect();
    let mut draw_candidate =
        |origin: u32, x: f32, text: &str, hit_labels: &mut Vec<(u32, egui::Rect)>| {
            // 右侧最近已放置标签（含左侧固定值）的左边界。
            let mut right_limit = rect.max.x;
            for r in &placed_rects {
                if r.min.x > x && r.min.x < right_limit {
                    right_limit = r.min.x;
                } else if r.max.x <= x + 4.0 && r.max.x > left_limit {
                    // 左侧固定值右边界限制向左延伸。
                }
            }
            // 如果与已放置的左侧固定值重叠，右移或隐藏。
            let text_x = (x + 4.0).max(left_limit);
            if text_x + 2.0 >= right_limit {
                return;
            }
            let mut max_w = right_limit - 6.0 - text_x;
            if max_w <= 1.0 {
                return;
            }
            let mut job =
                egui::text::LayoutJob::simple(text.to_owned(), font_id.clone(), text_color, max_w);
            job.wrap = egui::text::TextWrapping {
                max_width: max_w,
                max_rows: 1,
                break_anywhere: true,
                overflow_character: Some('…'),
            };
            let galley = painter.layout_job(job);
            let size = galley.size();
            if size.x <= 1.0 || size.x > max_w + 0.5 {
                return;
            }
            let aligned =
                egui::Align2::LEFT_CENTER.anchor_size(egui::pos2(text_x, rect.center().y), size);
            painter.galley(aligned.min, galley, text_color);
            let r = egui::Rect::from_min_max(aligned.min, aligned.max);
            hit_labels.push((origin, r));
            placed_rects.push(r);
            let _ = &mut max_w;
        };
    if let Some(priority) = priority_tick
        && let Some((_, _, x, text)) = visible.iter().find(|(orig, ..)| *orig == priority)
    {
        draw_candidate(priority, *x, text, &mut hit_labels);
    }
    for (orig, _tick, x, text) in visible.iter().rev() {
        if Some(*orig) == priority_tick {
            continue;
        }
        draw_candidate(*orig, *x, text, &mut hit_labels);
    }

    // 命中区：刻度线始终可点；标签仅命中实际绘制区域。
    for (idx, event) in events.iter().enumerate().skip(start) {
        let tick = tick_of(event);
        if (tick as f64) > tick_hi {
            break;
        }
        let shown_tick = display_tick(tick);
        let x = rect.min.x + view.tick_to_main_px(shown_tick as f64);
        if x < rect.min.x || x > rect.max.x {
            continue;
        }
        let mut hit_rect = egui::Rect::from_center_size(
            egui::pos2(x, rect.center().y),
            egui::vec2(7.0, rect.height().max(1.0)),
        )
        .intersect(rect);
        for (origin, label) in &hit_labels {
            if *origin == idx as u32 {
                hit_rect = hit_rect.union(*label);
            }
        }
        hits.push(TextEventHit {
            original_tick: tick,
            rect: hit_rect,
        });
    }
    hits
}

/// 拖动循环带：长度保持不变，位移按累计拖动像素换算并吸附。
fn loop_drag_range(
    orig_start: u32,
    orig_end: u32,
    total_delta_px: f32,
    pixels_per_tick: f32,
    snap: &impl Fn(f64) -> f64,
) -> (u32, u32) {
    let ppu = pixels_per_tick.max(f32::EPSILON);
    let dt = f64::from(total_delta_px / ppu);
    let start = snap((f64::from(orig_start) + dt).max(0.0)).max(0.0) as u32;
    let end = start.saturating_add(orig_end.saturating_sub(orig_start));
    (start, end)
}

fn format_meter(e: &TimeSigEvent) -> String {
    format!("{}/{}", e.numerator, 1u32 << e.denominator.min(5))
}

fn format_key(e: &KeySigEvent) -> String {
    format!(
        "{} {}",
        NOTE_NAMES[(e.root % 12) as usize],
        e.scale.english_name()
    )
}

/// AR 左上角（标尺与轨道面板交界）的 Events 下拉按钮。
///
/// 勾选控制事件行显示；默认全部关闭，不占用音轨区域高度。
/// Events 选择器右侧的量化下拉（AR / 通道 AR）。
pub(crate) struct QuantizeControl<'a> {
    pub current: &'a mut QuantizePreset,
    pub ppq: u32,
    pub auto_resolved: QuantizePreset,
    pub id_salt: &'a str,
}

pub(crate) fn controls(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    state: &mut EventRowsState,
    playback: &mut PlaybackState,
    tpb: u32,
    quantize: Option<QuantizeControl<'_>>,
) {
    // 角落太窄时优先保证 Events 选择器可读，量化入口暂时隐藏。
    let show_quantize = quantize.is_some() && rect.width() >= 110.0;
    let q_w = if show_quantize {
        crate::widgets::quantize_button::RULER_W + 4.0
    } else {
        0.0
    };
    let button_rect = egui::Rect::from_min_size(
        rect.min + egui::vec2(6.0, 1.0),
        egui::vec2(
            (rect.width() - 12.0 - q_w).max(42.0),
            (rect.height() - 4.0).max(16.0),
        ),
    );
    let resp = ui.put(
        button_rect,
        egui::Button::new(
            egui::RichText::new(format!("{} ▾", rust_i18n::t!("panel.section.events")))
                .size(crate::theme::SMALL_LABEL_FONT)
                .color(crate::theme::text_secondary()),
        )
        .frame(false),
    );
    let labels: Vec<&str> = EventRowKind::ALL
        .into_iter()
        .map(|kind| kind.label())
        .collect();
    let width = labels
        .iter()
        .map(|label| {
            crate::widgets::menu::measure_item_width(ui.ctx(), label, None)
                + crate::scaling::scaled_font(ui.ctx(), 20.0)
        })
        .fold(0.0, f32::max);
    let width = crate::widgets::popup::clamp_width(ui.ctx(), width);
    egui::Popup::from_toggle_button_response(&resp)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .width(width)
        .show(|ui| {
            crate::widgets::popup::fit_width(ui, width);
            crate::widgets::menu::popup_scroll(ui, ("event_rows_select_scroll", resp.id), |ui| {
                for kind in EventRowKind::ALL {
                    let mut visible = if kind == EventRowKind::Loop {
                        playback.loop_enabled()
                    } else {
                        state.is_visible(kind)
                    };
                    if crate::ui_kit::compat::checkbox(ui, &mut visible, kind.label()).changed() {
                        if kind == EventRowKind::Loop {
                            if visible {
                                // Events 菜单直接开启时给一个四小节默认区间；
                                // 播放菜单/走带按钮会用光标所在小节覆盖它。
                                if playback.loop_range().1 <= playback.loop_range().0 {
                                    let _ = playback.set_loop_range(0, tpb.max(1) * 16);
                                }
                                let _ = playback.set_loop_enabled(true);
                            } else {
                                let _ = playback.set_loop_enabled(false);
                            }
                            state.sync_loop(playback.loop_enabled());
                        } else {
                            state.set_visible(kind, visible);
                        }
                    }
                }
            });
        });

    if show_quantize && let Some(qc) = quantize {
        let q_rect = egui::Rect::from_min_size(
            egui::pos2(
                rect.max.x - 6.0 - crate::widgets::quantize_button::RULER_W,
                rect.center().y - crate::widgets::quantize_button::RULER_H / 2.0,
            ),
            egui::vec2(
                crate::widgets::quantize_button::RULER_W,
                crate::widgets::quantize_button::RULER_H,
            ),
        );
        if let Some(q) = crate::widgets::quantize_button::show_ruler(
            ui,
            q_rect,
            *qc.current,
            qc.ppq,
            qc.auto_resolved,
            qc.id_salt,
        ) {
            *qc.current = q;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 测试用的最小 view：只实现滚动所需的主轴访问器。
    struct FakeView {
        scroll: f32,
        zooms: Vec<f32>,
    }

    impl TimeRulerView for FakeView {
        fn tick_to_x(&self, tick: f64) -> f32 {
            (tick as f32) - self.scroll
        }
        fn x_to_tick(&self, x: f32) -> f64 {
            f64::from(x + self.scroll)
        }
        fn pixels_per_tick(&self) -> f32 {
            1.0
        }
        fn content_left(&self) -> f32 {
            0.0
        }
        fn zoom_around_x(&mut self, _pointer_x: f32, _factor: f32) {}
        fn mark_dirty(&mut self) {}
        fn zoom_main_around(&mut self, _main_px: f32, factor: f32, _view_size: f32) {
            self.zooms.push(factor);
        }
        fn scroll_main_mut(&mut self) -> &mut f32 {
            &mut self.scroll
        }
    }

    /// 事件行区域的滚动/缩放语义必须与 PR/AR 一致：
    /// 纯滚轮平移、Ctrl/⌘ 滚轮缩放。这里只验证 view 的接口被正确驱动
    /// （egui 输入无法在单测里伪造，界面行为由手测覆盖）。
    #[test]
    fn fake_view_records_zoom_and_scroll() {
        let mut view = FakeView {
            scroll: 10.0,
            zooms: Vec::new(),
        };
        *view.scroll_main_mut() -= 5.0;
        assert_eq!(view.scroll, 5.0);
        view.zoom_main_around(0.0, 1.1, 100.0);
        assert_eq!(view.zooms, vec![1.1]);
    }
    /// 回归：事件列的缩放只作用于右侧时间内容区，行头不响应；
    /// 锚点与视口宽度均扣除 `content_left`，与钢琴/音轨表头口径一致。
    #[test]
    fn row_zoom_excludes_header_and_uses_content_anchor() {
        struct RecView {
            scroll: f32,
            content_left: f32,
            calls: Vec<(f32, f32, f32)>,
        }
        impl TimeRulerView for RecView {
            fn tick_to_x(&self, tick: f64) -> f32 {
                (tick as f32) - self.scroll
            }
            fn x_to_tick(&self, x: f32) -> f64 {
                f64::from(x + self.scroll)
            }
            fn pixels_per_tick(&self) -> f32 {
                1.0
            }
            fn content_left(&self) -> f32 {
                self.content_left
            }
            fn zoom_around_x(&mut self, _pointer_x: f32, _factor: f32) {}
            fn mark_dirty(&mut self) {}
            fn zoom_main_around(&mut self, main_px: f32, factor: f32, view_size: f32) {
                self.calls.push((main_px, factor, view_size));
            }
            fn scroll_main_mut(&mut self) -> &mut f32 {
                &mut self.scroll
            }
        }
        let ctx = egui::Context::default();
        let full = egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(600.0, 80.0));
        let run = |pos: egui::Pos2, view: &mut RecView| {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                events: vec![egui::Event::PointerMoved(pos), egui::Event::Zoom(1.1)],
                ..Default::default()
            };
            let out = ctx.run_ui(raw, |ui| {
                handle_input(ui, full, view);
            });
            out.drop_without_applying_deltas();
        };
        let mut view = RecView {
            scroll: 0.0,
            content_left: 100.0,
            calls: Vec::new(),
        };
        // 行头（左侧 100px）：不得触发缩放。
        run(egui::pos2(40.0, 20.0), &mut view);
        assert!(view.calls.is_empty(), "行头不应触发事件列缩放");
        // 右侧内容区 x=340 → 相对内容起点 main_px=240，视口宽 500。
        run(egui::pos2(340.0, 20.0), &mut view);
        assert_eq!(view.calls.len(), 1);
        let (main_px, factor, view_size) = view.calls[0];
        assert!((main_px - 240.0).abs() < 0.01, "锚点应扣除表头: {main_px}");
        assert!((factor - 1.1).abs() < 0.001);
        assert!(
            (view_size - 500.0).abs() < 0.01,
            "视口宽应扣除表头: {view_size}"
        );
    }

    /// 循环带拖动按累计位移换算（不能每帧只加当前帧增量导致卡住）。
    #[test]
    fn loop_drag_uses_total_delta_and_preserves_length() {
        let snap = |t: f64| t.round();
        let (s, e) = loop_drag_range(100, 200, 30.0, 2.0, &snap);
        assert_eq!((s, e), (115, 215));
        // 向左越界夹到 0，长度保持
        let (s, e) = loop_drag_range(10, 60, -100.0, 2.0, &snap);
        assert_eq!((s, e), (0, 50));
    }

    /// 反向排布：右侧事件优先完整显示，左侧空间不足时截短；拖动越过右侧
    /// 视口的事件不提前终止后续可见事件。
    #[test]
    fn reverse_labels_prefer_right_and_skip_offscreen_drag() {
        let ctx = egui::Context::default();
        crate::theme::apply_to_ctx(&ctx);
        let rect = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(320.0, 24.0));
        let view = FakeView {
            scroll: 0.0,
            zooms: Vec::new(),
        };
        let events = vec![
            (100u32, "LEFT-LONG-TEXT".to_string()),
            (150, "MID".to_string()),
            (220, "RIGHT-LONG-TEXT".to_string()),
        ];
        let mut hits = Vec::new();
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(320.0, 24.0),
                )),
                ..Default::default()
            },
            |ui| {
                let painter = ui.painter_at(rect);
                hits = paint_text_events(
                    &painter,
                    rect,
                    &view,
                    &events,
                    |e| e.0,
                    |e| e.1.clone(),
                    None,
                    egui::Color32::WHITE,
                    |t| t,
                    false,
                    None,
                );
            },
        );
        output.textures_delta.clear();
        let right = hits.iter().find(|h| h.original_tick == 220).unwrap();
        let left = hits.iter().find(|h| h.original_tick == 100).unwrap();
        assert!(
            right.rect.width() > left.rect.width() + 4.0,
            "右侧后出现的事件应保留更完整文字: right={:?} left={:?}",
            right.rect,
            left.rect
        );
        let line_only = hits.iter().find(|h| h.original_tick == 150).unwrap();
        assert!(line_only.rect.width() >= 7.0, "刻度命中始终保留");

        let mut moved_hits = Vec::new();
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(320.0, 24.0),
                )),
                ..Default::default()
            },
            |ui| {
                let painter = ui.painter_at(rect);
                moved_hits = paint_text_events(
                    &painter,
                    rect,
                    &view,
                    &events,
                    |e| e.0,
                    |e| e.1.clone(),
                    None,
                    egui::Color32::WHITE,
                    |t| if t == 100 { 10_000 } else { t },
                    false,
                    None,
                );
            },
        );
        output.textures_delta.clear();
        assert!(
            moved_hits.iter().any(|h| h.original_tick == 220)
                && moved_hits.iter().any(|h| h.original_tick == 150),
            "拖动事件移出右侧后仍应扫描后续可见事件",
        );
    }

    /// 屏幕外事件不再参与逐条遍历：二分定位可见起点。
    #[test]
    fn visible_event_slice_skips_offscreen_prefix() {
        let ticks: Vec<u32> = (0..10_000).map(|i| i * 10).collect();
        let start = ticks.partition_point(|&t| (t as f64) < 50_000.0);
        assert_eq!(start, 5_000);
        assert_eq!(ticks[start], 50_000);
    }
}
