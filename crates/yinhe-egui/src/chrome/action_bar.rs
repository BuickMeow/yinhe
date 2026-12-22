//! 顶部快捷操作栏：只承载用户在图钉菜单中钉住的菜单动作。
//!
//! 按来源菜单（文件/编辑/操作/插入/播放）分岛显示，与播放栏同为
//! island_bg + 6px 圆角、36px 高的岛；整组贴右排列。没有任何钉住的动作时
//! 整栏不创建面板，主区域上沿直接回到标题栏下方。

use eframe::egui;
use rust_i18n::t;
use yinhe_editor_core::profile::Cap;

use super::insert_actions::INSERT_GROUPS;
pub use super::menu_actions::{
    ActionBarContext, ActionBarResponse, EDIT_GROUPS, EditAction, FILE_GROUPS, FileAction,
    OPERATION_GROUPS,
};
use super::menu_actions::{PlayActions, PlayMenuAction};
#[cfg(target_os = "macos")]
pub(crate) use super::recent_files::recent_display_name;
pub use crate::widgets::action_menu::PopupRow;
use crate::widgets::action_menu::{MenuGroup, pinned_action_buttons};

#[cfg(test)]
#[path = "action_bar_tests.rs"]
mod tests;

/// 岛内图标间距（与播放栏岛内按钮间距一致）。
const ISLAND_BTN_GAP: f32 = 2.0;
/// 岛内按钮上下/左右内边距：(36 - 32) / 2。
const ISLAND_BTN_PAD: f32 = (crate::theme::PLAYBACK_ISLAND_H - crate::theme::ICON_BTN_SIZE) * 0.5;

/// 播放菜单图钉槽位数量（与 `PlayMenuAction::pinned_index()` 0..=7 对齐）。
const PLAY_PIN_SLOTS: usize = 8;
/// 播放菜单各槽位是否只在 DAW 工作区显示（录音 / 写入自动化）。
const PLAY_RECORDING_ONLY: [bool; PLAY_PIN_SLOTS] =
    [false, false, true, false, false, true, false, false];

/// 播放菜单图钉槽位的当前值（按 `pinned_index` 顺序）。
fn play_pin_flags(settings: &crate::audio_settings::AudioSettings) -> [bool; PLAY_PIN_SLOTS] {
    [
        settings.pinned_play_pause,
        settings.pinned_stop,
        settings.pinned_record,
        settings.pinned_step_input,
        settings.pinned_tap_tempo,
        settings.pinned_automation_write,
        settings.pinned_loop,
        settings.pinned_loop_selection,
    ]
}

/// 统计一组动作中已钉住的数量（按动作自身 `pinned_index` 查表）。
fn count_pinned_actions<T: PopupRow>(actions: &[T], pins: &[bool]) -> usize {
    actions
        .iter()
        .filter(|a| pins.get(a.pinned_index()).copied().unwrap_or(false))
        .count()
}

