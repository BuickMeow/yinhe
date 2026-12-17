use eframe::egui;
use rust_i18n::t;

use yinhe_editor_core::profile::Cap;

use crate::widgets::action_menu::pinned_action_buttons;

use super::insert_actions::InsertAction;
pub use super::menu_actions::{
    ActionBarContext, ActionBarResponse, EditAction, FileAction, OPERATION_ACTIONS,
};
#[cfg(any(target_os = "macos", test))]
pub use super::menu_actions::{EDIT_GROUPS, FILE_GROUPS, OPERATION_GROUPS};
use super::menu_actions::{PlayActions, PlayMenuAction};
#[cfg(target_os = "macos")]
pub(crate) use super::recent_files::recent_display_name;
#[cfg(target_os = "macos")]
pub use crate::widgets::action_menu::PopupRow;

#[cfg(test)]
#[path = "action_bar_tests.rs"]
mod tests;

/// 岛内图标间距（与播放栏岛内按钮间距一致）。
const ISLAND_BTN_GAP: f32 = 2.0;
/// 岛内按钮上下/左右内边距：(36 - 32) / 2。
const ISLAND_BTN_PAD: f32 = (crate::theme::PLAYBACK_ISLAND_H - crate::theme::ICON_BTN_SIZE) * 0.5;

