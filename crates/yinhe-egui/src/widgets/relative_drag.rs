//! 相对鼠标拖动与指针锁定。
//!
//! 拖动开始后锁定并隐藏系统指针，之后只读取相对鼠标运动（[`egui::Response::drag_motion`]），
//! 这样指针不需要贴边瞬移，也不会受屏幕边缘限制。正常松手时解除锁定、恢复指针可见，
//! 再把指针放回按下位置；失焦、Esc、控件消失等异常释放只恢复锁定和可见性，不强行拉回指针。

use std::sync::Arc;

use eframe::egui;

fn state_id() -> egui::Id {
    egui::Id::unique("yinhe_relative_drag_state")
}

fn hook_id() -> egui::Id {
    egui::Id::unique("yinhe_relative_drag_hook")
}

#[derive(Clone)]
struct ActiveGesture {
    owner: egui::Id,
    viewport: egui::ViewportId,
    /// 按下时的指针位置；正常松手后恢复到此处。
    anchor: egui::Pos2,
    /// 最后一次被 owner 更新的 pass，用于检测控件消失。
    seen_pass: u64,
    /// 最后一次更新时主视口帧号，用于检测浮动窗口被关闭。
    seen_root_frame: u64,
}

#[derive(Clone, Default)]
struct State {
    active: Option<ActiveGesture>,
    /// 异常取消后，在本次按压结束（或收到新的按下）前不再启动新的相对拖动。
    suppress_until_release: bool,
}

fn load_state(ctx: &egui::Context) -> State {
    ctx.data(|d| d.get_temp::<State>(state_id()).unwrap_or_default())
}

fn save_state(ctx: &egui::Context, state: State) {
    if state.active.is_none() && !state.suppress_until_release {
        ctx.data_mut(|d| d.remove::<State>(state_id()));
    } else {
        ctx.data_mut(|d| d.insert_temp(state_id(), state));
    }
}

fn ensure_hook(ctx: &egui::Context) {
    if ctx.data(|d| d.get_temp::<bool>(hook_id()).unwrap_or(false)) {
        return;
    }
    ctx.data_mut(|d| d.insert_temp(hook_id(), true));
    let cb: egui::plugin::ContextCallback = Arc::new(|ui| {
        end_pass(ui.ctx());
    });
    ctx.on_end_pass("yinhe_relative_drag", cb);
}

fn release_commands(ctx: &egui::Context, active: &ActiveGesture, restore_pointer: bool) {
    // 顺序要求：先解除锁定，再恢复可见，最后才把指针放回按下位置。
    ctx.send_viewport_cmd_to(
        active.viewport,
        egui::ViewportCommand::CursorGrab(egui::CursorGrab::None),
    );
    ctx.send_viewport_cmd_to(active.viewport, egui::ViewportCommand::CursorVisible(true));
    if restore_pointer {
        ctx.send_viewport_cmd_to(
            active.viewport,
            egui::ViewportCommand::CursorPosition(active.anchor),
        );
    }
    if ctx.viewport_id() == active.viewport
        && ctx.output(|o| o.cursor_icon == egui::CursorIcon::None)
    {
        ctx.set_cursor_icon(egui::CursorIcon::Default);
    }
}

/// 一个可参与相对拖动的控件手势。
#[derive(Clone, Copy)]
pub(crate) struct RelativeDrag {
    owner: egui::Id,
}

impl RelativeDrag {
    pub(crate) fn new(owner: egui::Id) -> Self {
        Self { owner }
    }

