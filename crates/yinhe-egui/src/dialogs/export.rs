use eframe::egui;
use rust_i18n::t;

use crate::ui_kit::components;
use crate::ui_kit::controls;

pub use yinhe_audio::export::ExportProgress;

pub(crate) fn show_settings_modal(
    ctx: &egui::Context,
    show: &mut bool,
    sample_rate: u32,
    bit_depth: &mut yinhe_audio::export::WavBitDepth,
    export_sample_rate: &mut u32,
    write_metadata: &mut bool,
    doc_id: Option<u64>,
) -> bool {
    if !*show {
        return false;
    }
    let title = t!("dialog.export.settings_title").to_string();
    let mut started = false;
    let mut cancelled = false;
    let outcome = crate::chrome::modal::show(
        ctx,
        crate::chrome::modal::ModalOptions {
            id: egui::Id::unique("export_settings_modal"),
            title: &title,
            width: 420.0,
            dismiss: crate::chrome::modal::ModalDismiss::CANCEL,
            alert: false,
            scope: crate::chrome::modal::ModalScope::Viewport,
            doc_id,
        },
        |ui, tokens| {
            ui.spacing_mut().item_spacing.y = tokens.px(10.0);

            let bit_depths = ["16-bit", "24-bit", "32-bit float"];
            let mut bit_selected = match *bit_depth {
                yinhe_audio::export::WavBitDepth::Bit16 => 0,
                yinhe_audio::export::WavBitDepth::Bit24 => 1,
                yinhe_audio::export::WavBitDepth::Bit32Float => 2,
            };
            let mut changed_bit = false;
            components::form_row(ui, tokens, t!("dialog.export.bit_depth").as_ref(), |ui| {
                let full = (ui.available_width() / tokens.factor).max(1.0);
                changed_bit = controls::combo_box(
                    ui,
                    tokens,
                    &mut bit_selected,
                    &bit_depths,
                    full,
                    "export_bit_depth",
                    true,
                );
            });
            if changed_bit {
                *bit_depth = match bit_selected {
                    0 => yinhe_audio::export::WavBitDepth::Bit16,
                    1 => yinhe_audio::export::WavBitDepth::Bit24,
                    _ => yinhe_audio::export::WavBitDepth::Bit32Float,
                };
            }

            let rates: [u32; 5] = [0, 44100, 48000, 96000, 192000];
            let follow_label = t!("dialog.export.follow_global", n = sample_rate).to_string();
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
            let current = *export_sample_rate;
            let mut rate_selected = rates.iter().position(|&r| r == current).unwrap_or(0);
            let mut changed_rate = false;
            components::form_row(ui, tokens, t!("dialog.export.sample_rate").as_ref(), |ui| {
                let full = (ui.available_width() / tokens.factor).max(1.0);
                changed_rate = controls::combo_box(
                    ui,
                    tokens,
                    &mut rate_selected,
                    &label_refs,
                    full,
                    "export_sample_rate",
                    true,
                );
            });
            if changed_rate {
                *export_sample_rate = rates[rate_selected.min(rates.len() - 1)];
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
                    controls::checkbox(
                        ui,
                        tokens,
                        write_metadata,
                        t!("dialog.export.write_metadata").as_ref(),
                        true,
                    );
                },
            );

            let cancel = t!("common.cancel").to_string();
            let start = t!("dialog.export.start").to_string();
            let (cancel_clicked, start_clicked) =
                crate::chrome::modal::footer_buttons(ui, tokens, &start, &cancel, true);
            if cancel_clicked {
                cancelled = true;
            }
            if start_clicked {
                started = true;
            }
        },
    );
    let dismissed = outcome.is_some_and(|outcome| outcome.dismissed);
    if started || cancelled || dismissed {
        *show = false;
    }
    if started || cancelled || dismissed {
        crate::chrome::modal::release_current(ctx);
    }
    started
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::kittest::Queryable as _;

    struct St {
        show: bool,
        bit_depth: yinhe_audio::export::WavBitDepth,
        export_sample_rate: u32,
        write_metadata: bool,
        started: bool,
    }

    #[test]
    fn export_settings_modal_cancel_closes_without_starting_export() {
        use yinhe_audio::export::WavBitDepth;
        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(egui::vec2(900.0, 600.0))
            .build_ui_state(
                |ui, st: &mut St| {
                    if !st.show {
                        return;
                    }
                    if show_settings_modal(
                        ui.ctx(),
                        &mut st.show,
                        48_000,
                        &mut st.bit_depth,
                        &mut st.export_sample_rate,
                        &mut st.write_metadata,
                        Some(9),
                    ) {
                        st.started = true;
                    }
                },
                St {
                    show: true,
                    bit_depth: WavBitDepth::Bit24,
                    export_sample_rate: 0,
                    write_metadata: true,
                    started: false,
                },
            );
        h.run();
        h.run();
        let cancel = t!("common.cancel").to_string();
        let rect = h.get_by_label(cancel.as_str()).rect().center();
        crate::test_support::click_at(&mut h, rect);
        h.run();
        assert!(!h.state().show, "取消应关闭导出设置");
        assert!(!h.state().started, "取消不得开始导出");
    }
}
