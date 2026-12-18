//! 从曲目会话来源合成导出确认窗口：先列出将临时读取的源，确认后才读取。

use eframe::egui;
use rust_i18n::t;

use crate::app::song_session_host::PendingComposeExport;
use crate::ui_kit::components;
use crate::ui_kit::controls::{self, ButtonKind, ButtonSize};
use crate::ui_kit::tokens::Tokens;
use crate::ui_kit::typography::{self, TypeStyle};

pub(crate) fn viewport_id() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("song_compose_confirm_dialog")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    None,
    Confirm,
    Cancel,
}

pub(crate) fn show_viewport(
    ctx: &egui::Context,
    pending: Option<&mut PendingComposeExport>,
) -> Action {
    let Some(pending) = pending else {
        return Action::None;
    };
    let viewport_id = viewport_id();
    crate::chrome::dialog::raise_on_open(ctx, viewport_id);
    let is_audio = pending.targets == crate::app::song_session_host::ComposeTarget::Audio;
    let source_count = pending.sources.len();
    let sources = pending.sources.clone();
    let mut audio_stems = pending.audio_stems;
    let title = if is_audio {
        t!("dialog.compose_audio.title").to_string()
    } else {
        t!("dialog.compose_export.title").to_string()
    };
    let confirm_label = if is_audio {
        t!("dialog.compose_audio.confirm").to_string()
    } else {
        t!("dialog.compose_export.confirm").to_string()
    };
    let mut action = Action::None;
    ctx.show_viewport_immediate(
        viewport_id,
        crate::chrome::dialog::centered_viewport_builder(
            ctx,
            title.as_ref(),
            if is_audio {
                [560.0, 430.0]
            } else {
                [560.0, 380.0]
            },
            false,
        ),
        |vctx, _class| {
            crate::theme::apply_to_ctx(vctx.ctx());
            if vctx.input(|i| i.viewport().close_requested())
                || vctx.input(|i| i.key_pressed(egui::Key::Escape))
            {
                action = Action::Cancel;
                vctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            }
            let tokens = Tokens::new(vctx.ctx(), crate::theme::dark_mode());
            let mut hide = false;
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
                    components::dialog_titlebar(
                        ui,
                        &tokens,
                        title.as_ref(),
                        "song_compose_title",
                        false,
                        &mut title_close,
                    );
                    if title_close {
                        action = Action::Cancel;
                        hide = true;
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
                            ui.set_width(ui.available_width().max(1.0));
                            ui.spacing_mut().item_spacing.y = tokens.px(8.0);
                            let summary =
                                t!("dialog.compose_export.summary", n = source_count).to_string();
                            let _ = typography::text_wrapped(
                                ui,
                                &tokens,
                                TypeStyle::Body,
                                tokens.palette.text,
                                &summary,
                                ui.available_width().max(1.0),
                            );
                            if is_audio {
                                ui.horizontal(|ui| {
                                    ui.radio_value(
                                        &mut audio_stems,
                                        false,
                                        t!("dialog.compose_audio.mode_mix").as_ref(),
                                    );
                                    ui.radio_value(
                                        &mut audio_stems,
                                        true,
                                        t!("dialog.compose_audio.mode_stems").as_ref(),
                                    );
                                });
                            }
                            let list_h = ui.available_height().max(tokens.px(80.0));
                            let list_rect = egui::Rect::from_min_size(
                                ui.cursor().min,
                                egui::vec2(ui.available_width(), list_h),
                            );
                            ui.allocate_rect(list_rect, egui::Sense::hover());
                            ui.scope_builder(
                                egui::UiBuilder::new()
                                    .max_rect(list_rect)
                                    .layout(egui::Layout::top_down(egui::Align::Min)),
                                |ui| {
                                    components::card(
                                        ui,
                                        &tokens,
                                        tokens.palette.surface,
                                        12.0,
                                        6.0,
                                        |ui| {
                                            egui::ScrollArea::vertical()
                                                .id_salt("song_compose_sources")
                                                .max_height((list_h - tokens.px(12.0)).max(1.0))
                                                .auto_shrink([false, true])
                                                .show(ui, |ui| {
                                                    ui.set_width(ui.available_width());
                                                    ui.spacing_mut().item_spacing.y =
                                                        tokens.px(4.0);
                                                    for source in &sources {
                                                        ui.allocate_ui_with_layout(
                                                            egui::vec2(
                                                                ui.available_width(),
                                                                tokens.px(36.0),
                                                            ),
                                                            egui::Layout::top_down(
                                                                egui::Align::Min,
                                                            ),
                                                            |ui| {
                                                                ui.set_width(ui.available_width());
                                                                ui.spacing_mut().item_spacing.y =
                                                                    0.0;
                                                                let _ = typography::text(
                                                                    ui,
                                                                    &tokens,
                                                                    TypeStyle::Body,
                                                                    &source.display_name,
                                                                );
                                                                let path_galley =
                                                                    typography::layout_truncated(
                                                                        ui.painter(),
                                                                        &tokens,
                                                                        TypeStyle::Caption,
                                                                        tokens.palette.text_2,
                                                                        &source.path,
                                                                        (ui.available_width()
                                                                            - tokens.px(12.0))
                                                                        .max(1.0),
                                                                    );
                                                                let (rect, _) = ui
                                                                    .allocate_exact_size(
                                                                        egui::vec2(
                                                                            ui.available_width(),
                                                                            tokens.px(18.0),
                                                                        ),
                                                                        egui::Sense::hover(),
                                                                    );
                                                                ui.painter().galley(
                                                                    egui::pos2(
                                                                        rect.min.x
                                                                            + tokens.px(10.0),
                                                                        rect.center().y
                                                                            - path_galley.size().y
                                                                                * 0.5,
                                                                    ),
                                                                    path_galley,
                                                                    tokens.palette.text_2,
                                                                );
                                                            },
                                                        );
                                                    }
                                                });
                                        },
                                    );
                                },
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
                    let mut clicked: Option<Action> = None;
                    ui.scope_builder(
                        egui::UiBuilder::new()
                            .max_rect(footer)
                            .layout(egui::Layout::right_to_left(egui::Align::Center)),
                        |ui| {
                            ui.spacing_mut().item_spacing.x = tokens.px(8.0);
                            if controls::button_ex(
                                ui,
                                &tokens,
                                confirm_label.as_str(),
                                ButtonKind::Primary,
                                ButtonSize::Normal,
                                None,
                                true,
                            )
                            .clicked()
                            {
                                clicked = Some(Action::Confirm);
                            }
                            if controls::button_ex(
                                ui,
                                &tokens,
                                t!("common.cancel").as_ref(),
                                ButtonKind::Ghost,
                                ButtonSize::Normal,
                                None,
                                true,
                            )
                            .clicked()
                            {
                                clicked = Some(Action::Cancel);
                            }
                        },
                    );
                    if let Some(a) = clicked {
                        action = a;
                        hide = true;
                    }
                });
            if hide {
                vctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                crate::chrome::dialog::mark_viewport_closed(vctx.ctx(), viewport_id);
            }
        },
    );
    pending.audio_stems = audio_stems;
    action
}
