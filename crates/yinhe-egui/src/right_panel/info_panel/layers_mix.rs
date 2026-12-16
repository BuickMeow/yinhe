//! MIX 图层面板：按**音频目标**列行（与混音台条一致）。
//!
//! - AP 轨按通道归组（A01…），行 = 通道（不可拖拽排序）；
//! - OwnLc 轨一轨一通道，独立成行，显示「轨道号 名称」（001 Track1）；
//! - 音频轨按音频通道归组（Audio-XX…）。
//!
//! 与轨道版（`layers.rs`）共用的行为：
//! - 选中：点击行 = 选中该行全部轨道（`track_selected`）；
//! - 可见：切换 `track_visible`，作用于该行全部轨道；
//! - 锁定：切换 `track_locked`，作用于该行全部轨道。

use eframe::egui;
use egui_material_icons::icons::{ICON_LOCK, ICON_LOCK_OPEN, ICON_VISIBILITY, ICON_VISIBILITY_OFF};
use rust_i18n::t;

use yinhe_editor_core::document::Document;

use super::layers_groups::{CaChannel, CaGroups};
use crate::scaling::scaled_font;
use crate::theme;

const ICON_SIZE: f32 = 16.0;

/// 显示 MIX 图层列表（通道级）。返回恒 `false`（通道顺序由数据决定，无结构变化）。
pub(crate) fn show(ui: &mut egui::Ui, doc: &mut Document) -> bool {
    crate::right_panel::region_hint(ui, t!("hint.panel.layers"));
    let conductor_idx = doc.edit.track_cache.conductor_idx;
    let groups = CaGroups::from_model(&doc.data.model, conductor_idx);
    let total = groups.rows.len();
    if total == 0 {
        crate::widgets::hint::empty_hint(ui, t!("track.no_tracks").as_ref());
        return false;
    }

    // 兜底补齐可见/锁定缓存长度（结构变化后可能短暂不足）。
    let num_tracks = doc.data.model.tracks.len();
    while doc.edit.track_visible.len() < num_tracks {
        doc.edit.track_visible.push(true);
    }
    while doc.edit.track_locked.len() < num_tracks {
        doc.edit.track_locked.push(false);
    }

    let row_h = crate::right_panel::panel_ui::list_row_h(ui.ctx());
    let pad_x = scaled_font(ui.ctx(), 10.0);
    let text_gap = scaled_font(ui.ctx(), 10.0);
    let icon_slot = scaled_font(ui.ctx(), 22.0);

    crate::right_panel::panel_ui::group_header(ui, t!("panel.layers.kicker").as_ref());
    crate::right_panel::panel_ui::row_card(ui, |ui| {
        crate::widgets::scroll::rows_scroll_full(ui, "layers_mix_scroll", row_h, None, |ui| {
            for group in groups.iter_all() {
                let tracks = &group.tracks;
                if tracks.is_empty() {
                    continue;
                }
                let all_visible = tracks.iter().all(|&ti| {
                    doc.edit
                        .track_visible
                        .get(ti as usize)
                        .copied()
                        .unwrap_or(true)
                });
                let any_locked = tracks.iter().any(|&ti| {
                    doc.edit
                        .track_locked
                        .get(ti as usize)
                        .copied()
                        .unwrap_or(false)
                });
                let selected = tracks
                    .iter()
                    .all(|&ti| doc.edit.track_selected.contains(&ti));
                let color = group.color(&doc.edit.track_cache.colors);
                // 行文本：OwnLc 单轨行显示「轨道号 名称」（001 Track1）；
                // AP/音频组行显示「通道名 + 轨道数」。
                let row_text = match group.channel {
                    CaChannel::Midi(c) => format!(
                        "{}  {}",
                        crate::mix::channel_label(c),
                        t!("ca.tracks", n = tracks.len())
                    ),
                    CaChannel::Audio(c) => format!(
                        "{}  {}",
                        crate::mix::audio_label(c),
                        t!("ca.tracks", n = tracks.len())
                    ),
                    CaChannel::Track(ti) => {
                        let name = doc
                            .data
                            .model
                            .tracks
                            .get(ti as usize)
                            .map(|t| t.name.clone())
                            .unwrap_or_default();
                        format!("{:03} {}", ti, name)
                    }
                };

                let (rect, resp) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), row_h),
                    egui::Sense::click(),
                );

                crate::right_panel::panel_ui::paint_row_state(ui, &resp, selected);
                let resp = resp.on_hover_text(row_text.clone());
                let lock_x = rect.max.x - pad_x - icon_slot * 0.5;
                let vis_x = lock_x - icon_slot;
                let text_right = vis_x - icon_slot * 0.5 - scaled_font(ui.ctx(), theme::GAP_SM);
                let text_painter = ui.painter().with_clip_rect(rect.with_max_x(text_right));

                // 左侧色块（通道色带 = 首轨色，6×20 圆角色条）。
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

                // 通道名 + 轨道数。
                let text_color = if selected {
                    theme::text_bright()
                } else {
                    theme::text_primary()
                };
                text_painter.text(
                    egui::pos2(swatch.max.x + text_gap, rect.center().y),
                    egui::Align2::LEFT_CENTER,
                    &row_text,
                    egui::FontId::proportional(scaled_font(ui.ctx(), theme::BODY_FONT)),
                    text_color,
                );

                // 右侧 可见 / 锁定 图标（作用于通道全部轨道）。
                let icon_font =
                    egui::FontId::new(scaled_font(ui.ctx(), ICON_SIZE), ICON_LOCK.font_family());

                // 锁定。
                let lock_rect = egui::Rect::from_center_size(
                    egui::pos2(lock_x, rect.center().y),
                    egui::vec2(icon_slot, row_h),
                );
                let lock_resp = ui.interact(
                    lock_rect,
                    ui.scope_id().with(("layer_mix_lock", group.channel)),
                    egui::Sense::click(),
                );
                let lock_hover = lock_resp.hovered();
                let lock_icon = if any_locked {
                    ICON_LOCK
                } else {
                    ICON_LOCK_OPEN
                };
                let lock_color = if any_locked {
                    theme::accent_active()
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
                crate::widgets::hint::hover(ui.ctx(), &lock_resp, t!("hint.info.layer_lock"));
                crate::widgets::a11y::name_checkbox(
                    &lock_resp,
                    t!("hint.info.layer_lock"),
                    any_locked,
                );
                if lock_resp.clicked() {
                    let target = !any_locked;
                    for &ti in tracks {
                        if let Some(v) = doc.edit.track_locked.get_mut(ti as usize) {
                            *v = target;
                        }
                    }
                }

                // 可见。
                let vis_rect = egui::Rect::from_center_size(
                    egui::pos2(vis_x, rect.center().y),
                    egui::vec2(icon_slot, row_h),
                );
                let vis_resp = ui.interact(
                    vis_rect,
                    ui.scope_id().with(("layer_mix_vis", group.channel)),
                    egui::Sense::click(),
                );
                let vis_hover = vis_resp.hovered();
                let vis_icon = if all_visible {
                    ICON_VISIBILITY
                } else {
                    ICON_VISIBILITY_OFF
                };
                let vis_color = if all_visible {
                    theme::text_primary()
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
                crate::widgets::a11y::name_checkbox(
                    &vis_resp,
                    t!("hint.info.layer_visible"),
                    all_visible,
                );
                if vis_resp.clicked() {
                    let target = !all_visible;
                    for &ti in tracks {
                        if let Some(v) = doc.edit.track_visible.get_mut(ti as usize) {
                            *v = target;
                        }
                    }
                    // 手动切换可见性时退出图层独奏，避免残留还原状态。
                    doc.edit.layer_solo.clear();
                    doc.edit.layer_solo_prev.clear();
                    doc.edit.pianoroll_view.base.dirty = true;
                }

                // 行点击（避开图标区）→ 选中该通道全部轨道。
                if resp.clicked() && !lock_hover && !vis_hover {
                    doc.edit.track_selected.clear();
                    for &ti in tracks {
                        doc.edit.track_selected.insert(ti);
                    }
                }
            }
        });
    });
    ui.add_space(scaled_font(ui.ctx(), theme::GAP_SM));
    crate::right_panel::panel_ui::caption(ui, t!("panel.layers.caption").as_ref());

    false
}
