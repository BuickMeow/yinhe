//! 底部状态栏：左侧悬停讲解行 + 右侧 CPU/MEM/LOD/FPS 指标与版本号。
//!
//! 视图/面板开关与信息按钮已迁到上方 `playback_bar`；本栏只剩讲解与指标。

use eframe::egui;
use rust_i18n::t;

use crate::ui_kit::layout::SlotRow;

/// 指标标签：单列渲染，宽度由调用方按同一字体测量后交给槽位。
fn metric_label(ui: &mut egui::Ui, label: &str) {
    ui.add(
        egui::Label::new(
            egui::RichText::new(label)
                .size(crate::theme::STATUS_LABEL_FONT)
                .color(crate::theme::status_bar_text()),
        )
        .selectable(false),
    );
}

/// 指标数值：单列渲染。
fn metric_value(ui: &mut egui::Ui, value: &str, value_sz: f32) -> egui::Response {
    ui.add(
        egui::Label::new(
            egui::RichText::new(value)
                .size(value_sz)
                .color(crate::theme::text_primary()),
        )
        .selectable(false),
    )
}

/// 可点击指标数值；返回 hovered 供状态行讲解使用。
fn metric_value_clickable(
    ui: &mut egui::Ui,
    value: &str,
    value_sz: f32,
    on_click: impl FnOnce(),
) -> bool {
    let resp = ui.add(
        egui::Label::new(
            egui::RichText::new(value)
                .size(value_sz)
                .color(crate::theme::text_primary()),
        )
        .sense(egui::Sense::click())
        .selectable(false),
    );
    if resp.clicked() {
        on_click();
    }
    resp.hovered()
}

/// 与 `metric_label` / `metric_value` 同字体的文本宽度，作为槽位内容测量值。
fn metric_text_width(ui: &egui::Ui, text: &str, color: egui::Color32) -> f32 {
    ui.painter()
        .layout_no_wrap(
            text.to_string(),
            egui::FontId::proportional(crate::theme::STATUS_LABEL_FONT),
            color,
        )
        .size()
        .x
}