    /// 更新手势状态并返回本帧相对鼠标位移。
    ///
    /// `allow_start` 为 false 时不会启动新手势（例如按下位置不在滚动条 band 上），
    /// 但已属于该 owner 的活动手势仍会正常更新/释放。
    pub(crate) fn update(
        &self,
        ui: &egui::Ui,
        resp: &egui::Response,
        allow_start: bool,
    ) -> Option<egui::Vec2> {
        let ctx = ui.ctx();
        let viewport = ctx.viewport_id();
        let pass = ctx.cumulative_pass_nr_for(viewport);
        let root_frame = ctx.cumulative_frame_nr_for(egui::ViewportId::ROOT);
        let escape_layer = crate::app::escape::gesture_cancel_requested(ctx);
        let (primary_down, any_pressed, focused, escape_direct) = ui.input(|i| {
            (
                i.pointer.primary_down(),
                i.pointer.any_pressed(),
                i.focused,
                i.key_pressed(egui::Key::Escape),
            )
        });

        let mut state = load_state(ctx);
        if state.suppress_until_release && (!primary_down || any_pressed) {
            state.suppress_until_release = false;
        }

        let ours = state
            .active
            .as_ref()
            .is_some_and(|active| active.owner == self.owner && active.viewport == viewport);
        if ours {
            if let Some(active) = state.active.as_mut() {
                active.seen_pass = pass;
                active.seen_root_frame = root_frame;
            }

            let cancelled = !focused || escape_direct || escape_layer;
            if cancelled {
                if escape_layer {
                    crate::app::escape::mark_gesture_cancelled(ctx);
                }
                if let Some(active) = state.active.take() {
                    state.suppress_until_release = true;
                    save_state(ctx, state);
                    release_commands(ctx, &active, false);
                } else {
                    save_state(ctx, state);
                }
                return None;
            }

            if !primary_down {
                if let Some(active) = state.active.take() {
                    save_state(ctx, state);
                    release_commands(ctx, &active, true);
                } else {
                    save_state(ctx, state);
                }
                return None;
            }

            // 仍在按住却不再处于 egui 拖动状态：手势已失效，按异常释放处理。
            if !resp.dragged() {
                if let Some(active) = state.active.take() {
                    state.suppress_until_release = true;
                    save_state(ctx, state);
                    release_commands(ctx, &active, false);
                } else {
                    save_state(ctx, state);
                }
                return None;
            }

            ctx.set_cursor_icon(egui::CursorIcon::None);
            save_state(ctx, state);
            return Some(resp.drag_motion());
        }

        let other_viewport_pressed = state
            .active
            .as_ref()
            .is_some_and(|active| active.viewport != viewport && any_pressed);
        if state.active.is_some() {
            if other_viewport_pressed {
                // 多窗口切换：另一个窗口已开始新的按下，旧窗口的手势无法正常收尾。
                if let Some(active) = state.active.take() {
                    state.suppress_until_release = false;
                    save_state(ctx, state.clone());
                    release_commands(ctx, &active, false);
                }
            } else {
                save_state(ctx, state);
                return None;
            }
        }

        let mut started = None;
        if allow_start
            && !state.suppress_until_release
            && state.active.is_none()
            && resp.dragged_by(egui::PointerButton::Primary)
        {
            ensure_hook(ctx);
            let anchor = ui
                .input(|i| i.pointer.press_origin())
                .or_else(|| resp.interact_pointer_pos())
                .unwrap_or_else(|| ctx.viewport_rect().center());
            state.active = Some(ActiveGesture {
                owner: self.owner,
                viewport,
                anchor,
                seen_pass: pass,
                seen_root_frame: root_frame,
            });
            save_state(ctx, state);
            ctx.send_viewport_cmd_to(
                viewport,
                egui::ViewportCommand::CursorGrab(egui::CursorGrab::Locked),
            );
            ctx.send_viewport_cmd_to(viewport, egui::ViewportCommand::CursorVisible(false));
            ctx.set_cursor_icon(egui::CursorIcon::None);
            ctx.request_repaint();
            started = Some(resp.drag_motion());
        } else {
            save_state(ctx, state);
        }
        started
    }

    pub(crate) fn is_active(&self, ui: &egui::Ui) -> bool {
        let ctx = ui.ctx();
        let viewport = ctx.viewport_id();
        ctx.data(|d| {
            d.get_temp::<State>(state_id()).is_some_and(|state| {
                state
                    .active
                    .as_ref()
                    .is_some_and(|active| active.owner == self.owner && active.viewport == viewport)
            })
        })
    }
}

/// 异常取消当前活动拖动（文档/页面切换等），不把指针拉回。
pub(crate) fn cancel_all(ctx: &egui::Context) {
    let mut state = load_state(ctx);
    let Some(active) = state.active.take() else {
        return;
    };
    state.suppress_until_release = ctx.input(|i| i.pointer.primary_down());
    save_state(ctx, state);
    release_commands(ctx, &active, false);
}

