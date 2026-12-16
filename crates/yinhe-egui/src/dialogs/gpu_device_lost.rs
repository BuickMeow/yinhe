use eframe::egui;
use rust_i18n::t;

use crate::ui_kit::components;
use crate::ui_kit::controls::{self, ButtonKind};
use crate::ui_kit::tokens::Tokens;
use crate::ui_kit::typography::{self, TypeStyle};

/// 不可恢复的 GPU 硬件/驱动错误提示对话框。
///
/// 触发条件（在 `App::show_dialogs` 中）：任一 `RenderContext::device_lost()`
/// 为 true（GPU 驱动 TDR、设备热拔、显存耗尽等）。
///
/// GPU device lost 应用层无重建路径，唯一选择是退出并让用户重启。
/// 音频流错误（cpal `stream_error`）不走这里 —— 那个可以换设备重建，
/// 走 `dialogs::audio_device_switch`。
///
/// 调用方每帧调用：只要触发条件成立就持续显示，用户点击"退出"后由调用方
/// 设置 `should_exit = true`，下一帧 main_loop 会发送 `ViewportCommand::Close`。
///
/// 返回 true 表示用户选择了退出。
pub(crate) fn show_viewport(ctx: &egui::Context) -> bool {
    let viewport_id = egui::ViewportId::from_hash_of("gpu_device_lost_dialog");
    crate::chrome::dialog::raise_on_open(ctx, viewport_id);

    let exit_cb = std::rc::Rc::new(std::cell::RefCell::new(false));
    let exit_capture = exit_cb.clone();
    let ctx_clone = ctx.clone();

    ctx_clone.show_viewport_immediate(
        viewport_id,
        crate::chrome::dialog::centered_viewport_builder(
            &ctx_clone,
            t!("dialog.gpu_lost.title").as_ref(),
            crate::chrome::dialog::content_size(
                ctx,
                460.,
                &[
                    t!("dialog.gpu_lost.message").as_ref(),
                    t!("dialog.gpu_lost.action").as_ref(),
                ],
                0,
            ),
            false,
        ),
        move |vctx, _class| {
            let mut close = false;
            if vctx.input(|i| i.viewport().close_requested()) {
                close = true;
            }
            let tokens = Tokens::new(vctx.ctx(), crate::theme::dark_mode());
            let title = t!("dialog.gpu_lost.title").to_string();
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
                        "gpu_device_lost",
                        false,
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
                            ui.set_width(ui.available_width().max(1.0));
                            ui.spacing_mut().item_spacing.y = tokens.px(6.0);
                            let width = ui.available_width().max(1.0);
                            let _ = typography::text_wrapped(
                                ui,
                                &tokens,
                                TypeStyle::Body,
                                tokens.palette.text,
                                t!("dialog.gpu_lost.message").as_ref(),
                                width,
                            );
                            let _ = typography::text_wrapped(
                                ui,
                                &tokens,
                                TypeStyle::Body,
                                tokens.palette.text_2,
                                t!("dialog.gpu_lost.action").as_ref(),
                                width,
                            );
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
                            let exit = t!("common.exit_app");
                            if controls::button(
                                ui,
                                &tokens,
                                exit.as_ref(),
                                ButtonKind::Primary,
                                true,
                            )
                            .clicked()
                            {
                                close = true;
                                *exit_capture.borrow_mut() = true;
                            }
                        },
                    );
                });
            if close {
                vctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            }
        },
    );

    *exit_cb.borrow()
}
