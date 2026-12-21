//! 高风险操作的二次确认弹窗。
//!
//! 在同一 `Context` 内以 `egui::Modal` 阻塞当前视口，避免破坏性操作一击生效。
//! 状态存于 egui 临时数据：调用方在首次点击时 `request`，之后每帧
//! `show_pending`，返回 `Some(true)` 才真正执行；取消、Esc、点击遮罩都返回
//! `Some(false)` 并清除待确认状态。

use eframe::egui;
use rust_i18n::t;

use crate::ui_kit::controls::{self, ButtonKind};
use crate::ui_kit::tokens::Tokens;
use crate::ui_kit::typography::{self, TypeStyle};

fn pending_id(id: egui::Id) -> egui::Id {
    id.with("pending_frame")
}

/// 登记待确认操作；从下一帧开始显示弹窗（避免本帧按钮点击穿透到遮罩）。
pub(crate) fn request(ctx: &egui::Context, id: egui::Id) {
    let frame = ctx.cumulative_frame_nr();
    ctx.data_mut(|d| d.insert_temp(pending_id(id), frame));
    ctx.request_repaint();
}

/// 清除待确认状态（例如触发条件已消失）。
pub(crate) fn cancel(ctx: &egui::Context, id: egui::Id) {
    ctx.data_mut(|d| d.remove::<u64>(pending_id(id)));
}

/// 若有待确认操作则显示弹窗；`Some(true)` = 确认，`Some(false)` = 取消。
pub(crate) fn show_pending(
    ctx: &egui::Context,
    id: egui::Id,
    title: &str,
    message: &str,
    confirm_label: &str,
) -> Option<bool> {
    let requested = ctx.data(|d| d.get_temp::<u64>(pending_id(id)))?;
    if requested == ctx.cumulative_frame_nr() {
        return None;
    }
    let tokens = Tokens::active(ctx);
    let screen = ctx.input(|i| i.content_rect().size());
    let width = tokens
        .px(420.0)
        .min((screen.x - tokens.px(96.0)).max(tokens.px(240.0)));
    let cancel_label = t!("common.cancel").to_string();
    let mut confirm_clicked = false;
    let mut cancel_clicked = false;

    let modal = egui::Modal::new(id.with("modal"))
        .frame(
            egui::Frame::new()
                .fill(tokens.palette.surface)
                .corner_radius(egui::CornerRadius::same(tokens.px(14.0).round() as u8))
                .inner_margin(egui::Margin::same(tokens.px(20.0).round() as i8)),
        )
        .show(ctx, |ui| {
            ui.set_width(width);
            let _ = typography::text_wrapped(
                ui,
                &tokens,
                TypeStyle::InspectorTitle,
                tokens.palette.text,
                title,
                width,
            );
            ui.add_space(tokens.px(8.0));
            let _ = typography::text_wrapped(
                ui,
                &tokens,
                TypeStyle::Body,
                tokens.palette.text_2,
                message,
                width,
            );
            ui.add_space(tokens.px(20.0));
            ui.allocate_ui_with_layout(
                egui::vec2(width, crate::widgets::control::h(ctx)),
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = tokens.px(8.0);
                    let confirm =
                        controls::button(ui, &tokens, confirm_label, ButtonKind::Danger, true);
                    let cancel =
                        controls::button(ui, &tokens, &cancel_label, ButtonKind::Ghost, true);
                    if confirm.clicked() {
                        confirm_clicked = true;
                    }
                    if cancel.clicked() {
                        cancel_clicked = true;
                    }
                    // 危险确认默认把焦点放在「取消」，避免 Enter 直接把破坏性操作执行掉。
                    if !confirm.has_focus() && !cancel.has_focus() {
                        cancel.request_focus();
                    }
                },
            );
        });

    modal
        .response
        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::AlertDialog, true, title.to_owned()));
    ctx.accesskit_node_builder(modal.response.id, |node| {
        node.set_live(egui::accesskit::Live::Assertive);
    });

    let should_close = modal.should_close();
    let cancelled = cancel_clicked || (!confirm_clicked && should_close);
    let result = if confirm_clicked {
        Some(true)
    } else if cancelled {
        Some(false)
    } else {
        None
    };

    if result.is_some() {
        ctx.data_mut(|d| d.remove::<u64>(pending_id(id)));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable as _;

    struct St {
        id: egui::Id,
        requested: bool,
        result: Option<bool>,
    }

    fn harness() -> (Harness<'static, St>, egui::Id) {
        let id = egui::Id::unique("test_confirm_action");
        let h = Harness::builder()
            .allow_missing_glyphs()
            .with_size(egui::vec2(640.0, 420.0))
            .build_ui_state(
                |ui, st: &mut St| {
                    if !st.requested {
                        request(ui.ctx(), st.id);
                        st.requested = true;
                    }
                    if let Some(v) =
                        show_pending(ui.ctx(), st.id, "清空音色库？", "此操作无法撤销。", "清空")
                    {
                        st.result = Some(v);
                    }
                },
                St {
                    id,
                    requested: false,
                    result: None,
                },
            );
        (h, id)
    }

    #[test]
    fn confirm_modal_defaults_focus_cancel_and_returns_true_on_confirm() {
        let (mut h, _) = harness();
        h.run();
        h.run();
        h.get_by_role(egui::Role::AlertDialog);
        let cancel_label = t!("common.cancel").to_string();
        let cancel = h
            .query_by_label(cancel_label.as_str())
            .expect("应有取消按钮");
        assert!(cancel.is_focused(), "危险确认默认聚焦取消");
        let confirm_label = "清空";
        let confirm = h
            .query_by_label(confirm_label)
            .expect("应有确认按钮")
            .rect()
            .center();
        crate::test_support::click_at(&mut h, confirm);
        assert_eq!(h.state().result, Some(true));
    }

    #[test]
    fn confirm_modal_cancel_and_escape_return_false() {
        let (mut h, _) = harness();
        h.run();
        h.run();
        let cancel_label = t!("common.cancel").to_string();
        let cancel = h
            .query_by_label(cancel_label.as_str())
            .expect("应有取消按钮")
            .rect()
            .center();
        crate::test_support::click_at(&mut h, cancel);
        assert_eq!(h.state().result, Some(false));

        // 再次请求，Esc 同样按取消处理。
        let (mut h, _) = harness();
        h.run();
        h.run();
        h.key_press(egui::Key::Escape);
        h.run();
        assert_eq!(h.state().result, Some(false));
    }

    #[test]
    fn confirm_request_skips_opening_frame_and_cancel_clears_pending() {
        let ctx = egui::Context::default();
        let id = egui::Id::unique("test_pending_clear");
        request(&ctx, id);
        let raw = egui::RawInput::default();
        let out = ctx.run_ui(raw, |_ui| {
            assert_eq!(show_pending(&ctx, id, "T", "M", "OK"), None);
        });
        out.drop_without_applying_deltas();
        cancel(&ctx, id);
        let raw = egui::RawInput::default();
        let out = ctx.run_ui(raw, |_ui| {
            assert_eq!(show_pending(&ctx, id, "T", "M", "OK"), None);
        });
        out.drop_without_applying_deltas();
    }
}
