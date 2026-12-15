//! 右栏面板统一排版原语。
//!
//! 规范来源 `docs/2026-12/desktop-design-language.md`「右栏的视觉层级」：
//! - 分组标题：13 号、常规字重、主文字色、左对齐、行高 24，组前留 8，
//!   标题与第一行之间留 4；
//! - 组内行：标签列与值列分离，组内间隔 4；
//! - 字段名用 `text_label`，值用 `text_bright`，次要信息用 `text_secondary`。
//!
//! 右栏所有面板（音轨 / 通道 / 选框 / 锚点 / 统计 / 歌曲）都必须走这里的
//! [`group_header`] / [`field_row`] / [`value_row`]，不要直接调用
//! `widgets::rows` 的同名原语：那里的行尾间隔与右栏的 4 不一致。

use eframe::egui;

use crate::scaling::scaled_font;
use crate::theme;

/// 组前留白。
const GROUP_GAP: f32 = theme::GAP;
/// 标题与第一行之间、组内行之间的间隔。
const ROW_GAP: f32 = theme::GAP_SM;
/// `widgets::rows::panel_row` 行尾自带的间隔。
const ROW_TAIL: f32 = theme::GAP_TIGHT;

/// 分组标题：13 号常规字重、主文字色、左对齐、行高 24。
///
/// 组前留 8，标题与第一行之间留 4。右栏组间只用留白和标题区分，
/// 不画分割线（分割线留给设置页，可拖动分隔条另有 `SPLIT_GAP`）。
pub(crate) fn group_header(ui: &mut egui::Ui, text: &str) -> egui::Rect {
    let h = scaled_font(ui.ctx(), theme::ROW_H_LIST);
    let mut title_rect = egui::Rect::NOTHING;
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        ui.add_space(GROUP_GAP);
        let (rect, _) =
            ui.allocate_exact_size(egui::vec2(ui.available_width(), h), egui::Sense::hover());
        title_rect = rect;
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(rect)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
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
        );
        ui.add_space(ROW_GAP);
    });
    title_rect
}

/// 组内行：左侧固定标签列 + 右侧值列（控件贴右缘或铺满值列），行间隔 4。
///
/// 标签留空时不分配标签列，控件独占整行。
pub(crate) fn field_row(ui: &mut egui::Ui, label: &str, add_control: impl FnOnce(&mut egui::Ui)) {
    crate::widgets::rows::panel_row(ui, label, add_control);
    ui.add_space(ROW_GAP - ROW_TAIL);
}

/// 只读键值行：标签 `text_label` + 值 `text_bright`，行间隔 4。
///
/// 标签或值为空时退化为单行次要文本（沿用 `widgets::rows::value_row` 的语义）。
pub(crate) fn value_row(ui: &mut egui::Ui, label: impl Into<String>, value: impl Into<String>) {
    let (label, value) = (label.into(), value.into());
    let single = label.is_empty() || value.is_empty();
    crate::widgets::rows::value_row(ui, label, value);
    ui.add_space(if single { ROW_GAP } else { ROW_GAP - ROW_TAIL });
}
