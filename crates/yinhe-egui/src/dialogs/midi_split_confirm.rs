//! MIDI 分卷导出确认窗口：展示实际卷数、内容轨范围、文件名与已存在冲突。

use eframe::egui;
use rust_i18n::t;

use crate::app::export_state::PendingMidiSplitExport;
use crate::ui_kit::components;
use crate::ui_kit::controls::{self, ButtonKind, ButtonSize};
use crate::ui_kit::tokens::Tokens;
use crate::ui_kit::typography::{self, TypeStyle};

pub(crate) fn viewport_id() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("midi_split_confirm_dialog")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    None,
    Confirm,
    Cancel,
}

pub(crate) fn show_viewport(
    ctx: &egui::Context,
    pending: Option<&PendingMidiSplitExport>,
) -> Action {
    let Some(pending) = pending else {
        return Action::None;
    };
    let viewport_id = viewport_id();
    crate::chrome::dialog::raise_on_open(ctx, viewport_id);
    let title = t!("dialog.midi_split.title").to_string();
    let mut action = Action::None;
    ctx.show_viewport_immediate(
        viewport_id,
        crate::chrome::dialog::centered_viewport_builder(
            ctx,
            title.as_ref(),
            [580.0, 400.0],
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
                        "midi_split_title",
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
                            let summary = t!(
                                "dialog.midi_split.summary",
                                n = pending.plan.volumes.len(),
                                tracks = pending.plan.content_tracks
                            )
                            .to_string();
                            let _ = typography::text_wrapped(
                                ui,
                                &tokens,
                                TypeStyle::Body,
                                tokens.palette.text,
                                &summary,
                                ui.available_width().max(1.0),
                            );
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
                                                .id_salt("midi_split_volumes")
                                                .max_height((list_h - tokens.px(12.0)).max(1.0))
                                                .auto_shrink([false, true])
                                                .show(ui, |ui| {
                                                    ui.set_width(ui.available_width());
                                                    ui.spacing_mut().item_spacing.y =
                                                        tokens.px(4.0);
                                                    for volume in &pending.plan.volumes {
                                                        let file_name = volume
                                                            .path
                                                            .file_name()
                                                            .and_then(|n| n.to_str())
                                                            .unwrap_or("")
                                                            .to_string();
                                                        let conflict = volume.path.exists();
                                                        let mut meta = vec![
                                                            t!(
                                                                "dialog.midi_split.range",
                                                                start =
                                                                    volume.content_track_start + 1,
                                                                end = volume.content_track_end
                                                            )
                                                            .to_string(),
                                                        ];
                                                        if conflict {
                                                            meta.push(
                                                                t!("dialog.midi_split.exists")
                                                                    .to_string(),
                                                            );
                                                        }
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
                                                                    &file_name,
                                                                );
                                                                let _ = typography::text_colored(
                                                                    ui,
                                                                    &tokens,
                                                                    TypeStyle::Caption,
                                                                    if conflict {
                                                                        tokens.palette.danger
                                                                    } else {
                                                                        tokens.palette.text_2
                                                                    },
                                                                    &meta.join(" · "),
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
                                t!("dialog.midi_split.confirm").as_ref(),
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
    action
}
