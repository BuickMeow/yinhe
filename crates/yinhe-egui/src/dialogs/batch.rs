//! 批处理弹窗：对当前选框批量改值、变速、翻转（原右栏 Batch 选项卡迁移）。

use eframe::egui;
use rust_i18n::t;

use yinhe_editor_core::document::Document;

pub(crate) fn viewport_id() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("batch_dialog")
}

pub(crate) fn show_viewport(ctx: &egui::Context, open: &mut bool, doc: Option<&mut Document>) {
    if !*open {
        return;
    }
    let id = viewport_id();
    crate::chrome::dialog::raise_on_open(ctx, id);
    let title = t!("panel.tab.batch");
    let doc = std::rc::Rc::new(std::cell::RefCell::new(doc));
    let doc_cb = doc.clone();
    ctx.show_viewport_immediate(
        id,
        crate::chrome::dialog::centered_viewport_builder(ctx, title.as_ref(), [420.0, 520.0], true),
        |vctx, _class| {
            let mut close = vctx.input(|i| i.viewport().close_requested())
                || vctx.input(|i| i.key_pressed(egui::Key::Escape));
            egui::CentralPanel::default()
                .frame(egui::Frame {
                    fill: crate::theme::app_bg(),
                    ..Default::default()
                })
                .show(vctx, |ui| {
                    crate::chrome::dialog::title_bar_left(ui, title.as_ref(), &mut close, true);
                    crate::chrome::dialog::body_frame().show(ui, |ui| {
                        let btn_zone = crate::chrome::dialog_buttons::btn_zone_h(ui.ctx());
                        crate::chrome::dialog::content_with_bottom_buttons(
                            ui,
                            btn_zone,
                            |ui| {
                                egui::ScrollArea::vertical()
                                    .id_salt("batch_dialog_scroll")
                                    .auto_shrink([false; 2])
                                    .show(ui, |ui| {
                                        let mut slot = doc_cb.borrow_mut();
                                        if let Some(d) = slot.as_deref_mut() {
                                            crate::right_panel::info_panel::show_batch(ui, d);
                                        } else {
                                            crate::widgets::hint::empty_hint(
                                                ui,
                                                t!("panel.select_hint").as_ref(),
                                            );
                                        }
                                    });
                            },
                            |ui| {
                                use crate::chrome::dialog_buttons::{
                                    DialogButton, dialog_button_row,
                                };
                                let close_label = t!("common.ok");
                                if dialog_button_row(
                                    ui,
                                    &[DialogButton::secondary(close_label.as_ref())],
                                )
                                .is_some()
                                {
                                    close = true;
                                }
                            },
                        );
                    });
                });
            if close {
                vctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                *open = false;
            }
        },
    );
}
