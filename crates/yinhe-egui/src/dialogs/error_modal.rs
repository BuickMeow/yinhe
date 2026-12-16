//! 阻塞式错误窗口：一次显示队列中的一条错误，确认后显示下一条。
//!
//! 用 `egui::Modal`（主窗口内全屏遮罩）而不是独立 viewport：独立窗口在
//! macOS 上不会阻止用户继续操作主窗口，达不到“阻碍当前工作流程”的目的。

use eframe::egui;
use rust_i18n::t;

use crate::ui_kit::controls::{self, ButtonKind};
use crate::ui_kit::tokens::Tokens;
use crate::ui_kit::typography::{self, TypeStyle};
use crate::widgets::toast::model::ErrorReport;

/// 返回 true 表示用户确认并关闭了当前错误。
pub(crate) fn show(ctx: &egui::Context, err: &ErrorReport) -> bool {
    let mut close = false;
    let mut copy = false;
    let title = err.title.resolve();
    let message = err.message.resolve();
    let tokens = Tokens::new(ctx, crate::theme::dark_mode());

    let modal = egui::Modal::new(egui::Id::unique("yinhe_error_modal"))
        .frame(
            egui::Frame::new()
                .fill(tokens.palette.surface)
                .corner_radius(egui::CornerRadius::same(tokens.px(14.0).round() as u8))
                .inner_margin(egui::Margin::same(tokens.px(20.0).round() as i8)),
        )
        .show(ctx, |ui| {
            let screen = ctx.input(|i| i.content_rect().size());
            let width = tokens.px(460.0).min((screen.x - tokens.px(88.0)).max(1.0));
            ui.set_width(width);
            let _ = typography::text_wrapped(
                ui,
                &tokens,
                TypeStyle::InspectorTitle,
                tokens.palette.text,
                &title,
                ui.available_width(),
            );
            ui.add_space(tokens.px(8.0));
            egui::ScrollArea::vertical()
                .max_height((screen.y * 0.55).min(tokens.px(260.0)))
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(&message)
                                .font(typography::font_id(&tokens, TypeStyle::Body))
                                .color(tokens.palette.text),
                        )
                        .selectable(true)
                        .wrap(),
                    );
                });
            ui.add_space(tokens.px(22.0));

            let copy_label = t!("common.copy").to_string();
            let ok_label = t!("common.ok").to_string();
            let mut copy_resp = None;
            let mut ok_resp = None;
            ui.allocate_ui_with_layout(
                egui::vec2(ui.available_width(), tokens.px(32.0)),
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = tokens.px(8.0);
                    ok_resp = Some(controls::button(
                        ui,
                        &tokens,
                        &ok_label,
                        ButtonKind::Primary,
                        true,
                    ));
                    copy_resp = Some(controls::button(
                        ui,
                        &tokens,
                        &copy_label,
                        ButtonKind::Ghost,
                        true,
                    ));
                },
            );
            let copy_resp = copy_resp.expect("error modal copy button");
            let ok_resp = ok_resp.expect("error modal ok button");
            if copy_resp.clicked() {
                copy = true;
            }
            if ok_resp.clicked() {
                close = true;
            }

            // 弹窗打开后把焦点送到「确定」；如果用户已经 Tab 到「复制」，
            // 任一按钮有焦点就不再抢。没有这一步，Tab 会从背后的主界面开始。
            if !copy_resp.has_focus() && !ok_resp.has_focus() {
                ok_resp.request_focus();
            }
        });

    // 弹窗本身作为 AlertDialog + assertive live region：标题/正文出现时
    // 读屏主动播报，而不是等用户主动浏览。
    modal
        .response
        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::AlertDialog, true, title.clone()));
    ctx.accesskit_node_builder(modal.response.id, |node| {
        node.set_live(egui::accesskit::Live::Assertive);
    });

    // 键盘退出：阻塞式弹窗也应该能用 Esc 关闭。
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        close = true;
    }

    if copy {
        ctx.copy_text(format!("{title}\n\n{message}"));
    }
    close
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable as _;

    /// 错误弹窗必须是 AlertDialog，且打开后焦点落在「确定」。
    #[test]
    fn error_modal_is_alert_and_focuses_ok() {
        let err = ErrorReport {
            title: "保存失败".into(),
            message: "磁盘已满".into(),
        };
        let mut harness = Harness::builder()
            .allow_missing_glyphs()
            .with_size(egui::vec2(800.0, 600.0))
            .build_ui_state(
                |ui, err: &mut ErrorReport| {
                    show(ui.ctx(), err);
                },
                err,
            );
        harness.step();
        harness.step();

        // 找不到 AlertDialog 会直接 panic。
        harness.get_by_role(egui::Role::AlertDialog);

        let ok_label = Box::leak(t!("common.ok").to_string().into_boxed_str());
        assert!(
            harness.get_by_label(ok_label).is_focused(),
            "错误弹窗打开后焦点应落在「确定」"
        );
    }
}