/// 统计菜单分组内全部动作的已钉住数量。
fn count_group_pins<T: PopupRow>(groups: &[MenuGroup<'_, T>], pins: &[bool]) -> usize {
    groups
        .iter()
        .map(|g| count_pinned_actions(g.items, pins))
        .sum()
}

/// 统计播放菜单当前会显示的已钉住动作数。
fn count_play_pins(settings: &crate::audio_settings::AudioSettings, show_recording: bool) -> usize {
    let flags = play_pin_flags(settings);
    (0..PLAY_PIN_SLOTS)
        .filter(|&i| flags[i] && (show_recording || !PLAY_RECORDING_ONLY[i]))
        .count()
}

/// 是否存在任何会渲染出来的钉住动作；没有则整栏隐藏。
pub(crate) fn has_any_pinned(settings: &crate::audio_settings::AudioSettings) -> bool {
    let show_recording = settings.profile.has(Cap::Recording);
    count_group_pins(&FILE_GROUPS, &settings.pinned_file_actions) > 0
        || count_group_pins(&EDIT_GROUPS, &settings.pinned_edit_actions) > 0
        || count_group_pins(&OPERATION_GROUPS, &settings.pinned_operation_actions) > 0
        || count_group_pins(&INSERT_GROUPS, &settings.pinned_insert_actions) > 0
        || count_play_pins(settings, show_recording) > 0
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

/// 渲染一个菜单分组的全部图钉按钮；返回网格切割是否悬停。
#[allow(clippy::too_many_arguments)]
fn render_pinned_groups<T: PopupRow>(
    ui: &mut egui::Ui,
    id_prefix: &str,
    groups: &[MenuGroup<'_, T>],
    pins: &[bool],
    has_active: bool,
    selection_available: bool,
    loading: bool,
    hovered_hint: &mut Option<String>,
    pending: &mut Option<T>,
) -> bool {
    let mut grid_hovered = false;
    for group in groups {
        grid_hovered |= pinned_action_buttons(
            ui,
            id_prefix,
            group.items,
            pins,
            has_active,
            selection_available,
            loading,
            hovered_hint,
            pending,
        );
    }
    grid_hovered
}

/// 在下一个岛前补岛间距；首座岛不补。
fn gap_before(ui: &mut egui::Ui, placed: &mut bool) {
    if *placed {
        ui.add_space(crate::theme::ISLAND_GAP);
    }
    *placed = true;
}

/// 快捷操作栏（原走带栏）：只承载用户 pinned 的菜单快捷动作，按来源菜单分岛；
/// 全局菜单按钮已迁到标题栏左侧（`chrome::title_bar::menus`）。
///
/// 视觉与播放栏一致：内容按菜单分为岛（island_bg + 6px 圆角、36px 高、无描边），
/// 整组贴右缘排列。没有任何钉住动作时直接返回、不建面板，主区域随之扩展。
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
    // 录音 / 写入自动化是 DAW 工作区独占（黑乐谱不提供）。
    let show_recording = ctx.settings.profile.has(Cap::Recording);

    let play_btn_actions_all: [PlayMenuAction; PLAY_PIN_SLOTS] = [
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
    let play_btn_pins_all = play_pin_flags(ctx.settings);
    let play_btn_actions: Vec<PlayMenuAction> = play_btn_actions_all
        .into_iter()
        .filter(|a| show_recording || !a.recording_only())
        .collect();

    let counts = [
        count_group_pins(&FILE_GROUPS, &ctx.settings.pinned_file_actions),
        count_group_pins(&EDIT_GROUPS, &ctx.settings.pinned_edit_actions),
        count_group_pins(&OPERATION_GROUPS, &ctx.settings.pinned_operation_actions),
        count_group_pins(&INSERT_GROUPS, &ctx.settings.pinned_insert_actions),
        count_pinned_actions(&play_btn_actions, &play_btn_pins_all),
    ];

    let mut play_actions = PlayActions::default();
    let mut pending_file_action = None;
    let mut pending_edit_action = None;
    let mut pending_insert_action = None;
    let mut pending_play = None;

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

                let avail = ui.available_width();
                // 左侧：工具岛 + AR/PR 双量化岛。
                let mut left_used = 0.0f32;
                if let Some(state) = top_state {
                    top_response = super::top_toolbar::show(ui, state);
                    left_used = super::top_toolbar::width(ui);
                }

                // 岛组整体贴右对齐：先量出各非空岛宽与岛间距，再垫中间空白。
                let island_count = counts.iter().filter(|&&c| c > 0).count();
                let mut total_w: f32 = counts
                    .iter()
                    .filter(|&&c| c > 0)
                    .map(|&c| pinned_island_width(c))
                    .sum();
                if island_count > 1 {
                    total_w += crate::theme::ISLAND_GAP * (island_count - 1) as f32;
                }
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

                // 文件菜单岛
                if counts[0] > 0 {
                    gap_before(ui, &mut placed);
                    island(ui, |ui| {
                        grid_hovered |= render_pinned_groups(
                            ui,
                            "pinned_file",
                            &FILE_GROUPS,
                            &ctx.settings.pinned_file_actions,
                            has_active,
                            false,
                            ctx.file_loader.is_loading(),
                            &mut hovered_hint,
                            &mut pending_file_action,
                        );
                    });
                }
                // 编辑菜单岛
                if counts[1] > 0 {
                    gap_before(ui, &mut placed);
                    island(ui, |ui| {
                        grid_hovered |= render_pinned_groups(
                            ui,
                            "pinned_edit",
                            &EDIT_GROUPS,
                            &ctx.settings.pinned_edit_actions,
                            has_active,
                            selection_available,
                            false,
                            &mut hovered_hint,
                            &mut pending_edit_action,
                        );
                    });
                }
                // 操作菜单岛
                if counts[2] > 0 {
                    gap_before(ui, &mut placed);
                    island(ui, |ui| {
                        grid_hovered |= render_pinned_groups(
                            ui,
                            "pinned_operation",
                            &OPERATION_GROUPS,
                            &ctx.settings.pinned_operation_actions,
                            has_active,
                            selection_available,
                            false,
                            &mut hovered_hint,
                            &mut pending_edit_action,
                        );
                    });
                }
                // 插入菜单岛
                if counts[3] > 0 {
                    gap_before(ui, &mut placed);
                    island(ui, |ui| {
                        grid_hovered |= render_pinned_groups(
                            ui,
                            "pinned_insert",
                            &INSERT_GROUPS,
                            &ctx.settings.pinned_insert_actions,
                            has_active,
                            false,
                            false,
                            &mut hovered_hint,
                            &mut pending_insert_action,
                        );
                    });
                }
                // 播放菜单岛
                if counts[4] > 0 {
                    gap_before(ui, &mut placed);
                    island(ui, |ui| {
                        grid_hovered |= pinned_action_buttons(
                            ui,
                            "pinned_play",
                            &play_btn_actions,
                            &play_btn_pins_all,
                            has_active,
                            false,
                            false,
                            &mut hovered_hint,
                            &mut pending_play,
                        );
                    });
                }
                crate::widgets::selection_actions::set_grid_preview_hover(ui.ctx(), grid_hovered);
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
    } else if pointer_pos.is_some_and(|p| panel.response.rect.contains(p)) {
        crate::widgets::hint::set_region(ui.ctx(), t!("hint.panel.action_bar"));
    } else if pointer_pos.is_some_and(|p| bar_rect.contains(p)) {
        crate::widgets::hint::set_region(ui.ctx(), t!("hint.action_blank"));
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
        set_loop: play_actions.set_loop,
        loop_selection: play_actions.loop_selection,
        pending_file_action,
        pending_edit_action,
        pending_insert_action,
        pending_open_path: None,
        set_tool: top_response.set_tool,
        set_quantize_arrange: top_response.set_quantize_arrange,
        set_quantize_arrange_last: top_response.set_quantize_arrange_last,
        set_quantize_pianoroll: top_response.set_quantize_pianoroll,
        set_quantize_pianoroll_last: top_response.set_quantize_pianoroll_last,
    }
}
