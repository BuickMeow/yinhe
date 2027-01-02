//! 顶部操作栏：左侧常驻 PR 工具岛 + AR/PR 双量化岛，右侧承接用户在图钉菜单中
//! 钉住的菜单动作（统一 `TopBarLayout`，按来源菜单分岛显示）。
//!
//! 没有任何钉住动作且没有活动文档时整栏不创建面板；有活动文档时左侧工具/量化
//! 常驻，主区域上沿仍由面板高度统一扣减。

use eframe::egui;
use rust_i18n::t;
use yinhe_editor_core::audio_settings::TopBarIsland;

pub use super::menu_actions::{
    ActionBarContext, ActionBarResponse, EDIT_GROUPS, FILE_GROUPS, FileAction, OPERATION_GROUPS,
};
use super::menu_actions::{PlayActions, PlayMenuAction};
#[cfg(target_os = "macos")]
pub(crate) use super::recent_files::recent_display_name;
pub use crate::widgets::action_menu::PopupRow;
use crate::widgets::action_menu::pinned_action_button;

#[cfg(test)]
#[path = "action_bar_tests.rs"]
mod tests;

/// 岛内图标间距（与播放栏岛内按钮间距一致）。
const ISLAND_BTN_GAP: f32 = 2.0;
/// 岛内按钮上下/左右内边距：(36 - 32) / 2。
const ISLAND_BTN_PAD: f32 = (crate::theme::PLAYBACK_ISLAND_H - crate::theme::ICON_BTN_SIZE) * 0.5;

/// 是否存在任何会渲染出来的钉住动作（按当前工作区能力过滤录音项）。
pub(crate) fn has_any_pinned(settings: &crate::audio_settings::AudioSettings) -> bool {
    super::top_bar_registry::has_any_pinned(settings)
}

/// pinned 动作岛宽度：count 个 32px 按钮 + 2px 间距 + 四周 2px 内边距。
fn pinned_island_width(count: usize) -> f32 {
    if count == 0 {
        return 0.0;
    }
    count as f32 * crate::theme::ICON_BTN_SIZE
        + (count as f32 - 1.0) * ISLAND_BTN_GAP
        + ISLAND_BTN_PAD * 2.0
}

/// 播放栏同款岛容器：island_bg 填充 + 6px 圆角，无描边。
fn island<R>(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Frame::new()
        .fill(crate::theme::island_bg())
        .corner_radius(egui::CornerRadius::same(crate::theme::ISLAND_RADIUS as u8))
        .inner_margin(egui::Margin::same(ISLAND_BTN_PAD as i8))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.x = ISLAND_BTN_GAP;
            add_contents(ui)
        })
        .inner
}

/// 在下一个岛前补岛间距；首座岛不补。
fn gap_before(ui: &mut egui::Ui, placed: &mut bool) {
    if *placed {
        ui.add_space(crate::theme::ISLAND_GAP);
    }
    *placed = true;
}

/// 快捷操作栏（仅顶部右侧图钉动作，无工具状态）；测试辅助入口。
#[cfg(test)]
pub fn show(ui: &mut egui::Ui, ctx: &mut ActionBarContext<'_>) -> ActionBarResponse {
    show_with_top(ui, ctx, None)
}

