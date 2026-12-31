use eframe::egui;
use rust_i18n::t;

use yinhe_types::ArRowLayout;

use egui_material_icons::icons::{ICON_ADD, ICON_KEYBOARD_ARROW_DOWN, ICON_KEYBOARD_ARROW_RIGHT};

use super::types::TrackAction;
use super::{BADGE_ICON_BOTTOM_INSET, LEVEL_METER_MARGIN, LEVEL_METER_W, badge, hover};

/// 详情/紧凑模式的文字字号，统一 clamp，避免散落魔法数字
pub fn detail_font(lh: f32) -> egui::FontId {
    egui::FontId::proportional((lh * 0.25).clamp(9.0, 13.0))
}
pub fn compact_font(lh: f32) -> egui::FontId {
    egui::FontId::proportional((lh * 0.45).clamp(8.0, 14.0))
}

/// 行右侧电平表与听感圆点的矩形。
///
/// 圆点放在电平表左侧，留 2px 间隙；旧版把圆点叠在右下角，和电平表重合。
fn meter_and_dot_rects(row_rect: egui::Rect) -> (egui::Rect, egui::Rect) {
    let meter_right = row_rect.max.x - LEVEL_METER_MARGIN;
    let meter_left = meter_right - LEVEL_METER_W;
    let meter = egui::Rect::from_min_max(
        egui::pos2(meter_left, row_rect.min.y + LEVEL_METER_MARGIN),
        egui::pos2(meter_right, row_rect.max.y - LEVEL_METER_MARGIN),
    );
    let dot = egui::Rect::from_center_size(
        egui::pos2(
            meter_left - 2.0 - crate::widgets::audibility::HIT * 0.5,
            row_rect.max.y - 7.0,
        ),
        egui::vec2(
            crate::widgets::audibility::HIT,
            crate::widgets::audibility::HIT,
        ),
    );
    (meter, dot)
}

/// 行背景：条纹 → 选中 → 悬停，三层叠加，复用 `hover::is_row_hovered` 的成熟实现
pub fn draw_row_background(
    ui: &egui::Ui,
    painter: &egui::Painter,
    row_rect: egui::Rect,
    row_idx: usize,
    is_selected: bool,
    stripe_even: egui::Color32,
) {
    if row_idx.is_multiple_of(2) {
        painter.rect_filled(row_rect, 0.0, stripe_even);
    }
    if is_selected {
        painter.rect_filled(row_rect, 0.0, ui.visuals().selection.bg_fill);
    } else if super::hover::is_row_hovered(ui, row_rect) {
        painter.rect_filled(
            row_rect,
            0.0,
            crate::theme::hover_color(crate::theme::app_bg()),
        );
    }
}

/// 色带（窄条）绘制，高 14px，色值由调用方传入
pub fn draw_badge(
    painter: &egui::Painter,
    row_rect: egui::Rect,
    lh: f32,
    color32: egui::Color32,
) -> egui::Rect {
    let badge_w = 14.0_f32;
    let badge_rect = egui::Rect::from_min_size(row_rect.min, egui::vec2(badge_w, lh));
    painter.rect_filled(badge_rect, 0.0, color32);
    badge_rect
}

/// 根据 `row_layout` 计算每轨主行矩形，用于拖拽插入线
pub fn build_item_rects(
    row_layout: &ArRowLayout,
    panel_rect: egui::Rect,
    panel_w: f32,
    lh: f32,
    scroll_y: f32,
    num_tracks: usize,
) -> Vec<egui::Rect> {
    let mut rects = Vec::with_capacity(num_tracks);
    for idx in 0..num_tracks {
        let y = panel_rect.min.y + row_layout.track_y(idx, lh) - scroll_y;
        rects.push(egui::Rect::from_min_size(
            egui::pos2(panel_rect.min.x, y),
            egui::vec2(panel_w, lh),
        ));
    }
    rects
}

