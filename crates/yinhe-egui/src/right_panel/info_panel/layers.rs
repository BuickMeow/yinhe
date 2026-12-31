//! 图层面板：紧凑列出每个音轨，提供 选中 / 可见 / 静音 / 锁定。
//!
//! - 选中：点击行 = 单选该轨（写 `track_selected`），行用强调色高亮。
//! - 可见：切换 `track_pianoroll_visible`（PR 显示），可见态用强调色。
//! - 静音/独奏：左键喇叭切换静音，右键喇叭独奏该轨（与 AR 听感圆点同源）。
//! - 可见/独显：左键眼睛切换 PR 显隐，右键眼睛独显该轨（只显示这一轨）。
//! - 锁定：切换 `track_locked`（锁定的轨道音符不可选择/编辑，仍播放）。
//! - 右键：锁与行区域与 AR 音轨面板共用同一套音轨右键菜单。

use std::sync::Arc;

use eframe::egui;
use egui_material_icons::icons::{
    ICON_LOCK, ICON_LOCK_OPEN, ICON_VISIBILITY, ICON_VISIBILITY_OFF, ICON_VOLUME_OFF,
    ICON_VOLUME_UP,
};
use rust_i18n::t;

use yinhe_core::TrackData;
use yinhe_editor_core::document::Document;

use super::LayersOutcome;
use crate::arrange::track_panel::TrackAction;
use crate::arrange::track_panel::menu::{TrackMenuChoice, show_track_context_menu};
use crate::scaling::scaled_font;
use crate::theme;

const ICON_SIZE: f32 = 16.0;
/// 图层页行高：比右栏通用列表行（32px）更紧凑，只作用于本页，
/// 不影响历史记录/图层混音等仍用 `list_row_h` 的列表。
const LAYERS_ROW_H: f32 = 28.0;