/// 顶部操作栏：左侧常驻 PR 工具岛 + AR/PR 双量化岛，右侧承接菜单图钉快捷动作。
pub fn show_with_top(
    ui: &mut egui::Ui,
    ctx: &mut ActionBarContext<'_>,
    top_state: Option<&super::top_toolbar::TopToolbarState>,
) -> ActionBarResponse {
    let has_pins = has_any_pinned(ctx.settings);
    if !has_pins && top_state.is_none() {
        crate::widgets::selection_actions::set_grid_preview_hover(ui.ctx(), false);
        return ActionBarResponse::default();
    }
    let mut top_response = super::top_toolbar::TopToolbarResponse::default();

    let has_active = ctx.doc.is_some();
    let selection_available = ctx.selection_available;
    let customizing = ctx.settings.ui_session.show_top_bar_customize;

    let play_btn_actions_all: [PlayMenuAction; 8] = [
        PlayMenuAction::PlayPause {
            playing: ctx
                .doc
                .map(|d| d.edit.playback.is_playing())
                .unwrap_or(false),
        },
        PlayMenuAction::Stop,
        PlayMenuAction::Record {
            recording: ctx.is_recording,
        },
        PlayMenuAction::StepInput {
            active: ctx.step_input,
        },
        PlayMenuAction::TapTempo,
        PlayMenuAction::AutomationWrite {
            enabled: ctx.settings.automation_write,
        },
        PlayMenuAction::Loop {
            enabled: ctx
                .doc
                .map(|d| d.edit.playback.loop_enabled())
                .unwrap_or(false),
        },
        PlayMenuAction::LoopSelection,
    ];

    // 按统一布局解析出可见动作，并按来源岛分组（同岛连续）。
    let visible = super::top_bar_registry::visible_items(ctx.settings, &play_btn_actions_all);
    let mut groups: Vec<(TopBarIsland, Vec<super::top_bar_registry::TopBarAction>)> = Vec::new();
    for (island, action) in visible {
        if let Some((last_island, items)) = groups.last_mut()
            && *last_island == island
        {
            items.push(action);
        } else {
            groups.push((island, vec![action]));
        }
    }
    let mut play_actions = PlayActions::default();
    let mut pending_file_action = None;
    let mut pending_edit_action = None;
    let mut pending_insert_action = None;
    let mut pending_play = None;

    let mut hovered_hint: Option<String> = None;
    let mut bar_rect = egui::Rect::NOTHING;
    let mut customize_top_bar = false;
    let mut bar_control_hovered = false;
    let drag_key = egui::Id::unique("top_bar_item_drag");
    let modal_hover = if customizing {
        super::top_bar_customize::hovered_item(ui.ctx(), false)
    } else {
        None
    };

    let panel = egui::Panel::top("action_bar")
        .show_separator_line(false)
        // 固定高度：首帧字体度量/控件高度未稳定时，若按内容自适应会让面板高度
        // 在两帧间跳动（内容区忽高忽低，wgpu 纹理边缘露出一条黑边）。
        .exact_size(crate::theme::ACTION_BAR_H)
        .frame(egui::Frame {
            fill: crate::theme::workspace_bg(),
            inner_margin: egui::Margin {
                left: crate::theme::WINDOW_EDGE_PAD as i8,
                right: crate::theme::WINDOW_EDGE_PAD as i8,
                top: 0,
                bottom: (crate::theme::WINDOW_EDGE_PAD * 0.5) as i8,
            },
            stroke: egui::Stroke::NONE,
            ..Default::default()
        })
        .show(ui, |ui| {
            ui.spacing_mut().interact_size.y = 32.0;

            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                // 整行间距显式管理：岛内 2px，岛间 4px，外层不再叠 item_spacing。
                ui.spacing_mut().item_spacing.x = 0.0;
                let avail = ui.available_width();

                // 左侧：工具岛 + AR/PR 双量化岛。
                let mut left_used = 0.0f32;
                if let Some(state) = top_state {
                    top_response = super::top_toolbar::show(ui, state, !customizing);
                    bar_control_hovered = top_response.hovered_control;
                    if customizing {
                        top_response = super::top_toolbar::TopToolbarResponse::default();
                    }
                    left_used = super::top_toolbar::width(ui);
                }

                let max_right = (avail
                    - left_used
                    - if left_used > 0.0 {
                        crate::theme::ISLAND_GAP
                    } else {
                        0.0
                    })
                .max(0.0);
                let groups_width =
                    |groups: &[(TopBarIsland, Vec<super::top_bar_registry::TopBarAction>)]| {
                        let mut w: f32 = groups
                            .iter()
                            .filter(|(_, items)| !items.is_empty())
                            .map(|(_, items)| pinned_island_width(items.len()))
                            .sum();
                        let nonempty = groups.iter().filter(|(_, items)| !items.is_empty()).count();
                        if nonempty > 1 {
                            w += crate::theme::ISLAND_GAP * (nonempty - 1) as f32;
                        }
                        w
                    };
                let full_w = groups_width(&groups);
                let more_w = pinned_island_width(1);
                let (fit_groups, overflow_actions, total_w) = if full_w <= max_right {
                    (groups.clone(), Vec::new(), full_w)
                } else {
                    let mut fit = groups.clone();
                    let mut hidden: Vec<super::top_bar_registry::TopBarAction> = Vec::new();
                    loop {
                        let visible_w = groups_width(&fit);
                        let total = if hidden.is_empty() {
                            visible_w
                        } else if fit.iter().all(|(_, items)| items.is_empty()) {
                            more_w
                        } else {
                            visible_w + crate::theme::ISLAND_GAP + more_w
                        };
                        if total <= max_right || fit.iter().all(|(_, items)| items.is_empty()) {
                            let used = if more_w > max_right && fit.is_empty() {
                                0.0
                            } else {
                                total
                            };
                            hidden.reverse();
                            break (fit, hidden, used);
                        }
                        if let Some((_, items)) =
                            fit.iter_mut().rev().find(|(_, items)| !items.is_empty())
                            && let Some(action) = items.pop()
                        {
                            hidden.push(action);
                        }
                        fit.retain(|(_, items)| !items.is_empty());
                    }
                };
                if total_w > 0.0 {
                    let min_gap = if left_used > 0.0 {
                        crate::theme::ISLAND_GAP
                    } else {
                        0.0
                    };
                    let space = if left_used > 0.0 {
                        (avail - left_used - total_w).max(min_gap)
                    } else {
                        (avail - total_w).max(0.0)
                    };
                    ui.add_space(space);
                }

                let mut placed = false;
                let mut grid_hovered = false;
                let mut pending_top_action = None;
                let mut bar_hover_id: Option<String> = None;
                let mut remove_after: Option<String> = None;
                let mut item_rects: Vec<(String, TopBarIsland, egui::Rect)> = Vec::new();
                for (island_kind, items) in &fit_groups {
                    gap_before(ui, &mut placed);
                    island(ui, |ui| {
                        for &action in items {
                            let id = action.top_bar_id();
                            let loading =
                                matches!(action, super::top_bar_registry::TopBarAction::File(_))
                                    && ctx.file_loader.is_loading();
                            let highlighted = modal_hover.as_deref() == Some(id);
                            let resp = pinned_action_button(
                                ui,
                                "pinned_top",
                                action,
                                has_active,
                                selection_available,
                                loading,
                                &mut hovered_hint,
                                &mut pending_top_action,
                                highlighted,
                                !customizing,
                            );
                            if resp.contains_pointer() {
                                bar_control_hovered = true;
                            }
                            if resp.hovered() {
                                bar_hover_id = Some(id.to_string());
                            }
                            if resp.secondary_clicked() {
                                remove_after = Some(id.to_string());
                            }
                            if action.action_id() == yinhe_editor_core::shortcuts::ACTION_GRID_SPLIT
                                && resp.hovered()
                            {
                                grid_hovered = true;
                            }
                            item_rects.push((id.to_string(), *island_kind, resp.rect));
                        }
                    });
                }
                if !overflow_actions.is_empty() {
                    gap_before(ui, &mut placed);
                    island(ui, |ui| {
                        let more_resp = ui
                            .push_id("pinned_top_more", |ui| {
                                crate::widgets::flat::flat_button_filled_ghost(
                                    ui,
                                    egui_material_icons::icons::ICON_MORE_HORIZ
                                        .rich_text()
                                        .size(crate::theme::PLAYBACK_ICON_FONT)
                                        .color(crate::theme::status_bar_text()),
                                    egui::vec2(
                                        crate::theme::ICON_BTN_SIZE,
                                        crate::theme::ICON_BTN_SIZE,
                                    ),
                                    None,
                                    true,
                                )
                            })
                            .inner;
                        if more_resp.contains_pointer() {
                            bar_control_hovered = true;
                        }
                        crate::ui_kit::a11y::name_button(&more_resp, t!("hint.top_bar.more"));
                        crate::widgets::hint::hover(ui.ctx(), &more_resp, t!("hint.top_bar.more"));
                        crate::widgets::corner_triangle::paint(
                            ui.painter(),
                            more_resp.rect,
                            crate::theme::status_bar_text(),
                        );
                        let popup_w = crate::ui_kit::popup::clamp_width(
                            ui.ctx(),
                            crate::scaling::scaled_font(ui.ctx(), 220.0),
                        );
                        egui::Popup::from_toggle_button_response(&more_resp)
                            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                            .width(popup_w)
                            .show(|ui| {
                                crate::ui_kit::popup::fit_width(ui, popup_w);
                                ui.horizontal_wrapped(|ui| {
                                    for &action in &overflow_actions {
                                        let loading = matches!(
                                            action,
                                            super::top_bar_registry::TopBarAction::File(_)
                                        ) && ctx.file_loader.is_loading();
                                        let highlighted =
                                            modal_hover.as_deref() == Some(action.top_bar_id());
                                        let _ = pinned_action_button(
                                            ui,
                                            "pinned_overflow",
                                            action,
                                            has_active,
                                            selection_available,
                                            loading,
                                            &mut hovered_hint,
                                            &mut pending_top_action,
                                            highlighted,
                                            !customizing,
                                        );
                                    }
                                });
                            });
                    });
                }
                if let Some(id) = remove_after {
                    ctx.settings.top_bar.remove(&id);
                    if !customizing {
                        ctx.settings.save();
                    }
                }
                if customizing {
                    let pointer = ui.input(|i| i.pointer.clone());
                    let mut drag_id: Option<String> = ui
                        .data_mut(|d| d.get_temp::<Option<String>>(drag_key))
                        .unwrap_or(None);
                    if pointer.primary_pressed()
                        && let Some(pos) = pointer.press_origin().or(pointer.hover_pos())
                        && let Some((id, _, _)) =
                            item_rects.iter().find(|(_, _, rect)| rect.contains(pos))
                    {
                        drag_id = Some(id.clone());
                    }
                    if pointer.primary_down() && drag_id.is_some() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                    }
                    if pointer.primary_released()
                        && let Some(id) = drag_id.take()
                        && let Some(pos) = pointer.hover_pos()
                        && let Some((target, island, rect)) =
                            item_rects.iter().find(|(_, _, rect)| rect.contains(pos))
                        && target != &id
                        && TopBarIsland::of_id(&id) == Some(*island)
                    {
                        let mut items = ctx.settings.top_bar.items.clone();
                        if let Some(from) = items.iter().position(|x| *x == id)
                            && let Some(mut target_pos) =
                                items.iter().position(|x| x.as_str() == target.as_str())
                        {
                            let item = items.remove(from);
                            if from < target_pos {
                                target_pos -= 1;
                            }
                            let insert_at = if pos.x > rect.center().x {
                                target_pos + 1
                            } else {
                                target_pos
                            };
                            items.insert(insert_at.min(items.len()), item);
                            ctx.settings.top_bar.items = items;
                        }
                        ui.ctx().request_repaint();
                    }
                    ui.data_mut(|d| d.insert_temp(drag_key, drag_id));
                }
                if customizing {
                    super::top_bar_customize::set_hovered_from_bar(ui.ctx(), bar_hover_id);
                }
                crate::widgets::selection_actions::set_grid_preview_hover(ui.ctx(), grid_hovered);
                if !customizing && let Some(action) = pending_top_action {
                    match action {
                        super::top_bar_registry::TopBarAction::File(a) => {
                            pending_file_action = Some(a)
                        }
                        super::top_bar_registry::TopBarAction::Edit(a) => {
                            pending_edit_action = Some(a)
                        }
                        super::top_bar_registry::TopBarAction::Insert(a) => {
                            pending_insert_action = Some(a)
                        }
                        super::top_bar_registry::TopBarAction::Play(a) => pending_play = Some(a),
                    }
                }
            });
            bar_rect = ui.max_rect();
            // 右键空白打开自定义：不能用 egui_wants_pointer_input（面板区域位于
            // root UI 可用区之外，它恒为 true），改用本帧交互快照判断指针是否
            // 悬停在某个控件上；按钮自身的右键仍由 secondary_clicked 处理。
            if !customizing
                && !bar_control_hovered
                && ui.input(|i| i.pointer.button_clicked(egui::PointerButton::Secondary))
                && let Some(pos) = ui.input(|i| i.pointer.interact_pos())
                && bar_rect.contains(pos)
            {
                customize_top_bar = true;
            }

            const DOUBLE_CLICK_MS: f64 = 400.0;
            let dbl_id = ui.scope_id().with("action_bar_dbl_click");
            if ui.input(|i| i.pointer.button_clicked(egui::PointerButton::Primary))
                && let Some(pos) = ui.input(|i| i.pointer.interact_pos())
            {
                let bar_rect = ui.max_rect();
                let in_bar = bar_rect.contains(pos);
                let clicked_blank = ui.ctx().interaction_snapshot(|w| w.clicked.is_none());
                if in_bar && clicked_blank && !customizing {
                    let now = ui.input(|i| i.time);
                    let last_click: f64 = ui.data_mut(|d| d.get_persisted(dbl_id)).unwrap_or(0.0);
                    if now - last_click < DOUBLE_CLICK_MS / 1000.0 {
                        let maximized = ui.input(|i| i.viewport().maximized.unwrap_or(false));
                        ui.ctx()
                            .send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
                        ui.data_mut(|d| d.insert_persisted(dbl_id, 0.0));
                    } else {
                        ui.data_mut(|d| d.insert_persisted(dbl_id, now));
                    }
                }
            }

            let bar_rect = ui.max_rect();
            let drag_id = ui.scope_id().with("tb_drag_started");
            let blank_id = ui.scope_id().with("tb_drag_blank");
            let mut drag_started: bool = ui.data_mut(|d| d.get_temp(drag_id)).unwrap_or(false);

            if ui.input(|i| i.pointer.button_pressed(egui::PointerButton::Primary))
                && let Some(pos) = ui.input(|i| i.pointer.press_origin())
            {
                let in_bar = bar_rect.contains(pos);
                let pressed_blank = in_bar && !customizing && !ui.ctx().egui_wants_pointer_input();
                ui.data_mut(|d| d.insert_temp(blank_id, pressed_blank));
            }

            if ui.input(|i| i.pointer.primary_down()) {
                if !drag_started && ui.data_mut(|d| d.get_temp(blank_id)).unwrap_or(false) {
                    let moved_past_click_dist = ui.input(|i| {
                        let (hover, origin) = (i.pointer.hover_pos(), i.pointer.press_origin());
                        hover.is_some_and(|p| {
                            origin.is_some_and(|o| {
                                p.distance(o) >= egui::InputOptions::default().max_click_dist
                            })
                        })
                    });
                    if moved_past_click_dist {
                        drag_started = true;
                        ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
                    }
                }
            } else {
                drag_started = false;
                ui.data_mut(|d| d.insert_temp(blank_id, false));
            }

            ui.data_mut(|d| d.insert_temp(drag_id, drag_started));
        });

    // ── 悬停讲解行：控件提示 > 快捷操作栏空白 > 面板（内边距）──
    let pointer_pos = ui.input(|i| i.pointer.hover_pos());
    if let Some(hint) = hovered_hint {
        crate::widgets::hint::set(ui.ctx(), hint);
    } else if pointer_pos.is_some_and(|p| bar_rect.contains(p)) {
        crate::widgets::hint::set_region(ui.ctx(), t!("hint.action_blank"));
    } else if pointer_pos.is_some_and(|p| panel.response.rect.contains(p)) {
        crate::widgets::hint::set_region(ui.ctx(), t!("hint.panel.action_bar"));
    }

    if let Some(action) = pending_play {
        match action {
            PlayMenuAction::PlayPause { playing } => {
                if playing {
                    play_actions.pause_return = true;
                } else {
                    play_actions.toggle_play = true;
                }
            }
            PlayMenuAction::Stop => play_actions.stop_play = true,
            PlayMenuAction::Record { .. } => play_actions.record = true,
            PlayMenuAction::StepInput { .. } => play_actions.step = true,
            PlayMenuAction::TapTempo => play_actions.tap_tempo = true,
            PlayMenuAction::AutomationWrite { enabled } => {
                play_actions.set_automation_write = Some(!enabled);
            }
            PlayMenuAction::Loop { enabled } => {
                play_actions.set_loop = Some(!enabled);
            }
            PlayMenuAction::LoopSelection => play_actions.loop_selection = true,
        }
    }

    // 「写入自动化」开关：直接落 settings（无需经 response 往返）。
    if let Some(enabled) = play_actions.set_automation_write {
        ctx.settings.automation_write = enabled;
        ctx.settings.save();
    }

    ActionBarResponse {
        toggle_play: play_actions.toggle_play,
        pause_return: play_actions.pause_return,
        stop_play: play_actions.stop_play,
        record_toggle: play_actions.record,
        step_toggle: play_actions.step,
        tap_tempo: play_actions.tap_tempo,
        set_orientation: None,
        set_profile: None,
        set_automation_panels: None,
        set_edit_hud_visible: None,
        set_edit_hud_resting: None,
        set_loop: play_actions.set_loop,
        loop_selection: play_actions.loop_selection,
        pending_file_action,
        pending_edit_action,
        pending_insert_action,
        pending_open_path: None,
        customize_top_bar,
        customize_panels: false,
        set_tool: top_response.set_tool,
        set_quantize_arrange: top_response.set_quantize_arrange,
        set_quantize_arrange_last: top_response.set_quantize_arrange_last,
        set_quantize_pianoroll: top_response.set_quantize_pianoroll,
        set_quantize_pianoroll_last: top_response.set_quantize_pianoroll_last,
    }
}