pub fn show(
    ui: &mut egui::Ui,
    cpu_usage: f32,
    mem_mb: f64,
    fps: f32,
    // 当前 PR 音符 LOD 块宽（tick）；None = 原始音符层。
    lod_block: Option<u32>,
    show_mem_breakdown: &mut bool,
) {
    egui::Panel::bottom("bottom_bar")
        .show_separator_line(false)
        .frame(egui::Frame {
            inner_margin: egui::Margin::symmetric(8, 0),
            fill: crate::theme::workspace_bg(),
            ..Default::default()
        })
        .show(ui, |ui| {
            // 固定为与 title bar 相同的高度（TITLE_BAR_H），内容垂直居中。
            ui.allocate_ui_with_layout(
                egui::vec2(ui.available_width(), crate::theme::TITLE_BAR_H),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.add_space(2.0);
                    let mut mem_hovered = false;
                    // 讲解行用 painter 绘制在左侧（与右侧指标同一行，不参与布局）。
                    let hint_x = ui.cursor().min.x + 12.0;
                    let bar_center_y = ui.max_rect().center().y;

                    // 指标行：左侧弹性占位把指标贴右；每组「标签 + 数值」两列，
                    // 组内间距由 gap 表达，组间用固定 12px 空列（沿用原 add_space(12)）。
                    let lod_text = match lod_block {
                        Some(block) => format!("{block}"),
                        None => "0".to_string(),
                    };
                    let cpu_value = format!("{:.1}%", cpu_usage);
                    let mem_value = format!("{:.1} MB", mem_mb);
                    let fps_value = format!("{:.1}", fps);
                    let version_text = crate::version::display_name();
                    let label_color = crate::theme::status_bar_text();
                    let value_color = crate::theme::text_primary();
                    let measures = [
                        0.0,
                        metric_text_width(ui, "CPU", label_color),
                        metric_text_width(ui, &cpu_value, value_color),
                        0.0,
                        metric_text_width(ui, "MEM", label_color),
                        metric_text_width(ui, &mem_value, value_color),
                        0.0,
                        metric_text_width(ui, "LOD", label_color),
                        metric_text_width(ui, &lod_text, value_color),
                        0.0,
                        metric_text_width(ui, "FPS", label_color),
                        metric_text_width(ui, &fps_value, value_color),
                        0.0,
                        metric_text_width(ui, &version_text, value_color),
                    ];
                    SlotRow::new()
                        .fraction(1.0)
                        .content()
                        .content()
                        .fixed(12.0)
                        .content()
                        .content()
                        .fixed(12.0)
                        .content()
                        .content()
                        .fixed(12.0)
                        .content()
                        .content()
                        .fixed(12.0)
                        .content()
                        .gap(4.0)
                        .height(crate::theme::TITLE_BAR_H)
                        .show(ui, &measures, |cells| {
                            cells.child_centered(1, |ui| metric_label(ui, "CPU"));
                            cells.child_centered(2, |ui| {
                                metric_value(ui, &cpu_value, crate::theme::STATUS_LABEL_FONT);
                            });
                            cells.child_centered(4, |ui| metric_label(ui, "MEM"));
                            mem_hovered = cells
                                .child_centered(5, |ui| {
                                    let ctx_clone = ui.ctx().clone();
                                    metric_value_clickable(
                                        ui,
                                        &mem_value,
                                        crate::theme::STATUS_LABEL_FONT,
                                        || {
                                            *show_mem_breakdown = true;
                                            crate::chrome::dialog::raise_viewport(
                                                &ctx_clone,
                                                egui::ViewportId::from_hash_of(
                                                    "memory_breakdown_dialog",
                                                ),
                                            );
                                        },
                                    )
                                })
                                .unwrap_or(false);
                            cells.child_centered(7, |ui| metric_label(ui, "LOD"));
                            cells.child_centered(8, |ui| {
                                metric_value_clickable(
                                    ui,
                                    &lod_text,
                                    crate::theme::STATUS_LABEL_FONT,
                                    || {},
                                );
                            });
                            cells.child_centered(10, |ui| metric_label(ui, "FPS"));
                            cells.child_centered(11, |ui| {
                                metric_value(ui, &fps_value, crate::theme::STATUS_LABEL_FONT);
                            });
                            cells.child_centered(13, |ui| {
                                metric_value(ui, &version_text, crate::theme::STATUS_LABEL_FONT);
                            });
                        });

                    // ── 讲解/状态文字：栏内空白处给区域提示，栏外沿用控件自身的讲解 ──
                    let over_bar = ui.input(|i| {
                        i.pointer
                            .hover_pos()
                            .is_some_and(|p| ui.max_rect().contains(p))
                    });
                    let display_text = if mem_hovered {
                        Some(t!("hint.mem").to_string())
                    } else if over_bar {
                        Some(t!("hint.panel.status_bar").to_string())
                    } else {
                        crate::widgets::hint::current(ui.ctx())
                    };
                    if let Some(text) = display_text {
                        ui.painter().text(
                            egui::pos2(hint_x, bar_center_y),
                            egui::Align2::LEFT_CENTER,
                            text,
                            egui::FontId::proportional(crate::theme::STATUS_LABEL_FONT),
                            crate::theme::status_bar_text(),
                        );
                    }
                },
            );
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable as _;

    #[test]
    fn version_is_rightmost_status_bar_item() {
        let mut h = Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(egui::vec2(1200.0, 120.0))
            .build_ui(|ui| {
                let mut show_mem = false;
                show(ui, 12.3, 456.7, 60.0, Some(16), &mut show_mem);
            });
        h.run();
        h.run();
        let version = h.get_by_label(&crate::version::display_name()).rect();
        let fps = h.get_by_label("60.0").rect();
        assert!(
            version.min.x > fps.max.x,
            "版本号应位于状态栏最右侧（FPS 之后）：version={version:?} fps={fps:?}"
        );
        assert!(
            version.max.x >= 1200.0 - 32.0,
            "版本号应贴近状态栏右缘：version={version:?}"
        );
    }
}
