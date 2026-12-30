//! 阻塞式错误窗口：一次显示队列中的一条错误，确认后显示下一条。
//!
//! 用 `egui::Modal`（主窗口内全屏遮罩）而不是独立 viewport：独立窗口在
//! macOS 上不会阻止用户继续操作主窗口，达不到“阻碍当前工作流程”的目的。

use eframe::egui;
use rust_i18n::t;

use crate::ui_kit::typography::{self, TypeStyle};
use crate::widgets::toast::model::ErrorReport;

/// 返回 true 表示用户确认并关闭了当前错误。
pub(crate) fn show(ctx: &egui::Context, err: &ErrorReport) -> bool {
    let mut close = false;
    let mut copy = false;
    let title = err.title.resolve();
    let message = err.message.resolve();
    let copy_label = t!("common.copy").to_string();
    let ok_label = t!("common.ok").to_string();
    let outcome = crate::chrome::modal::show_with_footer(
        ctx,
        crate::chrome::modal::ModalOptions {
            id: egui::Id::unique("yinhe_error_modal"),
            title: &title,
            width: 460.0,
            dismiss: crate::chrome::modal::ModalDismiss::ESC_ONLY,
            alert: true,
            scope: crate::view_interaction::modal_input::ModalScope::Application,
            doc_id: None,
            draggable: false,
        },
        |ui, tokens| {
            ui.add(
                egui::Label::new(
                    egui::RichText::new(&message)
                        .font(typography::font_id(tokens, TypeStyle::Body))
                        .color(tokens.palette.text),
                )
                .selectable(true)
                .wrap(),
            );
        },
        // 弹窗打开后把焦点送到「确定」；如果用户已经 Tab 到「复制」，
        // 任一按钮有焦点就不再抢。没有这一步，Tab 会从背后的主界面开始。
        crate::chrome::modal::ModalFooter::new(vec![
            crate::chrome::modal::ModalButton::ghost(copy_label),
            crate::chrome::modal::ModalButton::primary(ok_label),
        ])
        .focus(1),
    );
    let Some(outcome) = outcome else {
        return false;
    };
    match outcome.footer_clicked {
        Some(0) => copy = true,
        Some(1) => close = true,
        _ => {}
    }
    if outcome.dismissed {
        close = true;
    }
    if close {
        crate::chrome::modal::release_current(ctx);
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
