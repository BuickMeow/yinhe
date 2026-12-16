//! 面板排版原语：章节标题 / 分隔 / 键值行 / 表单行 / 列表行。
//!
//! 右栏各面板（track/selection/anchor/layers/history/summary/event_browser）过去
//! 各写各的标题、标签值行、行高与缩进，视觉不统一。这里把共性收敛成少量原语：
//! 字号一律经 [`scaled_font`] 包装（跟随字体缩放），颜色取语义色，几何取自
//! [`crate::theme`] 的排版 token。

use eframe::egui;

use crate::scaling::scaled_font;
use crate::theme;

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
