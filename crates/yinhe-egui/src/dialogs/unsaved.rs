//! 未保存变更确认内部模态。
//!
//! 应用级模态：封锁所有窗口输入。保存期间不显示确认框，让后台保存推进；
//! 保存失败或保存期间又产生新编辑时保留 pending，下一帧重新弹出确认。
//! Esc 与点击背景都只按「取消」处理，不执行关闭/退出。

use eframe::egui;
use rust_i18n::t;

use crate::app::PendingFileAction;
use crate::chrome::modal::{ModalButton, ModalDismiss, ModalFooter, ModalOptions};
use crate::ui_kit::typography::{self, TypeStyle};
use crate::view_interaction::modal_input::ModalScope;

pub(crate) enum Action {
    None,
    Save,
    Discard,
    Cancel,
}

pub(crate) fn show_modal(
    ctx: &egui::Context,
    pending_unsaved: &Option<PendingFileAction>,
    saving: bool,
) -> Action {
    if pending_unsaved.is_none() || saving {
        return Action::None;
    }
    let title = t!("dialog.unsaved.title").to_string();
    let message = t!("dialog.unsaved.message").to_string();
    let detail = t!("dialog.unsaved.detail").to_string();
    let discard = t!("dialog.unsaved.discard").to_string();
    let cancel = t!("common.cancel").to_string();
    let save = t!("dialog.unsaved.save").to_string();
    let footer = ModalFooter::new(vec![
        ModalButton::danger(discard),
        ModalButton::ghost(cancel),
        ModalButton::primary(save),
    ])
    // 危险/未保存决策默认聚焦取消，避免误按 Enter 直接丢弃或保存。
    .focus(1);
    let outcome = crate::chrome::modal::show_with_footer(
        ctx,
        ModalOptions {
            id: egui::Id::unique("yinhe_unsaved_modal"),
            title: &title,
            width: 420.0,
            dismiss: ModalDismiss::CANCEL,
            alert: true,
            scope: ModalScope::Application,
            doc_id: None,
            draggable: false,
        },
        |ui, tokens| {
            let width = ui.available_width().max(1.0);
            let _ = typography::text_wrapped(
                ui,
                tokens,
                TypeStyle::Body,
                tokens.palette.text,
                &message,
                width,
            );
            ui.add_space(tokens.px(4.0));
            let _ = typography::text_wrapped(
                ui,
                tokens,
                TypeStyle::Caption,
                tokens.palette.text_2,
                &detail,
                width,
            );
        },
        footer,
    );
    let Some(outcome) = outcome else {
        return Action::None;
    };
    let action = match outcome.footer_clicked {
        Some(0) => Action::Discard,
        Some(1) => Action::Cancel,
        Some(2) => Action::Save,
        _ if outcome.dismissed => Action::Cancel,
        _ => Action::None,
    };
    // `show` 只在 dismissed 时自动释放；底栏按钮关闭需要由调用方释放当前模态。
    if outcome.footer_clicked.is_some() {
        crate::chrome::modal::release_current(ctx);
    }
    action
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable as _;

    struct FlowState {
        pending: Option<PendingFileAction>,
        saving: bool,
        cancel_save_as: bool,
        closed: bool,
        action: &'static str,
    }

    fn harness(initial: Option<PendingFileAction>) -> Harness<'static, FlowState> {
        Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(egui::vec2(640.0, 420.0))
            .build_ui_state(
                |ui, st: &mut FlowState| {
                    // 底层按钮用于验证模态遮罩阻断点击穿透。
                    let bg = ui.allocate_response(ui.available_size(), egui::Sense::click());
                    if bg.clicked() {
                        st.closed = true;
                    }
                    match show_modal(ui.ctx(), &st.pending, st.saving) {
                        Action::Save if st.cancel_save_as => {
                            st.action = "save_as_cancel";
                            // 另存为取消：不启动后台保存、不清待办，确认框保持待显示。
                        }
                        Action::Save => {
                            st.action = "save";
                            st.saving = true;
                        }
                        Action::Discard => {
                            st.action = "discard";
                            st.pending = None;
                            st.closed = true;
                        }
                        Action::Cancel => {
                            st.action = "cancel";
                            st.pending = None;
                        }
                        Action::None => {}
                    }
                },
                FlowState {
                    pending: initial,
                    saving: false,
                    cancel_save_as: false,
                    closed: false,
                    action: "",
                },
            )
    }

    #[test]
    fn modal_uses_discard_cancel_save_and_is_application_alert() {
        let mut h = harness(Some(PendingFileAction::CloseDocument(7)));
        h.run();
        h.run();
        h.get_by_role(egui::Role::AlertDialog);
        assert!(crate::view_interaction::modal_input::blocks_input(&h.ctx));
        let close_label = t!("common.close").to_string();
        assert!(
            h.query_by_label(close_label.as_str()).is_none(),
            "不得有标题栏 ×"
        );
        let discard = h.get_by_label(&t!("dialog.unsaved.discard")).rect();
        let cancel = h.get_by_label(&t!("common.cancel")).rect();
        let save = h.get_by_label(&t!("dialog.unsaved.save")).rect();
        assert!(discard.min.x < cancel.min.x && cancel.min.x < save.min.x);
        assert!(h.get_by_label(&t!("common.cancel")).is_focused());
    }

    #[test]
    fn escape_and_backdrop_only_cancel_pending_close() {
        let mut h = harness(Some(PendingFileAction::CloseDocument(7)));
        h.run();
        h.run();
        h.key_press(egui::Key::Escape);
        h.run();
        h.run();
        assert_eq!(h.state().action, "cancel");
        assert!(h.state().pending.is_none());
        assert!(!h.state().closed, "Esc 只能取消关闭，不能关闭文档/退出");
        assert!(!h.state().saving);

        let mut h = harness(Some(PendingFileAction::Exit));
        h.run();
        h.run();
        crate::test_support::click_at(&mut h, egui::pos2(20.0, 20.0));
        h.run();
        assert_eq!(h.state().action, "cancel");
        assert!(h.state().pending.is_none(), "点击遮罩只取消关闭操作");
        assert!(!h.state().closed, "点击遮罩不得穿透到底层或执行退出");
    }

    #[test]
    fn save_button_starts_saving_and_hides_modal_until_save_settles() {
        let mut h = harness(Some(PendingFileAction::Exit));
        h.run();
        h.run();
        let save = h.get_by_label(&t!("dialog.unsaved.save")).rect().center();
        crate::test_support::click_at(&mut h, save);
        h.run();
        assert_eq!(h.state().action, "save");
        assert!(h.state().saving);
        assert!(
            h.state().pending.is_some(),
            "保存启动后保留待办，等保存成功且无新编辑再继续"
        );
        h.run();
        assert!(
            h.query_by_label(&t!("common.cancel")).is_none(),
            "保存期间隐藏确认框，让后台保存推进"
        );
    }

    #[test]
    fn save_failure_or_new_edit_reopens_confirmation() {
        let mut h = harness(Some(PendingFileAction::CloseDocument(7)));
        h.run();
        h.run();
        let save = h.get_by_label(&t!("dialog.unsaved.save")).rect().center();
        crate::test_support::click_at(&mut h, save);
        h.run();
        assert!(h.state().saving);
        // 模拟保存失败或保存期间产生新编辑：saving 结束但 pending 保留。
        h.state_mut().saving = false;
        h.run();
        h.run();
        assert!(
            h.get_by_label(&t!("dialog.unsaved.save")).rect().width() > 0.0,
            "保存未完成关闭条件时应重新弹出未保存确认"
        );
        assert!(h.state().pending.is_some());
        assert!(!h.state().closed);
    }

    #[test]
    fn save_as_cancel_keeps_pending_and_does_not_close_document() {
        let mut h = harness(Some(PendingFileAction::CloseDocument(7)));
        h.state_mut().cancel_save_as = true;
        h.run();
        h.run();
        let save = h.get_by_label(&t!("dialog.unsaved.save")).rect().center();
        crate::test_support::click_at(&mut h, save);
        h.run();
        assert_eq!(h.state().action, "save_as_cancel");
        assert!(h.state().pending.is_some(), "另存为取消不能清除关闭待办");
        assert!(!h.state().saving);
        assert!(!h.state().closed, "另存为取消不得关闭工程");
        assert!(
            h.get_by_label(&t!("dialog.unsaved.save")).rect().width() > 0.0,
            "另存为取消后应重新显示未保存确认"
        );
        let cancel = h.get_by_label(&t!("common.cancel")).rect().center();
        crate::test_support::click_at(&mut h, cancel);
        h.run();
        assert_eq!(h.state().action, "cancel");
        assert!(h.state().pending.is_none());
        assert!(!h.state().closed);
    }

    #[test]
    fn consecutive_dirty_documents_confirm_one_at_a_time() {
        let mut h = harness(Some(PendingFileAction::CloseDocument(1)));
        h.run();
        h.run();
        let discard = h
            .get_by_label(&t!("dialog.unsaved.discard"))
            .rect()
            .center();
        crate::test_support::click_at(&mut h, discard);
        h.run();
        assert_eq!(h.state().action, "discard");
        assert!(h.state().pending.is_none());

        // 第二个未保存文档再次触发确认，仍从同一模态开始。
        h.state_mut().pending = Some(PendingFileAction::CloseDocument(2));
        h.state_mut().closed = false;
        h.state_mut().action = "";
        h.run();
        h.run();
        assert!(h.get_by_label(&t!("dialog.unsaved.save")).rect().width() > 0.0);
        let save = h.get_by_label(&t!("dialog.unsaved.save")).rect().center();
        crate::test_support::click_at(&mut h, save);
        h.run();
        assert_eq!(h.state().action, "save");
    }
}
