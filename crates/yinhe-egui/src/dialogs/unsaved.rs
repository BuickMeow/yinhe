use eframe::egui;
use rust_i18n::t;

use crate::app::PendingFileAction;
use crate::ui_kit::components;
use crate::ui_kit::controls::{self, ButtonKind, ButtonSize};
use crate::ui_kit::tokens::Tokens;
use crate::ui_kit::typography::{self, TypeStyle};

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
            [420.0, 170.0],
            false,
        ),
        move |vctx, _class| {
            let mut close = false;
            if vctx.input(|i| i.viewport().close_requested()) {
                *action_cb.borrow_mut() = Some(Action::Cancel);
                close = true;
            }
            let tokens = Tokens::new(vctx.ctx(), crate::theme::dark_mode());
            egui::CentralPanel::default()
                .frame(
                    egui::Frame::new()
                        .fill(tokens.palette.bg)
                        .inner_margin(egui::Margin::same(0)),
                )
                .show(vctx, |ui| {
                    let window = ui.max_rect();
                    ui.painter().rect_filled(window, 0.0, tokens.palette.bg);
                    let mut title_close = false;
                    components::dialog_titlebar_left(
                        ui,
                        &tokens,
                        t!("dialog.unsaved.title").as_ref(),
                        "unsaved",
                        false,
                        &mut title_close,
                    );
                    if title_close {
                        *action_cb.borrow_mut() = Some(Action::Cancel);
                        close = true;
                    }
                    let top = tokens.px(crate::theme::TITLE_BAR_H + 16.0);
                    let message = t!("dialog.unsaved.message").to_string();
                    let detail = t!("dialog.unsaved.detail").to_string();
                    let msg_g = typography::layout_wrapped(
                        ui.painter(),
                        &tokens,
                        TypeStyle::DialogTitle,
                        tokens.palette.text,
                        &message,
                        tokens.px(420.0 - 40.0),
                    );
                    ui.painter().galley(
                        egui::pos2(tokens.px(20.0), top),
                        msg_g,
                        tokens.palette.text,
                    );
                    let detail_y = top + tokens.px(20.0) + tokens.px(4.0);
                    let detail_g = typography::layout_truncated(
                        ui.painter(),
                        &tokens,
                        TypeStyle::Caption,
                        tokens.palette.text_2,
                        &detail,
                        tokens.px(420.0 - 40.0),
                    );
                    ui.painter().galley(
                        egui::pos2(
                            tokens.px(20.0),
                            detail_y + tokens.px((18.0 - detail_g.size().y) * 0.5),
                        ),
                        detail_g,
                        tokens.palette.text_2,
                    );

                    let footer = egui::Rect::from_min_max(
                        egui::pos2(
                            window.min.x + tokens.px(20.0),
                            window.max.y - tokens.px(18.0) - tokens.px(32.0),
                        ),
                        egui::pos2(
                            window.max.x - tokens.px(20.0),
                            window.max.y - tokens.px(18.0),
                        ),
                    );
                    let discard = t!("dialog.unsaved.discard").to_string();
                    let back = t!("dialog.unsaved.back").to_string();
                    let save = t!("dialog.unsaved.save").to_string();
                    let mut clicked_action: Option<Action> = None;
                    ui.scope_builder(
                        egui::UiBuilder::new()
                            .max_rect(footer)
                            .layout(egui::Layout::left_to_right(egui::Align::Center)),
                        |ui| {
                            if controls::button_ex(
                                ui,
                                &tokens,
                                discard.as_str(),
                                ButtonKind::Danger,
                                ButtonSize::Normal,
                                Some(76.0),
                                true,
                            )
                            .clicked()
                            {
                                clicked_action = Some(Action::Discard);
                            }
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.spacing_mut().item_spacing.x = tokens.px(8.0);
                                    if controls::button_ex(
                                        ui,
                                        &tokens,
                                        save.as_str(),
                                        ButtonKind::Primary,
                                        ButtonSize::Normal,
                                        Some(76.0),
                                        true,
                                    )
                                    .clicked()
                                    {
                                        clicked_action = Some(Action::Save);
                                    }
                                    if controls::button_ex(
                                        ui,
                                        &tokens,
                                        back.as_str(),
                                        ButtonKind::Ghost,
                                        ButtonSize::Normal,
                                        Some(76.0),
                                        true,
                                    )
                                    .clicked()
                                    {
                                        clicked_action = Some(Action::Cancel);
                                    }
                                },
                            );
                        },
                    );
                    if let Some(action) = clicked_action {
                        *action_cb.borrow_mut() = Some(action);
                        close = true;
                    }
                });
            if close {
                if action_cb.borrow().is_none() {
                    *action_cb.borrow_mut() = Some(Action::Cancel);
                }
                vctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            }
        },
    );
    action_rc.borrow_mut().take().unwrap_or(Action::None)
}
