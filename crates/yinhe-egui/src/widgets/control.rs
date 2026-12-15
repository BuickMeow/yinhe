//! 自绘控件统一基线：高度 / 圆角 / 状态配色。
//!
//! 参照 `switch` / `flat` 的做法：无缓存、无阈值，全部用 `painter` 绘制，
//! 颜色取自主题（跟随明暗）。组合框 / 输入框 / 数字框 / 拖动条共享这里的
//! 几何与配色，保证视觉一致。

use eframe::egui;

/// 标准控件高度（逻辑像素基准，随字体缩放由 [`h`] 读取）。
pub const CONTROL_H: f32 = 24.0;
/// 紧凑控件高度（右栏面板/设置导航等窄区域用，见 [`compact_scope`]）。
pub const CONTROL_H_COMPACT: f32 = 28.0;
/// Yinhe Studio 弹窗/设置作用域的标准控件高度。
pub const ROOMY_H: f32 = 32.0;
/// 标准控件圆角（与 `flat::FILLED_RADIUS` 一致）。
pub const CONTROL_RADIUS: f32 = 6.0;
/// 标准控件水平内边距。
pub const CONTROL_PAD_X: f32 = 8.0;
const ROOMY_RADIUS: f32 = 8.0;
const ROOMY_PAD_X: f32 = 12.0;

#[derive(Clone, Copy)]
struct ControlStyle {
    h: f32,
    radius: f32,
    pad_x: f32,
    borderless: bool,
}

impl Default for ControlStyle {
    fn default() -> Self {
        Self {
            h: CONTROL_H,
            radius: CONTROL_RADIUS,
            pad_x: CONTROL_PAD_X,
            borderless: false,
        }
    }
}

fn style_id() -> egui::Id {
    egui::Id::unique("control_style_override")
}

fn style(ctx: &egui::Context) -> ControlStyle {
    ctx.data(|d| d.get_temp::<ControlStyle>(style_id()))
        .unwrap_or_default()
}

fn with_style<R>(ui: &mut egui::Ui, next: ControlStyle, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let prev = ui.data(|d| d.get_temp::<ControlStyle>(style_id()));
    ui.data_mut(|d| d.insert_temp(style_id(), next));
    let out = add(ui);
    match prev {
        Some(p) => {
            ui.data_mut(|d| d.insert_temp(style_id(), p));
        }
        None => {
            ui.data_mut(|d| d.remove::<ControlStyle>(style_id()));
        }
    }
    out
}

/// 随字体缩放的标准控件高度（DPI 由 egui zoom 全局处理）。
/// 处于 [`compact_scope`] 内时返回紧凑高度；处于 [`roomy_scope`] 内时返回 32。
pub fn h(ctx: &egui::Context) -> f32 {
    crate::scaling::scaled_font(ctx, style(ctx).h)
}

/// 弹窗/设置作用域：32px 控件、8px 圆角、12px 内边距、无边框控件。
pub fn roomy_scope<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    with_style(
        ui,
        ControlStyle {
            h: ROOMY_H,
            radius: ROOMY_RADIUS,
            pad_x: ROOMY_PAD_X,
            borderless: true,
        },
        add,
    )
}

/// 在此作用域内把所有自绘控件切到右栏/导航紧凑规格（28 高、无边框）。
pub fn compact_scope<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    with_style(
        ui,
        ControlStyle {
            h: CONTROL_H_COMPACT,
            radius: ROOMY_RADIUS,
            pad_x: ROOMY_PAD_X,
            borderless: true,
        },
        add,
    )
}

/// 随字体缩放的标准控件圆角。
pub fn radius(ctx: &egui::Context) -> f32 {
    crate::scaling::scaled_font(ctx, style(ctx).radius)
}

/// 随字体缩放的标准控件水平内边距。
pub fn pad_x(ctx: &egui::Context) -> f32 {
    crate::scaling::scaled_font(ctx, style(ctx).pad_x)
}

/// 输入类控件底色：主界面沿用旧表面色，新设计作用域使用抬升的控件底色。
pub fn field_bg(ctx: &egui::Context) -> egui::Color32 {
    if style(ctx).borderless {
        crate::theme::btn_bg()
    } else {
        crate::theme::control_bg()
    }
}

/// 当前是否处于无边框新设计作用域（用于按钮/颜色块等自绘控件）。
pub fn is_borderless(ctx: &egui::Context) -> bool {
    style(ctx).borderless
}

/// 三态底色：禁用 / 按下 / 悬停 / 常态。
pub fn state_fill(
    base: egui::Color32,
    enabled: bool,
    hovered: bool,
    pressed: bool,
) -> egui::Color32 {
    if !enabled {
        crate::theme::text_disabled().gamma_multiply(0.25)
    } else if pressed {
        crate::theme::pressed_color(base)
    } else if hovered {
        crate::theme::hover_color(base)
    } else {
        base
    }
}

/// 控件描边：默认沿用旧界面描边，新设计作用域只保留焦点强调色。
pub fn control_stroke(ctx: &egui::Context, enabled: bool, focused: bool) -> egui::Stroke {
    if focused && enabled {
        egui::Stroke::new(1.5, crate::theme::accent_active())
    } else if style(ctx).borderless {
        egui::Stroke::NONE
    } else if !enabled {
        egui::Stroke::new(1.0, crate::theme::line_fg().gamma_multiply(0.35))
    } else {
        egui::Stroke::new(1.0, crate::theme::line_fg())
    }
}

/// 画标准控件底（圆角矩形填充 + 内描边）。`radius` 由 [`radius`] 提供以保证随字体缩放。
pub fn paint_bg(
    painter: &egui::Painter,
    rect: egui::Rect,
    radius: f32,
    fill: egui::Color32,
    stroke: egui::Stroke,
) {
    painter.rect_filled(rect, radius, fill);
    if !stroke.is_empty() {
        painter.rect_stroke(rect, radius, stroke, egui::StrokeKind::Inside);
    }
}