/// 自动化子行（AM lane）的完整绘制与听感圆点交互。
///
/// 与普通轨行共用色带/条纹/按钮几何，差异只在文本内容与自动化表。
/// 返回 `(am_ms_dirty, actions)`。
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_automation_row(
    ui: &mut egui::Ui,
    painter: &egui::Painter,
    row_rect: egui::Rect,
    row: usize,
    lh: f32,
    track: usize,
    sub: usize,
    lane: &yinhe_types::AutomationLane,
    track_info: &[yinhe_core::TrackInfo],
    track_colors: &[[f32; 4]],
    tracks: &[std::sync::Arc<yinhe_core::TrackData>],
    am_lane_selected: &std::collections::HashSet<(u16, yinhe_types::AutomationTarget)>,
    am_ms: &mut std::collections::HashMap<
        (u16, yinhe_types::AutomationTarget),
        yinhe_types::AmMuteState,
    >,
    show_details: bool,
    hover_track: Option<usize>,
    pointer_pos: Option<egui::Pos2>,
    cursor_tick: Option<f64>,
    no_drag_rects: &mut Vec<egui::Rect>,
    lane_even: egui::Color32,
    lane_targets: &[yinhe_types::AutomationTarget],
    // Conductor 的 Tempo 子行不再显示「添加自动化」加号。
    allow_add: bool,
) -> (bool, Vec<super::types::TrackAction>) {
    let mut am_ms_dirty = false;
    let mut actions = Vec::new();
    let lane_key = (track_info[track].index, lane.target.clone());
    draw_row_background(
        ui,
        painter,
        row_rect,
        row,
        am_lane_selected.contains(&lane_key),
        lane_even,
    );
    let color = track_colors
        .get(track)
        .copied()
        .unwrap_or(yinhe_core::DEFAULT_TRACK_COLOR);
    let color32 = crate::theme::rgba_to_color32((color[0], color[1], color[2], color[3]));
    let depth = tracks.get(track).map(|t| t.folder_depth).unwrap_or(0);
    let indent = f32::from(depth) * 14.0;
    let content_rect = egui::Rect::from_min_size(
        row_rect.min + egui::vec2(indent, 0.0),
        egui::vec2((row_rect.width() - indent).max(80.0), row_rect.height()),
    );
    let badge_rect = draw_badge(painter, content_rect, lh, color32);

    // 完全复刻普通轨的字号与几何：详情模式两行（×0.25，y 0.30/0.70，均 primary），
    // 紧凑模式单行（×0.45 居中）；唯一差异是文本内容（自动化名 / 所属音轨）。
    let text_x = badge_rect.max.x + 6.0;
    let label = super::super::am_lanes::lane_label(&lane.target);
    let owner = track_info[track].display_name();
    if show_details {
        let font = detail_font(lh);
        painter.text(
            egui::pos2(text_x, badge_rect.min.y + lh * 0.30),
            egui::Align2::LEFT_CENTER,
            label,
            font.clone(),
            crate::theme::text_primary(),
        );
        painter.text(
            egui::pos2(text_x, badge_rect.min.y + lh * 0.70),
            egui::Align2::LEFT_CENTER,
            owner,
            font.clone(),
            crate::theme::text_primary(),
        );
    } else {
        // 紧凑模式：自动化名 + 所属音轨拼成单行（与普通轨单行对齐）。
        let font = compact_font(lh);
        painter.text(
            egui::pos2(text_x, badge_rect.center().y),
            egui::Align2::LEFT_CENTER,
            format!("{} · {}", label, owner),
            font,
            crate::theme::text_primary(),
        );
    }

    // 听感圆点：右下角，亮 = 可听，灭 = 静音。
    // 与普通轨一致，紧凑模式（!show_details）不显示。
    if show_details {
        let track_index = track_info[track].index;
        let key = (track_index, lane.target.clone());
        let muted = am_ms.get(&key).is_some_and(|s| s.mute);
        // 自动化表：编辑/播放光标处该 lane 的值（基线依种类）。
        let (meter_rect, dot_rect) = meter_and_dot_rects(row_rect);
        crate::widgets::meter::automation_meter(
            painter,
            meter_rect,
            crate::arrange::am_lanes::lane_cursor_value(lane, cursor_tick),
            lane.target.bar_baseline(),
            color32,
        );
        no_drag_rects.push(dot_rect);
        let resp = crate::widgets::audibility::automation(
            ui,
            dot_rect,
            !muted,
            egui::Id::unique(("am_audible", track, sub)),
        );
        crate::widgets::hint::hover(ui.ctx(), &resp, t!("hint.arrange.am_mute"));
        if resp.clicked() {
            if muted {
                am_ms.remove(&key);
            } else {
                am_ms.insert(key, yinhe_types::AmMuteState { mute: true });
            }
            am_ms_dirty = true;
        } else if resp.secondary_clicked() {
            // 右键独奏：轨内这组 lane 只留目标发送，不影响其他音轨。
            let mut items: Vec<(yinhe_types::AutomationTarget, bool)> = lane_targets
                .iter()
                .map(|target| {
                    let muted = am_ms
                        .get(&(track_index, target.clone()))
                        .is_some_and(|s| s.mute);
                    (target.clone(), muted)
                })
                .collect();
            if let Some(target) = items.iter().position(|(t, _)| *t == lane.target)
                && yinhe_types::solo_mute_group(
                    &mut items,
                    target,
                    |_, _| true,
                    |(_, muted)| *muted,
                    |(_, muted), want| *muted = want,
                )
            {
                for (target, muted) in items {
                    let key = (track_index, target);
                    if muted {
                        am_ms.insert(key, yinhe_types::AmMuteState { mute: true });
                    } else {
                        am_ms.remove(&key);
                    }
                }
                am_ms_dirty = true;
            }
        }
    }

    // 最后一条自动化行：在该行右侧（圆点旁）显示加号，点击再次添加自动化。
    let is_last_lane = allow_add
        && tracks
            .get(track)
            .is_some_and(|t| sub + 1 == t.automation_lanes.len());
    if is_last_lane && hover_track == Some(track) {
        let plus_color = hover::icon_contrast_color(color);
        let plus_center = egui::pos2(
            badge_rect.center().x,
            badge_rect.max.y - BADGE_ICON_BOTTOM_INSET,
        );
        let plus_rect = egui::Rect::from_center_size(plus_center, egui::vec2(12.0, 16.0));
        no_drag_rects.push(plus_rect);
        if pointer_pos.is_some_and(|p| plus_rect.contains(p)) {
            crate::widgets::hint::set(ui.ctx(), t!("hint.arrange.add_automation"));
        }
        // 加号放在色带列底部（与主行 chevron 同位置：底边距行底 1px）。
        // 点击加号：直接打开「添加自动化」窗口（设备维度，不再弹菜单）。
        if badge::badge_icon_button(
            ui,
            plus_center,
            ICON_ADD.codepoint,
            ICON_ADD.font_family(),
            plus_color,
            track,
        ) {
            actions.push(TrackAction::OpenAutomationPicker { idx: track });
        }
    }

    (am_ms_dirty, actions)
}

