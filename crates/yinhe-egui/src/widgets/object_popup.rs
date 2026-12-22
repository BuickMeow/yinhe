//! 右键对象编辑弹层的公共外壳：统一位置约束、弹层样式、ESC/点击外部关闭。
//!
//! 具体对象只提供属性区和命令区内容；文档身份/目标有效性由调用方各自复核。

use eframe::egui;

/// 展示一个右键编辑弹层；返回本帧是否请求关闭（ESC 或点击弹层外）。
pub(crate) fn show_shell(
    ctx: &egui::Context,
    area_id: egui::Id,
    pos: egui::Pos2,
    opened_frame: u64,
    width: f32,
    body: impl FnOnce(&mut egui::Ui),
) -> bool {
    let frame = ctx.cumulative_frame_nr();
    let width = crate::widgets::popup::clamp_width(ctx, width);
    egui::Area::new(area_id)
        .order(egui::Order::Foreground)
        .fixed_pos(pos)
        .movable(false)
        .constrain(true)
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                crate::widgets::popup::fit_width(ui, width);
                // 弹层整体不得超过窗口可用高度：属性区保持可见，
                // 只有菜单/候选列表在剩余高度内滚动。
                ui.set_max_height(crate::widgets::popup::max_content_size(ctx).y);
                body(ui);
            });
        });
    if opened_frame == frame {
        return false;
    }
    let esc = ctx.input(|i| i.key_pressed(egui::Key::Escape));
    let press_origin = ctx.input(|i| {
        i.pointer
            .any_pressed()
            .then(|| i.pointer.press_origin())
            .flatten()
    });
    let clicked_outside =
        press_origin.is_some_and(|p| !crate::view_interaction::overlay_at(ctx, p));
    let close = esc || clicked_outside;
    if !close {
        crate::app::escape::mark_overlay_visible(ctx);
    }
    close
}