/// 统计 pinned 数组里实际会渲染的按钮数（超出动作表的尾项忽略）。
fn count_pinned(pins: &[bool], actions_len: usize) -> usize {
    pins.iter().take(actions_len).filter(|p| **p).count()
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

/// 快捷操作栏（原走带栏）：只承载用户 pinned 的菜单快捷动作、选区动作组与
/// PR/AR 拖动模式选择器。全局菜单按钮已迁到标题栏左侧（`chrome::title_bar::menus`）。
///
/// 视觉与播放栏一致：内容按功能分组为岛（island_bg + 6px 圆角、36px 高、无描边），
/// 整组贴右缘排列。
pub fn show(ui: &mut egui::Ui, ctx: &mut ActionBarContext<'_>) -> ActionBarResponse {
    let has_active = ctx.doc.is_some();
    let selection_available = ctx.selection_available;

    let mut play_actions = PlayActions::default();
    let mut pending_file_action = None;
    let mut pending_edit_action = None;
    let mut pending_insert_action = None;
    let mut selection_action = None;

    let mut hovered_hint: Option<String> = None;
    let mut bar_rect = egui::Rect::NOTHING;

    let panel = egui::Panel::top("action_bar")
        .show_separator_line(false)
        // 固定高度：首帧字体度量/控件高度未稳定时，若按内容自适应会让面板高度
        // 在两帧间跳动（内容区忽高忽低，wgpu 纹理边缘露出一条黑边）。
        .exact_size(crate::theme::ACTION_BAR_H)
        .frame(egui::Frame {
            fill: crate::theme::workspace_bg(),
            inner_margin: egui::Margin {
                left: 8,
                right: 8,
                top: 0,
                bottom: 8,
            },
            stroke: egui::Stroke::NONE,
            ..Default::default()
        })
        .show(ui, |ui| {
            ui.spacing_mut().interact_size.y = 32.0;

            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                // 整行间距显式管理：岛内 2px，岛间 4px（与播放栏一致），外层不再叠 item_spacing。
                ui.spacing_mut().item_spacing.x = 0.0;

                // 录音 / 写入自动化是 DAW 工作区独占（黑乐谱不提供）。
                let show_recording = ctx.settings.profile.has(Cap::Recording);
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
                let play_btn_pins_all = [
                    ctx.settings.pinned_play_pause,
                    ctx.settings.pinned_stop,
                    ctx.settings.pinned_record,
                    ctx.settings.pinned_step_input,
                    ctx.settings.pinned_tap_tempo,
                    ctx.settings.pinned_automation_write,
                    ctx.settings.pinned_loop,
                    ctx.settings.pinned_loop_selection,
                ];
                let (play_btn_actions, play_btn_pins): (Vec<_>, Vec<_>) = play_btn_actions_all
                    .into_iter()
                    .zip(play_btn_pins_all)
                    .filter(|(a, _)| show_recording || !a.recording_only())
                    .collect();

                let pinned_count =
                    count_pinned(&ctx.settings.pinned_file_actions, FileAction::ALL.len())
                        + count_pinned(&ctx.settings.pinned_edit_actions, EditAction::ALL.len())
                        + count_pinned(
                            &ctx.settings.pinned_operation_actions,
                            OPERATION_ACTIONS.len(),
                        )
                        + count_pinned(
                            &ctx.settings.pinned_insert_actions,
                            InsertAction::ALL.len(),
                        )
                        + play_btn_pins.iter().filter(|p| **p).count();

                // 岛组整体贴右对齐：先量出所有岛宽与岛间距，再垫左侧空白。
                let mut total_w = 0.0;
                let mut island_count = 0usize;
                if pinned_count > 0 {
                    total_w += pinned_island_width(pinned_count);
                    island_count += 1;
                }
                if has_active {
                    total_w += crate::widgets::selection_actions::transport_buttons_width();
                    total_w += crate::widgets::selection_actions::drag_mode_selector_width(
                        ctx.pianoroll_active,
                    );
                    island_count += 2;
                }
                if island_count > 1 {
                    total_w += crate::theme::ISLAND_GAP * (island_count - 1) as f32;
                }
                if total_w > 0.0 {
                    let avail = ui.available_width();
                    ui.add_space((avail - total_w).max(0.0));
                }

                let mut pending_play: Option<PlayMenuAction> = None;
                if pinned_count > 0 {
                    island(ui, |ui| {
                        pinned_action_buttons(
                            ui,
                            "pinned_file",
                            &FileAction::ALL,
                            &ctx.settings.pinned_file_actions,
                            has_active,
                            false,
                            ctx.file_loader.is_loading(),
                            &mut hovered_hint,
                            &mut pending_file_action,
                        );

                        pinned_action_buttons(
                            ui,
                            "pinned_edit",
                            &EditAction::ALL,
                            &ctx.settings.pinned_edit_actions,
                            has_active,
                            selection_available,
                            false,
                            &mut hovered_hint,
                            &mut pending_edit_action,
                        );

                        pinned_action_buttons(
                            ui,
                            "pinned_operation",
                            &OPERATION_ACTIONS,
                            &ctx.settings.pinned_operation_actions,
                            has_active,
                            selection_available,
                            false,
                            &mut hovered_hint,
                            &mut pending_edit_action,
                        );

                        pinned_action_buttons(
                            ui,
                            "pinned_insert",
                            &InsertAction::ALL,
                            &ctx.settings.pinned_insert_actions,
                            has_active,
                            false,
                            false,
                            &mut hovered_hint,
                            &mut pending_insert_action,
                        );

                        pinned_action_buttons(
                            ui,
                            "pinned_play",
                            &play_btn_actions,
                            &play_btn_pins,
                            has_active,
                            false,
                            false,
                            &mut hovered_hint,
                            &mut pending_play,
                        );
                    });
                    if has_active {
                        ui.add_space(crate::theme::ISLAND_GAP);
                    }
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

                // ── 工具区已迁移到左侧工具栏（见 chrome::pr_toolbar）──

                // ── 选择动作组 + PR 三联拖动模式选择器（各自一座岛，与播放栏同款）──
                // （时间码已迁到底部播放栏，见 `chrome::playback_bar`）
                if has_active {
                    if let Some(action) = crate::widgets::selection_actions::show_transport_buttons(
                        ui,
                        ctx.selection_available,
                        &mut hovered_hint,
                    ) {
                        selection_action = Some(action);
                    }
                    ui.add_space(crate::theme::ISLAND_GAP);
                    crate::widgets::selection_actions::show_drag_mode_selector(
                        ui,
                        ctx.pianoroll_active,
                    );
                }
            });
            bar_rect = ui.max_rect();

            const DOUBLE_CLICK_MS: f64 = 400.0;
            let dbl_id = ui.scope_id().with("action_bar_dbl_click");
            if ui.input(|i| i.pointer.button_clicked(egui::PointerButton::Primary))
                && let Some(pos) = ui.input(|i| i.pointer.interact_pos())
            {
                let bar_rect = ui.max_rect();
                let in_bar = bar_rect.contains(pos);
                let clicked_blank = ui.ctx().interaction_snapshot(|w| w.clicked.is_none());
                if in_bar && clicked_blank {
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
                let pressed_blank = in_bar && !ui.ctx().egui_wants_pointer_input();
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
        crate::widgets::hint::set(ui.ctx(), t!("hint.action_blank"));
    } else if pointer_pos.is_some_and(|p| panel.response.rect.contains(p)) {
        crate::widgets::hint::set_region(ui.ctx(), t!("hint.panel.action_bar"));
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
        set_loop: play_actions.set_loop,
        loop_selection: play_actions.loop_selection,
        selection_action,
        pending_file_action,
        pending_edit_action,
        pending_insert_action,
        pending_open_path: None,
    }
}
