//! 无头界面测试辅助：真实指针事件 + 无障碍节点检查。
//!
//! 指针辅助直接向 `egui_kittest` 注入 `PointerMoved` / `PointerButton`，
//! 走真实的坐标命中与层叠顺序（只按 AccessKit 节点点击测不到覆盖全窗的
//! 遮罩/拖动层）。无障碍节点既供读屏，也成为 Agent 与测试定位控件的稳定入口。
#![cfg(test)]

use eframe::egui::{Event, Modifiers, PointerButton, Pos2};
use egui_kittest::Harness;

fn button_event(pos: Pos2, button: PointerButton, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button,
        pressed,
        modifiers: Modifiers::default(),
    }
}

/// 悬停到指定逻辑坐标。
pub(crate) fn hover_at<State>(harness: &mut Harness<'_, State>, pos: Pos2) {
    harness.event(Event::PointerMoved(pos));
    harness.run();
}

/// 鼠标移出窗口（清除 hover 状态）。
pub(crate) fn pointer_leave<State>(harness: &mut Harness<'_, State>) {
    harness.event(Event::PointerGone);
    harness.run();
}

/// 在指定逻辑坐标左键点击一次（按下 + 抬起）。
pub(crate) fn click_at<State>(harness: &mut Harness<'_, State>, pos: Pos2) {
    click_button_at(harness, pos, PointerButton::Primary);
}

/// 在指定逻辑坐标右键点击一次（按下 + 抬起）。
pub(crate) fn right_click_at<State>(harness: &mut Harness<'_, State>, pos: Pos2) {
    click_button_at(harness, pos, PointerButton::Secondary);
}

/// 在指定逻辑坐标用指定键点击一次。
pub(crate) fn click_button_at<State>(
    harness: &mut Harness<'_, State>,
    pos: Pos2,
    button: PointerButton,
) {
    harness.event(Event::PointerMoved(pos));
    harness.event(button_event(pos, button, true));
    harness.event(button_event(pos, button, false));
    harness.run();
}

/// 在指定逻辑坐标左键双击（两次单击，间隔在 egui 双击时限内）。
pub(crate) fn double_click_at<State>(harness: &mut Harness<'_, State>, pos: Pos2) {
    // 两轮按下/抬起放进同一帧：egui_kittest 默认步长 0.25s，分帧会超过
    // egui 的 0.3s 双击时限；同帧事件时间相同，仍按真实指针事件顺序处理。
    let events = &mut harness.input_mut().events;
    events.push(Event::PointerMoved(pos));
    for _ in 0..2 {
        events.push(button_event(pos, PointerButton::Primary, true));
        events.push(button_event(pos, PointerButton::Primary, false));
    }
    harness.run();
}

/// 从 `from` 按住主键拖动到 `to`（中间分 `steps` 步移动，最后抬起）。
pub(crate) fn drag<State>(harness: &mut Harness<'_, State>, from: Pos2, to: Pos2, steps: usize) {
    let steps = steps.max(1);
    harness.event(Event::PointerMoved(from));
    harness.event(button_event(from, PointerButton::Primary, true));
    for step in 1..=steps {
        let t = step as f32 / steps as f32;
        harness.event(Event::PointerMoved(from + (to - from) * t));
    }
    harness.event(button_event(to, PointerButton::Primary, false));
    harness.run();
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{Rect, Sense, vec2};
    use egui_kittest::Harness;

    struct St {
        rect: Rect,
        left: usize,
        right: usize,
        double: usize,
        dragged: bool,
        hovered: bool,
    }

    impl Default for St {
        fn default() -> Self {
            Self {
                rect: Rect::NOTHING,
                left: 0,
                right: 0,
                double: 0,
                dragged: false,
                hovered: false,
            }
        }
    }

    fn harness() -> Harness<'static, St> {
        Harness::builder()
            .with_size(vec2(200.0, 120.0))
            .build_ui_state(
                |ui, st: &mut St| {
                    let (rect, resp) =
                        ui.allocate_exact_size(vec2(80.0, 40.0), Sense::click_and_drag());
                    st.rect = rect;
                    st.hovered = resp.hovered();
                    if resp.clicked_by(PointerButton::Primary) {
                        st.left += 1;
                    }
                    if resp.secondary_clicked() {
                        st.right += 1;
                    }
                    if resp.double_clicked() {
                        st.double += 1;
                    }
                    st.dragged |= resp.dragged();
                },
                St::default(),
            )
    }

    #[test]
    fn pointer_helpers_cover_all_buttons_drag_and_double_click() {
        let mut h = harness();
        h.run();
        let center = h.state().rect.center();

        hover_at(&mut h, center);
        assert!(h.state().hovered, "悬停应命中控件");
        pointer_leave(&mut h);
        assert!(!h.state().hovered, "移出窗口应清除悬停");

        click_at(&mut h, center);
        assert_eq!(h.state().left, 1, "左键点击应命中");

        right_click_at(&mut h, center);
        assert_eq!(h.state().right, 1, "右键点击应命中");

        double_click_at(&mut h, center);
        assert_eq!(h.state().double, 1, "双击应产生 double_clicked");

        let from = h.state().rect.left_top() + vec2(10.0, 20.0);
        let to = h.state().rect.right_bottom() - vec2(10.0, 20.0);
        drag(&mut h, from, to, 4);
        assert!(h.state().dragged, "拖动应产生 dragged");
    }
}
