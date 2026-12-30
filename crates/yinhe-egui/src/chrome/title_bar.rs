//! 自定义标题栏：中央标题按钮（`歌名 - Yinhe`，点击打开统一面板）、
//! 窗口拖动、双击最大化、非 macOS 窗口按钮。
//!
//! 交互全部用手动指针追踪（TitlePress 跨帧状态），不注册
//! egui interact widget——ui.interact 的 hit-test 兜底会在按钮附近把
//! 拖拽归属抢走，导致误触发窗口移动或吞掉点击（action_bar 同款问题）。

/// 标题栏右侧按钮（图钉/设置/窗口控制）绘制模块；
/// macOS 窗口控制使用系统红绿灯，仅图钉/设置参与绘制。
mod buttons;
mod menus;
mod paint;
mod popup;

use eframe::egui;
use rust_i18n::t;

use paint::BarMetrics;
use yinhe_editor_core::document::Document;

use super::action_bar::{ActionBarContext, ActionBarResponse};
use crate::chrome::welcome::WelcomeAction;
use crate::widgets::toast::Notifications;
use crate::widgets::toast::model::{TitleBarLiveStatus, ToastActionKind};

/// 标题栏高度（32px，不随菜单/按钮迁移改变）。
pub(crate) const TITLE_BAR_HEIGHT: f32 = crate::theme::TITLE_BAR_H;

/// 标题栏一帧的渲染结果：菜单动作（与快捷操作栏合并落地）与统一面板/通知动作。
pub(crate) struct TitleBarOutcome {
    pub menu: ActionBarResponse,
    pub action: Option<TitleBarAction>,
}

/// 标题栏渲染返回的动作；统一动作走 `App::handle_welcome_action`。
pub(crate) enum TitleBarAction {
    Welcome(WelcomeAction),
    /// 通知条上的「打开文件夹」：在文件管理器中定位导出文件
    RevealInFolder(std::path::PathBuf),
    /// 通知条上的「重置音频」：重置输出设备并重连引擎
    ResetAudio,
    /// 切换应用级窗口置顶（会话内有效，子窗口继承）
    ToggleWindowPin,
    /// 打开设置对话框（与文件菜单同一个入口）
    OpenSettings,
}

/// 打开标题栏统一面板（文件菜单「欢迎页面」与标题按钮共用入口）。
pub(crate) fn open_launcher(ctx: &egui::Context) {
    let mut state: popup::PopupState = ctx
        .data_mut(|d| d.get_temp(popup::state_id()))
        .unwrap_or_default();
    state.open = true;
    ctx.data_mut(|d| d.insert_temp(popup::state_id(), state));
    ctx.request_repaint();
}

/// 收起标题栏统一面板（进入编辑 / 新建 / 打开时调用）。
pub(crate) fn close_launcher(ctx: &egui::Context) {
    let mut state: popup::PopupState = ctx
        .data_mut(|d| d.get_temp(popup::state_id()))
        .unwrap_or_default();
    if state.open {
        state.open = false;
        ctx.data_mut(|d| d.insert_temp(popup::state_id(), state));
        ctx.request_repaint();
    }
}

/// 指针在标题栏按下时的归属（跨帧保存，抬起时决定动作）。
#[derive(Clone, Copy)]
enum PressKind {
    Title,
    Pin,
    Settings,
    WindowClose,
    WindowMaximize,
    WindowMinimize,
    Blank,
}

/// 按下但尚未达到拖拽阈值的待定状态。
#[derive(Clone)]
struct TitlePress {
    kind: PressKind,
    pos: egui::Pos2,
    /// 空白区按下且已发送 StartDrag（每按只发一次，防系统拖拽中重发）。
    win_drag_sent: bool,
}