/// 显示图层列表。返回是否需要刷新音频模型（结构变化 / 自动化 / 静音等）。
pub(crate) fn show(
    ui: &mut egui::Ui,
    doc: &mut Document,
    audio: Option<&yinhe_audio::CpalAudioHandle>,
    info_content: &mut Option<crate::panel_state::InfoContent>,
    midi_only: bool,
) -> LayersOutcome {
    crate::widgets::hint::region_hint(ui, t!("hint.panel.layers"));
    let num_tracks = doc.data.model.tracks.len();
    if num_tracks == 0 {
        crate::widgets::hint::empty_hint(ui, t!("track.no_tracks").as_ref());
        return LayersOutcome::default();
    }

    // 兜底补齐可见/锁定/静音缓存长度（结构变化后可能短暂不足）。
    while doc.edit.track_pianoroll_visible.len() < num_tracks {
        doc.edit.track_pianoroll_visible.push(true);
    }
    while doc.edit.track_locked.len() < num_tracks {
        doc.edit.track_locked.push(false);
    }
    while doc.edit.track_overrides.len() < num_tracks {
        doc.edit
            .track_overrides
            .push(yinhe_editor_core::document::TrackOverride::default());
    }

    let conductor_idx = doc.edit.track_cache.conductor_idx;
    let track_info = doc.edit.track_cache.info.clone();
    let tracks: Vec<Arc<TrackData>> = doc.data.model.tracks.clone();
    let mut pending_actions: Vec<TrackAction> = Vec::new();
    let mut outcome = LayersOutcome::default();
    let row_h = scaled_font(ui.ctx(), LAYERS_ROW_H);
    let pad_x = scaled_font(ui.ctx(), 10.0);
    let text_gap = scaled_font(ui.ctx(), 10.0);
    let icon_slot = scaled_font(ui.ctx(), 22.0);

    // 拖拽排序跨帧状态（算法见 widgets::reorder，与 AR 音轨面板同源）。
    let drag_id = egui::Id::unique("layers_drag");
    let mut drag: Option<crate::widgets::reorder::DragReorder> = ui
        .ctx()
        .data_mut(|d| d.get_temp(drag_id))
        .unwrap_or_default();
    let mut item_rects: Vec<egui::Rect> = Vec::with_capacity(num_tracks);
    let mut structural_changed = false;
    let anchor_id = egui::Id::unique(("layers_track_selection_anchor", doc.doc_id));
    let mut selection_anchor: Option<u16> = ui
        .ctx()
        .data(|d| d.get_temp::<Option<u16>>(anchor_id))
        .flatten();

    crate::right_panel::panel_ui::row_card(ui, |ui| {
        crate::ui_kit::scroll::rows_scroll_full(ui, "layers_scroll", row_h, None, |ui| {
            for i in 0..num_tracks {
                let selected = doc.edit.track_selected.contains(&(i as u16));
                let visible = doc
                    .edit
                    .track_pianoroll_visible
                    .get(i)
                    .copied()
                    .unwrap_or(true);
                let locked = doc.edit.track_locked.get(i).copied().unwrap_or(false);
                let muted = doc.edit.track_overrides.get(i).is_some_and(|ov| ov.muted);
                let name = yinhe_core::track_display_name(&doc.data.model.tracks[i].name, i);
                let color = doc
                    .edit
                    .track_cache
                    .colors
                    .get(i)
                    .copied()
                    .unwrap_or(yinhe_core::DEFAULT_TRACK_COLOR);

                let (rect, resp) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), row_h),
                    egui::Sense::click_and_drag(),
                );
                item_rects.push(rect);

                crate::right_panel::panel_ui::paint_row_state(ui, &resp, selected);
                let resp = resp.on_hover_text(format!("{:03} {}", i, name));
                let lock_x = rect.max.x - pad_x - icon_slot * 0.5;
                let mute_x = lock_x - icon_slot;
                let vis_x = mute_x - icon_slot;
                let text_right = vis_x - icon_slot * 0.5 - scaled_font(ui.ctx(), theme::GAP_SM);
                let text_painter = ui.painter().with_clip_rect(rect.with_max_x(text_right));
                let full_name = format!("{:03} {}", i, name);

                // 左侧色块（6×20 圆角色条）。
                let swatch_h = scaled_font(ui.ctx(), 20.0);
                let swatch = egui::Rect::from_min_size(
                    egui::pos2(rect.min.x + pad_x, rect.center().y - swatch_h * 0.5),
                    egui::vec2(scaled_font(ui.ctx(), 6.0), swatch_h),
                );
                ui.painter().rect_filled(
                    swatch,
                    scaled_font(ui.ctx(), 3.0),
                    theme::rgba_to_color32((color[0], color[1], color[2], color[3])),
                );

                // 轨名。
                let text_color = if selected {
                    theme::text_bright()
                } else {
                    theme::text_primary()
                };
                let name_font = egui::FontId::proportional(scaled_font(ui.ctx(), theme::BODY_FONT));
                let name_x = swatch.max.x + text_gap;
                if crate::widgets::track_rename::active(ui, i) {
                    let name_rect = egui::Rect::from_min_size(
                        egui::pos2(name_x, rect.center().y - name_font.size * 0.75),
                        egui::vec2((text_right - name_x).max(1.), name_font.size * 1.5),
                    );
                    if let Some(new_name) =
                        crate::widgets::track_rename::show(ui, i, name_rect, name_font.size)
                    {
                        let before = doc.capture_snapshot();
                        let info = doc.edit.track_cache.info[i].clone();
                        let inst = doc
                            .data
                            .model
                            .channel_instruments
                            .get(info.channel as usize)
                            .copied()
                            .flatten();
                        if let Some(action) =
                            doc.set_track_info(i, new_name, info.port, info.channel, inst)
                        {
                            doc.push_undo(
                                action,
                                rust_i18n::t!("undo.edit_track_info").as_ref(),
                                before,
                            );
                        }
                    }
                } else {
                    text_painter.text(
                        egui::pos2(name_x, rect.center().y),
                        egui::Align2::LEFT_CENTER,
                        &full_name,
                        name_font,
                        text_color,
                    );
                }

                // 右键：与 AR 音轨面板使用同一套音轨右键菜单（重命名 / 属性 /
                // 分组 / 增删移动 / 自动化 / 设备链）；眼睛图标右键也走这里。
                let over_icons =
                    ui.input(|inp| inp.pointer.hover_pos().is_some_and(|p| p.x >= text_right));
                if !over_icons {
                    show_layer_context_menu(
                        ui,
                        &resp,
                        i,
                        doc,
                        &track_info,
                        &tracks,
                        conductor_idx,
                        num_tracks,
                        midi_only,
                        &mut pending_actions,
                        info_content,
                    );
                }

                // 右侧 可见 / 静音 / 锁定 图标（Conductor 轨不提供）。
                if Some(i as u16) != conductor_idx {
                    let icon_font = egui::FontId::new(
                        scaled_font(ui.ctx(), ICON_SIZE),
                        ICON_LOCK.font_family(),
                    );

                    // 锁定。
                    let lock_rect = egui::Rect::from_center_size(
                        egui::pos2(lock_x, rect.center().y),
                        egui::vec2(icon_slot, row_h),
                    );
                    // 常驻交互：只在 hover 时创建会让键盘/读屏永远到不了。
                    let lock_resp = ui.interact(
                        lock_rect,
                        ui.scope_id().with(("layer_lock", i)),
                        egui::Sense::click(),
                    );
                    let lock_hover = lock_resp.hovered();
                    let lock_icon = if locked { ICON_LOCK } else { ICON_LOCK_OPEN };
                    let lock_color = if locked {
                        theme::accent()
                    } else if lock_hover {
                        theme::text_bright()
                    } else {
                        theme::text_label()
                    };
                    ui.painter().text(
                        lock_rect.center(),
                        egui::Align2::CENTER_CENTER,
                        lock_icon.codepoint,
                        icon_font.clone(),
                        lock_color,
                    );
                    crate::widgets::hint::hover(
                        ui.ctx(),
                        &lock_resp,
                        rust_i18n::t!("hint.info.layer_lock"),
                    );
                    crate::ui_kit::a11y::name_checkbox(
                        &lock_resp,
                        rust_i18n::t!("hint.info.layer_lock"),
                        locked,
                    );
                    if lock_resp.clicked() {
                        doc.edit.track_locked[i] = !locked;
                        // 锁定后该轨不能再保留在选区里，否则 Delete/拖动仍会
                        // 通过已有选择作用到它（"锁定"形同虚设）。
                        if !locked {
                            let t = i as u16;
                            let touches = doc.edit.selected.has_explicit_members()
                                || doc.edit.selected.rects.iter().any(|r| r.4 <= t && t <= r.5);
                            if touches {
                                doc.edit.selected.clear_rects();
                                doc.edit.sel_rect.clear();
                                doc.edit.arr_sel_rect.clear();
                                doc.edit.chan_ar_sel.clear();
                            }
                        }
                    }

                    // 静音（喇叭）：未静音用强调色。
                    let mute_rect = egui::Rect::from_center_size(
                        egui::pos2(mute_x, rect.center().y),
                        egui::vec2(icon_slot, row_h),
                    );
                    let mute_resp = ui.interact(
                        mute_rect,
                        ui.scope_id().with(("layer_mute", i)),
                        egui::Sense::click(),
                    );
                    let mute_hover = mute_resp.hovered();
                    let mute_icon = if muted {
                        ICON_VOLUME_OFF
                    } else {
                        ICON_VOLUME_UP
                    };
                    let mute_color = if !muted {
                        theme::accent()
                    } else if mute_hover {
                        theme::text_bright()
                    } else {
                        theme::text_label()
                    };
                    ui.painter().text(
                        mute_rect.center(),
                        egui::Align2::CENTER_CENTER,
                        mute_icon.codepoint,
                        icon_font.clone(),
                        mute_color,
                    );
                    crate::widgets::hint::hover(ui.ctx(), &mute_resp, t!("hint.info.layer_mute"));
                    crate::ui_kit::a11y::name_checkbox(
                        &mute_resp,
                        t!("hint.info.layer_mute"),
                        !muted,
                    );
                    if mute_resp.clicked() {
                        let snapshot = doc.capture_snapshot();
                        let before = doc.edit.track_overrides.clone();
                        if let Some(ov) = doc.edit.track_overrides.get_mut(i) {
                            ov.muted = !muted;
                        }
                        // 解除静音不会撤销已有选择；静音/取消静音只改 skip mask。
                        let after = doc.edit.track_overrides.clone();
                        doc.push_undo(
                            yinhe_editor_core::history::UndoAction::TrackMute { before, after },
                            t!("undo.track_mute_solo").as_ref(),
                            snapshot,
                        );
                        crate::audio_sync::sync_skip_tracks(doc, audio);
                    }
                    // 右击喇叭 = 独奏（与 AR 听感圆点同一套 track_overrides 逻辑）。
                    if mute_resp.secondary_clicked() {
                        solo_layer_track(doc, &tracks, i, audio);
                    }

                    // 可见（眼睛）：可见态用强调色。
                    let vis_rect = egui::Rect::from_center_size(
                        egui::pos2(vis_x, rect.center().y),
                        egui::vec2(icon_slot, row_h),
                    );
                    let vis_resp = ui.interact(
                        vis_rect,
                        ui.scope_id().with(("layer_vis", i)),
                        egui::Sense::click(),
                    );
                    let vis_hover = vis_resp.hovered();
                    let vis_icon = if visible {
                        ICON_VISIBILITY
                    } else {
                        ICON_VISIBILITY_OFF
                    };
                    let vis_color = if visible {
                        theme::accent()
                    } else if vis_hover {
                        theme::text_bright()
                    } else {
                        theme::text_label()
                    };
                    ui.painter().text(
                        vis_rect.center(),
                        egui::Align2::CENTER_CENTER,
                        vis_icon.codepoint,
                        icon_font,
                        vis_color,
                    );
                    crate::widgets::hint::hover(ui.ctx(), &vis_resp, t!("hint.info.layer_visible"));
                    crate::ui_kit::a11y::name_checkbox(
                        &vis_resp,
                        t!("hint.info.layer_visible"),
                        visible,
                    );
                    if vis_resp.clicked() {
                        doc.edit.track_pianoroll_visible[i] = !visible;
                        doc.edit.pianoroll_view.base.dirty = true;
                    }
                    // 右击眼睛 = 独显：只显示该图层，再次右击且已是唯一可见时恢复全部。
                    if vis_resp.secondary_clicked() {
                        solo_layer_visibility(doc, conductor_idx, i);
                    }
                    show_layer_context_menu(
                        ui,
                        &lock_resp,
                        i,
                        doc,
                        &track_info,
                        &tracks,
                        conductor_idx,
                        num_tracks,
                        midi_only,
                        &mut pending_actions,
                        info_content,
                    );

                    // 拖拽排序：从行体（避开图标区）开始拖动。
                    if resp.drag_started()
                        && drag.is_none()
                        && !lock_hover
                        && !vis_hover
                        && !mute_hover
                    {
                        if !doc.edit.track_selected.contains(&(i as u16)) {
                            doc.edit.track_selected.clear();
                            doc.edit.track_selected.insert(i as u16);
                        }
                        let mut indices: Vec<usize> = doc
                            .edit
                            .track_selected
                            .iter()
                            .map(|&t| t as usize)
                            .collect();
                        indices.sort_unstable();
                        // Conductor 不参与排序。
                        indices.retain(|&j| Some(j as u16) != conductor_idx);
                        if !indices.is_empty() {
                            drag = Some(crate::widgets::reorder::DragReorder {
                                indices,
                                insert_idx: i,
                            });
                        }
                    }

                    // 行点击（避开图标区、且不在拖拽中）：与 AR 音轨列表一致，
                    // 支持取消选择、Cmd/Ctrl 多选与 Shift 连选。
                    if resp.clicked() && !lock_hover && !vis_hover && !mute_hover && drag.is_none()
                    {
                        let (shift, cmd) = ui.input(|inp| {
                            (
                                inp.modifiers.shift,
                                inp.modifiers.command || inp.modifiers.ctrl,
                            )
                        });
                        apply_layer_row_click(doc, i, shift, cmd, &mut selection_anchor);
                        *info_content = Some(crate::panel_state::InfoContent::Track);
                    }
                } else if resp.clicked() && drag.is_none() {
                    let (shift, cmd) = ui.input(|inp| {
                        (
                            inp.modifiers.shift,
                            inp.modifiers.command || inp.modifiers.ctrl,
                        )
                    });
                    apply_layer_row_click(doc, i, shift, cmd, &mut selection_anchor);
                    *info_content = Some(crate::panel_state::InfoContent::Track);
                }
            }

            // 拖拽排序：更新插入位置、画插入线、松手落地。
            if let Some(d) = drag.as_mut() {
                if let Some(p) = ui.input(|i| i.pointer.interact_pos()) {
                    d.update_insert_idx(p.y, &item_rects);
                    // 第 0 行是 Conductor：不能把音轨插到它之前/上。
                    d.insert_idx = d.insert_idx.max(1);
                }
                if let Some(y) = d.insert_line_y(&item_rects)
                    && let (Some(first), Some(last)) = (item_rects.first(), item_rects.last())
                {
                    ui.painter().line_segment(
                        [
                            egui::pos2(first.min.x + 4.0, y),
                            egui::pos2(last.max.x - 4.0, y),
                        ],
                        egui::Stroke::new(3.0, theme::accent()),
                    );
                }
                if ui.input(|i| i.pointer.any_released()) {
                    let indices = d.indices.clone();
                    let insert_at = d.insert_idx;
                    drag = None;
                    structural_changed = apply_reorder(doc, &indices, insert_at);
                }
            }
        });
    });

    ui.ctx().data_mut(|d| {
        d.insert_temp(drag_id, drag);
        d.insert_temp(anchor_id, selection_anchor);
    });
    outcome.changed |= structural_changed;
    if !pending_actions.is_empty() {
        let mut automation_picker_req = None;
        let mut dock_req = None;
        let mut right_tab = None;
        let mut needs_audio_rebuild = false;
        let mut needs_audio_notify = false;
        crate::arrange::actions::apply_track_actions(
            doc,
            std::mem::take(&mut pending_actions),
            crate::arrange::actions::ActionCtx {
                automation_picker_req: &mut automation_picker_req,
                info_content,
                right_tab: &mut right_tab,
                dock_req: &mut dock_req,
                needs_audio_rebuild: &mut needs_audio_rebuild,
                needs_audio_notify: &mut needs_audio_notify,
            },
        );
        outcome.changed |= needs_audio_rebuild || needs_audio_notify;
        outcome.automation_picker_req = automation_picker_req;
        outcome.dock_req = dock_req;
    }
    outcome
}

