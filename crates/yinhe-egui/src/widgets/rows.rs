//! 面板排版原语：章节标题 / 分隔 / 键值行 / 表单行 / 列表行。
//!
//! 右栏各面板（track/selection/anchor/layers/history/summary/event_browser）过去
//! 各写各的标题、标签值行、行高与缩进，视觉不统一。这里把共性收敛成少量原语：
//! 字号一律经 [`scaled_font`] 包装（跟随字体缩放），颜色取语义色，几何取自
//! [`crate::theme`] 的排版 token。

use eframe::egui;

use crate::scaling::scaled_font;
use crate::theme;

/// 表单行：固定宽标签列 + 右侧自定义控件（几何随字体缩放）。
pub(crate) fn form_row(ui: &mut egui::Ui, label: &str, add_control: impl FnOnce(&mut egui::Ui)) {
    // Yinhe Studio 弹窗表单：标签列 92、标签与值列间距 12、标签用次要文字色。
    let label = label.trim_end_matches([':', '：', ' ']);
    let w = scaled_font(ui.ctx(), 92.0);
    let h = super::control::h(ui.ctx());
    // 左右列由 StripBuilder 分配，控件不会把标签列挤走。
    crate::widgets::grid::fixed_row(ui, scaled_font(ui.ctx(), 12.0), h, w, |cells| {
        cells.cell(|ui| {
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.label(
                    egui::RichText::new(label)
                        .size(scaled_font(ui.ctx(), theme::BODY_FONT))
                        .color(theme::text_secondary()),
                );
            });
        });
        cells.cell(|ui| {
            ui.with_layout(
                egui::Layout::left_to_right(egui::Align::Center),
                add_control,
            );
        });
    });
}

/// 内联行：把「文本 + 更高控件」放在同一条水平线上时**必须**走它。
///
/// 裸 `ui.horizontal` 中先放的文本会按当时的行高落位，后续放进来的更高控件
/// 把行高撑大后文本不再移动 → 文本偏上、与控件不对齐（量化弹窗 n/d 的根因）。
/// 这里先按控件高分配行高再落内容，保证垂直居中。
pub(crate) fn inline_row(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui)) {
    let h = super::control::h(ui.ctx());
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), h),
        egui::Layout::left_to_right(egui::Align::Center),
        add_contents,
    );
}

/// 弹窗列表卡片：无边框表面色卡片（12px 圆角、6px 内边距），承载连续列表行。
pub(crate) fn list_card<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    list_card_pad(ui, 6.0, add)
}

/// 弹窗列表卡片（可指定内边距，逻辑像素随字体缩放）。
pub(crate) fn list_card_pad<R>(
    ui: &mut egui::Ui,
    pad: f32,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let ctx = ui.ctx().clone();
    let radius = scaled_font(&ctx, 12.0).round() as u8;
    let pad = scaled_font(&ctx, pad).round() as i8;
    egui::Frame::new()
        .fill(theme::control_bg())
        .corner_radius(egui::CornerRadius::same(radius))
        .inner_margin(egui::Margin::same(pad))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

/// 设置分组之间：上下各留 8，中间画 1 像素细线。
///
/// 返回细线矩形，供几何回归断言使用。
pub(crate) fn setting_group_separator(ui: &mut egui::Ui) -> egui::Rect {
    let gap = (theme::GAP - ui.spacing().item_spacing.y).max(0.0);
    ui.add_space(gap);
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.0), egui::Sense::hover());
    ui.painter().rect_filled(rect, 0.0, theme::line_fg());
    ui.add_space(gap);
    rect
}

/// 页面/分组标题行：13 号主文字、行高 24，靠位置和组前空白建立层级。
pub(crate) fn heading_row(ui: &mut egui::Ui, text: &str) -> egui::Rect {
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
