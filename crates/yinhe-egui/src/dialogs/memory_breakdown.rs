use eframe::egui;
use rust_i18n::t;

use crate::ui_kit::components;
use crate::ui_kit::tokens::Tokens;
use crate::ui_kit::typography::{self, TypeStyle};

pub(crate) fn show_viewport(ctx: &egui::Context, open: &mut bool, mem_mb: f64, metal_size: u64) {
    let viewport_id = egui::ViewportId::from_hash_of("memory_breakdown_dialog");
    if !*open {
        return;
    }
    crate::chrome::dialog::raise_on_open(ctx, viewport_id);

    let snapshot = yinhe_memtrace::Snapshot::capture();
    let enabled = yinhe_memtrace::enabled();
    let visible_tags = yinhe_memtrace::AllocTag::ALL
        .iter()
        .filter(|&&tag| tag != yinhe_memtrace::AllocTag::Unknown || snapshot.get(tag) > 0)
        .count();
    let paragraphs = memory_paragraphs(
        enabled,
        snapshot.total_mb(),
        mem_mb,
        snapshot.gpu_mb(),
        metal_size as f64 / 1_048_576.0,
    );
    let refs: Vec<&str> = paragraphs.iter().map(String::as_str).collect();
    let size = crate::chrome::dialog::content_size_without_buttons(
        ctx,
        330.,
        &refs,
        if enabled { visible_tags } else { 0 },
    );
    let open_rc = std::rc::Rc::new(std::cell::RefCell::new(true));
    let ctx_clone = ctx.clone();
    let open_cb = open_rc.clone();

    ctx_clone.show_viewport_immediate(
        viewport_id,
        crate::chrome::dialog::centered_viewport_builder(
            &ctx_clone,
            t!("dialog.memory.title").as_ref(),
            size,
            true,
        ),
        move |vctx, _class| {
            let mut close = false;
            if vctx.input(|i| i.viewport().close_requested()) {
                close = true;
            }
            let tokens = Tokens::new(vctx.ctx(), crate::theme::dark_mode());
            let title = t!("dialog.memory.title").to_string();
            egui::CentralPanel::default()
                .frame(
                    egui::Frame::new()
                        .fill(tokens.palette.bg)
                        .inner_margin(egui::Margin::same(0)),
                )
                .show(vctx, |ui| {
                    let window = ui.max_rect();
                    ui.painter().rect_filled(window, 0.0, tokens.palette.bg);
                    let show_close = cfg!(not(target_os = "macos"));
                    let bar = components::dialog_titlebar(ui, &tokens, &title, show_close);
                    if show_close {
                        let close_rect = egui::Rect::from_min_size(
                            egui::pos2(
                                bar.rect.max.x - tokens.px(8.0) - tokens.px(28.0),
                                bar.rect.min.y + tokens.px(5.0),
                            ),
                            egui::vec2(tokens.px(28.0), tokens.px(28.0)),
                        );
                        let resp = ui.interact(
                            close_rect,
                            ui.scope_id().with("memory_close"),
                            egui::Sense::click(),
                        );
                        resp.widget_info(|| {
                            egui::WidgetInfo::labeled(egui::Role::Button, true, "关闭".to_owned())
                        });
                        if resp.clicked() {
                            close = true;
                        }
                    }
                    let body = egui::Rect::from_min_max(
                        egui::pos2(
                            window.min.x + tokens.px(20.0),
                            bar.rect.max.y + tokens.px(14.0),
                        ),
                        egui::pos2(window.max.x - tokens.px(20.0), window.max.y),
                    );
                    ui.scope_builder(
                        egui::UiBuilder::new()
                            .max_rect(body)
                            .layout(egui::Layout::top_down(egui::Align::Min)),
                        |ui| {
                            egui::ScrollArea::vertical()
                                .auto_shrink([false, true])
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width().max(1.0));
                                    ui.spacing_mut().item_spacing.y = tokens.px(10.0);
                                    if enabled {
                                        components::panel_card(ui, &tokens, 0.0, 0.0, |ui| {
                                            metric_row(
                                                ui,
                                                &tokens,
                                                t!("dialog.memory.allocator").as_ref(),
                                                &format!("{:.1}", snapshot.total_mb()),
                                                false,
                                            );
                                        });
                                    } else {
                                        components::panel_card(ui, &tokens, 12.0, 10.0, |ui| {
                                            let width = ui.available_width().max(1.0);
                                            let _ = typography::text_wrapped(
                                                ui,
                                                &tokens,
                                                TypeStyle::Caption,
                                                tokens.palette.text_2,
                                                t!("dialog.memory.not_enabled").as_ref(),
                                                width,
                                            );
                                        });
                                    }
                                    components::panel_card(ui, &tokens, 0.0, 0.0, |ui| {
                                        let rss = format!("{:.1}", mem_mb);
                                        metric_row(
                                            ui,
                                            &tokens,
                                            t!("dialog.memory.rss").as_ref(),
                                            &rss,
                                            true,
                                        );
                                        metric_row(
                                            ui,
                                            &tokens,
                                            t!("dialog.memory.gpu").as_ref(),
                                            &format!("{:.1}", snapshot.gpu_mb()),
                                            cfg!(target_os = "macos"),
                                        );
                                        #[cfg(target_os = "macos")]
                                        {
                                            metric_row(
                                                ui,
                                                &tokens,
                                                t!("dialog.memory.metal").as_ref(),
                                                &format!("{:.1}", metal_size as f64 / 1_048_576.0),
                                                false,
                                            );
                                        }
                                    });
                                    if enabled {
                                        let _ = typography::text_colored(
                                            ui,
                                            &tokens,
                                            TypeStyle::SectionKicker,
                                            tokens.palette.text_3,
                                            t!("dialog.memory.by_subsystem").as_ref(),
                                        );
                                        components::panel_card(ui, &tokens, 0.0, 0.0, |ui| {
                                            let mut first = true;
                                            for tag in yinhe_memtrace::AllocTag::ALL {
                                                if tag == yinhe_memtrace::AllocTag::Unknown
                                                    && snapshot.get(tag) <= 0
                                                {
                                                    continue;
                                                }
                                                metric_row(
                                                    ui,
                                                    &tokens,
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
                                        &tokens,
                                        TypeStyle::Caption,
                                        tokens.palette.text_2,
                                        t!("dialog.memory.note").as_ref(),
                                        width,
                                    );
                                });
                        },
                    );
                });
            if close {
                vctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                *open_cb.borrow_mut() = false;
            }
        },
    );

    if !*open_rc.borrow() {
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

/// 内存窗口按实际段落估算高度；默认无 memtrace 时只包含静态摘要，避免大片留白。
fn memory_paragraphs(
    enabled: bool,
    total_mb: f64,
    rss_mb: f64,
    gpu_mb: f64,
    metal_mb: f64,
) -> Vec<String> {
    let mut out = Vec::new();
    if enabled {
        out.push(t!("dialog.memory.allocator", n = format!("{total_mb:.1}")).to_string());
    } else {
        out.push(t!("dialog.memory.not_enabled").to_string());
    }
    out.push(t!("dialog.memory.rss", n = format!("{rss_mb:.1}")).to_string());
    out.push(t!("dialog.memory.gpu", n = format!("{gpu_mb:.1}")).to_string());
    #[cfg(target_os = "macos")]
    out.push(t!("dialog.memory.metal", n = format!("{metal_mb:.1}")).to_string());
    if enabled {
        out.push(t!("dialog.memory.by_subsystem").to_string());
    }
    out.push(t!("dialog.memory.note").to_string());
    out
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

    #[test]
    fn memory_window_height_is_tight_without_breakdown() {
        egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_size(egui::vec2(320., 420.))
            .build_ui(|ui| {
                let paragraphs = memory_paragraphs(false, 0.0, 12.3, 4.5, 0.0);
                let refs: Vec<&str> = paragraphs.iter().map(String::as_str).collect();
                let size =
                    crate::chrome::dialog::content_size_without_buttons(ui.ctx(), 280., &refs, 0);
                assert!(
                    size[1] < 230.,
                    "关闭 memtrace 时窗口应收紧，实际 {}",
                    size[1]
                );
            })
            .run();
    }
}