/// 图层列表行点击选择：与 AR 音轨列表同一套规则（取消选择 / Cmd·Ctrl 多选 / Shift 连选）。
fn apply_layer_row_click(
    doc: &mut Document,
    idx: usize,
    shift: bool,
    cmd: bool,
    selection_anchor: &mut Option<u16>,
) {
    let track_idx = idx as u16;
    if shift {
        if let Some(anchor) = *selection_anchor {
            let a = anchor as usize;
            let b = idx;
            let lo = a.min(b);
            let hi = a.max(b);
            for i in lo..=hi {
                doc.edit.track_selected.insert(i as u16);
            }
        } else {
            doc.edit.track_selected.clear();
            doc.edit.track_selected.insert(track_idx);
            *selection_anchor = Some(track_idx);
        }
    } else if cmd {
        if doc.edit.track_selected.contains(&track_idx) {
            doc.edit.track_selected.remove(&track_idx);
        } else {
            doc.edit.track_selected.insert(track_idx);
        }
        *selection_anchor = Some(track_idx);
    } else {
        if doc.edit.track_selected.len() == 1 && doc.edit.track_selected.contains(&track_idx) {
            doc.edit.track_selected.clear();
        } else {
            doc.edit.track_selected.clear();
            doc.edit.track_selected.insert(track_idx);
        }
        *selection_anchor = Some(track_idx);
    }
}

