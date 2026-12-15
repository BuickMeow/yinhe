use eframe::egui;
use rust_i18n::t;

use crate::app::PendingFileAction;

pub(crate) enum Action {
    None,
    Save,
    Discard,
    Cancel,
}

pub(crate) fn show_viewport(
    ctx: &egui::Context,
    pending_unsaved: &Option<PendingFileAction>,
    saving: bool,
) -> Action {
    if pending_unsaved.is_none() || saving {
        return Action::None;
    }
    let viewport_id = egui::ViewportId::from_hash_of("unsaved_dialog");
    crate::chrome::dialog::raise_on_open(ctx, viewport_id);

    let action_rc: std::rc::Rc<std::cell::RefCell<Option<Action>>> =
        std::rc::Rc::new(std::cell::RefCell::new(None));
    let action_cb = action_rc.clone();
    let ctx_clone = ctx.clone();

    ctx_clone.show_viewport_immediate(
        viewport_id,
        crate::chrome::dialog::centered_viewport_builder(
            &ctx_clone,
            t!("dialog.unsaved.title").as_ref(),
            crate::chrome::dialog::content_size(
                ctx,
                360.,
                &[t!("dialog.unsaved.message").as_ref()],
                0,
            ),
            false,
        ),
        move |vctx, _class| {
            let mut close = false;
            if vctx.input(|i| i.viewport().close_requested() || i.key_pressed(egui::Key::Escape)) {
                *action_cb.borrow_mut() = Some(Action::Cancel);
                close = true;
            }
            egui::CentralPanel::default()
                .frame(egui::Frame {
                    fill: crate::theme::app_bg(),
                    ..Default::default()
                })
                .show(vctx, |ui| {
                    crate::chrome::dialog::title_bar(
                        ui,
                        t!("dialog.unsaved.title").as_ref(),
                        &mut close,
                        false,
                    );
                    crate::chrome::dialog::body_frame().show(ui, |ui| {
                        let btn_zone_h = crate::chrome::dialog_buttons::btn_zone_h(ui.ctx());
                        crate::chrome::dialog::content_with_bottom_buttons(
                            ui,
                            btn_zone_h,
                            |ui| {
                                // 提示正文在标题与按钮行之间水平/垂直居中。
                                ui.centered_and_justified(|ui| {
                                    ui.add(
                                        egui::Label::new(t!("dialog.unsaved.message").as_ref())
                                            .selectable(false),
                                    );
                                });
                            },
                            |ui| {
                                use crate::chrome::dialog_buttons::{
                                    DialogButton, dialog_button_row,
                                };
                                let discard = t!("dialog.unsaved.discard");
                                let back = t!("dialog.unsaved.back");
                                let save = t!("dialog.unsaved.save");
                                if let Some(idx) = dialog_button_row(
                                    ui,
                                    &[
                                        DialogButton::danger(discard.as_ref()),
                                        DialogButton::secondary(back.as_ref()),
                                        DialogButton::primary(save.as_ref()),
                                    ],
                                ) {
                                    *action_cb.borrow_mut() = Some(match idx {
                                        0 => Action::Discard,
                                        1 => Action::Cancel,
                                        _ => Action::Save,
                                    });
                                    close = true;
                                }
                            },
                        );
                    });
                });
            if close {
                // 自绘关闭（X）等同取消：否则仅隐藏、pending 未清，下一帧会
                // 再次弹出（非 macOS 用户无法关掉对话框）。
                if action_cb.borrow().is_none() {
                    *action_cb.borrow_mut() = Some(Action::Cancel);
                }
                vctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            }
        },
    );

    action_rc.borrow_mut().take().unwrap_or(Action::None)
}
