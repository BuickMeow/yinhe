//! 统一弹层尺寸约束：所有 Popup / Area 弹层按当前视口计算内容区上限。
//!
//! egui 的 `Area` 在首轮测量时用 `style.spacing.default_area_size` 当可用区域；
//! 若弹层内容用 `ui.available_width()` 铺行又没有显式宽度，菜单就会撑满整个
//! 默认区域。这里提供唯一的视口换算入口，各弹层先测量内容宽再经
//! [`fit_width`] 夹到视口内，禁止用无约束的 `available_width()` 决定弹层宽度。

use eframe::egui;

/// 弹层边缘到窗口内容边缘的安全距离（逻辑点，随字体缩放）。
const VIEWPORT_MARGIN: f32 = 8.0;

/// 视口安全边距。
pub(crate) fn viewport_margin(ctx: &egui::Context) -> f32 {
    crate::scaling::scaled_font(ctx, VIEWPORT_MARGIN)
}

/// 弹层 `Frame::popup` 占用的左右 / 上下内边距。
fn frame_margin(ctx: &egui::Context) -> egui::Vec2 {
    let margin = ctx.global_style().spacing.menu_margin;
    egui::vec2(
        (margin.left + margin.right) as f32,
        (margin.top + margin.bottom) as f32,
    )
}

/// 弹层内容区在视口内允许的最大尺寸（已扣除 Frame 内边距和视口安全边距）。
pub(crate) fn max_content_size(ctx: &egui::Context) -> egui::Vec2 {
    let screen = ctx.content_rect().size();
    let frame = frame_margin(ctx);
    let edge = viewport_margin(ctx) * 2.0;
    egui::vec2(
        (screen.x - frame.x - edge).max(1.0),
        (screen.y - frame.y - edge).max(1.0),
    )
}

/// 把弹层内容宽度夹到当前视口允许范围内。
pub(crate) fn clamp_width(ctx: &egui::Context, width: f32) -> f32 {
    width.clamp(1.0, max_content_size(ctx).x)
}

/// 在弹层内容 `Ui` 内固定内容宽度（先按视口夹紧），返回最终宽度。
///
/// 必须在添加任何子控件前调用；之后 `ui.available_width()` 等于返回的宽度，
/// 弹层行才能安全地铺满而不会反过来撑大弹层。
pub(crate) fn fit_width(ui: &mut egui::Ui, width: f32) -> f32 {
    let width = clamp_width(ui.ctx(), width);
    ui.set_min_width(width);
    ui.set_max_width(width);
    width
}

/// 弹层内容区可用的最大滚动高度（未扣除内部控件的固定行）。
pub(crate) fn max_scroll_height(ctx: &egui::Context) -> f32 {
    max_content_size(ctx).y
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_size_respects_viewport_minus_margins() {
        for (w, h) in [(320.0, 240.0), (800.0, 600.0), (120.0, 90.0)] {
            let ctx = egui::Context::default();
            crate::theme::apply_to_ctx(&ctx);
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(w, h),
                )),
                ..Default::default()
            };
            ctx.run_ui(input, |_| {}).drop_without_applying_deltas();
            let max = max_content_size(&ctx);
            let frame = frame_margin(&ctx);
            let edge = viewport_margin(&ctx) * 2.0;
            assert!(
                max.x <= (w - frame.x - edge).max(1.0) + 0.01,
                "内容最大宽不得超过视口: screen={w} max={max:?}"
            );
            assert!(
                max.y <= (h - frame.y - edge).max(1.0) + 0.01,
                "内容最大高不得超过视口: screen={h} max={max:?}"
            );
            assert_eq!(clamp_width(&ctx, 10_000.0), max.x);
        }
    }
}
