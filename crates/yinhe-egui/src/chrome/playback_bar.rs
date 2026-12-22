//! 底部常驻播放控制栏：状态栏上方、岛外，占满整宽，与快捷操作栏同高。
//!
//! 从左到右：左岛（视图/面板开关：走带 / 钢琴卷帘 / 混音台 / 设备链 / 主输出表，
//! 按工作区能力显示）｜左标签岛（音符标签 / 事件显示矩阵）｜工作调式｜
//! 走带动作（播放/暂停、停止、循环、录音）｜写入自动化｜单行时间码｜
//! 播放行为开关（「暂停回到起点」、跟随档位）｜键数（88/128/256）｜右岛（左栏 / 右栏开关）。
//! 岛与主工作区同色同圆角；悬停视图按钮可把视图泊出为独立窗口。
//!
//! 本栏只读上下文、只产生动作（[`PlaybackBarResponse`]），落地全部在
//! `main_loop`：与顶部快捷操作栏 / 标题栏菜单 / 快捷键 / macOS 原生菜单的动作合并后统一处理。

use eframe::egui;
use egui_material_icons::icons::*;
use rust_i18n::t;

use yinhe_editor_core::document::Document;
use yinhe_editor_core::profile::{Cap, Profile};

use crate::app::view_toggles::ViewSwitch;
use crate::audio_settings::AudioSettings;
use crate::right_panel::RightTab;
use crate::view_interaction::{FollowMode, FollowModeExt};
use crate::widgets::timecode::{
    TimecodeData, TimecodeEvent, show_timecode_display, timecode_width,
};
use yinhe_types::{EventRowsState, WorkingScale};

/// 播放栏读取的视图开关快照（只读；避免把整个 `App` 布局透传进来）。
#[derive(Clone, Copy, Debug, Default)]
pub struct PlaybackViewState {
    pub show_arrange: bool,
    pub show_pianoroll: bool,
    pub show_mixer: bool,
    pub show_dock: bool,
    pub show_meter: bool,
    pub float_arrange: bool,
    pub float_pianoroll: bool,
    pub float_mixer: bool,
    pub float_dock: bool,
    pub float_meter: bool,
}

impl PlaybackViewState {
    fn show(&self, s: ViewSwitch) -> bool {
        match s {
            ViewSwitch::Arrange => self.show_arrange,
            ViewSwitch::Pianoroll => self.show_pianoroll,
            ViewSwitch::Mixer => self.show_mixer,
            ViewSwitch::Dock => self.show_dock,
            ViewSwitch::Meter => self.show_meter,
        }
    }

    fn floating(&self, s: ViewSwitch) -> bool {
        match s {
            ViewSwitch::Arrange => self.float_arrange,
            ViewSwitch::Pianoroll => self.float_pianoroll,
            ViewSwitch::Mixer => self.float_mixer,
            ViewSwitch::Dock => self.float_dock,
            ViewSwitch::Meter => self.float_meter,
        }
    }

    /// 关掉 `s` 后是否没有任何视图（AR/PR/MIX）。
    fn is_last_view(&self, s: ViewSwitch) -> bool {
        match s {
            ViewSwitch::Arrange => !self.show_pianoroll && !self.show_mixer,
            ViewSwitch::Pianoroll => !self.show_arrange && !self.show_mixer,
            ViewSwitch::Mixer => !self.show_arrange && !self.show_pianoroll,
            ViewSwitch::Dock | ViewSwitch::Meter => false,
        }
    }
}

/// 播放栏的只读输入。
pub struct PlaybackBarContext<'a> {
    pub doc: Option<&'a Document>,
    /// 播放中（含已发 Play、音频线程尚未确认）：决定播放/暂停按钮的图标与点击语义。
    pub is_playing: bool,
    pub is_recording: bool,
    /// 当前跟随档位。
    pub follow_mode: FollowMode,
    pub settings: &'a AudioSettings,
    /// 总输出电平显示值 `((level L,R), (hold L,R))`（时间码行末竖表）。
    pub master_meter: ((f32, f32), (f32, f32)),
    /// 视图/面板开关状态。
    pub view: &'a PlaybackViewState,
    pub profile: Profile,
    /// 左栏是否展开。
    pub left_panel_open: bool,
    pub right_tab: Option<RightTab>,
}

/// 播放栏本帧产生的动作（`Some(bool)` = 设为该值）。
#[derive(Default)]
pub struct PlaybackBarResponse {
    /// 播放（当前未播放时点播放/暂停）。
    pub toggle_play: bool,
    /// 暂停（当前播放中点播放/暂停）。
    pub pause: bool,
    pub stop_play: bool,
    pub record: bool,
    pub set_loop: Option<bool>,
    pub set_automation_write: Option<bool>,
    pub set_pause_return_to_start: Option<bool>,
    /// 跟随档位切到下一档。
    pub set_follow_mode: Option<FollowMode>,
    /// 时间码编辑事件（BPM/拍号/PPQ/位置/秒数）。
    pub timecode_events: Vec<TimecodeEvent>,
    /// 视图/面板开关请求（Some = 设为该值）。
    pub set_view: Option<(ViewSwitch, bool)>,
    /// 左栏按钮：展开/收起左栏。
    pub toggle_left_panel: bool,
    /// 右栏按钮：展开/收起右栏。
    pub toggle_right_panel: bool,
    /// 键数（88/128/256）切换。
    pub set_key_count: Option<u16>,
    /// 气泡泊出/收回请求（true = 泊出 / false = 收回）。
    pub float_request: Option<(ViewSwitch, bool)>,
    /// 工作调式选择（写回当前文档）。
    pub set_working_scale: Option<WorkingScale>,
    /// 事件显示矩阵：走带 / 卷帘各自的行可见性更新。
    pub set_event_rows_ar: Option<EventRowsState>,
    pub set_event_rows_pr: Option<EventRowsState>,
    /// 音符标签显示开关。
    pub set_show_note_labels: Option<bool>,
}

/// 按钮之间的间距。
const BTN_GAP: f32 = 2.0;
/// 岛的左右内边距。
const ISLAND_PAD_X: f32 = 4.0;

