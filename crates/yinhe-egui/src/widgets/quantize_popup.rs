use eframe::egui;
use rust_i18n::t;

use yinhe_editor_core::quantize::{QuantizePreset, presets_for_ppq};

/// 量化弹窗统一内容宽度。
pub(crate) const POPUP_W: f32 = 200.0;

/// Quantization popup menu: common presets + custom fraction + custom tick.
///
/// `auto_resolved`：当前视图下 `Auto` 会解析成的具体网格——显示在 Auto 行
/// 末尾（进入弹窗即可知道自适应的实际尺度）。
pub fn show(
    ui: &mut egui::Ui,
    ppq: u32,
    current: QuantizePreset,
    auto_resolved: QuantizePreset,
    pending: &mut Option<QuantizePreset>,
) {
    crate::ui_kit::popup::fit_width(ui, POPUP_W);

    crate::widgets::menu::popup_scroll(ui, "quantize_popup_scroll", |ui| {
        // ── 特殊档位：关闭吸附 / 自适应 ──
        if ui
            .add(crate::widgets::menu::menu_item_button(
                ui,
                current == QuantizePreset::Off,
                t!("quantize.off"),
            ))
            .clicked()
        {
            *pending = Some(QuantizePreset::Off);
            ui.close();
        }
        let auto_label = format!("{} · {}", t!("quantize.auto"), auto_resolved.label());
        if ui
            .add(crate::widgets::menu::menu_item_button(
                ui,
                current == QuantizePreset::Auto,
                auto_label,
            ))
            .clicked()
        {
            *pending = Some(QuantizePreset::Auto);
            ui.close();
        }
        crate::widgets::menu::separator(ui);

        for preset in presets_for_ppq(ppq) {
            if ui
                .add(crate::widgets::menu::menu_item_button(
                    ui,
                    preset == current,
                    preset.display_item(ppq),
                ))
                .clicked()
            {
                *pending = Some(preset);
                ui.close();
            }
        }
        crate::widgets::menu::separator(ui);

        // ── 自定义时值（分子 / 分母，各一个步进器）──
        let is_frac = matches!(current, QuantizePreset::Fraction(_, _));
        if ui
            .add(crate::widgets::menu::menu_item_button(
                ui,
                is_frac,
                t!("quantize.custom_fraction"),
            ))
            .clicked()
        {
            *pending = Some(QuantizePreset::Fraction(1, 1));
        }
        if let QuantizePreset::Fraction(num, den) = current {
            let mut n = num;
            labeled_stepper(ui, t!("quantize.numerator").as_ref(), |ui| {
                crate::ui_kit::compat::stepper(&mut n)
                    .range(1u32..=9999)
                    .step(1.0)
                    .decimals(0)
                    .width(stepper_w(ui))
                    .show(ui);
            });
            let mut d = den;
            labeled_stepper(ui, t!("quantize.denominator").as_ref(), |ui| {
                crate::ui_kit::compat::stepper(&mut d)
                    .range(1u32..=9999)
                    .step(1.0)
                    .decimals(0)
                    .width(stepper_w(ui))
                    .show(ui);
            });
            if n != num {
                *pending = Some(QuantizePreset::Fraction(n.max(1), den));
            }
            if d != den {
                *pending = Some(QuantizePreset::Fraction(num, d.max(1)));
            }
        }

        crate::widgets::menu::separator(ui);

        // ── 自定义 Tick ──
        let is_abs = matches!(current, QuantizePreset::Absolute(_));
        if ui
            .add(crate::widgets::menu::menu_item_button(
                ui,
                is_abs,
                t!("quantize.custom_tick"),
            ))
            .clicked()
        {
            *pending = Some(QuantizePreset::Absolute(1));
        }
        if let QuantizePreset::Absolute(n) = current {
            let mut val = n;
            labeled_stepper(ui, t!("quantize.custom_tick").as_ref(), |ui| {
                crate::ui_kit::compat::stepper(&mut val)
                    .range(1u32..=99999)
                    .step(1.0)
                    .decimals(0)
                    .width(stepper_w(ui))
                    .show(ui);
            });
            if val != n {
                *pending = Some(QuantizePreset::Absolute(val.max(1)));
            }
        }
    });
}

fn stepper_w(ui: &egui::Ui) -> f32 {
    crate::scaling::scaled_font(ui.ctx(), 96.0)
}

/// 标签 + 控件行：先固定行高、标签列等宽再落控件，保证垂直居中对齐
/// （标签用正常字号——自定义时值不写小字）。
fn labeled_stepper(ui: &mut egui::Ui, label: &str, add_control: impl FnOnce(&mut egui::Ui)) {
    let h = crate::ui_kit::control::h(ui.ctx());
    let w = crate::scaling::scaled_font(ui.ctx(), 56.0);
    crate::ui_kit::layout::SlotRow::new()
        .fixed(w)
        .fraction(1.0)
        .gap(4.0)
        .height(h)
        .show(ui, &[], |cells| {
            cells.child_centered(0, |ui| {
                ui.label(label);
            });
            cells.child_centered(1, add_control);
        });
}
