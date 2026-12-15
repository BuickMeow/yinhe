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
        280.,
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
                                if yinhe_memtrace::enabled() {
                                    ui.label(
                                        t!(
                                            "dialog.memory.allocator",
                                            n = format!("{:.1}", snapshot.total_mb())
                                        )
                                        .as_ref(),
                                    );
                                } else {
                                    ui.label(
                                        egui::RichText::new(
                                            t!("dialog.memory.not_enabled").as_ref(),
                                        )
                                        .color(crate::theme::text_label()),
                                    );
                                }
                                ui.label(
                                    t!("dialog.memory.rss", n = format!("{:.1}", mem_mb)).as_ref(),
                                );
                                ui.label(
                                    t!(
                                        "dialog.memory.gpu",
                                        n = format!("{:.1}", snapshot.gpu_mb())
                                    )
                                    .as_ref(),
                                );

                                #[cfg(target_os = "macos")]
                                ui.label(
                                    t!(
                                        "dialog.memory.metal",
                                        n = format!("{:.1}", metal_size as f64 / 1_048_576.0)
                                    )
                                    .as_ref(),
                                );

                                if yinhe_memtrace::enabled() {
                                    ui.separator();
                                    ui.heading(t!("dialog.memory.by_subsystem").as_ref());
                                    egui::Grid::new("mem_breakdown_grid")
                                        .num_columns(2)
                                        .spacing([12.0, 8.0])
                                        .show(ui, |ui| {
                                            for tag in yinhe_memtrace::AllocTag::ALL {
                                                if tag == yinhe_memtrace::AllocTag::Unknown
                                                    && snapshot.get(tag) <= 0
                                                {
                                                    continue;
                                                }
                                                ui.label(tag.name());
                                                ui.label(format!("{:.1} MB", snapshot.mb(tag)));
                                                ui.end_row();
                                            }
                                        });
                                }

                                ui.separator();
                                ui.small(t!("dialog.memory.note").as_ref());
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