pub fn show(ui: &mut egui::Ui, ctx: &PlaybackBarContext<'_>) -> PlaybackBarResponse {
    let mut resp = PlaybackBarResponse::default();
    let has_active = ctx.doc.is_some();
    let loop_enabled = ctx.doc.is_some_and(|d| d.edit.playback.loop_enabled());
    let text_color = crate::theme::status_bar_text();
    let gap = crate::theme::ISLAND_GAP;

    // 左岛一：视图/面板开关（按能力显示）；左岛二：两个标签图标。
    let mut left_count = 2; // 走带 + 卷帘
    if ctx.profile.has(Cap::MixerView) {
        left_count += 2; // MIX + 设备链
    }
    if ctx.profile.has(Cap::MeterPanel) {
        left_count += 1; // 主输出表
    }
    let w_left = buttons_island_width(left_count);
    let w_labels = buttons_island_width(2); // 音符标签 + 事件显示矩阵
    let left_total = w_left + gap + w_labels;
    let w_right = buttons_island_width(2);
    // 气泡按钮本帧信息（闭包内收集，面板外消费）。
    let mut bubble_buttons: Vec<PanelButtonInfo> = Vec::new();

    let panel = egui::Panel::bottom("playback_bar")
        .show_separator_line(false)
        // 固定高度：首帧字体度量未稳定时按内容自适应会让面板高度在帧间跳动。
        .exact_size(crate::theme::PLAYBACK_BAR_H)
        .frame(egui::Frame {
            inner_margin: egui::Margin::symmetric(crate::theme::WINDOW_EDGE_PAD as i8, 0),
            fill: crate::theme::workspace_bg(),
            ..Default::default()
        })
        .show(ui, |ui| {
            // 岛贴播放栏底边（靠下），高度差留在上方与主工作区分隔。
            ui.allocate_ui_with_layout(
                egui::vec2(ui.available_width(), crate::theme::PLAYBACK_BAR_H),
                egui::Layout::left_to_right(egui::Align::Max),
                |ui| {
                    // 间距全部显式给（按钮间 / 岛间 / 居中留白），不用 item_spacing。
                    ui.spacing_mut().item_spacing.x = 0.0;
                    let avail = ui.available_width();

                    // ── 左岛：视图/面板开关 ──
                    island(ui, w_left, |ui| {
                        ui.add_space(button_island_pad_x(left_count));
                        let mut first = true;
                        let mut switch_button =
                            |ui: &mut egui::Ui,
                             switch: ViewSwitch,
                             icon: egui_material_icons::MaterialIcon,
                             rotated: bool,
                             hint: String| {
                                if !first {
                                    ui.add_space(BTN_GAP);
                                }
                                first = false;
                                let on = ctx.view.show(switch);
                                let floating = ctx.view.floating(switch);
                                let r = view_icon_button(
                                    ui,
                                    icon,
                                    rotated,
                                    on || floating,
                                    hint.as_str(),
                                );
                                if r.clicked() {
                                    if floating {
                                        // 浮动窗口打开时：点击 = 收回停靠。
                                        resp.float_request = Some((switch, false));
                                    } else if on
                                        && is_view_switch(switch)
                                        && ctx.view.is_last_view(switch)
                                    {
                                        // 关掉最后一个视图是无效操作。
                                    } else {
                                        resp.set_view = Some((switch, !on));
                                    }
                                }
                                bubble_buttons.push(PanelButtonInfo {
                                    switch,
                                    rect: r.rect,
                                    hovered: r.hovered(),
                                    secondary_clicked: r.secondary_clicked(),
                                });
                            };

                        switch_button(
                            ui,
                            ViewSwitch::Arrange,
                            ICON_VIEW_TIMELINE,
                            false,
                            t!("hint.mode_arrange").to_string(),
                        );
                        switch_button(
                            ui,
                            ViewSwitch::Pianoroll,
                            ICON_PIANO,
                            false,
                            t!("hint.pr_toggle").to_string(),
                        );
                        if ctx.profile.has(Cap::MixerView) {
                            switch_button(
                                ui,
                                ViewSwitch::Mixer,
                                ICON_TUNE,
                                true,
                                t!("hint.mode_mix").to_string(),
                            );
                            switch_button(
                                ui,
                                ViewSwitch::Dock,
                                ICON_DOCK_TO_RIGHT,
                                false,
                                t!("hint.dock_toggle").to_string(),
                            );
                        }
                        if ctx.profile.has(Cap::MeterPanel) {
                            switch_button(
                                ui,
                                ViewSwitch::Meter,
                                ICON_GRAPHIC_EQ,
                                false,
                                t!("hint.meter_toggle").to_string(),
                            );
                        }
                    });

                    // ── 左岛二：两个标签图标独立成岛，不占用视图岛 ──
                    ui.add_space(gap);
                    island(ui, w_labels, |ui| {
                        ui.add_space(button_island_pad_x(2));
                        // ── 音符标签开关（普通开关，无下拉三角；图标旋转 90° 后镜像）──
                        let note_labels_on = ctx.settings.show_note_labels;
                        let tag_resp = transformed_icon_button(
                            ui,
                            ICON_TAG,
                            text_color,
                            note_labels_on,
                            std::f32::consts::FRAC_PI_2,
                            true,
                            t!("hint.playback.note_labels").as_ref(),
                            t!("hint.playback.note_labels"),
                        );
                        if tag_resp.clicked() {
                            resp.set_show_note_labels = Some(!note_labels_on);
                        }
                        // ── 事件显示矩阵（纯图标菜单：右下角小三角）──
                        ui.add_space(BTN_GAP);
                        let default_rows = EventRowsState::default();
                        let ar_rows = ctx
                            .doc
                            .map(|d| &d.edit.event_rows_ar)
                            .unwrap_or(&default_rows);
                        let pr_rows = ctx
                            .doc
                            .map(|d| &d.edit.event_rows_pr)
                            .unwrap_or(&default_rows);
                        let any_rows = ar_rows.visible_count() > 0 || pr_rows.visible_count() > 0;
                        let event_resp = view_icon_button(
                            ui,
                            ICON_LABEL,
                            false,
                            any_rows,
                            t!("hint.playback.events_menu").as_ref(),
                        );
                        crate::widgets::corner_triangle::paint(
                            ui.painter(),
                            event_resp.rect,
                            if any_rows {
                                crate::theme::accent_text()
                            } else {
                                crate::theme::status_bar_text()
                            },
                        );
                        let matrix = crate::widgets::event_matrix::show_menu(
                            ui,
                            &event_resp,
                            ar_rows,
                            pr_rows,
                        );
                        if matrix.event_rows_ar.is_some() {
                            resp.set_event_rows_ar = matrix.event_rows_ar;
                        }
                        if matrix.event_rows_pr.is_some() {
                            resp.set_event_rows_pr = matrix.event_rows_pr;
                        }
                    });

                    // 整组中间岛水平居中，但左右留白要容下左右两岛。
                    let tc_width = ctx.doc.map(|doc| timecode_width(ui, doc));
                    // 工作调式选择器：固定宽度，每秒/每调变化不推动右侧控件。
                    let scale_w = crate::widgets::scale_selector::width(ui);
                    let w_key = scale_w + ISLAND_PAD_X * 2.0;
                    // 键数是 3 个与图标按钮同款的方形文字按钮（同 32×32 命中区/配色）。
                    let keys_w = buttons_island_width(3);
                    // 录音 / 写入自动化是 DAW 工作区独占（黑乐谱不提供）。
                    let recording = ctx.profile.has(Cap::Recording);
                    let transport_buttons = if recording { 4 } else { 3 };
                    let w_transport = buttons_island_width(transport_buttons);
                    let w_automation = if recording {
                        buttons_island_width(1)
                    } else {
                        0.0
                    };
                    let w_switches = buttons_island_width(2);
                    let mut total = w_key + w_transport + w_automation + w_switches + keys_w;
                    let mut islands = if recording { 5 } else { 4 };
                    if let Some(w) = tc_width {
                        total += w + ISLAND_PAD_X * 2.0;
                        islands += 1;
                    }
                    total += gap * (islands - 1) as f32;
                    // 中间组相对整栏水平居中；空间不足时至少让开左岛组，并不压右岛。
                    let centered = ((avail - total) * 0.5).max(left_total + gap);
                    let max_left = (avail - w_right - gap - total).max(left_total + gap);
                    let center_left = centered.min(max_left);
                    ui.add_space((center_left - left_total).max(0.0));

                    // ── 岛：工作调式（播放按键左侧，音乐上下文）──
                    {
                        let project_tuple = ctx
                            .doc
                            .map(crate::widgets::timecode::project_key_sig)
                            .unwrap_or((0, yinhe_types::ScaleType::Major));
                        let project_key = WorkingScale {
                            root: project_tuple.0 % 12,
                            scale: project_tuple.1,
                        };
                        let mut working = ctx
                            .doc
                            .and_then(|d| d.edit.working_scale)
                            .map(|(root, scale)| WorkingScale {
                                root: root % 12,
                                scale,
                            })
                            .unwrap_or(project_key);
                        island(ui, w_key, |ui| {
                            ui.add_space(ISLAND_PAD_X);
                            let changed = crate::widgets::scale_selector::show(
                                ui,
                                &mut working,
                                project_key,
                                scale_w,
                                "playback_scale_selector",
                                true,
                            );
                            if changed && has_active {
                                resp.set_working_scale = Some(working);
                            }
                        });
                    }

                    ui.add_space(gap);

                    // ── 岛：走带动作（无工程时不可用）──
                    ui.add_enabled_ui(has_active, |ui| {
                        island(ui, w_transport, |ui| {
                            ui.add_space(button_island_pad_x(transport_buttons));
                            let icon = if ctx.is_playing {
                                ICON_PAUSE
                            } else {
                                ICON_PLAY_ARROW
                            };
                            let r = icon_button(
                                ui,
                                icon,
                                text_color,
                                ctx.is_playing,
                                t!("shortcuts.play_toggle").as_ref(),
                                t!("shortcuts.play_toggle"),
                            );
                            if r.clicked() {
                                if ctx.is_playing {
                                    resp.pause = true;
                                } else {
                                    resp.toggle_play = true;
                                }
                            }

                            ui.add_space(BTN_GAP);
                            let r = icon_button(
                                ui,
                                ICON_STOP,
                                text_color,
                                false,
                                t!("shortcuts.stop").as_ref(),
                                t!("shortcuts.stop"),
                            );
                            if r.clicked() {
                                resp.stop_play = true;
                            }

                            ui.add_space(BTN_GAP);
                            let r = icon_button(
                                ui,
                                ICON_REPEAT,
                                text_color,
                                loop_enabled,
                                t!("menu.loop").as_ref(),
                                t!("menu.loop"),
                            );
                            if r.clicked() {
                                resp.set_loop = Some(!loop_enabled);
                            }

                            if recording {
                                ui.add_space(BTN_GAP);
                                // 录音：录音中整颗图标转危险色（不占用 active 的强调色）。
                                let rec_color = if ctx.is_recording {
                                    crate::theme::danger()
                                } else {
                                    text_color
                                };
                                let r = icon_button(
                                    ui,
                                    ICON_FIBER_MANUAL_RECORD,
                                    rec_color,
                                    false,
                                    t!("menu.record").as_ref(),
                                    t!("menu.record"),
                                );
                                if r.clicked() {
                                    resp.record = true;
                                }
                            }
                        });
                    });

                    // ── 岛：写入自动化开关（DAW 工作区独有）──
                    if recording {
                        ui.add_space(gap);
                        ui.add_enabled_ui(has_active, |ui| {
                            island(ui, w_automation, |ui| {
                                ui.add_space(button_island_pad_x(1));
                                let enabled = ctx.settings.automation_write;
                                let r = icon_button(
                                    ui,
                                    ICON_EDIT_NOTE,
                                    text_color,
                                    enabled,
                                    t!("menu.automation_write").as_ref(),
                                    t!("menu.automation_write"),
                                );
                                if r.clicked() {
                                    resp.set_automation_write = Some(!enabled);
                                }
                            });
                        });
                    }

                    // ── 岛：单行时间码（含横向电平表）──
                    if let (Some(doc), Some(w)) = (ctx.doc, tc_width) {
                        ui.add_space(gap);
                        island(ui, w + ISLAND_PAD_X * 2.0, |ui| {
                            ui.add_space(ISLAND_PAD_X);
                            let (_, events) = show_timecode_display(
                                ui,
                                TimecodeData {
                                    doc,
                                    master_meter: ctx.master_meter,
                                },
                            );
                            resp.timecode_events.extend(events);
                        });
                    }

                    ui.add_space(gap);

                    // ── 岛：播放行为开关（与工程无关，始终可用）──
                    island(ui, w_switches, |ui| {
                        ui.add_space(button_island_pad_x(2));
                        let return_to_start = ctx.settings.pause_return_to_start;
                        let r = icon_button(
                            ui,
                            ICON_REPLAY,
                            text_color,
                            return_to_start,
                            t!("hint.playback.pause_return_to_start").as_ref(),
                            t!("hint.playback.pause_return_to_start"),
                        );
                        if r.clicked() {
                            resp.set_pause_return_to_start = Some(!return_to_start);
                        }

                        ui.add_space(BTN_GAP);
                        let mode = ctx.follow_mode;
                        let r = icon_button(
                            ui,
                            mode.icon(),
                            text_color,
                            mode != FollowMode::None,
                            t!(mode.label_key()).as_ref(),
                            format!("{}：{}", t!("hint.playback.follow"), t!(mode.label_key())),
                        );
                        if r.clicked() {
                            resp.set_follow_mode = Some(mode.next());
                        }
                    });

                    // ── 岛：键数（88/128/256），AR/PR 共用的音高范围 ──
                    ui.add_space(gap);
                    ui.add_enabled_ui(has_active, |ui| {
                        island(ui, keys_w, |ui| {
                            ui.add_space(button_island_pad_x(3));
                            let counts = [88u16, 128, 256];
                            let labels = ["88", "128", "256"];
                            let active = ctx
                                .doc
                                .and_then(|doc| {
                                    counts
                                        .iter()
                                        .position(|&c| c == doc.edit.pianoroll_view.layout.count)
                                })
                                .unwrap_or(1);
                            for (i, label) in labels.iter().enumerate() {
                                if i > 0 {
                                    ui.add_space(BTN_GAP);
                                }
                                let r = label_button(ui, label, text_color, i == active);
                                if r.clicked() {
                                    resp.set_key_count = Some(counts[i]);
                                }
                            }
                        });
                    });

                    // ── 右岛：左栏 / 右栏开关，贴窗口右缘 ──
                    let right_space = (avail - (center_left + total) - w_right).max(gap);
                    ui.add_space(right_space);
                    island(ui, w_right, |ui| {
                        ui.add_space(button_island_pad_x(2));
                        let left_icon = if ctx.left_panel_open {
                            ICON_LEFT_PANEL_CLOSE
                        } else {
                            ICON_LEFT_PANEL_OPEN
                        };
                        let r = icon_button(
                            ui,
                            left_icon,
                            text_color,
                            ctx.left_panel_open,
                            t!("hint.left_panel").as_ref(),
                            t!("hint.left_panel"),
                        );
                        if r.clicked() {
                            resp.toggle_left_panel = true;
                        }
                        ui.add_space(BTN_GAP);
                        let right_icon = if ctx.right_tab.is_some() {
                            ICON_RIGHT_PANEL_CLOSE
                        } else {
                            ICON_RIGHT_PANEL_OPEN
                        };
                        let r = icon_button(
                            ui,
                            right_icon,
                            text_color,
                            ctx.right_tab.is_some(),
                            t!("hint.right_panel").as_ref(),
                            t!("hint.right_panel"),
                        );
                        if r.clicked() {
                            resp.toggle_right_panel = true;
                        }
                    });
                },
            );
        });

    // ── 视图气泡（悬停延迟 / 右键固定 / 点击泊出或收回）──
    resp.float_request = float_bubble(ui.ctx(), &bubble_buttons, ctx.view).or(resp.float_request);

    // 悬停讲解：控件提示已在按钮处写入；空白处给区域提示。
    let pointer = ui.input(|i| i.pointer.hover_pos());
    if pointer.is_some_and(|p| panel.response.rect.contains(p)) {
        crate::widgets::hint::set_region(ui.ctx(), t!("hint.panel.playback_bar"));
    }
    resp
}