/// 图层喇叭右键独奏（音频听感；与 AR 听感圆点同一套 track_overrides 逻辑 + undo）。
fn solo_layer_track(
    doc: &mut Document,
    tracks: &[Arc<TrackData>],
    idx: usize,
    audio: Option<&yinhe_audio::CpalAudioHandle>,
) {
    let snapshot = doc.capture_snapshot();
    let before = doc.edit.track_overrides.clone();
    if yinhe_editor_core::document::solo_track_overrides(&mut doc.edit.track_overrides, tracks, idx)
    {
        let after = doc.edit.track_overrides.clone();
        doc.push_undo(
            yinhe_editor_core::history::UndoAction::TrackMute { before, after },
            t!("undo.track_mute_solo").as_ref(),
            snapshot,
        );
        crate::audio_sync::sync_skip_tracks(doc, audio);
    }
}

/// 图层眼睛右键独显：只保留目标轨在 PR 中可见；已是唯一可见时恢复全部可见。
fn solo_layer_visibility(doc: &mut Document, conductor_idx: Option<u16>, idx: usize) -> bool {
    let n = doc.data.model.tracks.len();
    if n == 0 || idx >= n {
        return false;
    }
    if doc.edit.track_pianoroll_visible.len() < n {
        doc.edit.track_pianoroll_visible.resize(n, true);
    }
    let changed = yinhe_types::solo_mute_group(
        &mut doc.edit.track_pianoroll_visible[..n],
        idx,
        |i, _| Some(i as u16) != conductor_idx,
        |visible| !*visible,
        |visible, hidden| *visible = !hidden,
    );
    if changed {
        doc.edit.pianoroll_view.base.dirty = true;
    }
    changed
}