/// 轨道当前是否发声：手动静音优先；有独奏时仅独奏轨通过。
fn track_audible(muted: bool, solo: bool, any_solo: bool) -> bool {
    !muted && !(any_solo && !solo)
}

/// 普通轨行（含 Conductor / 文件夹 / 音频轨）的文本、听感圆点与电平表。
///
/// 色带与 chevron 由调用方绘制（依赖行布局与展开状态）；本函数只处理
/// 行内内容，返回 `(audio_dirty, actions)`。
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_track_row(
    ui: &mut egui::Ui,
    painter: &egui::Painter,
    row_rect: egui::Rect,
    badge_rect: egui::Rect,
    lh: f32,
    idx: usize,
    ti: &yinhe_core::TrackInfo,
    tracks: &[std::sync::Arc<yinhe_core::TrackData>],
    is_conductor: bool,
    is_folder: bool,
    show_details: bool,
    track_overrides: &mut [yinhe_editor_core::document::TrackOverride],
    track_meters: &[crate::widgets::meter::StereoMeter],
    // Conductor 行显示的主输出电平表（每帧 master_display）。
    master_meter: &crate::widgets::meter::StereoMeter,
    no_drag_rects: &mut Vec<egui::Rect>,
    // 黑乐谱工作区：所有 MIDI 轨直接显示 MIDI 源通道（不区分 LC/AP）。
    midi_only: bool,
    // 面板级缓存：是否存在独奏轨（避免每个轨头重复扫描所有轨道）。
    any_solo: bool,
) -> (bool, Vec<super::types::TrackAction>) {
    let mut audio_dirty = false;
    let mut actions = Vec::new();
    let text_x = badge_rect.max.x + 6.0;
    let track_num_text = format!("{:03}", ti.index);

    // 轨道行的只读语义节点：不参与命中/焦点，只给读屏和 Agent 一个可导航
    // 的行级摘要。直接写 AccessKit 节点而不是 `ui.interact`，避免影响现有
    // 指针拖拽/框选；可见行才注册，仍保持 O(可见行数)。
    let row_key = tracks
        .get(idx)
        .map(|track| track.uuid.as_str())
        .unwrap_or("conductor");
    let row_a11y_id = ui.make_persistent_id(("track_row_a11y", row_key));
    let muted = track_overrides.get(idx).is_some_and(|o| o.muted);
    let mut row_label = format!("#{:03} {}", ti.index, ti.display_name());
    if muted {
        row_label.push_str(&format!(" · {}", t!("mix.mute")));
    }
    row_label.push_str(&format!(
        " · {} {}",
        ti.note_count,
        t!("event_browser.title.notes")
    ));
    ui.ctx().accesskit_node_builder(row_a11y_id, |node| {
        node.set_role(egui::Role::ListItem);
        node.set_label(row_label);
        node.set_bounds(egui::accesskit::Rect {
            x0: row_rect.min.x.into(),
            y0: row_rect.min.y.into(),
            x1: row_rect.max.x.into(),
            y1: row_rect.max.y.into(),
        });
    });

    if show_details {
        let font = detail_font(lh);

        painter.text(
            egui::pos2(text_x, badge_rect.min.y + lh * 0.30),
            egui::Align2::LEFT_CENTER,
            &track_num_text,
            font.clone(),
            crate::theme::text_primary(),
        );
        let badge_text = if is_conductor {
            "Master".to_string()
        } else {
            match tracks.get(idx) {
                Some(t) if t.kind == yinhe_core::TrackKind::Folder => "Folder".to_string(),
                // 音频轨显示音频通道。
                Some(t) if t.kind == yinhe_core::TrackKind::Audio => t
                    .audio_channel
                    .map(crate::channel_labels::audio_label)
                    .unwrap_or_else(|| "Audio--".to_string()),
                // 黑乐谱：只有 MIDI 源通道，直接显示 A01。
                // DAW：OwnLc 无徽标（一轨一通道），AP 显示端口+通道。
                Some(_) if midi_only => crate::channel_labels::midi_label(ti.port, ti.channel),
                Some(t) => crate::channel_labels::track_target_label(
                    t.effective_audio_target(),
                    ti.port,
                    ti.channel,
                ),
                None => crate::channel_labels::midi_label(ti.port, ti.channel),
            }
        };
        painter.text(
            egui::pos2(text_x + 32.0, badge_rect.min.y + lh * 0.30),
            egui::Align2::LEFT_CENTER,
            &badge_text,
            font.clone(),
            crate::theme::text_primary(),
        );

        let name = ti.display_name();
        let name_font = detail_font(lh);
        let name_y = badge_rect.min.y + lh * 0.70;
        if crate::widgets::track_rename::active(ui, idx) {
            let name_rect = egui::Rect::from_min_size(
                egui::pos2(text_x, name_y - name_font.size * 0.75),
                egui::vec2(
                    (row_rect.max.x - text_x - 8.0).max(60.0),
                    name_font.size * 1.5,
                ),
            );
            if let Some(new_name) =
                crate::widgets::track_rename::show(ui, idx, name_rect, name_font.size)
            {
                actions.push(TrackAction::RenameTrack {
                    idx,
                    name: new_name,
                });
            }
        } else {
            painter.text(
                egui::pos2(text_x, name_y),
                egui::Align2::LEFT_CENTER,
                &name,
                name_font,
                crate::theme::text_primary(),
            );
        }

        if !is_conductor && !is_folder {
            // 听感圆点：亮 = 该轨当前发声（手动静音优先，独奏只隔离非独奏轨）。
            let muted = track_overrides.get(idx).is_some_and(|o| o.muted);
            let solo = track_overrides.get(idx).is_some_and(|o| o.solo);
            let audible = track_audible(muted, solo, any_solo);

            // 每轨电平表（L/R 双条、向上、dB 刻度；仅播放时非零）。
            let (meter_rect, dot_rect) = meter_and_dot_rects(row_rect);
            let (level, hold) = track_meters
                .get(idx)
                .copied()
                .unwrap_or(((0.0, 0.0), (0.0, 0.0)));
            crate::widgets::meter::compact_meter(painter, meter_rect, level, hold);

            no_drag_rects.push(dot_rect);
            let resp = crate::widgets::audibility::sound(
                ui,
                dot_rect,
                audible,
                egui::Id::unique(("track_audible", idx)),
            );
            crate::widgets::hint::hover(ui.ctx(), &resp, t!("hint.arrange.track_mute"));
            if resp.clicked() {
                super::ensure_audibility_undo_snapshot(ui, track_overrides);
                if let Some(ov) = track_overrides.get_mut(idx) {
                    ov.muted = !ov.muted;
                    audio_dirty = true;
                }
            }
            if resp.secondary_clicked() {
                super::ensure_audibility_undo_snapshot(ui, track_overrides);
                if yinhe_editor_core::document::solo_track_overrides(track_overrides, tracks, idx) {
                    audio_dirty = true;
                }
            }
        } else if is_conductor {
            // Conductor 行：主输出电平表（贴右缘，与普通轨同一套 compact_meter）。
            // 以前这里误用 Tempo 自动化表（lane_cursor_value），看起来像电平表但显示的是 BPM。
            let (meter_rect, _) = meter_and_dot_rects(row_rect);
            crate::widgets::meter::compact_meter(
                painter,
                meter_rect,
                master_meter.0,
                master_meter.1,
            );
        }
    } else {
        let font = compact_font(lh);
        painter.text(
            egui::pos2(text_x, badge_rect.center().y),
            egui::Align2::LEFT_CENTER,
            &track_num_text,
            font,
            crate::theme::text_primary(),
        );

        let name = ti.display_name();
        let name_font = compact_font(lh);
        if crate::widgets::track_rename::active(ui, idx) {
            let name_rect = egui::Rect::from_min_size(
                egui::pos2(text_x + 40.0, badge_rect.center().y - name_font.size * 0.75),
                egui::vec2(
                    (row_rect.max.x - text_x - 48.0).max(60.0),
                    name_font.size * 1.5,
                ),
            );
            if let Some(new_name) =
                crate::widgets::track_rename::show(ui, idx, name_rect, name_font.size)
            {
                actions.push(TrackAction::RenameTrack {
                    idx,
                    name: new_name,
                });
            }
        } else {
            painter.text(
                egui::pos2(text_x + 40.0, badge_rect.center().y),
                egui::Align2::LEFT_CENTER,
                &name,
                name_font,
                crate::theme::text_primary(),
            );
        }
    }
    (audio_dirty, actions)
}

