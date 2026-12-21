use eframe::egui;
use rust_i18n::t;

use crate::ui_kit::components;
use crate::ui_kit::tokens::Tokens;
use crate::ui_kit::typography::{self, TypeStyle};

pub(crate) fn show_modal(ctx: &egui::Context, open: &mut bool, mem_mb: f64, metal_size: u64) {
    if !*open {
        return;
    }
    let snapshot = yinhe_memtrace::Snapshot::capture();
    let enabled = yinhe_memtrace::enabled();
    let title = t!("dialog.memory.title").to_string();
    let outcome = crate::chrome::modal::show(
        ctx,
        crate::chrome::modal::ModalOptions {
            id: egui::Id::unique("memory_breakdown_modal"),
            title: &title,
            width: 330.0,
            dismiss: crate::chrome::modal::ModalDismiss::CANCEL,
            alert: false,
            scope: crate::chrome::modal::ModalScope::Viewport,
            doc_id: None,
        },
        |ui, tokens| {
            egui::ScrollArea::vertical()
                .max_height(tokens.px(540.0))
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.set_width(ui.available_width().max(1.0));
                    ui.spacing_mut().item_spacing.y = tokens.px(10.0);
                    if enabled {
                        components::panel_card(ui, tokens, 0.0, 0.0, |ui| {
                            metric_row(
                                ui,
                                tokens,
                                t!("dialog.memory.allocator").as_ref(),
                                &format!("{:.1}", snapshot.total_mb()),
                                false,
                            );
                        });
                    } else {
                        components::panel_card(ui, tokens, 12.0, 10.0, |ui| {
                            let width = ui.available_width().max(1.0);
                            let _ = typography::text_wrapped(
                                ui,
                                tokens,
                                TypeStyle::Caption,
                                tokens.palette.text_2,
                                t!("dialog.memory.not_enabled").as_ref(),
                                width,
                            );
                        });
                    }
                    components::panel_card(ui, tokens, 0.0, 0.0, |ui| {
                        let rss = format!("{:.1}", mem_mb);
                        metric_row(ui, tokens, t!("dialog.memory.rss").as_ref(), &rss, true);
                        metric_row(
                            ui,
                            tokens,
                            t!("dialog.memory.gpu").as_ref(),
                            &format!("{:.1}", snapshot.gpu_mb()),
                            cfg!(target_os = "macos"),
                        );
                        #[cfg(target_os = "macos")]
                        {
                            metric_row(
                                ui,
                                tokens,
                                t!("dialog.memory.metal").as_ref(),
                                &format!("{:.1}", metal_size as f64 / 1_048_576.0),
                                false,
                            );
                        }
                    });
                    if enabled {
                        let _ = typography::text_colored(
                            ui,
                            tokens,
                            TypeStyle::SectionKicker,
                            tokens.palette.text_3,
                            t!("dialog.memory.by_subsystem").as_ref(),
                        );
                        components::panel_card(ui, tokens, 0.0, 0.0, |ui| {
                            let mut first = true;
                            for tag in yinhe_memtrace::AllocTag::ALL {
                                if tag == yinhe_memtrace::AllocTag::Unknown
                                    && snapshot.get(tag) <= 0
                                {
                                    continue;
                                }
                                metric_row(
                                    ui,
                                    tokens,
                                    tag.name(),
                                    &format!("{:.1} MB", snapshot.mb(tag)),
                                    !first,
                                );
                                first = false;
                            }
                        });
                    }
                    let width = ui.available_width().max(1.0);
                    let _ = typography::text_wrapped(
                        ui,
                        tokens,
                        TypeStyle::Caption,
                        tokens.palette.text_2,
                        t!("dialog.memory.note").as_ref(),
                        width,
                    );
                });
        },
    );
    if let Some(outcome) = outcome
        && outcome.dismissed
    {
        *open = false;
    }
}

/// 从本地化模板拆出标签与单位：标签列与值列分离，单位随值。
fn split_metric(template: &str, value: &str) -> (String, String) {
    let (label, unit) = match template.split_once("%{n}") {
        Some((label, unit)) => (label.trim_end_matches([':', '：', ' ']).trim(), unit.trim()),
        None => (template.trim(), ""),
    };
    let value = if unit.is_empty() {
        value.to_string()
    } else {
        format!("{value} {unit}")
    };
    (label.to_string(), value)
}

/// 指标行：卡片内 40 高行，左标签/右数值，可选行底细分隔线。
fn metric_row(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    template: &str,
    value: &str,
    separator_above: bool,
) {
    let (label, value) = split_metric(template, value);
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width().max(1.0), tokens.px(40.0)),
        egui::Sense::hover(),
    );
    let pad_x = tokens.px(12.0);
    let value_galley = ui.painter().layout_no_wrap(
        value,
        egui::FontId::new(tokens.px(13.0), typography::family_for_weight(650)),
        tokens.palette.text,
    );
    let value_w = value_galley.size().x;
    let label_max = (rect.width() - pad_x * 2.0 - value_w - tokens.px(10.0)).max(1.0);
    let label_galley = typography::layout_truncated(
        ui.painter(),
        tokens,
        TypeStyle::Body,
        tokens.palette.text,
        &label,
        label_max,
    );
    ui.painter().galley(
        egui::pos2(
            rect.min.x + pad_x,
            rect.center().y - label_galley.size().y * 0.5,
        ),
        label_galley,
        tokens.palette.text,
    );
    ui.painter().galley(
        egui::pos2(
            rect.max.x - pad_x - value_w,
            rect.center().y - value_galley.size().y * 0.5,
        ),
        value_galley,
        tokens.palette.text,
    );
    if separator_above {
        ui.painter().hline(
            rect.x_range(),
            rect.min.y + 0.5,
            egui::Stroke::new(1.0, tokens.palette.border),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metric_template_splits_label_and_value_with_unit() {
        assert_eq!(
            split_metric("系统统计总内存 (RSS): %{n} MB", "12.3"),
            ("系统统计总内存 (RSS)".to_string(), "12.3 MB".to_string())
        );
        assert_eq!(
            split_metric("Plain %{n}", "7"),
            ("Plain".to_string(), "7".to_string())
        );
        assert_eq!(
            split_metric("没有占位符", "1"),
            ("没有占位符".to_string(), "1".to_string())
        );
    }
}
