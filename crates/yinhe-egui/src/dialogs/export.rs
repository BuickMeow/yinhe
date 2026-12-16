use eframe::egui;
use rust_i18n::t;

use crate::ui_kit::components;
use crate::ui_kit::controls;
use crate::ui_kit::tokens::Tokens;

pub use yinhe_audio::export::ExportProgress;

pub(crate) fn show_settings_viewport(
    ctx: &egui::Context,
    show: &mut bool,
    sample_rate: u32,
    bit_depth: &mut yinhe_audio::export::WavBitDepth,
    export_sample_rate: &mut u32,
    write_metadata: &mut bool,
) -> bool {
    let viewport_id = egui::ViewportId::from_hash_of("export_settings_dialog");
    if !*show {
        return false;
    }
    crate::chrome::dialog::raise_on_open(ctx, viewport_id);

    let bd = std::rc::Rc::new(std::cell::Cell::new(*bit_depth));
    let sr = std::rc::Rc::new(std::cell::Cell::new(*export_sample_rate));
    let wm = std::rc::Rc::new(std::cell::Cell::new(*write_metadata));
    let open = std::rc::Rc::new(std::cell::RefCell::new(true));
    let started = std::rc::Rc::new(std::cell::RefCell::new(false));
    let ctx_clone = ctx.clone();
    let open_cb = open.clone();
    let started_cb = started.clone();
    let bd_cb = bd.clone();
    let sr_cb = sr.clone();
    let wm_cb = wm.clone();

    ctx_clone.show_viewport_immediate(
        viewport_id,
        crate::chrome::dialog::centered_viewport_builder(
            &ctx_clone,
            t!("dialog.export.settings_title").as_ref(),
            [420.0, 230.0],
            false,
        ),
        move |vctx, _class| {
            let mut close = false;
            if vctx.input(|i| i.viewport().close_requested()) {
                close = true;
            }
            let tokens = Tokens::new(vctx.ctx(), crate::theme::dark_mode());
            let title = t!("dialog.export.settings_title").to_string();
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
                        "export_settings",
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
                            ui.spacing_mut().item_spacing.y = tokens.px(10.0);

                            let bit_depths = ["16-bit", "24-bit", "32-bit float"];
                            let mut bit_selected = match bd_cb.get() {
                                yinhe_audio::export::WavBitDepth::Bit16 => 0,
                                yinhe_audio::export::WavBitDepth::Bit24 => 1,
                                yinhe_audio::export::WavBitDepth::Bit32Float => 2,
                            };
                            let mut changed_bit = false;
                            components::form_row(
                                ui,
                                &tokens,
                                t!("dialog.export.bit_depth").as_ref(),
                                |ui| {
                                    let full = (ui.available_width() / tokens.factor).max(1.0);
                                    changed_bit = controls::combo_box(
                                        ui,
                                        &tokens,
                                        &mut bit_selected,
                                        &bit_depths,
                                        full,
                                        "export_bit_depth",
                                        true,
                                    );
                                },
                            );
                            if changed_bit {
                                bd_cb.set(match bit_selected {
                                    0 => yinhe_audio::export::WavBitDepth::Bit16,
                                    1 => yinhe_audio::export::WavBitDepth::Bit24,
                                    _ => yinhe_audio::export::WavBitDepth::Bit32Float,
                                });
                            }

                            let rates: [u32; 5] = [0, 44100, 48000, 96000, 192000];
                            let follow_label =
                                t!("dialog.export.follow_global", n = sample_rate).to_string();
                            let labels: Vec<String> = rates
                                .iter()
                                .map(|&rate| {
                                    if rate == 0 {
                                        follow_label.clone()
                                    } else {
                                        format!("{rate} Hz")
                                    }
                                })
                                .collect();
                            let label_refs: Vec<&str> = labels.iter().map(String::as_str).collect();
                            let current = sr_cb.get();
                            let mut rate_selected =
                                rates.iter().position(|&r| r == current).unwrap_or(0);
                            let mut changed_rate = false;
                            components::form_row(
                                ui,
                                &tokens,
                                t!("dialog.export.sample_rate").as_ref(),
                                |ui| {
                                    let full = (ui.available_width() / tokens.factor).max(1.0);
                                    changed_rate = controls::combo_box(
                                        ui,
                                        &tokens,
                                        &mut rate_selected,
                                        &label_refs,
                                        full,
                                        "export_sample_rate",
                                        true,
                                    );
                                },
                            );
                            if changed_rate {
                                sr_cb.set(rates[rate_selected.min(rates.len() - 1)]);
                            }

                            ui.add_space(tokens.px(4.0));
                            ui.scope_builder(
                                egui::UiBuilder::new()
                                    .max_rect(egui::Rect::from_min_size(
                                        ui.cursor().min,
                                        egui::vec2(ui.available_width(), tokens.px(22.0)),
                                    ))
                                    .layout(egui::Layout::left_to_right(egui::Align::Center)),
                                |ui| {
                                    ui.add_space(tokens.px(4.0));
                                    let mut on = wm_cb.get();
                                    if controls::checkbox(
                                        ui,
                                        &tokens,
                                        &mut on,
                                        t!("dialog.export.write_metadata").as_ref(),
                                        true,
                                    )
                                    .changed()
                                    {
                                        wm_cb.set(on);
                                    }
                                },
                            );
                        },
                    );
                    let footer = egui::Rect::from_min_max(
                        egui::pos2(window.min.x, window.max.y - tokens.px(66.0)),
                        window.max,
                    );
                    let cancel = t!("common.cancel").to_string();
                    let start = t!("dialog.export.start").to_string();
                    ui.scope_builder(
                        egui::UiBuilder::new()
                            .max_rect(footer)
                            .layout(egui::Layout::top_down(egui::Align::Min)),
                        |ui| {
                            let (cancel_clicked, start_clicked) = components::dialog_footer(
                                ui,
                                &tokens,
                                window.width() / tokens.factor,
                                None,
                                &start,
                                &cancel,
                                true,
                            );
                            if cancel_clicked {
                                close = true;
                            }
                            if start_clicked {
                                *started_cb.borrow_mut() = true;
                                close = true;
                            }
                        },
                    );
                });
            if close {
                vctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                *open_cb.borrow_mut() = false;
            }
        },
    );

    if !*open.borrow() {
        *show = false;
    }
    *bit_depth = bd.get();
    *export_sample_rate = sr.get();
    *write_metadata = wm.get();

    *started.borrow()
}
