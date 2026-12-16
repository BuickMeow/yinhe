//! 批处理弹窗：对当前选框批量改值、变速、翻转（原右栏 Batch 选项卡迁移）。

use eframe::egui;
use rust_i18n::t;

use yinhe_editor_core::document::Document;

use crate::ui_kit::components;
use crate::ui_kit::controls::{self, ButtonKind};
use crate::ui_kit::tokens::Tokens;

pub(crate) fn viewport_id() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("batch_dialog")
}

pub(crate) fn show_viewport(ctx: &egui::Context, open: &mut bool, doc: Option<&mut Document>) {
    if !*open {
        return;
    }
    let id = viewport_id();
    crate::chrome::dialog::raise_on_open(ctx, id);
    let title = t!("panel.tab.batch").to_string();
    let doc = std::rc::Rc::new(std::cell::RefCell::new(doc));
    let doc_cb = doc.clone();
    ctx.show_viewport_immediate(
        id,
        crate::chrome::dialog::centered_viewport_builder(ctx, title.as_ref(), [420.0, 520.0], true),
        |vctx, _class| {
            let mut close = vctx.input(|i| i.viewport().close_requested())
                || vctx.input(|i| i.key_pressed(egui::Key::Escape));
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
                    components::dialog_titlebar_left(
                        ui,
                        &tokens,
                        &title,
                        "batch_dialog",
                        true,
                        &mut close,
                    );
                    let body = egui::Rect::from_min_max(
                        egui::pos2(
                            window.min.x + tokens.px(20.0),
                            window.min.y + tokens.px(crate::theme::TITLE_BAR_H + 14.0),
                        ),
                        egui::pos2(
                            window.max.x - tokens.px(20.0),
                            window.max.y - tokens.px(66.0),
                        ),
                    );
                    ui.scope_builder(
                        egui::UiBuilder::new()
                            .max_rect(body)
                            .layout(egui::Layout::top_down(egui::Align::Min)),
                        |ui| {
                            egui::ScrollArea::vertical()
                                .id_salt("batch_dialog_scroll")
                                .auto_shrink([false; 2])
                                .show(ui, |ui| {
                                    let mut slot = doc_cb.borrow_mut();
                                    if let Some(d) = slot.as_deref_mut() {
                                        crate::right_panel::info_panel::show_batch(ui, d);
                                    } else {
                                        let _ = crate::ui_kit::typography::text_wrapped(
                                            ui,
                                            &tokens,
                                            crate::ui_kit::typography::TypeStyle::Caption,
                                            tokens.palette.text_2,
                                            t!("panel.select_hint").as_ref(),
                                            ui.available_width(),
                                        );
                                    }
                                });
                        },
                    );
                    let footer = egui::Rect::from_min_max(
                        egui::pos2(
                            window.min.x + tokens.px(20.0),
                            window.max.y - tokens.px(50.0),
                        ),
                        egui::pos2(
                            window.max.x - tokens.px(20.0),
                            window.max.y - tokens.px(18.0),
                        ),
                    );
                    ui.scope_builder(
                        egui::UiBuilder::new()
                            .max_rect(footer)
                            .layout(egui::Layout::right_to_left(egui::Align::Center)),
                        |ui| {
                            let close_label = t!("common.ok");
                            if controls::button(
                                ui,
                                &tokens,
                                close_label.as_ref(),
                                ButtonKind::Secondary,
                                true,
                            )
                            .clicked()
                            {
                                close = true;
                            }
                        },
                    );
                });
            if close {
                vctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                *open = false;
            }
        },
    );
}