fn end_pass(ctx: &egui::Context) {
    let viewport = ctx.viewport_id();
    let pass = ctx.cumulative_pass_nr_for(viewport);
    let root_frame = ctx.cumulative_frame_nr_for(egui::ViewportId::ROOT);
    let mut state = load_state(ctx);
    let stale = match state.active.as_ref() {
        Some(active) if active.viewport == viewport => active.seen_pass != pass,
        Some(active) if viewport == egui::ViewportId::ROOT => active.seen_root_frame != root_frame,
        _ => false,
    };
    if !stale {
        if state
            .active
            .as_ref()
            .is_some_and(|active| active.viewport == viewport)
        {
            // 活动拖动期间统一隐藏系统指针，避免同帧后续控件改写 cursor_icon。
            ctx.set_cursor_icon(egui::CursorIcon::None);
        }
        return;
    }
    crate::app::escape::cancel_gesture_if_requested(ctx, true);
    let Some(active) = state.active.take() else {
        return;
    };
    state.suppress_until_release = ctx.input(|i| i.pointer.primary_down());
    save_state(ctx, state);
    release_commands(ctx, &active, false);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(events: Vec<egui::Event>) -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(400.0, 300.0),
            )),
            events,
            ..Default::default()
        }
    }

    fn pointer_moved(pos: egui::Pos2) -> egui::Event {
        egui::Event::PointerMoved(pos)
    }

    fn button(pos: egui::Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn commands(out: &egui::FullOutput) -> Vec<egui::ViewportCommand> {
        out.viewport_output
            .values()
            .flat_map(|v| v.commands.iter().cloned())
            .collect()
    }

    fn run_widget(
        ctx: &egui::Context,
        raw: egui::RawInput,
        draw_widget: bool,
        deltas: &mut Vec<egui::Vec2>,
    ) -> egui::FullOutput {
        let mut out = ctx.run_ui(raw, |ui| {
            if draw_widget {
                let id = egui::Id::unique("relative_drag_test_widget");
                let rect =
                    egui::Rect::from_min_size(egui::pos2(100.0, 100.0), egui::vec2(80.0, 40.0));
                let resp = ui.interact(rect, id, egui::Sense::click_and_drag());
                let press_on = ui
                    .input(|i| i.pointer.press_origin())
                    .is_some_and(|p| rect.contains(p));
                if let Some(delta) = RelativeDrag::new(id).update(ui, &resp, press_on) {
                    deltas.push(delta);
                }
            }
        });
        out.textures_delta.clear();
        out
    }

    fn start_drag(ctx: &egui::Context, deltas: &mut Vec<egui::Vec2>) {
        let start = egui::pos2(120.0, 120.0);
        run_widget(ctx, raw(vec![pointer_moved(start)]), true, deltas);
        run_widget(ctx, raw(vec![button(start, true)]), true, deltas);
        let end = egui::pos2(150.0, 120.0);
        run_widget(
            ctx,
            raw(vec![
                pointer_moved(end),
                egui::Event::MouseMoved(egui::vec2(30.0, 0.0)),
            ]),
            true,
            deltas,
        );
    }

    #[test]
    fn normal_release_unlocks_shows_then_restores_anchor() {
        let ctx = egui::Context::default();
        let mut deltas = Vec::new();
        start_drag(&ctx, &mut deltas);
        assert_eq!(deltas.last().copied(), Some(egui::vec2(30.0, 0.0)));

        let start_cmds = {
            let out = run_widget(
                &ctx,
                raw(vec![egui::Event::MouseMoved(egui::vec2(20.0, 5.0))]),
                true,
                &mut deltas,
            );
            commands(&out)
        };
        assert!(start_cmds.iter().all(|c| !matches!(
            c,
            egui::ViewportCommand::CursorGrab(_) | egui::ViewportCommand::CursorVisible(_)
        )));
        assert_eq!(deltas.last().copied(), Some(egui::vec2(20.0, 5.0)));
        // 再跑一帧确认按住期间的相对位移来自 MouseMoved，而不是指针绝对坐标。
        let out = run_widget(
            &ctx,
            raw(vec![egui::Event::MouseMoved(egui::vec2(0.0, 0.0))]),
            true,
            &mut deltas,
        );
        assert!(commands(&out).is_empty());
        assert_eq!(deltas.last().copied(), Some(egui::Vec2::ZERO));

        // 松手：解锁 -> 可见 -> 回到按下位置 (120,120)。
        let out = run_widget(
            &ctx,
            raw(vec![button(egui::pos2(150.0, 120.0), false)]),
            true,
            &mut deltas,
        );
        let cmds = commands(&out);
        let grab = cmds
            .iter()
            .position(|c| matches!(c, egui::ViewportCommand::CursorGrab(egui::CursorGrab::None)))
            .expect("应解除锁定");
        let visible = cmds
            .iter()
            .position(|c| matches!(c, egui::ViewportCommand::CursorVisible(true)))
            .expect("应恢复指针可见");
        let pos = cmds.iter().position(|c| matches!(c, egui::ViewportCommand::CursorPosition(p) if *p == egui::pos2(120.0, 120.0))).expect("应恢复到按下位置");
        assert!(
            grab < visible && visible < pos,
            "命令顺序应为解锁、显示、归位: {cmds:?}"
        );
    }

    #[test]
    fn start_locks_and_hides_pointer() {
        let ctx = egui::Context::default();
        let mut deltas = Vec::new();
        let start = egui::pos2(120.0, 120.0);
        run_widget(&ctx, raw(vec![pointer_moved(start)]), true, &mut deltas);
        run_widget(&ctx, raw(vec![button(start, true)]), true, &mut deltas);
        let out = run_widget(
            &ctx,
            raw(vec![
                pointer_moved(egui::pos2(130.0, 120.0)),
                egui::Event::MouseMoved(egui::vec2(10.0, 0.0)),
            ]),
            true,
            &mut deltas,
        );
        let cmds = commands(&out);
        assert!(cmds.iter().any(|c| matches!(
            c,
            egui::ViewportCommand::CursorGrab(egui::CursorGrab::Locked)
        )));
        assert!(
            cmds.iter()
                .any(|c| matches!(c, egui::ViewportCommand::CursorVisible(false)))
        );
        assert!(
            !cmds
                .iter()
                .any(|c| matches!(c, egui::ViewportCommand::CursorPosition(_)))
        );
    }

    #[test]
    fn focus_loss_releases_without_restoring_pointer() {
        let ctx = egui::Context::default();
        let mut deltas = Vec::new();
        start_drag(&ctx, &mut deltas);
        let mut input = raw(vec![]);
        input.focused = false;
        let out = run_widget(&ctx, input, true, &mut deltas);
        let cmds = commands(&out);
        assert!(
            cmds.iter()
                .any(|c| matches!(c, egui::ViewportCommand::CursorGrab(egui::CursorGrab::None)))
        );
        assert!(
            cmds.iter()
                .any(|c| matches!(c, egui::ViewportCommand::CursorVisible(true)))
        );
        assert!(
            !cmds
                .iter()
                .any(|c| matches!(c, egui::ViewportCommand::CursorPosition(_)))
        );
    }

    #[test]
    fn escape_releases_without_restoring_pointer() {
        let ctx = egui::Context::default();
        let mut deltas = Vec::new();
        start_drag(&ctx, &mut deltas);
        let key = egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let out = run_widget(&ctx, raw(vec![key]), true, &mut deltas);
        let cmds = commands(&out);
        assert!(
            cmds.iter()
                .any(|c| matches!(c, egui::ViewportCommand::CursorGrab(egui::CursorGrab::None)))
        );
        assert!(
            cmds.iter()
                .any(|c| matches!(c, egui::ViewportCommand::CursorVisible(true)))
        );
        assert!(
            !cmds
                .iter()
                .any(|c| matches!(c, egui::ViewportCommand::CursorPosition(_)))
        );
    }

    #[test]
    fn cancel_all_releases_without_restoring_pointer() {
        let ctx = egui::Context::default();
        let mut deltas = Vec::new();
        start_drag(&ctx, &mut deltas);
        let mut out = ctx.run_ui(raw(vec![]), |ui| {
            cancel_all(ui.ctx());
        });
        out.textures_delta.clear();
        let cmds = commands(&out);
        assert!(
            cmds.iter()
                .any(|c| matches!(c, egui::ViewportCommand::CursorGrab(egui::CursorGrab::None)))
        );
        assert!(
            cmds.iter()
                .any(|c| matches!(c, egui::ViewportCommand::CursorVisible(true)))
        );
        assert!(
            !cmds
                .iter()
                .any(|c| matches!(c, egui::ViewportCommand::CursorPosition(_)))
        );
    }

    #[test]
    fn owner_disappears_releases_without_restoring_pointer() {
        let ctx = egui::Context::default();
        let mut deltas = Vec::new();
        start_drag(&ctx, &mut deltas);
        // 下一帧控件不再绘制：pass 收尾清理必须解除锁定/隐藏，且不拉回指针。
        let out = run_widget(&ctx, raw(vec![]), false, &mut deltas);
        let cmds = commands(&out);
        assert!(
            cmds.iter()
                .any(|c| matches!(c, egui::ViewportCommand::CursorGrab(egui::CursorGrab::None)))
        );
        assert!(
            cmds.iter()
                .any(|c| matches!(c, egui::ViewportCommand::CursorVisible(true)))
        );
        assert!(
            !cmds
                .iter()
                .any(|c| matches!(c, egui::ViewportCommand::CursorPosition(_)))
        );
    }
}