/// 图层行/图标右键：先按 AR 规则选中目标轨，再弹出共享音轨右键菜单。
#[allow(clippy::too_many_arguments)]
fn show_layer_context_menu(
    ui: &mut egui::Ui,
    response: &egui::Response,
    idx: usize,
    doc: &mut Document,
    track_info: &[yinhe_core::TrackInfo],
    tracks: &[Arc<TrackData>],
    conductor_idx: Option<u16>,
    num_tracks: usize,
    midi_only: bool,
    actions: &mut Vec<TrackAction>,
    info_content: &mut Option<crate::panel_state::InfoContent>,
) {
    if response.secondary_clicked() {
        let key = idx as u16;
        if !doc.edit.track_selected.contains(&key) {
            doc.edit.track_selected.clear();
            doc.edit.track_selected.insert(key);
        }
        *info_content = Some(crate::panel_state::InfoContent::Track);
    }
    let selected = doc.edit.track_selected.clone();
    let choice = show_track_context_menu(
        ui,
        response,
        idx,
        None,
        false,
        track_info,
        tracks,
        &selected,
        conductor_idx,
        num_tracks,
        midi_only,
    );
    match choice {
        Some(TrackMenuChoice::Action(action)) => actions.push(action),
        Some(TrackMenuChoice::Rename) => {
            if let Some(info) = track_info.get(idx) {
                crate::widgets::track_rename::begin(ui, idx, &info.name);
            }
        }
        None => {}
    }
}

