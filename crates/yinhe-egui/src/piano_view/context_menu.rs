//! PR 音乐区与 AM 自动化面板的右键菜单（复用 AR 的 TimelineMenu 菜单与动作分发）。

use std::collections::HashSet;

use eframe::egui;

use yinhe_editor_core::audio_settings::QuickDeleteMode;
use yinhe_editor_core::quantize::QuantizePreset;
use yinhe_types::{AutomationPanelView, PianoRollView, TimeSigEvent};

use crate::arrange::context_menu::{self, TimelineMenuAction, TimelineMenuCtx};

/// PR 音乐区右键/选框右键菜单。返回是否打开（由 popup 自身持久化）。
#[allow(clippy::too_many_arguments)]
pub(crate) fn show_pr_context_menu(
    ui: &mut egui::Ui,
    content_rect: egui::Rect,
    music_rect: egui::Rect,
    view: &PianoRollView,
    midi: Option<&dyn yinhe_types::NoteSource>,
    selected: &yinhe_core::Selection,
    sel_rect: &yinhe_editor_core::edit_state::SelRectState,
    track_visible: &[bool],
    track_selected: &HashSet<u16>,
    track_locked: &[bool],
    write_track: Option<u16>,
    quantize: QuantizePreset,
    ppq: u32,
    bar_line_data: Option<(u32, u8, u8, &[TimeSigEvent])>,
    quick_delete_mode: QuickDeleteMode,
) {
    // 用户开启「右键删除」时保留右键擦除，不抢菜单。
    if quick_delete_mode.allows_right_click()
        || crate::view_interaction::pointer_over_popup(ui.ctx())
    {
        return;
    }
    let id = ui.scope_id().with("pr_context_menu");
    let resp = ui.interact(music_rect, id, egui::Sense::hover());
    let cid = id.with("ctx");
    if resp.container_secondary_clicked()
        && let Some(pos) = ui.input(|i| i.pointer.hover_pos())
    {
        let local = egui::pos2(pos.x - content_rect.min.x, pos.y - content_rect.min.y);
        let hit = super::drag::hit_test_note(
            midi,
            view,
            local,
            track_visible,
            track_selected,
            track_locked,
        );
        let in_sel_rect = sel_rect.effective_rects().iter().any(|&(t0, t1, k0, k1)| {
            crate::selection::drag::music_sel_to_pixel_rect(view, t0, t1, k0, k1).contains(local)
        });
        let hit_selected = hit
            .as_ref()
            .is_some_and(|h| selected.contains(h.1, h.2, h.4));
        let inside_selection = in_sel_rect || hit_selected;
        let has_selection = !selected.is_empty() || !sel_rect.is_empty();
        let track = hit.as_ref().map(|h| h.1).or(write_track);
        let raw_tick = if view.is_vertical() {
            view.main_px_to_tick(local.y)
        } else {
            view.x_to_tick(local.x)
        };
        let tick =
            crate::view_interaction::snap_tick(raw_tick, quantize, ppq, bar_line_data).max(0.0);
        let ctx = TimelineMenuCtx {
            inside_selection,
            has_selection,
            track,
            can_new_clip: false,
            tick,
        };
        ui.data_mut(|d| d.insert_temp(cid, ctx));
    }
    let mut actions: Vec<TimelineMenuAction> = Vec::new();
    crate::widgets::menu::container_context_menu(&resp, 180.0, |ui| {
        let ctx = ui
            .data(|d| d.get_temp::<TimelineMenuCtx>(cid))
            .unwrap_or(TimelineMenuCtx {
                inside_selection: false,
                has_selection: false,
                track: None,
                can_new_clip: false,
                tick: 0.0,
            });
        context_menu::show(ui, &ctx, &mut actions);
    });
    context_menu::queue_actions(ui.ctx(), actions);
}

/// AM 自动化面板右键菜单：面板内选框/背景右键，复用同一套时间线菜单。
#[allow(clippy::too_many_arguments)]
pub(crate) fn show_am_context_menu(
    ui: &mut egui::Ui,
    panel: &AutomationPanelView,
    grid_area: egui::Rect,
    panel_rect: egui::Rect,
    max_val: f32,
    track_idx: u16,
    quantize: QuantizePreset,
    ppq: u32,
    bar_line_data: Option<(u32, u8, u8, &[TimeSigEvent])>,
) {
    if crate::view_interaction::pointer_over_popup(ui.ctx()) {
        return;
    }
    let id = ui.scope_id().with("am_context_menu");
    let resp = ui.interact(grid_area, id, egui::Sense::hover());
    let cid = id.with("ctx");
    if resp.container_secondary_clicked()
        && let Some(pos) = ui.input(|i| i.pointer.hover_pos())
    {
        let ppu = panel.base.pixels_per_tick.max(f32::EPSILON);
        let raw_tick = ((pos.x - grid_area.min.x + panel.base.scroll_x) / ppu).max(0.0);
        let tick =
            crate::view_interaction::snap_tick(raw_tick as f64, quantize, ppq, bar_line_data)
                .max(0.0);
        let value = panel
            .y_to_value(pos.y - panel_rect.min.y, max_val.max(f32::EPSILON))
            .clamp(0.0, max_val.max(0.0));
        let inside_selection = panel
            .anchor_sel_rects
            .iter()
            .any(|r| r.contains(tick as u32, value));
        let has_selection = !panel.anchor_sel_rects.is_empty();
        let ctx = TimelineMenuCtx {
            inside_selection,
            has_selection,
            track: Some(track_idx),
            can_new_clip: false,
            tick,
        };
        ui.data_mut(|d| d.insert_temp(cid, ctx));
    }
    let mut actions: Vec<TimelineMenuAction> = Vec::new();
    crate::widgets::menu::container_context_menu(&resp, 180.0, |ui| {
        let ctx = ui
            .data(|d| d.get_temp::<TimelineMenuCtx>(cid))
            .unwrap_or(TimelineMenuCtx {
                inside_selection: false,
                has_selection: false,
                track: Some(track_idx),
                can_new_clip: false,
                tick: 0.0,
            });
        context_menu::show(ui, &ctx, &mut actions);
    });
    context_menu::queue_actions(ui.ctx(), actions);
}
