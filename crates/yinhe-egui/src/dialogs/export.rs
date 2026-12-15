use eframe::egui;
use rust_i18n::t;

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
        crate::chrome::dialog::centered_viewport_builder(&ctx_clone, t!("dialog.export.settings_title").as_ref(), crate::chrome::dialog::content_size(&ctx_clone,420.,&[],3), false),
        move |vctx, _class| {
            let mut close = false;
            if vctx.input(|i| i.viewport().close_requested()) {
                close = true;
            }
            egui::CentralPanel::default()
                .frame(egui::Frame {
                    fill: crate::theme::app_bg(),
                    ..Default::default()
                })
                .show(vctx, |ui| {
                    crate::chrome::dialog::title_bar_left(ui, t!("dialog.export.settings_title").as_ref(), &mut close, false);
                    crate::chrome::dialog::body_frame()
                        .show(ui, |ui| {
                            let btn_zone_h = crate::chrome::dialog_buttons::btn_zone_h(ui.ctx());
                            crate::chrome::dialog::content_with_bottom_buttons(
                                ui,
                                btn_zone_h,
                                |ui| {
                                    ui.add_space(8.0);

                                    crate::widgets::rows::form_row(
                                        ui,
                                        t!("dialog.export.bit_depth").as_ref(),
                                        |ui| {
                                            let bd = bd_cb.get();
                                            let current = match bd {
                                                yinhe_audio::export::WavBitDepth::Bit16 => "16-bit",
                                                yinhe_audio::export::WavBitDepth::Bit24 => "24-bit",
                                                yinhe_audio::export::WavBitDepth::Bit32Float => {
                                                    "32-bit float"
                                                }
                                            };
                                            let w = ui.available_width();
                                            crate::widgets::combo::combo_box(
                                                ui,
                                                "export_bit_depth",
                                                current,
                                                w,
                                                |ui| {
                                                    if crate::widgets::combo::combo_item(
                                                        ui,
                                                        bd == yinhe_audio::export::WavBitDepth::Bit16,
                                                        "16-bit",
                                                    )
                                                    .clicked()
                                                    {
                                                        bd_cb.set(
                                                            yinhe_audio::export::WavBitDepth::Bit16,
                                                        );
                                                    }
                                                    if crate::widgets::combo::combo_item(
                                                        ui,
                                                        bd == yinhe_audio::export::WavBitDepth::Bit24,
                                                        "24-bit",
                                                    )
                                                    .clicked()
                                                    {
                                                        bd_cb.set(
                                                            yinhe_audio::export::WavBitDepth::Bit24,
                                                        );
                                                    }
                                                    if crate::widgets::combo::combo_item(
                                                        ui,
                                                        bd == yinhe_audio::export::WavBitDepth::Bit32Float,
                                                        "32-bit float",
                                                    )
                                                    .clicked()
                                                    {
                                                        bd_cb.set(
                                                            yinhe_audio::export::WavBitDepth::Bit32Float,
                                                        );
                                                    }
                                                },
                                            );
                                        },
                                    );

                                    crate::widgets::rows::form_row(
                                        ui,
                                        t!("dialog.export.sample_rate").as_ref(),
                                        |ui| {
                                            let r = sr_cb.get();
                                            let sr_text = if r == 0 {
                                                t!("dialog.export.follow_global", n = sample_rate)
                                                    .to_string()
                                            } else {
                                                format!("{} Hz", r)
                                            };
                                            let sample_rates: [u32; 5] =
                                                [0, 44100, 48000, 96000, 192000];
                                            let w = ui.available_width();
                                            crate::widgets::combo::combo_box(
                                                ui,
                                                "export_sample_rate",
                                                &sr_text,
                                                w,
                                                |ui| {
                                                    for &rate in &sample_rates {
                                                        let label = if rate == 0 {
                                                            t!("dialog.export.follow_global", n = sample_rate)
                                                                .to_string()
                                                        } else {
                                                            format!("{} Hz", rate)
                                                        };
                                                        let selected = r == rate;
                                                        if crate::widgets::combo::combo_item(
                                                            ui, selected, label,
                                                        )
                                                        .clicked()
                                                        {
                                                            sr_cb.set(rate);
                                                        }
                                                    }
                                                },
                                            );
                                        },
                                    );

                                    crate::widgets::rows::inline_row(ui, |ui| {
                                        ui.add_space(4.0);
                                        let mut on = wm_cb.get();
                                        if crate::widgets::checkbox::checkbox(
                                            ui,
                                            &mut on,
                                            t!("dialog.export.write_metadata").as_ref(),
                                        )
                                        .changed()
                                        {
                                            wm_cb.set(on);
                                        }
                                    });
                                },
                                |ui| {
                                    use crate::chrome::dialog_buttons::{DialogButton, dialog_button_row};
                                    let cancel = t!("common.cancel");
                                    let start = t!("dialog.export.start");
                                    match dialog_button_row(
                                        ui,
                                        &[
                                            DialogButton::ghost(cancel.as_ref()),
                                            DialogButton::primary(start.as_ref()),
                                        ],
                                    ) {
                                        Some(0) => close = true,
                                        Some(_) => {
                                            *started_cb.borrow_mut() = true;
                                            close = true;
                                        }
                                        None => {}
                                    }
                                },
                            );
                        });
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