/// Draw the custom title bar at the top of the window.
/// Returns an optional action for the caller to perform.
pub(crate) fn show(
    ui: &mut egui::Ui,
    documents: &[Document],
    active_doc: Option<usize>,
    menu_ctx: &mut ActionBarContext<'_>,
    window_pinned: bool,
    notifications: &mut Notifications,
    live_status: Option<&TitleBarLiveStatus>,
) -> TitleBarOutcome {
    let mut action = None;
    let mut menu = ActionBarResponse::default();
    egui::Panel::top("title_bar")
        .show_separator_line(false)
        .frame(egui::Frame {
            fill: crate::theme::workspace_bg(),
            inner_margin: egui::Margin::ZERO,
            outer_margin: egui::Margin::ZERO,
            ..Default::default()
        })
        .show(ui, |ui| {
            // macOS 原生全屏（新桌面）时系统红绿灯隐藏，收回为它预留的空间
            let fullscreen = ui.input(|i| i.viewport().fullscreen).unwrap_or(false);
            // 菜单文字宽度随语言/字体缩放变化：先实测，再据此排布标题栏几何与菜单条。
            let menu_widths = menus::button_widths(ui);
            let m = BarMetrics::new(
                ui.max_rect(),
                fullscreen,
                crate::chrome::titlebar_layout::menu_strip_width(&menu_widths),
            );
            let painter = ui.painter().clone();

            // ── 左侧常驻菜单条（文件/编辑/操作/视图/插入/播放）──
            menu = menus::show(ui, m.menu_rect, &menu_widths, menu_ctx);

            // ── 中央标题按钮：歌名 - Yinhe / Yinhe ──
            let title_geom = paint::layout_title(ui, &painter, &m, documents, active_doc);
            let title_rect = title_geom.rect;
            let a11y_title = active_doc
                .and_then(|i| documents.get(i))
                .map(|doc| {
                    if doc.file_name.is_empty() {
                        "Yinhe".to_string()
                    } else {
                        format!("{} - Yinhe", doc.file_name)
                    }
                })
                .unwrap_or_else(|| "Yinhe".to_string());
            crate::ui_kit::a11y::node(
                ui,
                ui.make_persistent_id("a11y_title_button"),
                egui::Role::Button,
                a11y_title,
                title_rect,
            );

            // ── 标题右侧的通知/加载进度区（到右侧按钮区左缘为止）──
            let notif_left = title_rect.max.x + 8.0;
            let notif_right = (m.content_right() - 8.0).max(notif_left);
            let notif_area = egui::Rect::from_min_max(
                egui::pos2(notif_left, m.bar_rect.min.y),
                egui::pos2(notif_right, m.bar_rect.max.y),
            );
            let notif_rect = notifications.show_title_bar(ui, notif_area, 18.0, live_status);
            // 通知条上的「重置音频」等动作只记意图，由主循环执行（通知层拿不到 App）。
            if let Some(kind) = notifications.take_action()
                && let Some(a) = deferred_action(kind)
            {
                action = Some(a);
            }

            // 状态栏讲解行：悬停标题栏面板本身（控件提示由各控件以高优先级覆盖）
            let pointer_pos = ui
                .input(|i| i.pointer.interact_pos())
                .or_else(|| ui.input(|i| i.pointer.hover_pos()));
            if pointer_pos.is_some_and(|p| m.bar_rect.contains(p)) {
                crate::widgets::hint::set_region(ui.ctx(), t!("hint.panel.title_bar"));
            }

            // ── 右侧按钮矩形（图钉/设置/非 macOS 窗口按钮）──
            let right_controls = crate::ui_kit::layout::main_right_controls(
                m.bar_rect,
                crate::ui_kit::layout::ControlSide::current(),
            );

            // 空白区（菜单/标题/通知/右侧按钮之外）：窗口拖动 + 双击最大化
            let in_blank_area = |pos: egui::Pos2| {
                m.bar_rect.contains(pos)
                    && !m.menu_rect.contains(pos)
                    && !title_rect.contains(pos)
                    && !notif_rect.contains(pos)
                    && !right_controls.contains(pos)
            };

            let press_id = ui.scope_id().with("title_bar_press");
            let mut press: Option<TitlePress> = ui.data_mut(|d| d.get_temp(press_id));
            let button_pressed =
                ui.input(|i| i.pointer.button_pressed(egui::PointerButton::Primary));
            let button_released =
                ui.input(|i| i.pointer.button_released(egui::PointerButton::Primary));
            let pointer_down = ui.input(|i| i.pointer.button_down(egui::PointerButton::Primary));
            let max_click_dist = egui::InputOptions::default().max_click_dist;

            // ── 记录按下归属 ──
            if press.is_none()
                && button_pressed
                && let Some(pos) = pointer_pos
                && m.bar_rect.contains(pos)
            {
                let kind = if m.menu_rect.contains(pos) {
                    None
                } else if title_rect.contains(pos) {
                    Some(PressKind::Title)
                } else if right_controls.settings.contains(pos) {
                    Some(PressKind::Settings)
                } else if right_controls.pin.contains(pos) {
                    Some(PressKind::Pin)
                } else if right_controls.close.is_some_and(|r| r.contains(pos)) {
                    Some(PressKind::WindowClose)
                } else if right_controls.maximize.is_some_and(|r| r.contains(pos)) {
                    Some(PressKind::WindowMaximize)
                } else if right_controls.minimize.is_some_and(|r| r.contains(pos)) {
                    Some(PressKind::WindowMinimize)
                } else if in_blank_area(pos) {
                    Some(PressKind::Blank)
                } else {
                    None
                };
                if let Some(kind) = kind {
                    press = Some(TitlePress {
                        kind,
                        pos,
                        win_drag_sent: false,
                    });
                }
            }

            // ── 空白区按住拖动 → 启动系统窗口拖动（每按只发一次）──
            if let Some(p) = press.as_mut()
                && matches!(p.kind, PressKind::Blank)
                && !p.win_drag_sent
                && pointer_down
                && let Some(cur) = pointer_pos
                && (cur - p.pos).length() >= max_click_dist
            {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
                p.win_drag_sent = true;
            }

            // ── 统一面板状态 ──
            let mut popup_state: popup::PopupState = ui
                .data_mut(|d| d.get_temp(popup::state_id()))
                .unwrap_or_default();
            let mut popup_toggled = false;
            let popup_was_open = popup_state.open;

            // ── 抬起：标题按钮开合面板 / 窗口按钮 / 清空待定 ──
            if (button_released || !pointer_down)
                && let Some(p) = press.take()
                && button_released
                && let Some(release) = pointer_pos
                && (release - p.pos).length() < max_click_dist
            {
                match p.kind {
                    PressKind::Title => {
                        if title_rect.contains(release) {
                            popup_state.open = !popup_state.open;
                            popup_toggled = true;
                        }
                    }
                    PressKind::Pin => {
                        if right_controls.pin.contains(release) {
                            action = Some(TitleBarAction::ToggleWindowPin);
                        }
                    }
                    PressKind::Settings => {
                        if right_controls.settings.contains(release) {
                            action = Some(TitleBarAction::OpenSettings);
                        }
                    }
                    PressKind::WindowClose => {
                        if right_controls.close.is_some_and(|r| r.contains(release)) {
                            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                    }
                    PressKind::WindowMaximize => {
                        if right_controls.maximize.is_some_and(|r| r.contains(release)) {
                            let maximized = ui.input(|i| i.viewport().maximized.unwrap_or(false));
                            ui.ctx()
                                .send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
                        }
                    }
                    PressKind::WindowMinimize => {
                        if right_controls.minimize.is_some_and(|r| r.contains(release)) {
                            ui.ctx()
                                .send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                        }
                    }
                    PressKind::Blank => {}
                }
            }

            // ── 绘制标题、右侧图钉/设置与窗口按钮 ──
            paint::paint_title(&painter, ui, &title_geom);
            buttons::paint_icon_buttons(
                ui,
                right_controls.pin,
                window_pinned,
                right_controls.settings,
            );
            let pin_label = if window_pinned {
                t!("hint.title_bar.unpin")
            } else {
                t!("hint.title_bar.pin")
            };
            crate::ui_kit::a11y::node_button(
                ui,
                ui.make_persistent_id("a11y_title_pin"),
                pin_label,
                right_controls.pin,
                "titlebar.pin",
            );
            crate::ui_kit::a11y::node_button(
                ui,
                ui.make_persistent_id("a11y_title_settings"),
                t!("hint.title_bar.settings"),
                right_controls.settings,
                "titlebar.settings",
            );
            #[cfg(not(target_os = "macos"))]
            {
                let win_btn_rects = right_controls
                    .window_buttons()
                    .expect("非 macOS 标题栏应有三个窗口按钮");
                let maximized = ui.input(|i| i.viewport().maximized.unwrap_or(false));
                buttons::paint_window_buttons(ui, &win_btn_rects, maximized);
                // 手绘窗口按钮也要能被读屏找到；macOS 用系统红绿灯，不需要。
                crate::ui_kit::a11y::node_button(
                    ui,
                    ui.make_persistent_id("a11y_win_close"),
                    t!("hint.title_bar.win_close"),
                    win_btn_rects.0,
                    "window.close",
                );
                crate::ui_kit::a11y::node_button(
                    ui,
                    ui.make_persistent_id("a11y_win_max"),
                    t!("hint.title_bar.win_max"),
                    win_btn_rects.1,
                    "window.maximize",
                );
                crate::ui_kit::a11y::node_button(
                    ui,
                    ui.make_persistent_id("a11y_win_min"),
                    t!("hint.title_bar.win_min"),
                    win_btn_rects.2,
                    "window.minimize",
                );
            }

            // ── 空白区双击最大化/还原 ──
            const DOUBLE_CLICK_MS: f64 = 400.0;
            let dbl_id = ui.scope_id().with("title_bar_dbl_click");
            if ui.input(|i| i.pointer.button_clicked(egui::PointerButton::Primary))
                && let Some(pos) = pointer_pos
                && in_blank_area(pos)
            {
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

            // ── 悬停讲解行（手动指针追踪；高优先级覆盖面板提示）──
            if let Some(pos) = pointer_pos {
                if right_controls.pin.contains(pos) {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    crate::widgets::hint::set(
                        ui.ctx(),
                        if window_pinned {
                            t!("hint.title_bar.unpin")
                        } else {
                            t!("hint.title_bar.pin")
                        },
                    );
                } else if right_controls.settings.contains(pos) {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    crate::widgets::hint::set(ui.ctx(), t!("hint.title_bar.settings"));
                } else if title_rect.contains(pos)
                    && press.as_ref().is_none_or(|p| !p.win_drag_sent)
                {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    crate::widgets::hint::set(ui.ctx(), t!("hint.title_bar.app_title"));
                } else if in_blank_area(pos) {
                    let last: f64 = ui.data_mut(|d| d.get_persisted(dbl_id)).unwrap_or(0.0);
                    let now = ui.input(|i| i.time);
                    let pending = last > 0.0 && now - last < DOUBLE_CLICK_MS / 1000.0;
                    crate::widgets::hint::set(
                        ui.ctx(),
                        if pending {
                            t!("hint.title_bar.double_click")
                        } else {
                            t!("hint.title_bar.drag_window")
                        },
                    );
                }
            }
            #[cfg(not(target_os = "macos"))]
            if let Some(pos) = pointer_pos
                && let Some((close, maximize, minimize)) = right_controls.window_buttons()
            {
                if close.contains(pos) {
                    crate::widgets::hint::set(ui.ctx(), t!("hint.title_bar.win_close"));
                } else if maximize.contains(pos) {
                    crate::widgets::hint::set(ui.ctx(), t!("hint.title_bar.win_max"));
                } else if minimize.contains(pos) {
                    crate::widgets::hint::set(ui.ctx(), t!("hint.title_bar.win_min"));
                }
            }

            // ── 统一面板：Esc / 窗口拖动 / 外部点击关闭，渲染在最上层 ──
            if press.as_ref().is_some_and(|p| p.win_drag_sent) {
                popup_state.open = false;
            }
            if popup_state.open && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                popup_state.open = false;
            }
            if popup_state.open {
                let out = popup::show(
                    ui,
                    &m,
                    title_rect,
                    documents,
                    active_doc,
                    &menu_ctx.settings.recent_files,
                    &menu_ctx.settings.recent_file_times,
                );
                if out.close {
                    popup_state.open = false;
                }
                if let Some(a) = out.action {
                    action = Some(TitleBarAction::Welcome(a));
                }
                // 点击面板外部关闭（本帧刚由标题按钮切换时跳过）
                if popup_state.open
                    && !popup_toggled
                    && ui.input(|i| i.pointer.any_pressed())
                    && let Some(pos) = pointer_pos
                    && !out.rect.contains(pos)
                    && !title_rect.contains(pos)
                {
                    popup_state.open = false;
                }
            }
            if popup_state.open {
                crate::escape::mark_overlay_visible(ui.ctx());
            }
            let _ = popup_was_open;

            // Persist press/popup state
            ui.data_mut(|d| {
                if let Some(p) = press {
                    d.insert_temp(press_id, p);
                } else {
                    d.remove::<TitlePress>(press_id);
                }
                d.insert_temp(popup::state_id(), popup_state);
            });

            // Reserve space for title bar height
            ui.allocate_space(egui::vec2(0.0, TITLE_BAR_HEIGHT));
        });
    TitleBarOutcome { menu, action }
}

/// 通知条上需要 App 执行的动作 → 标题栏动作。
fn deferred_action(kind: ToastActionKind) -> Option<TitleBarAction> {
    match kind {
        ToastActionKind::RevealInFolder(path) => Some(TitleBarAction::RevealInFolder(path)),
        ToastActionKind::ResetAudio => Some(TitleBarAction::ResetAudio),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio_settings::AudioSettings;
    use crate::file_loader::FileLoader;
    use crate::view_interaction::FollowMode;
    use crate::widgets::toast::ToastKind;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable as _;
    use yinhe_editor_core::profile::Profile;

    /// 测试状态：active_doc / 最近一次 title bar 动作 / 置顶状态。
    #[derive(Default)]
    struct TbState {
        action: Option<&'static str>,
        active_doc: Option<usize>,
        pinned: bool,
        notifications: Notifications,
        live_status: Option<TitleBarLiveStatus>,
    }

    fn make_harness<'a>(documents: &'a [Document], recent: &'a [String]) -> Harness<'a, TbState> {
        let mut first_frame = true;
        let mut file_loader = FileLoader::new(yinhe_editor_core::progress::new_shared());
        let mut follow_mode = FollowMode::None;
        let mut settings = AudioSettings {
            recent_files: recent.to_vec(),
            profile: Profile::Daw,
            ..Default::default()
        };
        Harness::builder()
            .allow_missing_glyphs()
            .with_size(egui::vec2(1200.0, 600.0))
            .build_ui_state(
                move |ui, st: &mut TbState| {
                    if std::mem::take(&mut first_frame) {
                        ui.ctx().add_font(egui_material_icons::font_insert());
                        return;
                    }
                    let active_doc = st.active_doc.and_then(|i| documents.get(i));
                    let mut menu_ctx = ActionBarContext {
                        file_loader: &mut file_loader,
                        doc: active_doc,
                        follow_mode: &mut follow_mode,
                        settings: &mut settings,
                        is_recording: false,
                        step_input: false,
                        orientation_vertical: false,
                        selection_available: false,
                    };
                    let outcome = show(
                        ui,
                        documents,
                        st.active_doc,
                        &mut menu_ctx,
                        st.pinned,
                        &mut st.notifications,
                        st.live_status.as_ref(),
                    );
                    if let Some(fa) = outcome.menu.pending_file_action {
                        st.action = Some(match fa {
                            crate::chrome::menu_actions::FileAction::NewProject => "new_project",
                            _ => "file_action",
                        });
                    }
                    if let Some(a) = outcome.action {
                        // 模拟 App::handle_welcome_action 中会直接改状态的文档切换。
                        if let TitleBarAction::Welcome(WelcomeAction::SwitchDocument(idx)) = &a {
                            st.active_doc = Some(*idx);
                        }
                        st.action = Some(match a {
                            TitleBarAction::Welcome(WelcomeAction::NewProject) => "new_project",
                            TitleBarAction::Welcome(WelcomeAction::OpenProject) => "open_project",
                            TitleBarAction::Welcome(WelcomeAction::OpenSettings) => "open_settings",
                            TitleBarAction::Welcome(WelcomeAction::OpenRecent(_)) => "open_recent",
                            TitleBarAction::Welcome(WelcomeAction::SwitchDocument(_)) => {
                                "switch_doc"
                            }
                            TitleBarAction::Welcome(WelcomeAction::CloseDocument(_)) => "close_doc",
                            TitleBarAction::Welcome(WelcomeAction::DetachDocument(_)) => "detach",
                            TitleBarAction::Welcome(WelcomeAction::RemoveRecent(_)) => {
                                "remove_recent"
                            }
                            TitleBarAction::Welcome(WelcomeAction::OpenRecentInNewWindow(_)) => {
                                "recent_new_window"
                            }
                            TitleBarAction::RevealInFolder(_) => "reveal_in_folder",
                            TitleBarAction::ResetAudio => "reset_audio",
                            TitleBarAction::ToggleWindowPin => "toggle_pin",
                            TitleBarAction::OpenSettings => "open_settings",
                        });
                    }
                },
                TbState::default(),
            )
    }

    struct StaticProgress;
    impl crate::widgets::toast::model::ProgressSource for StaticProgress {
        fn title(&self) -> String {
            rust_i18n::t!("toast.saving").to_string()
        }
        fn fraction(&self) -> f32 {
            0.5
        }
        fn cancel(&self) -> Option<std::sync::Arc<std::sync::atomic::AtomicBool>> {
            None
        }
    }

    fn event_at(h: &mut Harness<'_, TbState>, time: f64, event: egui::Event) {
        h.input_mut().time = Some(time);
        h.event(event);
        h.step();
    }

    fn press_at(h: &mut Harness<'_, TbState>, pos: egui::Pos2, time: f64) {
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
    }

    fn release_at(h: &mut Harness<'_, TbState>, pos: egui::Pos2, time: f64) {
        event_at(
            h,
            time,
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::default(),
            },
        );
    }

    fn click_at(h: &mut Harness<'_, TbState>, pos: egui::Pos2, time: f64) {
        press_at(h, pos, time);
        release_at(h, pos, time + 0.05);
    }

    fn has_command(h: &Harness<'_, TbState>, cmd: &egui::ViewportCommand) -> bool {
        h.output()
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .is_some_and(|o| o.commands.iter().any(|c| c == cmd))
    }

    fn popup_open(h: &Harness<'_, TbState>) -> bool {
        h.ctx
            .data(|d| d.get_temp::<popup::PopupState>(popup::state_id()))
            .is_some_and(|s| s.open)
    }

    /// 标题按钮中心（窗口 1200 宽 → 标题居中于 x=600）。
    fn title_center() -> egui::Pos2 {
        egui::pos2(600.0, crate::theme::TITLE_BAR_H * 0.5)
    }

    /// 空白区坐标（左侧菜单条之后、居中标题之前）：文字菜单随语言变宽，
    /// 取标题左缘外侧的宽裕空白点。
    fn blank_pos() -> egui::Pos2 {
        egui::pos2(420.0, crate::theme::TITLE_BAR_H * 0.5)
    }

    /// 标题栏左侧 6 个菜单为文字按钮：高度统一、宽度按当前语言实测，顺序不重叠；菜单可展开并返回动作。
    #[test]
    fn title_menu_buttons_are_text_and_openable() {
        let docs = vec![yinhe_test_helpers::make_test_document()];
        let mut h = make_harness(&docs, &[]);
        h.run();
        let mut prev_right = f32::NEG_INFINITY;
        for key in [
            "menu.file",
            "menu.edit",
            "menu.operation",
            "menu.view",
            "menu.insert",
            "menu.playback",
        ] {
            let label = t!(key).to_string();
            let rect = h.get_by_label(label.as_str()).rect();
            let expected_w = crate::chrome::titlebar_layout::menu_button_width(&h.ctx, &label);
            assert!(
                (rect.height() - crate::chrome::titlebar_layout::MENU_BUTTON_H).abs() < 0.5,
                "{key} 菜单按钮高度应为 {}，实际 {:?}",
                crate::chrome::titlebar_layout::MENU_BUTTON_H,
                rect.size()
            );
            assert!(
                (rect.width() - expected_w).abs() < 0.6,
                "{key} 菜单按钮宽度应贴合实测文案宽（{expected_w}），实际 {:?}",
                rect.size()
            );
            assert!(
                rect.min.x >= prev_right - 0.01,
                "{key} 菜单按钮与前一按钮重叠：prev_right={prev_right} rect={rect:?}"
            );
            prev_right = rect.max.x;
        }
        // 文件菜单点击展开（菜单项可见且可点击触发动作）。
        let file_label = t!("menu.file").to_string();
        h.get_by_label(file_label.as_str()).click();
        h.run();
        let new_label = t!("file.new_project").to_string();
        h.get_by_label_contains(&new_label).click();
        h.run();
        assert_eq!(h.state().action, Some("new_project"));
    }

    /// 文字菜单常态透明；悬停时给与标题栏按钮同款的浅反馈底。
    #[test]
    fn title_menu_buttons_have_hover_feedback() {
        let docs = vec![yinhe_test_helpers::make_test_document()];
        let mut h = make_harness(&docs, &[]);
        h.run();
        let label = t!("menu.file").to_string();
        let rect = h.get_by_label(label.as_str()).rect();
        let hover_fill = crate::theme::hover_color(crate::theme::workspace_bg());
        fn has_fill(h: &Harness<'_, TbState>, rect: egui::Rect, fill: egui::Color32) -> bool {
            h.output().shapes.iter().any(|cs| {
                matches!(&cs.shape, egui::Shape::Rect(r)
                    if r.fill == fill && r.rect.intersects(rect) && r.rect.width() >= rect.width() - 1.0)
            })
        }
        assert!(
            !has_fill(&h, rect, hover_fill),
            "未悬停时菜单按钮不应有底色"
        );
        h.get_by_label(label.as_str()).hover();
        h.run();
        assert!(
            has_fill(&h, rect, hover_fill),
            "悬停菜单按钮应绘制浅色反馈底 {hover_fill:?}"
        );
    }

    /// 顶栏属于连续窗口底层：整条标题栏必须使用 workspace_bg，而不是抬升面颜色。
    #[test]
    fn title_bar_sits_on_workspace_base() {
        let docs = vec![yinhe_test_helpers::make_test_document()];
        let mut h = make_harness(&docs, &[]);
        h.run();
        let base = crate::theme::workspace_bg();
        let filled = h.output().shapes.iter().any(|cs| {
            matches!(&cs.shape, egui::Shape::Rect(r)
                if r.fill == base && r.rect.width() >= 1180.0 && r.rect.height() >= TITLE_BAR_HEIGHT - 1.0)
        });
        assert!(filled, "标题栏底层应为连续窗口底层 workspace_bg");
    }

    /// 空白区按住拖动仍应启动窗口拖动。
    #[test]
    fn drag_blank_area_starts_window_drag() {
        let docs = vec![yinhe_test_helpers::make_test_document()];
        let mut h = make_harness(&docs, &[]);
        let start = blank_pos();
        press_at(&mut h, start, 2.0);
        event_at(
            &mut h,
            2.1,
            egui::Event::PointerMoved(start + egui::vec2(10.0, 0.0)),
        );
        assert!(
            has_command(&h, &egui::ViewportCommand::StartDrag),
            "空白区拖动应发送 StartDrag"
        );
        release_at(&mut h, start + egui::vec2(10.0, 0.0), 2.15);
    }

    /// 标题按钮上按住拖动不得启动窗口拖动。
    #[test]
    fn drag_on_title_does_not_start_window_drag() {
        let docs = vec![yinhe_test_helpers::make_test_document()];
        let mut h = make_harness(&docs, &[]);
        let start = title_center();
        press_at(&mut h, start, 2.0);
        for i in 1..=5 {
            event_at(
                &mut h,
                2.0 + i as f64 * 0.05,
                egui::Event::PointerMoved(start + egui::vec2(10.0 * i as f32, 3.0 * i as f32)),
            );
            assert!(
                !has_command(&h, &egui::ViewportCommand::StartDrag),
                "标题按钮上拖动不应发送 StartDrag（帧 {i}）"
            );
        }
        release_at(&mut h, start + egui::vec2(50.0, 15.0), 2.4);
    }

    /// 标题栏通知：渲染在标题按钮右侧的可用区内。
    #[test]
    fn notification_renders_next_to_title() {
        let docs = vec![yinhe_test_helpers::make_test_document()];
        let mut h = make_harness(&docs, &[]);
        h.state_mut().notifications.success("加载完成", "a.mid");
        h.step();
        h.get_by_label_contains("加载完成");
    }

    /// 实时播放/音频状态在没有事件通知时显示；结果通知优先，异常提示可临时压过任务，
    /// 常驻故障仍保持最高优先级。
    #[test]
    fn live_status_priority_and_notification_fallback() {
        let docs = vec![yinhe_test_helpers::make_test_document()];
        let mut h = make_harness(&docs, &[]);
        let playing = t!("status.playing").to_string();
        h.state_mut().live_status = Some(TitleBarLiveStatus {
            text: playing.clone(),
            hint: t!("hint.status.playing").to_string(),
            kind: ToastKind::Info,
            alert: false,
        });
        h.step();
        h.get_by_label_contains(&playing);

        // 结果通知出现时临时占主槽。
        h.state_mut().notifications.success("保存完成", "");
        h.step();
        h.get_by_label_contains("保存完成");

        // 实时异常高于普通结果/任务；清掉结果后异常显示。
        let underrun = t!("status.audio_underrun").to_string();
        h.state_mut().live_status = Some(TitleBarLiveStatus {
            text: underrun.clone(),
            hint: t!("hint.status.audio_underrun").to_string(),
            kind: ToastKind::Warning,
            alert: true,
        });
        h.step();
        h.get_by_label_contains(&underrun);

        // 常驻故障最高，不被实时异常覆盖。
        h.state_mut()
            .notifications
            .push_sticky(ToastKind::Warning, "音频输出不可用", "boom");
        h.step();
        h.get_by_label_contains("音频输出不可用");
    }

    /// 标题栏百分比进度条保持紧凑高度（18px），不再占满 32px 标题栏。
    #[test]
    fn notification_progress_bar_stays_compact() {
        let docs = vec![yinhe_test_helpers::make_test_document()];
        let mut h = make_harness(&docs, &[]);
        h.state_mut().notifications.ensure_progress(
            crate::widgets::toast::SAVE_PROGRESS_ID,
            ToastKind::Info,
            std::sync::Arc::new(StaticProgress),
        );
        h.step();
        h.step();
        let bar = h
            .output()
            .shapes
            .iter()
            .find_map(|cs| match &cs.shape {
                egui::Shape::Rect(r)
                    if (r.rect.width() - 64.0).abs() < 0.5 && r.rect.height() >= 12.0 =>
                {
                    Some(r.rect.height())
                }
                _ => None,
            })
            .expect("应绘制 64px 宽的进度条");
        assert!(
            (bar - 18.0).abs() <= 0.5,
            "进度条可见高度应为 18px，实际 {bar}"
        );
    }

    /// 单击标题按钮打开统一面板；再点一次关闭。
    #[test]
    fn click_title_toggles_popup() {
        let mut d0 = yinhe_test_helpers::make_test_document();
        d0.file_name = "alpha.mid".to_string();
        let docs = vec![d0];
        let mut h = make_harness(&docs, &[]);
        h.state_mut().active_doc = Some(0);
        let start = title_center();
        click_at(&mut h, start, 2.0);
        assert!(popup_open(&h), "单击标题按钮应打开统一面板");
        assert_eq!(h.state().active_doc, Some(0), "点击标题不切换文档");
        click_at(&mut h, start, 2.2);
        assert!(!popup_open(&h), "再点一次应关闭面板");
    }

    /// Esc 关闭统一面板。
    #[test]
    fn escape_closes_popup() {
        let docs = vec![yinhe_test_helpers::make_test_document()];
        let mut h = make_harness(&docs, &[]);
        click_at(&mut h, title_center(), 2.0);
        assert!(popup_open(&h));
        event_at(
            &mut h,
            2.2,
            egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::default(),
            },
        );
        assert!(!popup_open(&h), "Esc 应关闭面板");
    }

    /// 面板「已打开歌曲」行：点击切换活跃文档并关闭面板。
    #[test]
    fn click_doc_row_switches_active_doc() {
        let mut d0 = yinhe_test_helpers::make_test_document();
        d0.file_name = "alpha.mid".to_string();
        let mut d1 = yinhe_test_helpers::make_test_document();
        d1.file_name = "beta.mid".to_string();
        let docs = vec![d0, d1];
        let mut h = make_harness(&docs, &[]);
        h.state_mut().active_doc = Some(0);
        click_at(&mut h, title_center(), 2.0);
        h.run();
        h.get_by_label("beta.mid").click();
        h.run();
        assert_eq!(h.state().active_doc, Some(1), "点击行应切换活跃文档");
        assert!(!popup_open(&h), "选中行后面板应关闭");
    }

    /// 面板最近文件行：点击返回 OpenRecent 动作。
    #[test]
    fn click_recent_row_emits_open_recent() {
        let docs = vec![yinhe_test_helpers::make_test_document()];
        let recent = vec!["/tmp/song.mid".to_string()];
        let mut h = make_harness(&docs, &recent);
        click_at(&mut h, title_center(), 2.0);
        h.run();
        h.get_by_label("song.mid").click();
        h.run();
        assert_eq!(h.state().action, Some("open_recent"));
        assert!(!popup_open(&h), "触发动作后面板应关闭");
    }

    /// 最近文件行悬停后的 × 图标：返回 RemoveRecent 动作。
    #[test]
    fn click_remove_recent_icon_emits_action() {
        let docs = vec![yinhe_test_helpers::make_test_document()];
        let recent = vec!["/tmp/song.mid".to_string()];
        let mut h = make_harness(&docs, &recent);
        click_at(&mut h, title_center(), 2.0);
        h.run();
        h.get_by_label("song.mid").hover();
        h.run();
        let label = t!("hint.title_bar.remove_recent").to_string();
        h.get_by_label_contains(&label).click();
        h.run();
        assert_eq!(h.state().action, Some("remove_recent"));
        assert!(!popup_open(&h));
    }

    /// 最近文件行悬停后的 ↗ 图标：返回 OpenRecentInNewWindow 动作。
    #[test]
    fn click_open_recent_in_new_window_icon_emits_action() {
        let docs = vec![yinhe_test_helpers::make_test_document()];
        let recent = vec!["/tmp/song.mid".to_string()];
        let mut h = make_harness(&docs, &recent);
        click_at(&mut h, title_center(), 2.0);
        h.run();
        h.get_by_label("song.mid").hover();
        h.run();
        let label = t!("hint.title_bar.open_new").to_string();
        h.get_by_label_contains(&label).click();
        h.run();
        assert_eq!(h.state().action, Some("recent_new_window"));
        assert!(!popup_open(&h));
    }

    /// 面板内欢迎动作：新建工程 / 打开工程 / 设置。
    #[test]
    fn launcher_welcome_buttons_emit_actions() {
        let docs = vec![yinhe_test_helpers::make_test_document()];
        for (key, expected) in [
            ("file.new_project", "new_project"),
            ("welcome.open_project", "open_project"),
            ("file.settings", "open_settings"),
        ] {
            let mut h = make_harness(&docs, &[]);
            click_at(&mut h, title_center(), 2.0);
            h.run();
            let label = t!(key).to_string();
            // 标题栏右侧也有同名「设置」按钮；此处只点面板内的按钮。
            let node = h
                .get_all_by_label_contains(&label)
                .find(|n| n.rect().min.y >= crate::theme::TITLE_BAR_H)
                .unwrap_or_else(|| panic!("面板内应找到按钮 {key}"));
            node.click();
            h.run();
            assert_eq!(
                h.state().action,
                Some(expected),
                "按钮 {key} 应返回 {expected}"
            );
            assert!(!popup_open(&h));
        }
    }

    /// 文档行悬停后的 ↗ 图标：返回 DetachDocument 动作。
    #[test]
    fn click_detach_icon_emits_action() {
        let mut d0 = yinhe_test_helpers::make_test_document();
        d0.file_name = "alpha.mid".to_string();
        let docs = vec![d0];
        let mut h = make_harness(&docs, &[]);
        h.state_mut().active_doc = Some(0);
        click_at(&mut h, title_center(), 2.0);
        h.run();
        h.get_by_label("alpha.mid").hover();
        h.run();
        let label = t!("hint.title_bar.open_new").to_string();
        h.get_by_label_contains(&label).click();
        h.run();
        assert_eq!(h.state().action, Some("detach"));
        assert!(!popup_open(&h));
    }

    /// 文档行悬停后的 × 图标：返回 CloseDocument 动作。
    #[test]
    fn click_close_doc_icon_emits_action() {
        let mut d0 = yinhe_test_helpers::make_test_document();
        d0.file_name = "alpha.mid".to_string();
        let docs = vec![d0];
        let mut h = make_harness(&docs, &[]);
        h.state_mut().active_doc = Some(0);
        click_at(&mut h, title_center(), 2.0);
        h.run();
        h.get_by_label("alpha.mid").hover();
        h.run();
        let label = t!("hint.title_bar.close").to_string();
        h.get_by_label_contains(&label).click();
        h.run();
        assert_eq!(h.state().action, Some("close_doc"));
        assert!(!popup_open(&h));
    }

    /// 标题按钮必须注册为可读屏 Button（读屏/Agent 才能找到入口）。
    #[test]
    fn title_button_is_accessible() {
        let mut d0 = yinhe_test_helpers::make_test_document();
        d0.file_name = "alpha.mid".to_string();
        let docs = vec![d0];
        let mut h = make_harness(&docs, &[]);
        h.state_mut().active_doc = Some(0);
        h.step();
        h.step();
        h.get_by_label_contains("alpha.mid - Yinhe");
    }

    /// 常驻失败通知上的「重置音频」按钮：点击后标题栏返回 ResetAudio，
    /// 且意图（`take_action`）只被消费一次。
    #[test]
    fn sticky_reset_button_emits_reset_audio() {
        let docs = vec![yinhe_test_helpers::make_test_document()];
        let mut h = make_harness(&docs, &[]);
        let id =
            h.state_mut()
                .notifications
                .push_sticky(ToastKind::Warning, "音频设备切换失败", "boom");
        h.state_mut().notifications.set_action_with_icon(
            id,
            "重置音频",
            ToastActionKind::ResetAudio,
            Some(egui_material_icons::icons::ICON_AUTORENEW),
        );
        h.run();
        h.get_by_label_contains("重置音频").click();
        h.run();
        assert_eq!(h.state().action, Some("reset_audio"));
    }

    /// 失败/完成通知上的「打开文件夹」按钮：点击后标题栏返回 RevealInFolder，
    /// 由 App 统一执行平台定位，通知控件自身不直接调用平台模块。
    #[test]
    fn sticky_reveal_button_emits_reveal_in_folder() {
        let docs = vec![yinhe_test_helpers::make_test_document()];
        let mut h = make_harness(&docs, &[]);
        let id = h
            .state_mut()
            .notifications
            .push_sticky(ToastKind::Success, "导出完成", "a.mid");
        let path = std::path::PathBuf::from("/tmp/export/a.mid");
        h.state_mut().notifications.set_action_with_icon(
            id,
            "打开文件夹",
            ToastActionKind::RevealInFolder(path.clone()),
            Some(egui_material_icons::icons::ICON_FOLDER_OPEN),
        );
        h.run();
        h.get_by_label_contains("打开文件夹").click();
        h.run();
        assert_eq!(h.state().action, Some("reveal_in_folder"));
    }

    /// 右侧图钉按钮：点击返回 ToggleWindowPin，且不会误触发窗口拖动。
    #[test]
    fn click_pin_button_emits_toggle_pin() {
        let docs = vec![yinhe_test_helpers::make_test_document()];
        let mut h = make_harness(&docs, &[]);
        h.run();
        let label = t!("hint.title_bar.pin").to_string();
        let rect = h.get_by_label_contains(&label).rect();
        click_at(&mut h, rect.center(), 2.0);
        assert_eq!(h.state().action, Some("toggle_pin"));
        assert!(!has_command(&h, &egui::ViewportCommand::StartDrag));
    }

    /// 已置顶时图钉节点显示「取消置顶」，点击仍返回切换动作。
    #[test]
    fn pinned_state_uses_unpin_label_and_toggles() {
        let docs = vec![yinhe_test_helpers::make_test_document()];
        let mut h = make_harness(&docs, &[]);
        h.state_mut().pinned = true;
        h.run();
        let label = t!("hint.title_bar.unpin").to_string();
        let rect = h.get_by_label_contains(&label).rect();
        click_at(&mut h, rect.center(), 2.0);
        assert_eq!(h.state().action, Some("toggle_pin"));
    }

    /// 设置按钮：点击返回 OpenSettings（与文件菜单同一个动作入口）。
    #[test]
    fn click_settings_button_emits_open_settings() {
        let docs = vec![yinhe_test_helpers::make_test_document()];
        let mut h = make_harness(&docs, &[]);
        h.run();
        let label = t!("hint.title_bar.settings").to_string();
        let rect = h.get_by_label_contains(&label).rect();
        click_at(&mut h, rect.center(), 2.0);
        assert_eq!(h.state().action, Some("open_settings"));
    }

    /// 在图钉按钮上按住拖动不得启动窗口拖动，也不应误触发切换。
    #[test]
    fn drag_on_pin_does_not_start_window_drag() {
        let docs = vec![yinhe_test_helpers::make_test_document()];
        let mut h = make_harness(&docs, &[]);
        h.run();
        let label = t!("hint.title_bar.pin").to_string();
        let start = h.get_by_label_contains(&label).rect().center();
        press_at(&mut h, start, 2.0);
        event_at(
            &mut h,
            2.1,
            egui::Event::PointerMoved(start + egui::vec2(10.0, 0.0)),
        );
        assert!(!has_command(&h, &egui::ViewportCommand::StartDrag));
        release_at(&mut h, start + egui::vec2(10.0, 0.0), 2.15);
        assert_eq!(h.state().action, None);
    }

    /// 菜单按钮常态透明底：不得再画圆角矩形底，也不得再画右下角下拉三角。
    #[test]
    fn title_menu_buttons_are_transparent_without_corner_triangle() {
        let docs = vec![yinhe_test_helpers::make_test_document()];
        let mut h = make_harness(&docs, &[]);
        h.run();
        let btn_bg = crate::theme::btn_bg();
        fn walk(shape: &egui::Shape, btn_bg: egui::Color32, fills: &mut usize, polys: &mut usize) {
            match shape {
                egui::Shape::Rect(r) if r.fill == btn_bg => *fills += 1,
                egui::Shape::Path(p) if p.fill != egui::Color32::TRANSPARENT => *polys += 1,
                egui::Shape::Vec(v) => {
                    for s in v {
                        walk(s, btn_bg, fills, polys);
                    }
                }
                _ => {}
            }
        }
        let (mut fills, mut polys) = (0, 0);
        for cs in &h.output().shapes {
            walk(&cs.shape, btn_bg, &mut fills, &mut polys);
        }
        assert_eq!(fills, 0, "菜单按钮常态不应有 btn_bg 圆角底");
        assert_eq!(polys, 0, "菜单按钮不应再画右下角三角");
    }

    /// 标题 `歌名 - Yinhe` 必须跟随主题主/次文字色，不能因预排版写死白色。
    #[test]
    fn title_text_uses_theme_primary_and_secondary_colors() {
        let mut d0 = yinhe_test_helpers::make_test_document();
        d0.file_name = "alpha.mid".to_string();
        let docs = vec![d0];
        let mut h = make_harness(&docs, &[]);
        h.state_mut().active_doc = Some(0);
        h.run();
        let mut name_color = None;
        let mut suffix_color = None;
        fn walk(
            shape: &egui::Shape,
            name: &mut Option<egui::Color32>,
            suffix: &mut Option<egui::Color32>,
        ) {
            match shape {
                egui::Shape::Text(t) => match t.galley.text() {
                    "alpha.mid" => *name = Some(t.fallback_color),
                    " - Yinhe" => *suffix = Some(t.fallback_color),
                    _ => {}
                },
                egui::Shape::Vec(v) => {
                    for s in v {
                        walk(s, name, suffix);
                    }
                }
                _ => {}
            }
        }
        for cs in &h.output().shapes {
            walk(&cs.shape, &mut name_color, &mut suffix_color);
        }
        assert_eq!(
            name_color,
            Some(crate::theme::text_primary()),
            "歌名应使用主文字色"
        );
        assert_eq!(
            suffix_color,
            Some(crate::theme::text_secondary()),
            " - Yinhe 应使用次文字色"
        );
        assert_ne!(suffix_color, Some(egui::Color32::WHITE));
    }

    /// 欢迎页 popup 内容不超过屏幕可用高度时不得被 Area 默认 400px 父高度压出滚动。
    #[test]
    fn welcome_popup_shows_all_recent_rows_without_scrolling() {
        let mut d0 = yinhe_test_helpers::make_test_document();
        d0.file_name = "alpha.mid".to_string();
        let recent: Vec<String> = (0..10).map(|i| format!("/tmp/song{i}.mid")).collect();
        let docs = vec![d0];
        let mut h = make_harness(&docs, &recent);
        h.run();
        click_at(&mut h, title_center(), 2.0);
        h.run();
        assert!(popup_open(&h), "点击标题应打开欢迎页 popup");
        let area = h
            .ctx
            .memory(|m| m.area_rect(popup::state_id().with("area")))
            .expect("popup 应有 Area 矩形");
        let last_row = h.get_by_label_contains("song9").rect();
        let body_h = crate::chrome::welcome::welcome_body_height(&h.ctx, recent.len(), docs.len());
        assert!(
            area.height() + 1.0 >= body_h,
            "popup 高度应容纳完整内容：area={area:?} body_h={body_h}"
        );
        assert!(
            area.min.y <= last_row.min.y && last_row.max.y <= area.max.y,
            "末尾最近行应在 popup 区域内（不滚动）：area={area:?} row={last_row:?}"
        );
    }

    /// 欢迎页 popup 层级：当前窗口文档 → 最近修改的文件，
    /// 已打开文档不得再占整个面板的最顶部。
    #[test]
    fn popup_orders_open_docs_above_recent_files() {
        let mut d0 = yinhe_test_helpers::make_test_document();
        d0.file_name = "alpha.mid".to_string();
        let recent = vec!["/tmp/song0.mid".to_string(), "/tmp/song1.mid".to_string()];
        let docs = vec![d0];
        let mut h = make_harness(&docs, &recent);
        h.state_mut().active_doc = Some(0);
        click_at(&mut h, title_center(), 2.0);
        h.run();
        assert!(popup_open(&h));

        let recent_label = t!("menu.recent_files").to_string();
        let recent_header = h.get_by_label(&recent_label).rect();
        // 标题读屏节点也含歌名，取标题栏下方（popup 内）的文档行。
        let doc_row = h
            .get_all_by_label_contains("alpha.mid")
            .map(|n| n.rect())
            .filter(|r| r.min.y >= crate::theme::TITLE_BAR_H)
            .max_by(|a, b| a.min.y.total_cmp(&b.min.y))
            .expect("popup 内应有当前窗口文档行");
        let recent_row = h.get_by_label_contains("song0").rect();
        assert!(
            doc_row.max.y <= recent_header.min.y,
            "当前窗口文档应位于最近修改的文件上方：doc={doc_row:?} recent={recent_header:?}"
        );
        assert!(
            recent_header.max.y <= recent_row.min.y,
            "最近文件行应在最近修改的文件标题下方：header={recent_header:?} row={recent_row:?}"
        );
    }
}