/// 末尾「添加音轨」占位行：整行可点，点击打开新建音轨。
pub(super) fn draw_add_track_row(
    ui: &mut egui::Ui,
    painter: &egui::Painter,
    row_rect: egui::Rect,
    row: usize,
) {
    let color = crate::theme::stripe_bg();
    draw_row_background(ui, painter, row_rect, row, false, color);
    let add_id = egui::Id::unique("arr_add_track_row");
    let add_resp = ui.interact(row_rect, add_id, egui::Sense::click());
    crate::widgets::hint::hover(ui.ctx(), &add_resp, t!("hint.arrange.add_track"));
    crate::ui_kit::a11y::name_button(&add_resp, t!("hint.arrange.add_track"));
    let plus_center = egui::pos2(row_rect.min.x + 14.0, row_rect.center().y);
    let icon_color = if add_resp.hovered() {
        crate::theme::text_primary()
    } else {
        crate::theme::text_muted()
    };
    painter.text(
        plus_center,
        egui::Align2::CENTER_CENTER,
        ICON_ADD.codepoint,
        egui::FontId::new(crate::theme::ICON_FONT, ICON_ADD.font_family()),
        icon_color,
    );
    painter.text(
        egui::pos2(plus_center.x + 14.0, row_rect.center().y),
        egui::Align2::LEFT_CENTER,
        t!("hint.arrange.add_track"),
        egui::FontId::proportional(crate::theme::SMALL_FONT),
        icon_color,
    );
    if add_resp.clicked() {
        crate::dialogs::new_track::request_open(ui.ctx());
    }
}

