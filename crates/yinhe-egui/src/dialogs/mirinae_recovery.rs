//! 损坏的 MIRINAE 区域段恢复弹窗。
//!
//! 工程打开时区域段无法读取：普通音符等内容仍可查看，但原工程受到保护，
//! 任何普通保存都必须拒绝覆盖。弹窗明确告知未恢复内容，并提供关闭、
//! 继续查看和另存恢复副本三条路径。

use eframe::egui;
use rust_i18n::t;

use crate::ui_kit::typography::{self, TypeStyle};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MirinaeRecoveryNotice {
    pub doc_id: u64,
    pub reason: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MirinaeRecoveryAction {
    None,
    CloseProject,
    Continue,
    SaveRecoveryCopy,
}

/// 显示恢复提示模态；返回用户本帧选择的动作。
pub(crate) fn show_modal(
    ctx: &egui::Context,
    notice: &MirinaeRecoveryNotice,
) -> MirinaeRecoveryAction {
    let title = t!("dialog.mirinae_recovery.title").to_string();
    let body = t!("dialog.mirinae_recovery.body").to_string();
    let unrecovered = t!("dialog.mirinae_recovery.unrecovered").to_string();
    let reason = t!(
        "dialog.mirinae_recovery.reason",
        reason = notice.reason.as_str()
    )
    .to_string();
    let close_label = t!("dialog.mirinae_recovery.close_project").to_string();
    let continue_label = t!("dialog.mirinae_recovery.continue").to_string();
    let save_label = t!("dialog.mirinae_recovery.save_copy").to_string();

    let outcome = crate::chrome::modal::show_with_footer(
        ctx,
        crate::chrome::modal::ModalOptions {
            id: egui::Id::unique("yinhe_mirinae_recovery_modal"),
            title: &title,
            width: 520.0,
            dismiss: crate::chrome::modal::ModalDismiss::CANCEL,
            alert: true,
            scope: crate::view_interaction::modal_input::ModalScope::Application,
            doc_id: Some(notice.doc_id),
            draggable: false,
        },
        |ui, tokens| {
            ui.add(
                egui::Label::new(
                    egui::RichText::new(&body)
                        .font(typography::font_id(tokens, TypeStyle::Body))
                        .color(tokens.palette.text),
                )
                .wrap(),
            );
            ui.add_space(tokens.px(10.0));
            ui.add(
                egui::Label::new(
                    egui::RichText::new(&unrecovered)
                        .font(typography::font_id(tokens, TypeStyle::Body))
                        .color(tokens.palette.text),
                )
                .wrap(),
            );
            ui.add_space(tokens.px(8.0));
            ui.add(
                egui::Label::new(
                    egui::RichText::new(&reason)
                        .font(typography::font_id(tokens, TypeStyle::Caption))
                        .color(tokens.palette.text_2),
                )
                .selectable(true)
                .wrap(),
            );
        },
        crate::chrome::modal::ModalFooter::new(vec![
            crate::chrome::modal::ModalButton::ghost(close_label),
            crate::chrome::modal::ModalButton::ghost(continue_label),
            crate::chrome::modal::ModalButton::primary(save_label),
        ])
        .focus(1),
    );
    let Some(outcome) = outcome else {
        return MirinaeRecoveryAction::None;
    };
    if outcome.footer_clicked.is_some() || outcome.dismissed {
        crate::chrome::modal::release_current(ctx);
    }
    if outcome.dismissed {
        return MirinaeRecoveryAction::Continue;
    }
    match outcome.footer_clicked {
        Some(0) => MirinaeRecoveryAction::CloseProject,
        Some(1) => MirinaeRecoveryAction::Continue,
        Some(2) => MirinaeRecoveryAction::SaveRecoveryCopy,
        _ => MirinaeRecoveryAction::None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable as _;

    struct FlowState {
        notice: MirinaeRecoveryNotice,
        action: MirinaeRecoveryAction,
    }

    #[test]
    fn recovery_modal_exposes_three_actions_and_save_copy_result() {
        let mut harness = Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(egui::vec2(800.0, 600.0))
            .build_ui_state(
                |ui, st: &mut FlowState| {
                    if st.action == MirinaeRecoveryAction::None {
                        st.action = show_modal(ui.ctx(), &st.notice);
                    }
                },
                FlowState {
                    notice: MirinaeRecoveryNotice {
                        doc_id: 7,
                        reason: "区域段解析失败: bad data".into(),
                    },
                    action: MirinaeRecoveryAction::None,
                },
            );
        harness.step();
        harness.step();
        harness.get_by_role(egui::Role::AlertDialog);
        let copy_label = Box::leak(
            t!("dialog.mirinae_recovery.save_copy")
                .to_string()
                .into_boxed_str(),
        );
        harness.get_by_label(copy_label).click();
        harness.step();
        assert_eq!(
            harness.state().action,
            MirinaeRecoveryAction::SaveRecoveryCopy
        );
    }
}
