//! 属性浮动面板（独立视口子窗口）：工程设置。
//!
//! 音轨属性已迁入右侧栏 Info 面板（不再有独立浮窗）。工程设置只在浮窗出现
//! （侧栏不承载）。编辑期用草稿缓存，「保存」才写回 doc，支持「取消」。

use std::cell::RefCell;
use std::rc::Rc;

use eframe::egui;
use rust_i18n::t;

use yinhe_editor_core::document::Document;

use crate::dialogs::project_info::ProjectSettingsDraft;
use crate::ui_kit::components;
use crate::ui_kit::tokens::Tokens;

/// 工程设置浮窗（内容排版对齐设置窗口）。
pub(crate) fn show_project_settings_viewport(
    ctx: &egui::Context,
    doc: &mut Document,
    open: &mut bool,
    cover_dir: Option<&str>,
) {
    if !*open {
        return;
    }
    let viewport_id = egui::ViewportId::from_hash_of("project_settings_dialog");
    crate::chrome::dialog::raise_on_open(ctx, viewport_id);
    let open_rc = Rc::new(RefCell::new(true));
    let open_out = Rc::clone(&open_rc);
    let ctx_clone = ctx.clone();
    let draft_key = egui::Id::unique("project_settings_draft");

    ctx_clone.show_viewport_immediate(
        viewport_id,
        crate::chrome::dialog::centered_viewport_builder(
            &ctx_clone,
            t!("dialog.project_settings.title").as_ref(),
            crate::theme::PROJECT_SETTINGS_POPUP_SIZE,
            true,
        ),
        move |vctx, _class| {
            let mut close = false;
            if vctx.input(|i| i.viewport().close_requested()) {
                close = true;
            }

            // 草稿：首次打开从 doc 读入，之后每帧在 memory 中持久，供「取消」丢弃。
            let mut draft = vctx
                .data(|d| d.get_temp::<ProjectSettingsDraft>(draft_key))
                .unwrap_or_else(|| ProjectSettingsDraft::from_doc(doc));
            draft.work_time_secs = doc.data.work_time_secs;
            let mut save = false;
            let mut cancel = false;

            let tokens = Tokens::new(vctx.ctx(), crate::theme::dark_mode());
            let title = t!("dialog.project_settings.title").to_string();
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
                        &title,
                        "project_settings",
                        true,
                        &mut title_close,
                    );
                    if title_close {
                        close = true;
                    }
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
                                .id_salt("project_settings_scroll")
                                .auto_shrink([false; 2])
                                .show(ui, |ui| {
                                    crate::dialogs::project_info::show(ui, &mut draft, cover_dir);
                                });
                        },
                    );
                    let footer = egui::Rect::from_min_max(
                        egui::pos2(window.min.x, window.max.y - tokens.px(66.0)),
                        window.max,
                    );
                    let cancel_txt = t!("common.cancel").to_string();
                    let save_txt = t!("common.save").to_string();
                    ui.scope_builder(
                        egui::UiBuilder::new()
                            .max_rect(footer)
                            .layout(egui::Layout::top_down(egui::Align::Min)),
                        |ui| {
                            let (cancel_clicked, save_clicked) = components::dialog_footer(
                                ui,
                                &tokens,
                                window.width() / tokens.factor,
                                None,
                                &save_txt,
                                &cancel_txt,
                                true,
                            );
                            if cancel_clicked {
                                cancel = true;
                            }
                            if save_clicked {
                                save = true;
                            }
                        },
                    );
                });

            // 存回草稿（下帧继续编辑）。
            vctx.data_mut(|d| d.insert_temp(draft_key, draft.clone()));

            if save {
                let save_id = egui::Id::unique("project_settings_save").value();
                crate::dialogs::project_info::commit_draft(vctx, doc, &draft, save_id);
                vctx.data_mut(|d| d.remove::<ProjectSettingsDraft>(draft_key));
                *open_rc.borrow_mut() = false;
                close = true;
            } else if cancel || close {
                // 取消 / 关闭窗口：丢弃草稿，不改 doc。
                vctx.data_mut(|d| d.remove::<ProjectSettingsDraft>(draft_key));
                *open_rc.borrow_mut() = false;
                close = true;
            }

            if close {
                vctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            }
        },
    );

    if !*open_out.borrow() {
        *open = false;
    }
}