fn is_view_switch(s: ViewSwitch) -> bool {
    matches!(
        s,
        ViewSwitch::Arrange | ViewSwitch::Pianoroll | ViewSwitch::Mixer
    )
}

/// 放 `n` 个图标按钮时岛内的左右内边距。
/// 统一按「与高度同余」的 2px 规则（单按钮岛即 36×36 正方形），多按钮岛同款内边距。
fn button_island_pad_x(_n: usize) -> f32 {
    ((crate::theme::PLAYBACK_ISLAND_H - crate::theme::ICON_BTN_SIZE) * 0.5).max(0.0)
}

/// 放 `n` 个图标按钮的岛宽。
fn buttons_island_width(n: usize) -> f32 {
    n as f32 * crate::theme::ICON_BTN_SIZE + (n - 1) as f32 * BTN_GAP + button_island_pad_x(n) * 2.0
}

/// 播放栏里的一座岛：与主工作区各岛同色同圆角，内容在岛内垂直居中。
/// `width` 由调用方先量好（按钮岛是固定值，时间码岛随文本变化）。
fn island<R>(ui: &mut egui::Ui, width: f32, add_contents: impl FnOnce(&mut egui::Ui) -> R) {
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(width, crate::theme::PLAYBACK_ISLAND_H),
        egui::Sense::hover(),
    );
    ui.painter()
        .rect_filled(rect, crate::theme::ISLAND_RADIUS, crate::theme::island_bg());
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
        add_contents,
    );
    // scope 结束会把游标留在内容右缘（吃掉岛右侧内边距），补回岛宽。
    ui.add_space((rect.max.x - ui.cursor().min.x).max(0.0));
}

/// 固定边长的图标按钮：无背景，四态配色与 `hover_button` 一致。
fn icon_button(
    ui: &mut egui::Ui,
    icon: egui_material_icons::MaterialIcon,
    inactive_color: egui::Color32,
    is_active: bool,
    accessible_name: &str,
    hint: impl Into<String>,
) -> egui::Response {
    let size = crate::theme::ICON_BTN_SIZE;
    let font = egui::FontId::new(crate::theme::PLAYBACK_ICON_FONT, icon.font_family());
    let resp = crate::widgets::hover::hover_button_sized(
        ui,
        icon.codepoint,
        font,
        egui::vec2(size, size),
        inactive_color,
        is_active,
        accessible_name,
    );
    crate::widgets::hint::hover(ui.ctx(), &resp, hint);
    resp
}

/// 与 [`icon_button`] 同尺寸同配色，可绕中心旋转并沿水平轴镜像图标。
#[allow(clippy::too_many_arguments)]
fn transformed_icon_button(
    ui: &mut egui::Ui,
    icon: egui_material_icons::MaterialIcon,
    inactive_color: egui::Color32,
    is_active: bool,
    angle: f32,
    mirror_x: bool,
    accessible_name: &str,
    hint: impl Into<String>,
) -> egui::Response {
    let size = crate::theme::ICON_BTN_SIZE;
    let font = egui::FontId::new(crate::theme::PLAYBACK_ICON_FONT, icon.font_family());
    let resp = crate::widgets::hover::hover_button_sized_transformed(
        ui,
        icon.codepoint,
        font,
        egui::vec2(size, size),
        inactive_color,
        is_active,
        angle,
        mirror_x,
        accessible_name,
    );
    crate::widgets::hint::hover(ui.ctx(), &resp, hint);
    resp
}

/// 与 [`icon_button`] 同尺寸、同配色的数字按钮：用于播放栏键数 88/128/256，
/// 让数字与旁边的图标按钮保持同一种视觉语言（无分段底、选中用强调色）。
fn label_button(
    ui: &mut egui::Ui,
    label: &str,
    inactive_color: egui::Color32,
    is_active: bool,
) -> egui::Response {
    let size = crate::theme::ICON_BTN_SIZE;
    // 三位数（128/256）要在 32px 命中区内留出间距；字号比播放栏图标小两号。
    let font = egui::FontId::proportional(crate::theme::ICON_FONT_LG);
    crate::widgets::hover::hover_button_sized_with_bg(
        ui,
        label,
        font,
        egui::vec2(size, size),
        inactive_color,
        is_active,
        crate::theme::accent_soft(),
        label,
    )
}

/// 视图/面板开关图标按钮（可选旋转，MIX 图标逆时针 90°）。
fn view_icon_button(
    ui: &mut egui::Ui,
    icon: egui_material_icons::MaterialIcon,
    rotated: bool,
    is_active: bool,
    hint: &str,
) -> egui::Response {
    let size = crate::theme::ICON_BTN_SIZE;
    let font = egui::FontId::new(crate::theme::PLAYBACK_ICON_FONT, icon.font_family());
    let resp = if rotated {
        crate::widgets::hover::hover_button_sized_rotated(
            ui,
            icon.codepoint,
            font,
            egui::vec2(size, size),
            crate::theme::status_bar_text(),
            is_active,
            -std::f32::consts::FRAC_PI_2,
            hint,
        )
    } else {
        crate::widgets::hover::hover_button_sized(
            ui,
            icon.codepoint,
            font,
            egui::vec2(size, size),
            crate::theme::status_bar_text(),
            is_active,
            hint,
        )
    };
    crate::widgets::hint::hover(ui.ctx(), &resp, hint);
    resp
}

/// 视图按钮本帧信息（气泡触发与锚点定位用）。
struct PanelButtonInfo {
    switch: ViewSwitch,
    rect: egui::Rect,
    hovered: bool,
    secondary_clicked: bool,
}

