use eframe::egui;
use rust_i18n::t;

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
        320.,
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
            egui::CentralPanel::default()
                .frame(egui::Frame {
                    fill: crate::theme::app_bg(),
                    ..Default::default()
                })
                .show(vctx, |ui| {
                    crate::chrome::dialog::title_bar(
                        ui,
                        t!("dialog.memory.title").as_ref(),
                        &mut close,
                        true,
                    );
                    crate::chrome::dialog::body_frame().show(ui, |ui| {
                        egui::ScrollArea::vertical()
                            .auto_shrink([false; 2])
                            .show(ui, |ui| {
                                let ctx = ui.ctx().clone();
                                let scale = |v: f32| crate::scaling::scaled_font(&ctx, v);
                                ui.spacing_mut().item_spacing.y = 0.0;
                                ui.add_space(8.0);
                                let rss = format!("{:.1}", mem_mb);
                                if yinhe_memtrace::enabled() {
                                    crate::widgets::rows::list_card_pad(ui, 0.0, |ui| {
                                        metric_row(
                                            ui,
                                            t!("dialog.memory.allocator").as_ref(),
                                            &format!("{:.1}", snapshot.total_mb()),
                                        );
                                    });
                                    ui.add_space(scale(8.0));
                                } else {
                                    crate::widgets::rows::list_card_pad(ui, 0.0, |ui| {
                                        ui.allocate_ui_with_layout(
                                            egui::vec2(ui.available_width(), scale(40.0)),
                                            egui::Layout::left_to_right(egui::Align::Center),
                                            |ui| {
                                                ui.add_space(scale(12.0));
                                                ui.add(
                                                    egui::Label::new(
                                                        egui::RichText::new(
                                                            t!("dialog.memory.not_enabled")
                                                                .as_ref(),
                                                        )
                                                        .size(scale(crate::theme::BODY_FONT))
                                                        .color(crate::theme::text_secondary()),
                                                    )
                                                    .wrap(),
                                                );
                                            },
                                        );
                                    });
                                    ui.add_space(scale(8.0));
                                }
                                crate::widgets::rows::list_card_pad(ui, 0.0, |ui| {
                                    metric_row(ui, t!("dialog.memory.rss").as_ref(), &rss);
                                    metric_row(
                                        ui,
                                        t!("dialog.memory.gpu").as_ref(),
                                        &format!("{:.1}", snapshot.gpu_mb()),
                                    );
                                    #[cfg(target_os = "macos")]
                                    {
                                        metric_row(
                                            ui,
                                            t!("dialog.memory.metal").as_ref(),
                                            &format!("{:.1}", metal_size as f64 / 1_048_576.0),
                                        );
                                    }
                                });

                                if yinhe_memtrace::enabled() {
                                    ui.add_space(scale(10.0));
                                    crate::widgets::rows::heading_row(
                                        ui,
                                        t!("dialog.memory.by_subsystem").as_ref(),
                                    );
                                    crate::widgets::rows::list_card_pad(ui, 0.0, |ui| {
                                        for tag in yinhe_memtrace::AllocTag::ALL {
                                            if tag == yinhe_memtrace::AllocTag::Unknown
                                                && snapshot.get(tag) <= 0
                                            {
                                                continue;
                                            }
                                            metric_row(
                                                ui,
                                                tag.name(),
                                                &format!("{:.1} MB", snapshot.mb(tag)),
                                            );
                                        }
                                    });
                                }

                                ui.add_space(scale(10.0));
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(t!("dialog.memory.note").as_ref())
                                            .size(scale(crate::theme::BODY_FONT))
                                            .color(crate::theme::text_secondary()),
                                    )
                                    .wrap(),
                                );
                            });
                    });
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

/// 指标行：卡片内 40 高行，左标签/右数值，行底细分隔线。
fn metric_row(ui: &mut egui::Ui, template: &str, value: &str) {
    let (label, value) = split_metric(template, value);
    let ctx = ui.ctx().clone();
    let scale = |v: f32| crate::scaling::scaled_font(&ctx, v);
    let row = ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), scale(40.0)),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.add_space(scale(12.0));
            ui.label(
                egui::RichText::new(&label)
                    .size(scale(crate::theme::SUB_TITLE_FONT))
                    .color(crate::theme::text_primary()),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(scale(12.0));
                ui.label(
                    egui::RichText::new(&value)
                        .size(scale(crate::theme::SUB_TITLE_FONT))
                        .color(crate::theme::text_primary()),
                );
            });
        },
    );
    let rect = row.response.rect;
    ui.painter().hline(
        rect.min.x + scale(12.0)..=rect.max.x - scale(12.0),
        rect.max.y - 0.5,
        egui::Stroke::new(1.0, crate::theme::line_fg().gamma_multiply(0.7)),
    );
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