/// 色带底部图标：文件夹折叠箭头 / 自动化 chevron / 无条件时的「+」。
#[allow(clippy::too_many_arguments)] // 行上下文透传
pub(super) fn draw_badge_icons(
    ui: &mut egui::Ui,
    painter: &egui::Painter,
    badge_rect: egui::Rect,
    lh: f32,
    idx: usize,
    color: [f32; 4],
    is_folder: bool,
    collapsed: bool,
    expanded: bool,
    has_any_lane: bool,
    family_hovered: bool,
    pointer_pos: Option<egui::Pos2>,
    no_drag_rects: &mut Vec<egui::Rect>,
    actions: &mut Vec<TrackAction>,
    arr_am_expanded: &mut [bool],
) {
    if is_folder {
        let icon = if collapsed {
            ICON_KEYBOARD_ARROW_RIGHT
        } else {
            ICON_KEYBOARD_ARROW_DOWN
        };
        let icon_color = hover::icon_contrast_color(color);
        // 文件夹图标放色带中上部，折叠箭头固定在底部（与普通轨 chevron 同位）。
        if lh >= 28.0 {
            painter.text(
                egui::pos2(badge_rect.center().x, badge_rect.center().y - 4.0),
                egui::Align2::CENTER_CENTER,
                egui_material_icons::icons::ICON_FOLDER_OPEN.codepoint,
                egui::FontId::new(
                    crate::theme::ICON_FONT_SM,
                    egui_material_icons::icons::ICON_FOLDER_OPEN.font_family(),
                ),
                icon_color,
            );
        }
        let toggle_rect = egui::Rect::from_center_size(
            egui::pos2(
                badge_rect.center().x,
                badge_rect.max.y - BADGE_ICON_BOTTOM_INSET,
            ),
            egui::vec2(12.0, lh.min(16.0)),
        );
        let resp = ui.interact(
            toggle_rect,
            egui::Id::unique(("folder_toggle", idx)),
            egui::Sense::click(),
        );
        no_drag_rects.push(toggle_rect);
        crate::widgets::hint::hover(ui.ctx(), &resp, t!("hint.arrange.folder_toggle"));
        painter.text(
            toggle_rect.center(),
            egui::Align2::CENTER_CENTER,
            icon.codepoint,
            egui::FontId::new(crate::theme::ICON_FONT, icon.font_family()),
            icon_color,
        );
        if resp.clicked() {
            actions.push(TrackAction::ToggleFolder { idx });
        }
    } else {
        // 未展开且完全没有任何自动化 → 直接在色带上给「+」，点击弹创建自动化菜单
        //（无需先展开）；否则照常显示展开/收起 chevron。
        let icon_color = hover::icon_contrast_color(color);
        if !expanded && !has_any_lane {
            // 无自动化未展开：色带同一图标位给无边框「+」，点击直接打开
            // 「添加自动化」窗口（设备维度）；仅悬浮显示。
            let plus_center = egui::pos2(
                badge_rect.center().x,
                badge_rect.max.y - BADGE_ICON_BOTTOM_INSET,
            );
            let plus_rect = egui::Rect::from_center_size(plus_center, egui::vec2(12.0, 16.0));
            if family_hovered && pointer_pos.is_some_and(|p| plus_rect.contains(p)) {
                crate::widgets::hint::set(ui.ctx(), t!("hint.arrange.add_automation"));
            }
            if family_hovered {
                no_drag_rects.push(plus_rect);
                if badge::badge_icon_button(
                    ui,
                    plus_center,
                    ICON_ADD.codepoint,
                    ICON_ADD.font_family(),
                    icon_color,
                    idx,
                ) {
                    actions.push(TrackAction::OpenAutomationPicker { idx });
                }
            }
        } else {
            let icon_rect = egui::Rect::from_center_size(
                egui::pos2(
                    badge_rect.center().x,
                    badge_rect.max.y - BADGE_ICON_BOTTOM_INSET,
                ),
                egui::vec2(12.0, lh.min(16.0)),
            );
            let chev_resp = ui.interact(
                icon_rect,
                egui::Id::unique(("am_chevron", idx)),
                egui::Sense::click(),
            );
            crate::widgets::hint::hover(ui.ctx(), &chev_resp, t!("hint.arrange.am_expand"));
            if family_hovered {
                no_drag_rects.push(icon_rect);
            }
            // 圆点淡出、箭头淡入；展开时向右箭头顺时针旋转 90°。
            let arrow_t = crate::ui_kit::animation::animate_f32(
                ui.ctx(),
                ui.scope_id().with(("am_chevron_visible", idx)),
                if family_hovered || expanded { 1.0 } else { 0.0 },
                crate::ui_kit::animation::duration::AR_EXPAND,
                true,
            );
            let angle = crate::ui_kit::animation::animate_f32(
                ui.ctx(),
                ui.scope_id().with(("am_chevron_angle", idx)),
                if expanded {
                    std::f32::consts::FRAC_PI_2
                } else {
                    0.0
                },
                crate::ui_kit::animation::duration::AR_EXPAND,
                true,
            );
            if arrow_t > 0.01 {
                let arrow_color = icon_color.gamma_multiply(arrow_t);
                let font = egui::FontId::new(
                    crate::theme::ICON_FONT,
                    ICON_KEYBOARD_ARROW_RIGHT.font_family(),
                );
                let galley = painter.layout_no_wrap(
                    ICON_KEYBOARD_ARROW_RIGHT.codepoint.to_string(),
                    font,
                    arrow_color,
                );
                let pos = egui::Align2::CENTER_CENTER
                    .anchor_size(icon_rect.center(), galley.size())
                    .min;
                painter.add(
                    egui::epaint::TextShape::new(pos, galley, arrow_color)
                        .with_angle_and_anchor(angle, egui::Align2::CENTER_CENTER),
                );
            }
            if has_any_lane && arrow_t < 0.99 {
                // Bitwig 风格占位：不显示 chevron 时用淡点提示该轨有自动化，随箭头淡入淡出。
                painter.circle_filled(
                    icon_rect.center(),
                    2.0,
                    icon_color.gamma_multiply(0.3 * (1.0 - arrow_t)),
                );
            }
            if chev_resp.clicked()
                && let Some(e) = arr_am_expanded.get_mut(idx)
            {
                *e = !*e;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn track_meter_and_mute_dot_do_not_overlap() {
        let row = egui::Rect::from_min_max(egui::pos2(100.0, 50.0), egui::pos2(300.0, 90.0));
        let (meter, dot) = meter_and_dot_rects(row);
        assert!(
            dot.max.x + 2.0 <= meter.min.x + 0.01,
            "静音圆点应在电平表左侧并留 2px 间隙：dot={dot:?}, meter={meter:?}"
        );
        assert!(!meter.intersects(dot), "电平表与静音灯不得重合");
    }

    #[test]
    fn track_audible_prefers_mute_and_isolates_non_solo() {
        assert!(track_audible(false, false, false));
        assert!(!track_audible(true, false, false));
        assert!(track_audible(false, true, true));
        assert!(!track_audible(true, true, true), "静音优先于独奏");
        assert!(!track_audible(false, false, true), "独奏隔离非独奏轨");
    }

    /// 独奏期间点击被独奏轨的听感圆点：手动静音立即生效，图标/音符掩码/控制
    /// 掩码一致（不会出现音符继续响、灯不变但控制被旁通）。
    #[test]
    fn solo_track_mute_click_keeps_icon_and_masks_consistent() {
        use egui_material_icons::icons::{ICON_VOLUME_OFF, ICON_VOLUME_UP};
        use std::sync::Arc;
        use yinhe_core::TrackData;
        use yinhe_editor_core::document::TrackOverride;

        struct State {
            overrides: Vec<TrackOverride>,
            tracks: Vec<Arc<TrackData>>,
            dirty: bool,
        }
        let track = Arc::new(TrackData::new(0, 0));
        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_size(egui::vec2(340.0, 60.0))
            .build_ui_state(
                |ui, st: &mut State| {
                    let row =
                        egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(340.0, 48.0));
                    let painter = ui.painter().clone();
                    let ti = yinhe_core::TrackInfo {
                        index: 0,
                        name: "Solo".into(),
                        note_count: 1,
                        event_count: 1,
                        port: 0,
                        channel: 0,
                    };
                    let any_solo = st.overrides.iter().any(|o| o.solo);
                    let (dirty, _) = draw_track_row(
                        ui,
                        &painter,
                        row,
                        row,
                        48.0,
                        0,
                        &ti,
                        &st.tracks,
                        false,
                        false,
                        true,
                        &mut st.overrides,
                        &[],
                        &((0.0, 0.0), (0.0, 0.0)),
                        &mut Vec::new(),
                        true,
                        any_solo,
                    );
                    st.dirty |= dirty;
                },
                State {
                    overrides: vec![TrackOverride {
                        muted: false,
                        solo: true,
                    }],
                    tracks: vec![track],
                    dirty: false,
                },
            );
        h.run();
        let row = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(340.0, 48.0));
        let (_, dot) = meter_and_dot_rects(row);
        let has_glyph = |h: &egui_kittest::Harness<'_, State>, glyph: &str| {
            h.output().shapes.iter().any(|s| match &s.shape {
                egui::Shape::Text(t) => t.galley.text() == glyph,
                _ => false,
            })
        };
        assert!(
            has_glyph(&h, ICON_VOLUME_UP.codepoint.to_string().as_str()),
            "独奏轨初始应为可听图标"
        );
        crate::test_support::click_at(&mut h, dot.center());
        assert!(h.state().overrides[0].muted, "左键点击应写入手动静音");
        assert!(h.state().overrides[0].solo, "左键不覆写独奏标记");
        assert!(h.state().dirty, "静音变化应标记音频失效");
        assert!(
            has_glyph(&h, ICON_VOLUME_OFF.codepoint.to_string().as_str()),
            "静音优先后独奏轨图标应立即熄灭"
        );
        // 与 Document 掩码一致：音符和控制都被静音旁通。
        let mut doc = yinhe_editor_core::Document::empty();
        doc.edit.track_overrides[1].solo = true;
        doc.edit.track_overrides[1].muted = true;
        assert!(doc.compute_note_skip_mask()[1]);
        assert!(doc.compute_control_skip_mask()[1]);
    }

    /// 空轨名只在 AR 行显示层回退 `Track N`，且详情/紧凑两种行高都生效，
    /// 不得把回退名写回模型（导出 MIDI 时仍保持空名）。
    #[test]
    fn empty_track_name_paints_display_fallback_without_writing_data() {
        use std::sync::Arc;
        use yinhe_core::TrackData;
        use yinhe_editor_core::document::TrackOverride;

        struct State {
            overrides: Vec<TrackOverride>,
            tracks: Vec<Arc<TrackData>>,
        }

        let run = |show_details: bool| -> (Vec<String>, String) {
            let mut track = TrackData::new(0, 0);
            track.name.clear();
            let mut h = egui_kittest::Harness::builder()
                .allow_missing_glyphs()
                .with_size(egui::vec2(340.0, 60.0))
                .build_ui_state(
                    |ui, st: &mut State| {
                        let row = egui::Rect::from_min_size(
                            egui::pos2(0.0, 0.0),
                            egui::vec2(340.0, 48.0),
                        );
                        let painter = ui.painter().clone();
                        let ti = yinhe_core::TrackInfo {
                            index: 1,
                            name: st.tracks[0].name.clone(),
                            note_count: 0,
                            event_count: 0,
                            port: 0,
                            channel: 0,
                        };
                        let _ = draw_track_row(
                            ui,
                            &painter,
                            row,
                            row,
                            48.0,
                            0,
                            &ti,
                            &st.tracks,
                            false,
                            false,
                            show_details,
                            &mut st.overrides,
                            &[],
                            &((0.0, 0.0), (0.0, 0.0)),
                            &mut Vec::new(),
                            true,
                            false,
                        );
                    },
                    State {
                        overrides: vec![TrackOverride::default()],
                        tracks: vec![Arc::new(track)],
                    },
                );
            h.run();
            let texts = h
                .output()
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) => Some(t.galley.text().to_string()),
                    _ => None,
                })
                .collect();
            (texts, h.state().tracks[0].name.clone())
        };

        for show_details in [true, false] {
            let (texts, stored) = run(show_details);
            assert!(
                texts.iter().any(|t| t == "Track 1"),
                "空轨名应显示 Track 1（show_details={show_details}），实际文本 {texts:?}"
            );
            assert!(
                stored.is_empty(),
                "显示回退不得写回 TrackData.name（show_details={show_details}）"
            );
        }
    }
}