/// 悬停气泡跨帧状态（存 egui temp data）。
#[derive(Clone, Copy, Default)]
struct FloatBubbleState {
    /// 当前气泡指向的按钮（None = 未显示）。
    target: Option<ViewSwitch>,
    /// 右键固定：不随指针移出关闭（点外部 / Esc / 再次右键关闭）。
    pinned: bool,
    /// 悬停候选（指针停在按钮上、等待延迟计时）。
    candidate: Option<ViewSwitch>,
    candidate_since: f64,
    /// 指针离开按钮与气泡后的隐藏计时起点（None = 不应隐藏）。
    hide_since: Option<f64>,
}

/// 悬停延迟：指针停留多久才弹出气泡（避免扫过播放栏时一路弹）。
const BUBBLE_SHOW_DELAY: f64 = 0.25;
/// 隐藏宽限：指针离开按钮与气泡后延迟多久关闭（允许鼠标从按钮移进气泡点击）。
const BUBBLE_HIDE_GRACE: f64 = 0.2;
/// 气泡尺寸（单图标；正方形，尾巴不计入）。
const BUBBLE_SIZE: egui::Vec2 = egui::vec2(32.0, 32.0);
/// 尾巴高度 = 气泡底边到按钮顶边的距离。
const BUBBLE_TAIL_H: f32 = 7.0;
/// 尾巴底宽。
const BUBBLE_TAIL_W: f32 = 10.0;

