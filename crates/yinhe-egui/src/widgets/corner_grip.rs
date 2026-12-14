//! AR / PR 右下角缩放抓手的统一绘制。

use eframe::egui;

/// 画右下角缩放抓手：填充随 hover / 按下变化，左、上留一圈 workspace_bg 缝，
/// 右、下贴岛角不留缝（岛外本就是 workspace_bg，再描会显出多余台阶）。
///
/// AR 与 PR 共用本函数保证视觉一致；拖动缩放 / 双击 fit / 提示文案等交互仍各自处理。
pub(crate) fn paint(painter: &egui::Painter, rect: egui::Rect, active: bool, hovered: bool) {
    let base = crate::theme::island_bg();
    let fill = if active {
        crate::theme::pressed_color(base)
    } else if hovered {
        crate::theme::hover_color(base)
    } else {
        base
    };
    painter.rect_filled(rect, 0.0, fill);

    // 只在左、上两条边描 workspace_bg（基线落在内侧半个线宽处，等效 Inside 描边）；
    // 右边、下边与岛外沿齐平，不描。
    let edge = crate::theme::ISLAND_OUTLINE;
    let stroke = egui::Stroke::new(edge, crate::theme::workspace_bg());
    painter.vline(rect.min.x + edge * 0.5, rect.y_range(), stroke);
    painter.hline(rect.x_range(), rect.min.y + edge * 0.5, stroke);
}
