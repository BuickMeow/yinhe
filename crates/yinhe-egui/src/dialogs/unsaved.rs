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
                420.,
                &[
                    t!("dialog.unsaved.message").as_ref(),
                    t!("dialog.unsaved.detail").as_ref(),
                ],
                0,
            ),
            false,
        ),
        move |vctx, _class| {
            let mut close = false;
            if vctx.input(|i| i.viewport().close_requested()) {
                *action_cb.borrow_mut() = Some(Action::Cancel);
                close = true;
            }
            egui::CentralPanel::default()
                .frame(egui::Frame {
                    fill: crate::theme::app_bg(),
                    ..Default::default()
                })
                .show(vctx, |ui| {
                    crate::chrome::dialog::title_bar_left(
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
                                ui.add_space(crate::theme::GAP_SM);
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(t!("dialog.unsaved.message").as_ref())
                                            .size(crate::scaling::scaled_font(
                                                ui.ctx(),
                                                crate::theme::SUB_TITLE_FONT,
                                            ))
                                            .color(crate::theme::text_primary()),
                                    )
                                    .selectable(false)
                                    .wrap(),
                                );
                                ui.add_space(crate::theme::GAP_TIGHT);
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(t!("dialog.unsaved.detail").as_ref())
                                            .size(crate::scaling::scaled_font(
                                                ui.ctx(),
                                                crate::theme::BODY_FONT,
                                            ))
                                            .color(crate::theme::text_secondary()),
                                    )
                                    .selectable(false)
                                    .wrap(),
                                );
                            },
                            |ui| {
                                use crate::chrome::dialog_buttons::{DialogButton, dialog_button};
                                let discard = t!("dialog.unsaved.discard");
                                let back = t!("dialog.unsaved.back");
                                let save = t!("dialog.unsaved.save");
                                let h = crate::scaling::scaled_font(ui.ctx(), 32.0);
                                let gap = crate::scaling::scaled_font(ui.ctx(), 8.0);
                                let avail = ui.available_width();
                                ui.allocate_ui_with_layout(
                                    egui::vec2(avail, h),
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        ui.spacing_mut().item_spacing.x = gap;
                                        if dialog_button(
                                            ui,
                                            &DialogButton::danger(discard.as_ref()),
                                        )
                                        .clicked()
                                        {
                                            *action_cb.borrow_mut() = Some(Action::Discard);
                                            close = true;
                                        }
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                ui.spacing_mut().item_spacing.x = gap;
                                                if dialog_button(
                                                    ui,
                                                    &DialogButton::primary(save.as_ref()),
                                                )
                                                .clicked()
                                                {
                                                    *action_cb.borrow_mut() = Some(Action::Save);
                                                    close = true;
                                                }
                                                if dialog_button(
                                                    ui,
                                                    &DialogButton::ghost(back.as_ref()),
                                                )
                                                .clicked()
                                                {
                                                    *action_cb.borrow_mut() = Some(Action::Cancel);
                                                    close = true;
                                                }
                                            },
                                        );
                                    },
                                );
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
