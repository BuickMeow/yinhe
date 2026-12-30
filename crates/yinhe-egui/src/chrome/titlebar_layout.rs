//! 主标题栏左侧菜单条的测量：按钮高度、内边距、间距与实测文字宽。
//!
//! 标题栏控制区避让与弹窗标题栏几何统一在 [`crate::ui_kit::layout`]；
//! 本模块只保留菜单条自身的排版常量，菜单渲染与标题避让共用同一测量结果。

/// 标题栏菜单文字按钮高度（保证金高不突破 32px）。
pub(crate) const MENU_BUTTON_H: f32 = 26.0;
/// 菜单文字按钮左右内边距。
pub(crate) const MENU_BUTTON_PAD_X: f32 = 8.0;
/// 菜单按钮间距。
pub(crate) const MENU_BUTTON_GAP: f32 = 2.0;
/// 标题栏左侧常驻菜单按钮数量（文件/编辑/操作/视图/插入/播放）。
pub(crate) const MENU_COUNT: usize = 6;
/// 菜单条与左侧控制区/内边距之间的留白。
pub(crate) const MENU_EDGE_PAD: f32 = 4.0;

/// 标题栏菜单文字字体（随全局字体缩放）。
pub(crate) fn menu_text_font(ctx: &egui::Context) -> egui::FontId {
    egui::FontId::proportional(crate::scaling::scaled_font(
        ctx,
        crate::theme::SUB_TITLE_FONT,
    ))
}

/// 单个菜单文字按钮宽度：按当前语言实测文字宽 + 左右内边距。
/// 菜单渲染与标题避让共用该测量结果，避免两边宽度漂移。
pub(crate) fn menu_button_width(ctx: &egui::Context, text: &str) -> f32 {
    // 先取字体再进 fonts_mut 锁：menu_text_font 会读 ctx.style，锁内重入会死锁。
    let font = menu_text_font(ctx);
    let width = ctx.fonts_mut(|fonts| {
        fonts
            .layout(
                text.to_owned(),
                font,
                egui::Color32::PLACEHOLDER,
                f32::INFINITY,
            )
            .size()
            .x
    });
    width + MENU_BUTTON_PAD_X * 2.0
}

/// 菜单条总宽度：各按钮宽度之和 + 按钮间距（不含左侧控制区与 `MENU_EDGE_PAD`）。
pub(crate) fn menu_strip_width(button_widths: &[f32]) -> f32 {
    button_widths.iter().sum::<f32>()
        + MENU_BUTTON_GAP * button_widths.len().saturating_sub(1) as f32
}