/// 面板按钮的浮动气泡：悬停延迟显示、右键固定、点击图标泊出/收回。
///
/// 返回 `Some((switch, float))` 表示用户点击了气泡里的图标。
fn float_bubble(
    ctx: &egui::Context,
    buttons: &[PanelButtonInfo],
    view: &PlaybackViewState,
) -> Option<(ViewSwitch, bool)> {
    let state_id = egui::Id::unique("playback_bar_float_bubble");
    let mut st: FloatBubbleState = ctx.data_mut(|d| d.get_temp(state_id)).unwrap_or_default();
    let now = ctx.input(|i| i.time);
    let pointer = ctx.input(|i| i.pointer.hover_pos());
    let any_click = ctx.input(|i| i.pointer.any_click());
    let esc = ctx.input(|i| i.key_pressed(egui::Key::Escape));
    let hovered = buttons.iter().find(|b| b.hovered).map(|b| b.switch);

    // ── 右键：固定 / 取消固定（同一按钮再次右键 = 关闭）──
    let mut just_pinned = false;
    for b in buttons {
        if !b.secondary_clicked {
            continue;
        }
        if st.pinned && st.target == Some(b.switch) {
            st = FloatBubbleState::default();
        } else {
            st.target = Some(b.switch);
            st.pinned = true;
            st.candidate = None;
            just_pinned = true;
        }
    }

    // ── 悬停：延迟显示（固定态不参与）──
    if !st.pinned {
        match hovered {
            Some(t) => {
                if st.candidate != Some(t) {
                    st.candidate = Some(t);
                    st.candidate_since = now;
                    if st.target != Some(t) {
                        st.target = None;
                    }
                }
                if st.target != Some(t) && now - st.candidate_since >= BUBBLE_SHOW_DELAY {
                    st.target = Some(t);
                }
            }
            None => {
                st.candidate = None;
            }
        }
    }

    if esc {
        st = FloatBubbleState::default();
    }

    // ── 绘制气泡（若显示中）──
    let mut over_bubble = false;
    let mut action: Option<(ViewSwitch, bool)> = None;
    if let Some(target) = st.target {
        let Some(btn) = buttons.iter().find(|b| b.switch == target) else {
            // 按钮本帧不可见（能力切换后）→ 气泡随之关闭。
            ctx.data_mut(|d| d.insert_temp(state_id, FloatBubbleState::default()));
            return None;
        };
        let floating = view.floating(btn.switch);
        // 气泡在按钮正上方居中；靠窗口边缘时水平收进。
        // 注意：`inner_rect` 是**显示器坐标**（窗口不在显示器原点时 min.x ≠ 0），
        // 而按钮 rect 是视口局部坐标 → 只能取宽度做 clamp，不能用 min/max.x。
        let win_w = ctx.input(|i| i.viewport().inner_rect).map(|r| r.width());
        let cx = match win_w {
            Some(w) if w > BUBBLE_SIZE.x + 8.0 => btn
                .rect
                .center()
                .x
                .clamp(BUBBLE_SIZE.x / 2.0 + 4.0, w - BUBBLE_SIZE.x / 2.0 - 4.0),
            _ => btn.rect.center().x,
        };
        let bubble_rect = egui::Rect::from_min_size(
            egui::pos2(
                cx - BUBBLE_SIZE.x / 2.0,
                btn.rect.min.y - BUBBLE_TAIL_H - BUBBLE_SIZE.y,
            ),
            BUBBLE_SIZE,
        );
        let area = egui::Area::new(state_id.with("area"))
            .order(egui::Order::Foreground)
            .fixed_pos(bubble_rect.min)
            .constrain(false)
            .show(ctx, |ui| {
                let (rect, _) = ui.allocate_exact_size(BUBBLE_SIZE, egui::Sense::hover());
                let painter = ui.painter();
                // 样式对齐弹窗（`Frame::menu`）：window_fill + window_stroke + menu 圆角。
                let visuals = &ui.style().visuals;
                let fill = visuals.window_fill;
                let stroke = visuals.window_stroke;
                let corner = visuals.menu_corner_radius;
                // 尾巴（先画；气泡主体盖住其顶边，接缝再用底色抹平）。
                painter.add(egui::Shape::convex_polygon(
                    vec![
                        egui::pos2(cx - BUBBLE_TAIL_W / 2.0, rect.max.y),
                        egui::pos2(cx + BUBBLE_TAIL_W / 2.0, rect.max.y),
                        egui::pos2(cx, rect.max.y + BUBBLE_TAIL_H),
                    ],
                    fill,
                    stroke,
                ));
                painter.rect(rect, corner, fill, stroke, egui::StrokeKind::Inside);
                painter.rect_filled(
                    egui::Rect::from_min_max(
                        egui::pos2(cx - BUBBLE_TAIL_W / 2.0, rect.max.y - 1.0),
                        egui::pos2(cx + BUBBLE_TAIL_W / 2.0, rect.max.y + 0.5),
                    ),
                    0.0,
                    fill,
                );
                // 图标按钮：未浮动 = 泊出；已浮动 = 收回停靠。
                let icon = if floating {
                    ICON_OPEN_IN_NEW_OFF
                } else {
                    ICON_OPEN_IN_NEW
                };
                let icon_rect = egui::Rect::from_center_size(rect.center(), egui::vec2(24.0, 24.0));
                let resp = ui.interact(
                    icon_rect,
                    ui.scope_id().with("float_icon"),
                    egui::Sense::click(),
                );
                let color = crate::widgets::hover::hover_button_color(
                    &resp,
                    crate::theme::text_primary(),
                    false,
                );
                ui.painter().text(
                    icon_rect.center(),
                    egui::Align2::CENTER_CENTER,
                    icon.codepoint,
                    egui::FontId::new(crate::theme::ICON_FONT, icon.font_family()),
                    color,
                );
                crate::widgets::hint::hover(
                    ctx,
                    &resp,
                    if floating {
                        t!("hint.float_panel_dock")
                    } else {
                        t!("hint.float_panel")
                    },
                );
                resp.clicked()
            });
        over_bubble = area
            .response
            .rect
            .expand(4.0)
            .contains(pointer.unwrap_or(egui::Pos2::ZERO));

        // 点击图标：执行浮动/收回，并关闭气泡。
        if area.inner {
            action = Some((btn.switch, !floating));
            st = FloatBubbleState::default();
        }

        // 固定态：点击气泡外部（且不是刚右键固定）→ 关闭。
        if st.pinned && !just_pinned && any_click && !over_bubble {
            st = FloatBubbleState::default();
        }
    }

    // ── 指针离开按钮与气泡：宽限后关闭（固定态除外）──
    if st.target.is_some() {
        let over_button = hovered == st.target;
        if st.pinned || over_button || over_bubble {
            st.hide_since = None;
        } else {
            let since = *st.hide_since.get_or_insert(now);
            if now - since >= BUBBLE_HIDE_GRACE {
                st = FloatBubbleState::default();
            }
        }
    }

    if st.target.is_some() {
        crate::app::escape::mark_overlay_visible(ctx);
    }
    ctx.data_mut(|d| d.insert_temp(state_id, st));
    action
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use yinhe_editor_core::profile::Profile;

    /// 测试状态：最近一帧的底栏响应 + 当前跟随档位（底栏只产生动作，档位由调用方落地）。
    #[derive(Default)]
    struct BarState {
        last: Option<PlaybackBarResponse>,
        follow_mode: Option<FollowMode>,
    }

    fn make_bar_harness<'a>(
        doc: Option<&'a Document>,
        is_playing: bool,
        follow_mode: FollowMode,
    ) -> Harness<'a, BarState> {
        make_bar_harness_with(doc, is_playing, follow_mode, Profile::Daw)
    }

    fn make_bar_harness_with<'a>(
        doc: Option<&'a Document>,
        is_playing: bool,
        follow_mode: FollowMode,
        profile: Profile,
    ) -> Harness<'a, BarState> {
        make_bar_harness_with_size(doc, is_playing, follow_mode, profile, 1200.0)
    }

    fn make_bar_harness_with_size<'a>(
        doc: Option<&'a Document>,
        is_playing: bool,
        follow_mode: FollowMode,
        profile: Profile,
        width: f32,
    ) -> Harness<'a, BarState> {
        let settings = AudioSettings::default();
        let view = PlaybackViewState {
            show_arrange: true,
            ..Default::default()
        };
        let mut first_frame = true;
        Harness::builder()
            .allow_missing_glyphs()
            .with_size(egui::vec2(width, 400.0))
            .build_ui_state(
                move |ui, state| {
                    // 第一帧只注册 material-icons 字体（add_font 下一 pass 才生效）。
                    if first_frame {
                        first_frame = false;
                        ui.ctx().add_font(egui_material_icons::font_insert());
                        return;
                    }
                    state.last = Some(show(
                        ui,
                        &PlaybackBarContext {
                            doc,
                            is_playing,
                            is_recording: false,
                            follow_mode: state.follow_mode.unwrap_or(follow_mode),
                            settings: &settings,
                            master_meter: ((0.0, 0.0), (0.0, 0.0)),
                            view: &view,
                            profile,
                            left_panel_open: false,
                            right_tab: None,
                        },
                    ));
                },
                BarState::default(),
            )
    }

    /// 视图岛测试状态：可变的视图快照 + 右栏标签。
    struct ViewBarState {
        view: PlaybackViewState,
        left_panel_open: bool,
        right_tab: Option<crate::right_panel::RightTab>,
        last: Option<PlaybackBarResponse>,
    }

    fn make_view_harness(
        profile: Profile,
        view: PlaybackViewState,
        right_tab: Option<crate::right_panel::RightTab>,
    ) -> Harness<'static, ViewBarState> {
        let settings = AudioSettings::default();
        let mut first_frame = true;
        Harness::builder()
            .allow_missing_glyphs()
            .with_size(egui::vec2(1200.0, 80.0))
            .build_ui_state(
                move |ui, state: &mut ViewBarState| {
                    if first_frame {
                        first_frame = false;
                        ui.ctx().add_font(egui_material_icons::font_insert());
                        return;
                    }
                    let view = state.view;
                    state.last = Some(show(
                        ui,
                        &PlaybackBarContext {
                            doc: None,
                            is_playing: false,
                            is_recording: false,
                            follow_mode: FollowMode::None,
                            settings: &settings,
                            master_meter: ((0.0, 0.0), (0.0, 0.0)),
                            view: &view,
                            profile,
                            left_panel_open: state.left_panel_open,
                            right_tab: state.right_tab,
                        },
                    ));
                },
                ViewBarState {
                    view,
                    left_panel_open: false,
                    right_tab,
                    last: None,
                },
            )
    }

    fn event_at<S>(h: &mut Harness<'_, S>, time: f64, event: egui::Event) {
        h.input_mut().time = Some(time);
        h.event(event);
        h.step();
    }

    fn click_at<S>(h: &mut Harness<'_, S>, pos: egui::Pos2, time: f64) {
        event_at(h, time, egui::Event::PointerMoved(pos));
        event_at(
            h,
            time + 0.001,
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::default(),
            },
        );
        event_at(
            h,
            time + 0.05,
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::default(),
            },
        );
    }

    fn click_label<S>(h: &mut Harness<'_, S>, label: &str, time: f64) {
        let pos = h.get_by_label(label).rect().center();
        click_at(h, pos, time);
    }

    fn last<'a>(h: &'a Harness<'_, BarState>) -> &'a PlaybackBarResponse {
        h.state().last.as_ref().expect("底栏应已渲染")
    }

    /// 播放/暂停按钮：未播放 → 播放动作；播放中 → 暂停动作。
    #[test]
    fn play_button_reports_play_or_pause() {
        let doc = yinhe_test_helpers::make_test_document();
        let mut h = make_bar_harness(Some(&doc), false, FollowMode::None);
        h.step();
        h.step();
        click_label(&mut h, t!("shortcuts.play_toggle").as_ref(), 1.0);
        assert!(last(&h).toggle_play, "未播放时点击应请求播放");
        assert!(!last(&h).pause);

        let mut h = make_bar_harness(Some(&doc), true, FollowMode::None);
        h.step();
        h.step();
        click_label(&mut h, t!("shortcuts.play_toggle").as_ref(), 1.0);
        assert!(last(&h).pause, "播放中点击应请求暂停");
        assert!(!last(&h).toggle_play);
    }

    /// 停止 / 录音 / 循环 / 写入自动化：点击各自产生对应动作。
    #[test]
    fn transport_buttons_report_their_actions() {
        let doc = yinhe_test_helpers::make_test_document();
        let mut h = make_bar_harness(Some(&doc), false, FollowMode::None);
        h.step();
        h.step();

        click_label(&mut h, t!("shortcuts.stop").as_ref(), 1.0);
        assert!(last(&h).stop_play, "停止按钮应请求停止");

        click_label(&mut h, t!("menu.record").as_ref(), 2.0);
        assert!(last(&h).record, "录音按钮应请求录音切换");

        click_label(&mut h, t!("menu.loop").as_ref(), 3.0);
        assert_eq!(last(&h).set_loop, Some(true), "循环默认关，点击应请求打开");

        click_label(&mut h, t!("menu.automation_write").as_ref(), 4.0);
        assert_eq!(
            last(&h).set_automation_write,
            Some(true),
            "写入自动化默认关，点击应请求打开"
        );
    }

    /// 「暂停回到起点」开关：默认关，点击请求打开。
    #[test]
    fn pause_return_toggle_reports_new_value() {
        let doc = yinhe_test_helpers::make_test_document();
        let mut h = make_bar_harness(Some(&doc), false, FollowMode::None);
        h.step();
        h.step();
        click_label(
            &mut h,
            t!("hint.playback.pause_return_to_start").as_ref(),
            1.0,
        );
        assert_eq!(last(&h).set_pause_return_to_start, Some(true));
    }

    /// 跟随按钮：点一下循环切四档，四次回到不跟随。
    /// 底栏不改输入，每点一次把返回的档位喂回去（main_loop 就是这么落地的）。
    #[test]
    fn follow_button_cycles_through_all_modes() {
        let doc = yinhe_test_helpers::make_test_document();
        let mut h = make_bar_harness(Some(&doc), false, FollowMode::None);
        h.step();
        h.step();
        let mut mode = FollowMode::None;
        let mut seen = Vec::new();
        for i in 0..4 {
            click_label(&mut h, t!(mode.label_key()).as_ref(), 1.0 + f64::from(i));
            mode = last(&h).set_follow_mode.expect("点击应产生档位切换");
            seen.push(mode);
            h.state_mut().follow_mode = Some(mode);
            h.step();
        }
        assert_eq!(
            seen,
            vec![
                FollowMode::Centered,
                FollowMode::Page,
                FollowMode::Continuous,
                FollowMode::None,
            ]
        );
    }

    /// 无工程时走带动作不可用（点击不产生动作）。
    #[test]
    fn transport_buttons_disabled_without_document() {
        let mut h = make_bar_harness(None, false, FollowMode::None);
        h.step();
        h.step();
        click_label(&mut h, t!("shortcuts.play_toggle").as_ref(), 1.0);
        assert!(!last(&h).toggle_play, "无工程时播放按钮不应产生动作");
        click_label(&mut h, t!("menu.loop").as_ref(), 2.0);
        assert_eq!(last(&h).set_loop, None);
    }

    /// 图标按钮必须是正方形且同一行。
    #[test]
    fn playback_buttons_are_square_and_in_one_row() {
        let doc = yinhe_test_helpers::make_test_document();
        let mut h = make_bar_harness(Some(&doc), false, FollowMode::None);
        h.step();
        h.step();
        let labels = [
            t!("shortcuts.play_toggle").to_string(),
            t!("shortcuts.stop").to_string(),
            t!("menu.loop").to_string(),
            t!("menu.record").to_string(),
            t!("menu.automation_write").to_string(),
            t!("hint.playback.pause_return_to_start").to_string(),
            t!("follow.none").to_string(),
        ];
        let rects: Vec<egui::Rect> = labels
            .iter()
            .map(|l| h.get_by_label(l.as_str()).rect())
            .collect();
        let btn = crate::theme::ICON_BTN_SIZE;
        for (label, rect) in labels.iter().zip(&rects) {
            assert!(
                (rect.width() - btn).abs() < 0.01 && (rect.height() - btn).abs() < 0.01,
                "{label} 按钮不是 {btn}×{btn}: {rect:?}"
            );
        }
        for pair in rects.windows(2) {
            assert!(
                (pair[0].min.y - pair[1].min.y).abs() < 0.01,
                "按钮不在同一行: {:?} / {:?}",
                pair[0],
                pair[1]
            );
            assert!(
                pair[0].max.x <= pair[1].min.x,
                "按钮水平重叠: {:?} / {:?}",
                pair[0],
                pair[1]
            );
        }
    }

    /// 回归：时间码读数是单行——五个字段的读数同一行、互不重叠、间距紧凑，
    /// 读数行高度贴合 20（下方另有标签行），且不画灰底块。
    #[test]
    fn timecode_fields_stay_in_single_row_without_background() {
        let doc = yinhe_test_helpers::make_test_document();
        let mut h = make_bar_harness(Some(&doc), false, FollowMode::None);
        h.step();
        h.step();

        let fields = [
            (
                "BPM",
                h.get_by_label(t!("hint.timecode.bpm").as_ref()).rect(),
            ),
            (
                "拍号",
                h.get_by_label(t!("hint.timecode.timesig").as_ref()).rect(),
            ),
            (
                "PPQ",
                h.get_by_label(t!("hint.timecode.ppq").as_ref()).rect(),
            ),
            (
                "位置",
                h.get_by_label(t!("hint.timecode.position").as_ref()).rect(),
            ),
            (
                "秒数",
                h.get_by_label(t!("hint.timecode.seconds").as_ref()).rect(),
            ),
        ];
        for (name, rect) in &fields {
            assert!(
                rect.height() <= 20.5,
                "{name} 输入框高度 {}，应贴合读数行高 20（下方另有 12px 标签行）",
                rect.height()
            );
        }
        // 字段宽度随文本自适应：相邻字段之间只剩固定间距（timecode::FIELD_GAP）。
        for pair in fields.windows(2) {
            let (prev_name, prev) = &pair[0];
            let (name, rect) = &pair[1];
            assert!(
                (prev.min.y - rect.min.y).abs() <= 0.5,
                "{prev_name} 与 {name} 不在同一行：{prev:?} / {rect:?}"
            );
            let gap = rect.min.x - prev.max.x;
            assert!(
                (gap - 6.0).abs() <= 0.5,
                "{prev_name} 与 {name} 间距 {gap}，应只剩字段间距 6"
            );
        }

        // 灰底块已去掉：除了行末 64px 的横向电平表，不应再有 track_bg 填充的矩形。
        let wide_block = h.output().shapes.iter().any(|cs| {
            matches!(
                &cs.shape,
                egui::Shape::Rect(r) if r.rect.width() > 100.0 && r.fill == crate::theme::track_bg()
            )
        });
        assert!(!wide_block, "时间码不应再绘制灰底块");
        let meter = h
            .get_by_label(t!("hint.timecode.master_meter").as_ref())
            .rect();
        assert!(meter.width() > meter.height(), "电平表应为横向：{meter:?}");
        let seconds_gap = meter.min.x - fields[4].1.max.x;
        assert!(
            (seconds_gap - 6.0).abs() <= 0.5,
            "电平表与秒数字段间距 {seconds_gap}，应与字段间距一致（6）"
        );
    }

    /// 时间码下排的字段小字标签：5 个都在、用按钮灰、且位于读数行下方。
    #[test]
    fn timecode_field_labels_render_below_values_in_button_gray() {
        let doc = yinhe_test_helpers::make_test_document();
        let mut h = make_bar_harness(Some(&doc), false, FollowMode::None);
        h.step();
        h.step();

        let labels = ["TEMPO", "TIME SIG", "PPQ", "MEA.BEAT.TICK", "MM:SS.mmm"];
        let gray = crate::theme::status_bar_text();
        // 读数行底部：用 BPM 输入框下缘作参照，标签应整体在其下方。
        let value_bottom = h
            .get_by_label(t!("hint.timecode.bpm").as_ref())
            .rect()
            .max
            .y;

        let mut found = std::collections::HashSet::new();
        for cs in &h.output().shapes {
            if let egui::Shape::Text(t) = &cs.shape {
                let text = t.galley.text().to_string();
                if labels.contains(&text.as_str()) {
                    assert_eq!(t.fallback_color, gray, "标签 {text} 应使用按钮灰");
                    assert!(
                        t.pos.y >= value_bottom - 1.0,
                        "标签 {text} 应在读数行下方：label_y={} value_bottom={value_bottom}",
                        t.pos.y
                    );
                    found.insert(text);
                }
            }
        }
        for label in labels {
            assert!(found.contains(label), "缺少字段标签 {label}");
        }
    }

    /// 左视图岛 + 左标签岛 + 中间六座岛（调式 / 走带 / 写入自动化 / 时间码 / 开关 / 键数）
    /// + 右信息岛：同色、等高、岛间 4px、中间整组水平居中，两侧岛贴窗口两侧。
    #[test]
    fn islands_are_centered_and_gapped() {
        let doc = yinhe_test_helpers::make_test_document();
        // 1600 宽：容纳左岛 + 中间 6 岛 + 右岛后仍有余量，验证整组水平居中。
        let bar_width = 1600.0;
        let mut h = make_bar_harness_with_size(
            Some(&doc),
            false,
            FollowMode::None,
            Profile::Daw,
            bar_width,
        );
        h.step();
        h.step();

        let mut islands: Vec<egui::Rect> = h
            .output()
            .shapes
            .iter()
            .filter_map(|cs| match &cs.shape {
                egui::Shape::Rect(r) if r.fill == crate::theme::island_bg() => Some(r.rect),
                _ => None,
            })
            .collect();
        islands.sort_by(|a, b| a.min.x.total_cmp(&b.min.x));
        assert_eq!(
            islands.len(),
            9,
            "应有 9 座岛（左视图岛 + 左标签岛 + 中间 6 座 + 右信息岛）：{islands:?}"
        );
        for rect in &islands {
            assert!(
                (rect.height() - crate::theme::PLAYBACK_ISLAND_H).abs() < 0.01,
                "岛高应统一：{rect:?}"
            );
            assert!(
                (rect.max.y - 392.0).abs() <= 0.5,
                "播放栏岛应贴底（kittest 根 UI 留 8px 边距 → 岛底 392）：{rect:?}"
            );
        }
        // 单按钮岛（写入自动化 = islands[4]）必须是正方形。
        let single_idx = 4usize;
        let single_rect = islands[single_idx];
        assert!(
            (single_rect.width() - single_rect.height()).abs() < 0.01,
            "单按钮岛 {single_idx} 应为正方形：{single_rect:?}"
        );
        // 左视图岛与左标签岛之间同样是标准岛间距，且标签岛不并入视图岛。
        assert!(
            (islands[1].min.x - islands[0].max.x - crate::theme::ISLAND_GAP).abs() < 0.01,
            "左视图岛与标签岛之间应有岛间距: left={:?} labels={:?}",
            islands[0],
            islands[1]
        );
        assert!(
            (islands[1].width() - buttons_island_width(2)).abs() < 0.01,
            "标签岛宽度应只容纳两个标签图标: {:?}",
            islands[1]
        );
        let middle = &islands[2..8];
        for pair in middle.windows(2) {
            let gap = pair[1].min.x - pair[0].max.x;
            assert!(
                (gap - crate::theme::ISLAND_GAP).abs() < 0.01,
                "岛间距应统一为 {}：实际 {gap}",
                crate::theme::ISLAND_GAP
            );
        }
        // 中间组相对整栏（左右岛外缘之间）水平居中。
        let center = (middle[0].min.x + middle[5].max.x) * 0.5;
        let bar_center = (islands[0].min.x + islands[8].max.x) * 0.5;
        assert!(
            (center - bar_center).abs() < 1.5,
            "中间岛组应相对整栏居中：center={center} bar_center={bar_center}"
        );
        // 左右岛贴窗口两侧，左右留白对称（信息岛与左岛同边距）。
        assert!(islands[0].min.x < 30.0, "左岛应贴左缘: {:?}", islands[0]);
        let left_margin = islands[0].min.x;
        let right_margin = bar_width - islands[8].max.x;
        assert!(
            (left_margin - right_margin).abs() < 1.0,
            "右信息岛应贴右缘且与左岛边距对称：left={left_margin} right={right_margin} rect={:?}",
            islands[8]
        );
        assert!(
            islands[8].min.x - middle[5].max.x >= crate::theme::ISLAND_GAP - 0.5,
            "中间组与右岛不得重叠: {:?} / {:?}",
            middle[5],
            islands[8]
        );
    }

    /// 回归：播放中时间码不能抖——光标走动时拍内 tick 从 3 位跨到 4 位（分母=1 的拍号段，
    /// 即 `200.1.960` → `200.1.1920` 的场景），时间码岛宽、字段位置与两侧按钮都不动。
    #[test]
    fn timecode_island_does_not_jitter_while_playing() {
        #[derive(Default)]
        struct Sweep {
            tick: f64,
        }
        let mut doc = yinhe_test_helpers::make_test_document();
        {
            let model = std::sync::Arc::make_mut(&mut doc.data.model);
            std::sync::Arc::make_mut(&mut model.conductor)
                .time_sig
                .clear();
            model.tick_length = 1_000_000;
            model.meta.default_time_sig = (4, 0); // 拍长 = ppq*4，tick 可到 4 位
            model.rebuild_tempo_map();
        }
        let settings = AudioSettings::default();
        let mut first_frame = true;
        let mut h = Harness::builder()
            .allow_missing_glyphs()
            .with_size(egui::vec2(1200.0, 80.0))
            .build_ui_state(
                move |ui, state: &mut Sweep| {
                    if first_frame {
                        first_frame = false;
                        ui.ctx().add_font(egui_material_icons::font_insert());
                        return;
                    }
                    doc.edit.cursor_tick = Some(state.tick);
                    show(
                        ui,
                        &PlaybackBarContext {
                            doc: Some(&doc),
                            is_playing: true,
                            is_recording: false,
                            follow_mode: FollowMode::None,
                            settings: &settings,
                            master_meter: ((0.0, 0.0), (0.0, 0.0)),
                            view: &PlaybackViewState {
                                show_arrange: true,
                                ..Default::default()
                            },
                            profile: Profile::Daw,
                            left_panel_open: false,
                            right_tab: None,
                        },
                    );
                },
                Sweep::default(),
            );
        h.step();
        h.step();

        let mut island_w = Vec::new();
        let mut bpm_x = Vec::new();
        // 分母=1 时拍长 1920：959 是 3 位 tick，960/1919 是 4 位——位数真实切换。
        for tick in [0.0, 959.0, 960.0, 1_919.0, 19_200.0, 192_000.0, 999_999.0] {
            h.state_mut().tick = tick;
            h.step();
            let widest = h
                .output()
                .shapes
                .iter()
                .filter_map(|cs| match &cs.shape {
                    egui::Shape::Rect(r) if r.fill == crate::theme::island_bg() => Some(r.rect),
                    _ => None,
                })
                .max_by(|a, b| a.width().total_cmp(&b.width()))
                .expect("应绘制时间码岛");
            island_w.push(widest.width());
            bpm_x.push(
                h.get_by_label(t!("hint.timecode.bpm").as_ref())
                    .rect()
                    .min
                    .x,
            );
        }
        assert!(
            island_w.windows(2).all(|w| w[0] == w[1]),
            "时间码岛宽在播放中变了：{island_w:?}"
        );
        assert!(
            bpm_x.windows(2).all(|w| w[0] == w[1]),
            "时间码字段位置在播放中变了：{bpm_x:?}"
        );
        // 左右岛的按钮都不能被岛宽推动（整组居中时岛宽变化会让两侧岛反向移动）。
        let right_x = h
            .get_by_label(t!("hint.playback.pause_return_to_start").as_ref())
            .rect()
            .min
            .x;
        let left_x = h
            .get_by_label(t!("shortcuts.play_toggle").as_ref())
            .rect()
            .min
            .x;
        h.state_mut().tick = 1_919.0; // 4 位 tick
        h.step();
        assert_eq!(
            h.get_by_label(t!("hint.playback.pause_return_to_start").as_ref())
                .rect()
                .min
                .x,
            right_x,
            "右侧按钮被时间码岛宽推动了"
        );
        assert_eq!(
            h.get_by_label(t!("shortcuts.play_toggle").as_ref())
                .rect()
                .min
                .x,
            left_x,
            "左侧按钮被时间码岛宽推动了"
        );
    }

    /// 黑乐谱工作区不显示录音 / 写入自动化（DAW 独占），DAW 显示。
    #[test]
    fn recording_buttons_follow_profile_cap() {
        let doc = yinhe_test_helpers::make_test_document();
        for (profile, expect) in [(Profile::Daw, true), (Profile::BlackMidi, false)] {
            let mut h = make_bar_harness_with(Some(&doc), false, FollowMode::None, profile);
            h.step();
            h.step();
            for key in ["menu.record", "menu.automation_write"] {
                let label = t!(key).to_string();
                let found = h.query_by_label(label.as_str()).is_some();
                assert_eq!(found, expect, "{profile:?} 的 {key} 可见性不对");
            }
        }
    }

    /// 键数岛：点 256 请求把 PR 键数切成 256（默认 128）。
    #[test]
    fn key_count_island_requests_key_count() {
        let doc = yinhe_test_helpers::make_test_document();
        assert_eq!(doc.edit.pianoroll_view.layout.count, 128, "默认键数");
        let mut h = make_bar_harness(Some(&doc), false, FollowMode::None);
        h.step();
        h.step();
        click_label(&mut h, "256", 1.0);
        assert_eq!(last(&h).set_key_count, Some(256));
    }

    /// 音符标签开关：点击发出取反请求（开启/关闭状态来自设置）。
    #[test]
    fn tag_button_toggles_note_labels() {
        let doc = yinhe_test_helpers::make_test_document();
        let mut h = make_bar_harness(Some(&doc), false, FollowMode::None);
        h.step();
        h.step();
        let label = t!("hint.playback.note_labels").to_string();
        click_label(&mut h, &label, 1.0);
        assert_eq!(last(&h).set_show_note_labels, Some(false));
    }

    /// 事件矩阵：打开后走带/卷帘两列独立控制，点击 MARKER 走带只改走带状态。
    #[test]
    fn event_matrix_merges_ar_and_pr_rows() {
        let doc = yinhe_test_helpers::make_test_document();
        let mut h = make_bar_harness(Some(&doc), false, FollowMode::None);
        h.step();
        h.step();
        let label = t!("hint.playback.events_menu").to_string();
        click_label(&mut h, &label, 1.0);
        h.step();
        let ar = t!("sel.pos_ar");
        let pr = t!("sel.pos_pr");
        let marker_ar = format!("MARKER {ar}");
        click_label(&mut h, &marker_ar, 2.0);
        let resp = last(&h);
        assert!(
            resp.set_event_rows_ar
                .as_ref()
                .is_some_and(|s| s.is_visible(yinhe_types::EventRowKind::Marker)),
            "走带应开启 MARKER 行"
        );
        assert!(
            resp.set_event_rows_pr.is_none(),
            "卷帘状态不应被走带点击改动"
        );

        // LOOP 行两列也必须独立：点击走带列只改走带的 Loop 可见性。
        let loop_ar = format!("LOOP {ar}");
        click_label(&mut h, &loop_ar, 3.0);
        let resp = last(&h);
        assert!(
            resp.set_event_rows_ar
                .as_ref()
                .is_some_and(|s| s.is_visible(yinhe_types::EventRowKind::Loop)),
            "走带应可独立开启 LOOP 行"
        );
        assert!(
            resp.set_event_rows_pr.is_none(),
            "卷帘 LOOP 状态不应跟随走带点击"
        );
        let loop_pr = format!("LOOP {pr}");
        click_label(&mut h, &loop_pr, 4.0);
        let resp = last(&h);
        assert!(
            resp.set_event_rows_pr
                .as_ref()
                .is_some_and(|s| s.is_visible(yinhe_types::EventRowKind::Loop)),
            "卷帘应可独立开启 LOOP 行"
        );
        assert!(
            resp.set_event_rows_ar.is_none(),
            "走带 LOOP 状态不应被卷帘点击改动"
        );
    }

    /// 事件矩阵必须完整显示最后一行并保持表头与复选框列对齐。
    #[test]
    fn event_matrix_popup_shows_all_rows_and_aligns_columns() {
        let doc = yinhe_test_helpers::make_test_document();
        let mut h = make_bar_harness(Some(&doc), false, FollowMode::None);
        h.step();
        h.step();
        let label = t!("hint.playback.events_menu").to_string();
        click_label(&mut h, &label, 1.0);
        h.step();
        let ar = t!("sel.pos_ar").to_string();
        let pr = t!("sel.pos_pr").to_string();
        let events_btn = h
            .get_by_label(t!("hint.playback.events_menu").as_ref())
            .rect();
        for kind in yinhe_types::EventRowKind::ALL {
            let row = h.get_by_label(kind.label()).rect();
            assert!(
                row.max.y <= events_btn.min.y && row.min.y >= 0.0,
                "事件行 {} 必须完整显示在弹层内且不压到播放栏: row={row:?} button={events_btn:?}",
                kind.label()
            );
        }
        let header_ar = h.get_by_label(&ar).rect();
        let header_pr = h.get_by_label(&pr).rect();
        let marker_ar = h.get_by_label(&format!("MARKER {ar}")).rect();
        let marker_pr = h.get_by_label(&format!("MARKER {pr}")).rect();
        assert!(
            (header_ar.center().x - marker_ar.center().x).abs() <= 0.6,
            "走带表头与复选框列应中心对齐: header={header_ar:?} row={marker_ar:?}"
        );
        assert!(
            (header_pr.center().x - marker_pr.center().x).abs() <= 0.6,
            "卷帘表头与复选框列应中心对齐: header={header_pr:?} row={marker_pr:?}"
        );
    }

    /// 工作调式选择器位于播放按键左侧，固定宽度不因调式名变化推动按钮。
    #[test]
    fn scale_selector_sits_left_of_transport_with_fixed_width() {
        let mut doc = yinhe_test_helpers::make_test_document();
        doc.edit.working_scale = Some((0, yinhe_types::ScaleType::Major));
        let mut h = make_bar_harness(Some(&doc), false, FollowMode::None);
        h.step();
        h.step();
        let scale = h
            .get_by_label(t!("hint.playback.scale_selector").as_ref())
            .rect();
        let play = h.get_by_label(t!("shortcuts.play_toggle").as_ref()).rect();
        assert!(scale.max.x <= play.min.x, "调式选择器应在播放按钮左侧");
        let w = scale.width();
        drop(h);
        doc.edit.working_scale = Some((0, yinhe_types::ScaleType::DoubleHarmonicMajor));
        let mut h = make_bar_harness(Some(&doc), false, FollowMode::None);
        h.step();
        h.step();
        let scale2 = h
            .get_by_label(t!("hint.playback.scale_selector").as_ref())
            .rect();
        assert!(
            (scale2.width() - w).abs() < 0.01,
            "调式名变化不应改变选择器宽度"
        );
    }

    /// 回归：播放栏必须在状态栏上方（egui 的 bottom Panel 先画的贴最底）。
    #[test]
    fn playback_bar_sits_above_status_bar() {
        let settings = AudioSettings::default();
        let view = PlaybackViewState {
            show_arrange: true,
            ..Default::default()
        };
        let mut first_frame = true;
        let mut h = Harness::builder()
            .allow_missing_glyphs()
            .with_size(egui::vec2(1200.0, 200.0))
            .build_ui_state(
                move |ui, _| {
                    if first_frame {
                        first_frame = false;
                        ui.ctx().add_font(egui_material_icons::font_insert());
                        return;
                    }
                    let mut show_mem = false;
                    crate::chrome::status_bar::show(ui, 0.0, 0.0, 60.0, None, &mut show_mem);
                    show(
                        ui,
                        &PlaybackBarContext {
                            doc: None,
                            is_playing: false,
                            is_recording: false,
                            follow_mode: FollowMode::None,
                            settings: &settings,
                            master_meter: ((0.0, 0.0), (0.0, 0.0)),
                            view: &view,
                            profile: Profile::Daw,
                            left_panel_open: false,
                            right_tab: None,
                        },
                    );
                },
                (),
            );
        h.step();
        h.step();
        let play = h.get_by_label(t!("shortcuts.play_toggle").as_ref()).rect();
        let cpu = h.get_by_label("CPU").rect();
        assert!(
            play.max.y <= cpu.min.y,
            "播放栏应在状态栏上方: play={play:?} cpu={cpu:?}"
        );
    }

    /// 视图岛：DAW 显示 5 个按钮，黑乐谱只显示 AR / PR。
    #[test]
    fn view_island_respects_profile_caps() {
        let mut h = make_view_harness(
            Profile::Daw,
            PlaybackViewState {
                show_arrange: true,
                ..Default::default()
            },
            None,
        );
        h.step();
        h.step();
        for key in [
            "hint.mode_arrange",
            "hint.pr_toggle",
            "hint.mode_mix",
            "hint.dock_toggle",
            "hint.meter_toggle",
        ] {
            let label = t!(key).to_string();
            assert!(
                h.query_by_label(label.as_str()).is_some(),
                "DAW 应显示 {key}"
            );
        }

        let mut h = make_view_harness(
            Profile::BlackMidi,
            PlaybackViewState {
                show_arrange: true,
                ..Default::default()
            },
            None,
        );
        h.step();
        h.step();
        assert!(h.query_by_label(t!("hint.mode_arrange").as_ref()).is_some());
        assert!(h.query_by_label(t!("hint.pr_toggle").as_ref()).is_some());
        for key in ["hint.mode_mix", "hint.dock_toggle", "hint.meter_toggle"] {
            let label = t!(key).to_string();
            assert!(
                h.query_by_label(label.as_str()).is_none(),
                "黑乐谱不应显示 {key}"
            );
        }
    }

    /// 点击视图按钮：开着时请求关闭；只剩一个视图时点击不产生请求。
    #[test]
    fn view_button_requests_toggle_and_guards_last_view() {
        let mut h = make_view_harness(
            Profile::Daw,
            PlaybackViewState {
                show_arrange: true,
                show_pianoroll: true,
                ..Default::default()
            },
            None,
        );
        h.step();
        h.step();
        click_label(&mut h, t!("hint.mode_arrange").as_ref(), 1.0);
        assert_eq!(
            h.state().last.as_ref().unwrap().set_view,
            Some((ViewSwitch::Arrange, false)),
            "AR + PR 同开时点击 AR 应请求关闭"
        );

        // 只剩 AR：点击应被忽略。
        let mut h = make_view_harness(
            Profile::Daw,
            PlaybackViewState {
                show_arrange: true,
                ..Default::default()
            },
            None,
        );
        h.step();
        h.step();
        click_label(&mut h, t!("hint.mode_arrange").as_ref(), 1.0);
        assert_eq!(
            h.state().last.as_ref().unwrap().set_view,
            None,
            "最后一个视图不能关"
        );
    }

    /// 左右栏按钮：激活态跟随面板开关，点击请求切换。
    #[test]
    fn panel_buttons_toggle_left_and_right_panels() {
        let mut h = make_view_harness(
            Profile::Daw,
            PlaybackViewState {
                show_arrange: true,
                ..Default::default()
            },
            None,
        );
        h.step();
        h.step();
        click_label(&mut h, t!("hint.left_panel").as_ref(), 1.0);
        assert!(h.state().last.as_ref().unwrap().toggle_left_panel);
        click_label(&mut h, t!("hint.right_panel").as_ref(), 2.0);
        assert!(h.state().last.as_ref().unwrap().toggle_right_panel);

        let mut h = make_view_harness(
            Profile::Daw,
            PlaybackViewState {
                show_arrange: true,
                ..Default::default()
            },
            Some(crate::right_panel::RightTab::Info),
        );
        h.step();
        h.step();
        click_label(&mut h, t!("hint.right_panel").as_ref(), 1.0);
        assert!(h.state().last.as_ref().unwrap().toggle_right_panel);
    }

    /// 浮动气泡状态机：悬停延迟显示；右键固定；Esc 关闭。
    #[test]
    fn float_bubble_hover_delay_and_pin() {
        let ctx = egui::Context::default();
        ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.ctx().add_font(egui_material_icons::font_insert());
        })
        .drop_without_applying_deltas();
        let view = PlaybackViewState {
            show_arrange: true,
            ..Default::default()
        };
        let rect = egui::Rect::from_min_size(egui::pos2(100.0, 700.0), egui::vec2(20.0, 20.0));
        let mut buttons = vec![PanelButtonInfo {
            switch: ViewSwitch::Pianoroll,
            rect,
            hovered: true,
            secondary_clicked: false,
        }];
        let run = |time: f64, events: Vec<egui::Event>, buttons: &[PanelButtonInfo]| {
            let mut input = egui::RawInput {
                time: Some(time),
                ..Default::default()
            };
            input.events = events;
            ctx.run_ui(input, |ui| {
                float_bubble(ui.ctx(), buttons, &view);
            })
            .drop_without_applying_deltas();
        };
        let state = |ctx: &egui::Context| -> FloatBubbleState {
            ctx.data_mut(|d| d.get_temp(egui::Id::unique("playback_bar_float_bubble")))
                .unwrap_or_default()
        };

        run(0.0, Vec::new(), &buttons);
        assert_eq!(state(&ctx).target, None, "悬停首帧不应立即弹出");
        run(0.3, Vec::new(), &buttons);
        assert_eq!(
            state(&ctx).target,
            Some(ViewSwitch::Pianoroll),
            "停留 0.25s 后应弹出气泡"
        );
        buttons[0].secondary_clicked = true;
        run(0.4, Vec::new(), &buttons);
        assert!(state(&ctx).pinned, "右键应固定气泡");
        buttons[0].secondary_clicked = false;
        run(
            0.5,
            vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::default(),
            }],
            &buttons,
        );
        assert_eq!(state(&ctx).target, None, "Esc 应关闭气泡");
    }

    /// 回归：气泡水平居中不受窗口在显示器上的位置影响。
    #[test]
    fn bubble_center_unaffected_by_window_origin() {
        let ctx = egui::Context::default();
        ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.ctx().add_font(egui_material_icons::font_insert());
        })
        .drop_without_applying_deltas();

        let view = PlaybackViewState {
            show_arrange: true,
            ..Default::default()
        };
        let btn_rect = egui::Rect::from_min_size(egui::pos2(90.0, 700.0), egui::vec2(20.0, 20.0));
        let buttons = vec![PanelButtonInfo {
            switch: ViewSwitch::Pianoroll,
            rect: btn_rect,
            hovered: true,
            secondary_clicked: false,
        }];
        let run = |time: f64| {
            let mut input = egui::RawInput {
                time: Some(time),
                ..Default::default()
            };
            input.viewports.insert(
                egui::ViewportId::ROOT,
                egui::ViewportInfo {
                    inner_rect: Some(egui::Rect::from_min_size(
                        egui::pos2(300.0, 50.0),
                        egui::vec2(960.0, 32.0),
                    )),
                    ..Default::default()
                },
            );
            ctx.run_ui(input, |ui| {
                float_bubble(ui.ctx(), &buttons, &view);
            })
            .drop_without_applying_deltas();
        };
        run(0.0);
        run(0.3);
        let area = ctx
            .memory(|m| m.area_rect(egui::Id::unique("playback_bar_float_bubble").with("area")))
            .expect("停留 0.3s 后气泡应已显示");
        assert!(
            (area.center().x - btn_rect.center().x).abs() <= 2.0,
            "气泡应居中于按钮上方: area={area:?} button={btn_rect:?}"
        );
    }

    /// 回归：88/128/256 的选中项必须画与拖动模式同款的淡底框，
    /// 不能只靠文字变色（用户反馈"选中的图标有个框"要复用到这里）。
    #[test]
    fn key_count_active_has_selected_frame() {
        let doc = yinhe_test_helpers::make_test_document();
        let mut h = make_bar_harness(Some(&doc), false, FollowMode::None);
        h.step();
        h.step();
        let mut key_rect: Option<egui::Rect> = None;
        let mut frames: Vec<egui::Rect> = Vec::new();
        fn walk(
            shape: &egui::Shape,
            key_rect: &mut Option<egui::Rect>,
            frames: &mut Vec<egui::Rect>,
        ) {
            match shape {
                egui::Shape::Text(t) if t.galley.text() == "128" => {
                    *key_rect = Some(egui::Rect::from_min_size(t.pos, t.galley.size()));
                }
                egui::Shape::Rect(r) if r.fill == crate::theme::accent_soft() => {
                    frames.push(r.rect);
                }
                egui::Shape::Vec(v) => {
                    for s in v {
                        walk(s, key_rect, frames);
                    }
                }
                _ => {}
            }
        }
        for cs in &h.output().shapes {
            walk(&cs.shape, &mut key_rect, &mut frames);
        }
        let key = key_rect.expect("应绘制键数按钮 128");
        let center = key.center();
        assert!(
            frames.iter().any(|r| r.contains(center)),
            "选中键数 128 应有 accent_soft 淡底框：key={key:?} frames={frames:?}"
        );
    }
}
