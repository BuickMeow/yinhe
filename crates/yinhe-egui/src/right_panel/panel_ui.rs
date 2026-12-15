//! 右栏面板统一排版原语。
//!
//! 规范来源 `docs/2026-12/desktop-design-language.md`「右栏的视觉层级」：
//! - 分组标题：13 号、常规字重、主文字色、左对齐、行高 24，组前留 8，
//!   标题与第一行之间留 4；
//! - 组内行：标签列与值列分离，组内间隔 4；
//! - 字段名用 `text_label`，值用 `text_bright`，次要信息用 `text_secondary`。
//!
pub(crate) use crate::widgets::rows::{panel_row as field_row, value_row};
use crate::{scaling::scaled_font, theme};
use eframe::egui;

/// 组前留 8，行后间距统一由父布局提供。
pub(crate) fn group_header(ui: &mut egui::Ui, text: &str) -> egui::Rect {
    ui.add_space(theme::GAP);
    ui.allocate_ui_with_layout(
        egui::vec2(
            ui.available_width(),
            scaled_font(ui.ctx(), theme::ROW_H_LIST),
        ),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.add(
                egui::Label::new(
                    egui::RichText::new(text)
                        .size(scaled_font(ui.ctx(), theme::SUB_TITLE_FONT))
                        .color(theme::text_primary()),
                )
                .truncate(),
            );
        },
    )
    .response
    .rect
}

/// 右栏字段卡片：无边框、控件表面色、10px 圆角，内部承载一组连续字段行。
pub(crate) fn row_card<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let ctx = ui.ctx().clone();
    let radius = scaled_font(&ctx, 10.0).round() as u8;
    let pad_x = scaled_font(&ctx, 6.0).round() as i8;
    let pad_y = scaled_font(&ctx, 4.0).round() as i8;
    egui::Frame::new()
        .fill(theme::control_bg())
        .corner_radius(egui::CornerRadius::same(radius))
        .inner_margin(egui::Margin::symmetric(pad_x, pad_y))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}