/// 把一次拖拽排序（`indices` → `insert_at`）拆成逐个 `move_track`，
/// 合并为一个 Composite undo。返回是否真的发生改动。
fn apply_reorder(doc: &mut Document, indices: &[usize], insert_at: usize) -> bool {
    let moves =
        crate::widgets::reorder::plan_moves(doc.data.model.tracks.len(), indices, insert_at);
    if moves.is_empty() {
        return false;
    }
    let before = doc.capture_snapshot();
    let mut subs = Vec::new();
    for (from, to) in moves {
        if let Some(action) = doc.move_track(from, to) {
            subs.push(action);
        }
    }
    if subs.is_empty() {
        return false;
    }
    doc.push_undo(
        yinhe_editor_core::history::UndoAction::Composite(subs),
        rust_i18n::t!("undo.move_track").as_ref(),
        before,
    );
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 图层页行高比右栏通用列表更紧凑；公共列表（历史记录等）不能跟着变。
    #[test]
    fn layers_row_height_is_page_local() {
        let ctx = egui::Context::default();
        assert!(
            scaled_font(&ctx, LAYERS_ROW_H) + 1.0 < crate::right_panel::panel_ui::list_row_h(&ctx),
            "图层页行高应小于通用列表行高"
        );
    }
    /// 眼睛左键切换 PR 显隐，喇叭左键切换静音并产生 undo。
    #[test]
    fn layer_eye_click_toggles_visibility_and_mute_toggle() {
        use egui_kittest::kittest::Queryable;
        struct State {
            doc: Document,
            info: Option<crate::panel_state::InfoContent>,
        }
        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_size(egui::vec2(340.0, 600.0))
            .build_ui_state(
                |ui, state: &mut State| {
                    let _ = show(ui, &mut state.doc, None, &mut state.info, true);
                },
                State {
                    doc: Document::empty(),
                    info: None,
                },
            );
        h.run();
        let vis_label = t!("hint.info.layer_visible").to_string();
        let vis_center = h
            .query_all_by_label(&vis_label)
            .next()
            .expect("应有无障碍可见性开关")
            .rect()
            .center();
        crate::test_support::click_button_at(&mut h, vis_center, egui::PointerButton::Primary);
        assert!(
            !h.state().doc.edit.track_pianoroll_visible[1],
            "点击眼睛应隐藏该图层的 PR 可见性"
        );
        let mute_label = t!("hint.info.layer_mute").to_string();
        let mute_center = h
            .query_all_by_label(&mute_label)
            .next()
            .expect("应有静音开关")
            .rect()
            .center();
        crate::test_support::click_button_at(&mut h, mute_center, egui::PointerButton::Primary);
        assert!(
            h.state().doc.edit.track_overrides[1].muted,
            "点击喇叭应静音该图层"
        );
        assert!(h.state().doc.history.can_undo(), "静音切换应产生 undo 条目");
    }

    /// 图层行点击选择与 AR 一致：再次单击取消、Cmd/Ctrl 多选、Shift 连选。
    #[test]
    fn layer_row_click_matches_arrange_track_selection() {
        let mut doc = Document::empty();
        let mut anchor = None;

        apply_layer_row_click(&mut doc, 1, false, false, &mut anchor);
        assert!(doc.edit.track_selected.contains(&1));
        assert_eq!(anchor, Some(1));

        apply_layer_row_click(&mut doc, 1, false, false, &mut anchor);
        assert!(
            doc.edit.track_selected.is_empty(),
            "再次单击同一轨应取消选择"
        );

        apply_layer_row_click(&mut doc, 1, false, false, &mut anchor);
        apply_layer_row_click(&mut doc, 2, false, true, &mut anchor);
        assert!(
            doc.edit.track_selected.contains(&1) && doc.edit.track_selected.contains(&2),
            "Cmd/Ctrl 点击应多选"
        );

        apply_layer_row_click(&mut doc, 2, false, true, &mut anchor);
        assert!(
            !doc.edit.track_selected.contains(&2),
            "Cmd/Ctrl 再次点击应取消该轨"
        );

        apply_layer_row_click(&mut doc, 4, true, false, &mut anchor);
        for i in 1..=4 {
            assert!(doc.edit.track_selected.contains(&i), "Shift 连选应覆盖 {i}");
        }
    }

    /// 眼睛右键是独显（只显示该图层），不是音频独奏；再次右击恢复全部可见。
    #[test]
    fn layer_eye_right_click_isolates_visibility_without_context_menu() {
        use egui_kittest::kittest::Queryable;
        struct State {
            doc: Document,
            info: Option<crate::panel_state::InfoContent>,
        }
        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_size(egui::vec2(340.0, 600.0))
            .build_ui_state(
                |ui, state: &mut State| {
                    let _ = show(ui, &mut state.doc, None, &mut state.info, true);
                },
                State {
                    doc: Document::empty(),
                    info: None,
                },
            );
        h.run();
        let vis_label = t!("hint.info.layer_visible").to_string();
        let vis_center = h
            .query_all_by_label(&vis_label)
            .next()
            .expect("应有无障碍可见性开关")
            .rect()
            .center();
        crate::test_support::right_click_at(&mut h, vis_center);

        let add_below = t!("arrange.add_below").to_string();
        assert!(
            h.query_all_by_label_contains(&add_below).next().is_none(),
            "眼睛右键不应弹出音轨右键菜单"
        );
        let vis = &h.state().doc.edit.track_pianoroll_visible;
        let conductor = h.state().doc.edit.track_cache.conductor_idx;
        assert!(vis[1], "独显目标轨应保持可见");
        assert!(
            (0..vis.len()).all(|i| Some(i as u16) == conductor || i == 1 || !vis[i]),
            "其余非 Master 轨应隐藏: {vis:?}"
        );
        // 音频静音/独奏状态不被眼睛右键修改。
        assert!(
            h.state().doc.edit.track_overrides.iter().all(|o| !o.muted),
            "眼睛独显不应改动声音独奏状态"
        );

        // 再次右击同一唯一可见轨 → 恢复全部可见。
        crate::test_support::right_click_at(&mut h, vis_center);
        let vis = &h.state().doc.edit.track_pianoroll_visible;
        assert!(vis.iter().all(|&v| v), "再次右键独显轨应恢复全部可见");
    }

    /// 喇叭右键是独奏：不弹音轨右键菜单，只留目标轨发声并产生 undo。
    #[test]
    fn layer_mute_right_click_solos_without_context_menu() {
        use egui_kittest::kittest::Queryable;
        struct State {
            doc: Document,
            info: Option<crate::panel_state::InfoContent>,
        }
        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_size(egui::vec2(340.0, 600.0))
            .build_ui_state(
                |ui, state: &mut State| {
                    let _ = show(ui, &mut state.doc, None, &mut state.info, true);
                },
                State {
                    doc: Document::empty(),
                    info: None,
                },
            );
        h.run();
        let mute_label = t!("hint.info.layer_mute").to_string();
        let mute_center = h
            .query_all_by_label(&mute_label)
            .next()
            .expect("应有静音开关")
            .rect()
            .center();
        crate::test_support::right_click_at(&mut h, mute_center);

        let add_below = t!("arrange.add_below").to_string();
        assert!(
            h.query_all_by_label_contains(&add_below).next().is_none(),
            "喇叭右键不应弹出音轨右键菜单"
        );
        let overrides = &h.state().doc.edit.track_overrides;
        let tracks = &h.state().doc.data.model.tracks;
        assert!(overrides[1].solo, "独奏目标轨应标记 solo");
        assert!(!overrides[1].muted, "独奏不写回手动静音");
        assert!(
            tracks.iter().enumerate().skip(2).all(|(i, tr)| matches!(
                tr.kind,
                yinhe_core::TrackKind::Master | yinhe_core::TrackKind::Folder
            ) || !overrides[i].solo),
            "其余普通音轨应取消 solo"
        );
        let note_skip = h.state().doc.compute_note_skip_mask();
        assert!(!note_skip[1], "独奏轨音符可听");
        assert!(
            tracks.iter().enumerate().skip(2).all(|(i, tr)| matches!(
                tr.kind,
                yinhe_core::TrackKind::Master | yinhe_core::TrackKind::Folder
            ) || note_skip[i]),
            "其余普通音轨音符应隔离"
        );
        assert!(
            h.state()
                .doc
                .compute_control_skip_mask()
                .iter()
                .all(|&skip| !skip),
            "独奏不跳过控制时间线"
        );
        assert!(!overrides[0].solo, "Master 轨不参与独奏组");
        assert!(h.state().doc.history.can_undo(), "独奏应产生 undo 条目");
    }

    /// 本地样本：真实 A07 Document 渲染图层面板，右键喇叭独奏/再右键取消，
    /// 核对 UI 标签 A07 ↔ 源轨 9 / global channel 6，以及传给音频引擎的 TrackMasks。
    #[test]
    #[ignore = "需要本地波隙漂浮 MIDI 文件"]
    fn boxi_floating_a07_layers_click_handoff_and_label() {
        use egui_kittest::kittest::Queryable;
        struct State {
            doc: Document,
            info: Option<crate::panel_state::InfoContent>,
        }
        let path = std::env::var("YINHE_TEST_BOXI_MIDI").unwrap_or_else(|_| {
            "/Users/jieneng/Downloads/波隙漂浮（MIDI）/JINGYAN&灵社幻声 - 波隙漂浮.mid".into()
        });
        let parsed = yinhe_midi::parse_path(&path)
            .unwrap_or_else(|e| panic!("缺少或无法解析波隙漂浮样本 {path}: {e}"));
        let doc = Document::from_model(
            "boxi.mid",
            parsed,
            yinhe_editor_core::QuantizePreset::Fraction(1, 4),
            yinhe_editor_core::QuantizePreset::Fraction(1, 16),
            Default::default(),
            Default::default(),
            None,
        )
        .expect("A07 document");
        let track_idx = 9usize;
        assert_eq!(
            doc.data.model.tracks[track_idx].global_channel(),
            6,
            "A07 对应 global channel 6"
        );
        let info = &doc.edit.track_cache.info[track_idx];
        assert_eq!(
            crate::channel_labels::midi_label(info.port, info.channel),
            "A07",
            "界面标签应与实际路由一致"
        );
        let conductor = doc.edit.track_cache.conductor_idx;
        let ordinal = (0..track_idx)
            .filter(|i| Some(*i as u16) != conductor)
            .count();
        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_size(egui::vec2(340.0, 1400.0))
            .build_ui_state(
                |ui, state: &mut State| {
                    let _ = show(ui, &mut state.doc, None, &mut state.info, true);
                },
                State { doc, info: None },
            );
        h.run();
        let mute_label = t!("hint.info.layer_mute").to_string();
        let mut mute_centers: Vec<egui::Pos2> = h
            .query_all_by_label(&mute_label)
            .map(|n| n.rect().center())
            .collect();
        mute_centers.sort_by(|a, b| a.y.total_cmp(&b.y));
        let a07_mute = *mute_centers.get(ordinal).expect("A07 行应有喇叭开关");
        let before_undo = h.state().doc.history.past_len();
        crate::test_support::right_click_at(&mut h, a07_mute);
        {
            let state = h.state();
            assert!(state.doc.edit.track_overrides[track_idx].solo);
            assert!(!state.doc.edit.track_overrides[track_idx].muted);
            let control = state.doc.compute_control_skip_mask();
            assert!(control.iter().all(|&skip| !skip), "独奏不旁通控制");
            let notes = state.doc.compute_note_skip_mask();
            assert!(!notes[track_idx]);
            assert!(
                notes
                    .iter()
                    .enumerate()
                    .all(|(i, &skip)| i == track_idx || skip),
                "其他轨音符隔离"
            );
            assert_eq!(state.doc.history.past_len(), before_undo + 1);
        }
        // 独奏期间用同一点击路径手动静音另一轨：控制掩码纳入手动静音。
        let other_idx = 10usize;
        let other_ordinal = (0..other_idx)
            .filter(|i| Some(*i as u16) != conductor)
            .count();
        let other_mute = *mute_centers.get(other_ordinal).expect("另一轨喇叭");
        crate::test_support::click_at(&mut h, other_mute);
        assert!(h.state().doc.edit.track_overrides[other_idx].muted);
        assert!(h.state().doc.compute_control_skip_mask()[other_idx]);
        assert!(h.state().doc.compute_note_skip_mask()[other_idx]);
        // 取消 A07 独奏：手动静音保留，A07 回到非独奏，掩码恢复手动静音组合。
        crate::test_support::right_click_at(&mut h, a07_mute);
        {
            let state = h.state();
            assert!(!state.doc.edit.track_overrides[track_idx].solo);
            assert!(state.doc.edit.track_overrides[other_idx].muted);
            let control = state.doc.compute_control_skip_mask();
            let notes = state.doc.compute_note_skip_mask();
            assert_eq!(control, notes);
            assert!(control[other_idx]);
            assert!(!control[track_idx]);
        }
        eprintln!(
            "[a07-ui] label=A07 doc_track={track_idx} global_ch=6 solo_and_manual_mute_masks_ok"
        );
    }

    /// 空轨名在图层行按统一显示规则回退 `Track N`，模型仍保持空串。
    #[test]
    fn layer_row_shows_display_fallback_for_empty_track_name() {
        struct State {
            doc: Document,
            info: Option<crate::panel_state::InfoContent>,
        }
        let mut doc = Document::empty();
        {
            let model = std::sync::Arc::make_mut(&mut doc.data.model);
            std::sync::Arc::make_mut(&mut model.tracks[1]).name.clear();
        }
        doc.edit.track_cache.info[1].name.clear();
        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_size(egui::vec2(340.0, 600.0))
            .build_ui_state(
                |ui, state: &mut State| {
                    let _ = show(ui, &mut state.doc, None, &mut state.info, true);
                },
                State { doc, info: None },
            );
        h.run();
        let texts: Vec<&str> = h
            .output()
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some(t.galley.text()),
                _ => None,
            })
            .collect();
        assert!(
            texts.contains(&"001 Track 1"),
            "图层行空轨名应显示 001 Track 1，实际文本 {texts:?}"
        );
        assert!(
            h.state().doc.data.model.tracks[1].name.is_empty(),
            "图层显示回退不得写回模型"
        );
    }
}
