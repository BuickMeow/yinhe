use eframe::egui;
use rust_i18n::t;

use crate::app::PendingFileAction;
use crate::ui_kit::controls::{self, ButtonKind, ButtonSize};
use crate::ui_kit::tokens::Tokens;
use crate::ui_kit::typography::{self, TypeStyle};

pub(crate) enum Action {
    None,
    Save,
    Discard,
    Cancel,
}

fn draw_titlebar_left(ui: &mut egui::Ui, tokens: &Tokens, title: &str, close: &mut bool) {
    let width = ui.available_width();
    let h = tokens.px(38.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, h), egui::Sense::hover());
    ui.painter()
        .rect_filled(rect, 0.0, tokens.palette.bg_elevated);
    ui.painter().hline(
        rect.x_range(),
        rect.max.y - 0.5,
        egui::Stroke::new(1.0, tokens.palette.border),
    );
    let g = typography::layout_no_wrap(
        ui.painter(),
        tokens,
        TypeStyle::DialogTitle,
        tokens.palette.text,
        title,
    );
    ui.painter().galley(
        egui::pos2(
            rect.min.x + tokens.px(20.0),
            rect.center().y - g.size().y * 0.5,
        ),
        g,
        tokens.palette.text,
    );
    let close_rect = egui::Rect::from_min_size(
        egui::pos2(
            rect.max.x - tokens.px(8.0) - tokens.px(28.0),
            rect.min.y + tokens.px(5.0),
        ),
        egui::vec2(tokens.px(28.0), tokens.px(28.0)),
    );
    let drag_rect = egui::Rect::from_min_max(
        rect.min,
        egui::pos2(close_rect.min.x - tokens.px(2.0), rect.max.y),
    );
    let drag = ui.interact(
        drag_rect,
        ui.scope_id().with("unsaved_title_drag"),
        egui::Sense::click_and_drag(),
    );
    if drag.dragged_by(egui::PointerButton::Primary) {
        ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
    }
    let close_resp = ui.interact(
        close_rect,
        ui.scope_id().with("unsaved_title_close"),
        egui::Sense::click(),
    );
    if close_resp.hovered() {
        ui.painter()
            .rect_filled(close_rect, tokens.px(6.0), tokens.palette.surface_3);
    }
    ui.painter().text(
        close_rect.center(),
        egui::Align2::CENTER_CENTER,
        egui_material_icons::icons::ICON_CLOSE.codepoint,
        egui::FontId::new(
            tokens.px(18.0),
            egui_material_icons::icons::ICON_CLOSE.font_family(),
        ),
        if close_resp.hovered() {
            tokens.palette.text
        } else {
            tokens.palette.text_3
        },
    );
    if close_resp.clicked() {
        *close = true;
    }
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
                    draw_titlebar_left(
                        ui,
                        &tokens,
                        t!("dialog.unsaved.title").as_ref(),
                        &mut title_close,
                    );
                    if title_close {
                        *action_cb.borrow_mut() = Some(Action::Cancel);
                        close = true;
                    }
                    let top = tokens.px(38.0) + tokens.px(16.0);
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
