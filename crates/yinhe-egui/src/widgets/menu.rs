//! 菜单项按钮的通用样式（铺满整行 + 无边框 + 左右=上下）。

use eframe::egui;

use super::control;
use crate::ui_kit::layout::{Padding, SlotRow};

/// 菜单/弹窗行内文字的统一内边距：左=右=上=下≈(行高-正文字高)/2。
///
/// 行高固定、文字在行内垂直居中，因此左右取同一个值即可让文字到行边的
/// 上下左右间距一致（对称）。这是单行内部的纯几何计算，不依赖父容器
/// 先量再摆的两趟布局；所有菜单/弹窗行共用此公式即可保持风格一致。
pub(crate) fn item_pad(ctx: &egui::Context, row_h: f32) -> f32 {
    let scale = |v: f32| crate::scaling::scaled_font(ctx, v);
    ((row_h - scale(13.0)) * 0.5).clamp(scale(2.0), scale(8.0))
}

/// 菜单项按钮：铺满整行宽度 + 左对齐 + 左右边距≈上下边距。
///
/// 高度 24 比 egui 原版 20 更松（22 仍偏挤），
/// 左内边距≈上下 (24-13)/2≈5.5，限制 2..6，
/// 文字左对齐而非居中，避免 `Button` 居中导致的左宽右窄。
pub(crate) fn menu_item_button(
    ui: &egui::Ui,
    selected: bool,
    text: impl Into<egui::WidgetText>,
) -> MenuItemButton {
    let width = ui.available_width();
    let text = text.into();
    MenuItemButton {
        selected,
        text,
        width,
        height: control::h(ui.ctx()),
        wrap: None,
        shortcut: None,
        leading_icon: None,
        leading_icon_color: None,
    }
}

/// 弹窗菜单统一滚动容器：行距 4、行高 24，视口只包含完整行。
///
/// 所有 popup / 右键菜单都走这里，避免矮窗口下 ScrollArea 按像素硬裁出
/// 半截行或底部内容溢出圆角；内容不足时自动收缩，尽量整个放下不滚动。
///
/// 上限只由视口决定，**不读取 `ui.available_height()`**：Area 的可用高度
/// 来自上一帧的弹层尺寸，若反过来用它会每帧把内容高度向下对齐到少一行，
/// 导致内容明明放得下却被永久截断出一行并出现滚动条。
pub(crate) fn popup_scroll<R>(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let max_height = super::popup::max_scroll_height(ui.ctx());
    popup_scroll_with_max(ui, id_salt, max_height, add_contents)
}

/// 弹层顶部已有固定属性字段时使用：按本次内容区已占用高度从视口上限中扣除，
/// 剩余高度供下方菜单滚动。`body_top_y` 必须是弹层内容区起始的 `ui.cursor().min.y`，
/// 这样扣除量只取决于字段本身，不随上一帧菜单高度变化。
pub(crate) fn popup_scroll_remaining<R>(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    body_top_y: f32,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let used = (ui.cursor().min.y - body_top_y).max(0.0);
    let max_height = (super::popup::max_scroll_height(ui.ctx()) - used).max(0.0);
    popup_scroll_with_max(ui, id_salt, max_height, add_contents)
}

fn popup_scroll_with_max<R>(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    max_height: f32,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    ui.spacing_mut().item_spacing.y = 4.0;
    ui.spacing_mut().item_spacing.x = 4.0;
    let row_h = control::h(ui.ctx());
    let spacing = ui.spacing().item_spacing.y;
    let pitch = row_h + spacing;
    // 高度为 H 时，能完整放下的行数满足 N*row_h+(N-1)*spacing <= H。
    // 视口上限取能完整容纳的最大行边界；不要反向向下取整（N 行内容高度是
    // N*pitch-spacing，直接按 pitch 取整会在刚好放得下时裁掉最后一行）。
    let avail = max_height.max(row_h);
    let rows = ((avail + spacing) / pitch).floor().max(1.0);
    let max_h = (rows * pitch).min(avail);
    egui::ScrollArea::vertical()
        .id_salt(id_salt)
        .max_height(max_h)
        .auto_shrink([false, true])
        .show(ui, add_contents)
        .inner
}

/// 按 `MenuItemButton` 的实际字体与行内边距测量一条菜单内容宽。
///
/// 菜单宽度必须由内容决定：文本走当前主题的 `Button` 字体（已含字体缩放），
/// 左右内边距与渲染共用 [`item_pad`]，避免测量和绘制各写一套公式。
pub(crate) fn measure_item_width(ctx: &egui::Context, label: &str, shortcut: Option<&str>) -> f32 {
    let font = egui::TextStyle::Button.resolve(&ctx.global_style());
    let label_w = ctx.fonts_mut(|fonts| {
        fonts
            .layout_no_wrap(label.to_owned(), font.clone(), egui::Color32::WHITE)
            .size()
            .x
    });
    let mut width = item_pad(ctx, control::h(ctx)) * 2.0 + label_w;
    if let Some(shortcut) = shortcut {
        let shortcut_w = ctx.fonts_mut(|fonts| {
            fonts
                .layout_no_wrap(shortcut.to_owned(), font, egui::Color32::WHITE)
                .size()
                .x
                .min(120.0)
        });
        width += crate::scaling::scaled_font(ctx, 4.0) + shortcut_w;
    }
    width
}

/// 一组纯文本菜单项所需的内容宽度（取最宽项）。
pub(crate) fn measure_labels_width<'a>(
    ctx: &egui::Context,
    labels: impl IntoIterator<Item = &'a str>,
) -> f32 {
    labels
        .into_iter()
        .map(|label| measure_item_width(ctx, label, None))
        .fold(0.0, f32::max)
}

/// 菜单分隔线：复用行间现有的 4px 间距画一条 1px 细线，不额外占一整行。
///
/// 画在「下一行顶部 - 行距/2」的位置，不推进布局光标，因此所有菜单行仍保持
/// 24 + 4 的固定网格，滚动视口底边依然压在行边界上，同时避免旧版整行高度
/// 分隔线带来的大块空白和多余滚动。所有 popup / 右键菜单统一用这一种分隔线。
pub(crate) fn separator(ui: &mut egui::Ui) {
    let gap = ui.spacing().item_spacing.y;
    let cursor = ui.cursor();
    let y = cursor.top() - gap * 0.5;
    if y <= ui.max_rect().top() {
        return;
    }
    let x_range = egui::Rangef::new(cursor.min.x, cursor.min.x + ui.available_width());
    ui.painter()
        .hline(x_range, y, egui::Stroke::new(1.0, crate::theme::line_fg()));
}

pub(crate) struct MenuItemButton {
    selected: bool,
    text: egui::WidgetText,
    width: f32,
    height: f32,
    wrap: Option<egui::TextWrapMode>,
    shortcut: Option<egui::WidgetText>,
    /// 前导图标与旋转角（菜单项/弹窗行共用；旋转用于方向相反的字形）。
    leading_icon: Option<(egui_material_icons::MaterialIcon, f32)>,
    /// 前导图标单独着色（不跟随文字色）。
    leading_icon_color: Option<egui::Color32>,
}

impl MenuItemButton {
    pub fn min_size(mut self, size: egui::Vec2) -> Self {
        if size.x > 0.0 {
            self.width = size.x;
        }
        if size.y > 0.0 {
            self.height = size.y;
        }
        self
    }

    pub fn wrap_mode(mut self, wrap: egui::TextWrapMode) -> Self {
        self.wrap = Some(wrap);
        self
    }

    pub fn shortcut_text(mut self, text: impl Into<egui::WidgetText>) -> Self {
        self.shortcut = Some(text.into());
        self
    }

    /// 在文字左侧绘制 Material 图标；`angle` 非零时绕图标中心旋转。
    pub fn leading_icon(mut self, icon: egui_material_icons::MaterialIcon, angle: f32) -> Self {
        self.leading_icon = Some((icon, angle));
        self
    }

    /// 单独指定前导图标颜色（缺省跟随文字色）。
    pub fn leading_icon_color(mut self, color: egui::Color32) -> Self {
        self.leading_icon_color = Some(color);
        self
    }
}

/// 绘制菜单主列：可选旋转前导图标 + 文本（左对齐、垂直居中）。
#[allow(clippy::too_many_arguments)]
fn paint_menu_main(
    ui: &egui::Ui,
    painter: &egui::Painter,
    slot: egui::Rect,
    text: egui::WidgetText,
    leading: Option<(egui_material_icons::MaterialIcon, f32)>,
    leading_color: Option<egui::Color32>,
    wrap: egui::TextWrapMode,
    color: egui::Color32,
) {
    let center_y = slot.center().y;
    let Some((icon, angle)) = leading else {
        let galley = text.into_galley(ui, Some(wrap), slot.width(), egui::TextStyle::Button);
        painter.galley(
            egui::pos2(slot.min.x, center_y - galley.size().y * 0.5),
            galley,
            color,
        );
        return;
    };
    let font = egui::TextStyle::Button.resolve(&ui.ctx().global_style());
    let icon_color = leading_color.unwrap_or(color);
    let icon_galley = painter.layout_no_wrap(
        icon.codepoint.to_string(),
        egui::FontId::new(font.size, icon.font_family()),
        egui::Color32::PLACEHOLDER,
    );
    let icon_w = icon_galley.size().x;
    let gap = crate::scaling::scaled_font(ui.ctx(), 4.0);
    let text_w = (slot.width() - icon_w - gap).max(1.0);
    let galley = text.into_galley(ui, Some(wrap), text_w, egui::TextStyle::Button);
    let icon_center = egui::pos2(slot.min.x + icon_w * 0.5, center_y);
    if angle.abs() > f32::EPSILON {
        let pos = egui::Align2::CENTER_CENTER
            .anchor_size(icon_center, icon_galley.size())
            .min;
        painter.add(
            egui::epaint::TextShape::new(pos, icon_galley, icon_color)
                .with_angle_and_anchor(angle, egui::Align2::CENTER_CENTER),
        );
    } else {
        painter.galley(
            egui::pos2(
                icon_center.x - icon_w * 0.5,
                center_y - icon_galley.size().y * 0.5,
            ),
            icon_galley,
            icon_color,
        );
    }
    painter.galley(
        egui::pos2(slot.min.x + icon_w + gap, center_y - galley.size().y * 0.5),
        galley,
        color,
    );
}

impl egui::Widget for MenuItemButton {
    fn ui(self, ui: &mut egui::Ui) -> egui::Response {
        // 滚动区剩余高度只决定裁剪范围。压缩跨过视口底边的行会让后续行和命中区一起漂移。
        let height = self.height;
        // 左边距≈上下边距：统一走 item_pad，随字体缩放。
        let ctx = ui.ctx().clone();
        let scale = |v: f32| crate::scaling::scaled_font(&ctx, v);
        let h_pad = item_pad(&ctx, height);
        let desired_size = egui::vec2(self.width, height);
        let (rect, response) = ui.allocate_exact_size(desired_size, egui::Sense::click());
        response.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::Role::Button,
                ui.is_enabled(),
                self.selected,
                self.text.text(),
            )
        });

        let visuals = ui.style().interact_selectable(&response, self.selected);
        let rounding = egui::CornerRadius::same(scale(4.0).round() as u8);

        {
            let painter = ui.painter();
            if self.selected {
                // 选中仅填充，无描边，避免出现一圈边框的错觉
                painter.rect_filled(rect, rounding, visuals.bg_fill);
            } else if response.hovered() {
                painter.rect_filled(rect, rounding, visuals.bg_fill);
            } else if response.has_focus() {
                painter.rect_stroke(rect, rounding, visuals.fg_stroke, egui::StrokeKind::Inside);
            }
        }

        // 主文本左对齐，快捷键右对齐；gap 4 比原版 8 更紧凑（24高+4间隙=28步长）
        // 列几何交给 SlotRow：主文本占弹性列，快捷键占按实测宽度的内容列。
        let wrap = self.wrap.unwrap_or(egui::TextWrapMode::Truncate);
        let padding = Padding {
            left: h_pad,
            right: h_pad,
            ..Padding::default()
        };
        let text_color = visuals.text_color();
        let row = SlotRow::new().height(height).padding(padding);
        let shortcut = self.shortcut.map(|shortcut| {
            shortcut.into_galley(
                ui,
                Some(egui::TextWrapMode::Truncate),
                120.0,
                egui::TextStyle::Button,
            )
        });
        match shortcut {
            Some(shortcut_galley) => {
                let gap = scale(4.0);
                let row = row.fraction(1.0).content().gap(gap);
                let shortcut_w = shortcut_galley.size().x;
                let weak_color = ui.visuals().weak_text_color();
                row.show_in_rect(ui, rect, &[0.0, shortcut_w], |cells| {
                    let Some(main_slot) = cells.slot_rect(0) else {
                        return;
                    };
                    let painter = cells.painter();
                    paint_menu_main(
                        cells.ui_ref(),
                        &painter,
                        main_slot,
                        self.text,
                        self.leading_icon,
                        self.leading_icon_color,
                        wrap,
                        text_color,
                    );
                    let center_y = main_slot.center().y;
                    if let Some(shortcut_slot) = cells.slot_rect(1) {
                        painter.galley(
                            egui::pos2(
                                shortcut_slot.min.x,
                                center_y - shortcut_galley.size().y * 0.5,
                            ),
                            shortcut_galley,
                            weak_color,
                        );
                    }
                });
            }
            None => {
                let row = row.fraction(1.0);
                row.show_in_rect(ui, rect, &[], |cells| {
                    let Some(main_slot) = cells.slot_rect(0) else {
                        return;
                    };
                    paint_menu_main(
                        cells.ui_ref(),
                        &cells.painter(),
                        main_slot,
                        self.text,
                        self.leading_icon,
                        self.leading_icon_color,
                        wrap,
                        text_color,
                    );
                });
            }
        }

        response
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipped_menu_items_keep_their_height_and_pitch() {
        let ctx = egui::Context::default();
        for scale in [1., 1.25] {
            crate::scaling::apply_font_scale(&ctx, scale);
            let h = control::h(&ctx);
            for remaining in [1., 13.5, 20., h - 1.] {
                ctx.run_ui(Default::default(), |ui| {
                    ui.spacing_mut().item_spacing.y = 4.;
                    let pitch = h + 4.;
                    egui::ScrollArea::vertical()
                        .max_height(3. * pitch + remaining)
                        .show(ui, |ui| {
                            let top = ui.cursor().top();
                            for n in 0..8 {
                                let r = ui.add(menu_item_button(ui, n == 3, "row")).rect;
                                assert!((r.height() - h).abs() < 0.1, "{n} {remaining} {r:?}");
                                assert!((r.top() - top - n as f32 * pitch).abs() < 0.1);
                            }
                        });
                })
                .drop_without_applying_deltas();
            }
        }
    }

    /// 菜单项文字左边距与上下边距同源（item_pad），保持左=上=下对称。
    #[test]
    fn menu_item_text_uses_symmetric_pad() {
        let ctx = egui::Context::default();
        crate::theme::apply_to_ctx(&ctx);
        let mut rect = egui::Rect::NOTHING;
        let output = ctx.run_ui(Default::default(), |ui| {
            ui.set_width(160.0);
            rect = ui.add(menu_item_button(ui, false, "Row")).rect;
        });
        let expected = item_pad(&ctx, rect.height());
        assert!(expected >= 5.0, "菜单项文字内边距不应过小: {expected}");
        let text_pos = output
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                egui::Shape::Text(t) if t.galley.text() == "Row" => Some(t.pos),
                _ => None,
            })
            .expect("应绘制菜单项文字");
        assert!(
            (text_pos.x - rect.left() - expected).abs() < 0.2,
            "文字左边距应为 {expected}，实际 {}",
            text_pos.x - rect.left()
        );
        output.drop_without_applying_deltas();
    }

    /// 带快捷键的菜单项在窄行内仍按槽位分列：主文本截断在弹性列内，
    /// 快捷键右对齐且不越出行矩形。
    #[test]
    fn shortcut_menu_item_keeps_columns_inside_narrow_row() {
        let ctx = egui::Context::default();
        crate::theme::apply_to_ctx(&ctx);
        let mut rect = egui::Rect::NOTHING;
        let output = ctx.run_ui(Default::default(), |ui| {
            ui.set_width(120.0);
            rect = ui
                .add(menu_item_button(ui, false, "Long Menu Item").shortcut_text("Ctrl+Shift+S"))
                .rect;
        });
        let mut main = None;
        let mut shortcut = None;
        for clipped in &output.shapes {
            if let egui::Shape::Text(t) = &clipped.shape {
                match t.galley.text() {
                    "Long Menu Item" => main = Some((t.pos, t.galley.size())),
                    "Ctrl+Shift+S" => shortcut = Some((t.pos, t.galley.size())),
                    _ => {}
                }
            }
        }
        let (main_pos, main_size) = main.expect("应绘制主文本");
        let (shortcut_pos, shortcut_size) = shortcut.expect("应绘制快捷键");
        let pad = item_pad(&ctx, rect.height());
        assert!(
            main_pos.x >= rect.min.x + pad - 0.2,
            "主文本应从左边距起排: {main_pos:?} rect={rect:?}"
        );
        assert!(
            (shortcut_pos.x + shortcut_size.x - (rect.max.x - pad)).abs() < 0.5,
            "快捷键应贴右边距: {shortcut_pos:?} w={shortcut_size:?} rect={rect:?}"
        );
        assert!(
            main_pos.x + main_size.x <= shortcut_pos.x + 0.5,
            "主文本不应压到快捷键列: main={main_size:?} shortcut_at={}",
            shortcut_pos.x
        );
        output.drop_without_applying_deltas();
    }

    /// 分隔线只借用行间 4px 间距，不额外推进布局光标：
    /// 分组/分隔后的下一行仍落在 24 + 4 的固定网格上。
    #[test]
    fn separator_keeps_row_pitch() {
        let ctx = egui::Context::default();
        let mut ys = [0.0f32; 4];
        let output = ctx.run_ui(Default::default(), |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);
            let add_row = |ui: &mut egui::Ui| ui.add(menu_item_button(ui, false, "row")).rect.min.y;
            ys[0] = add_row(ui);
            ys[1] = add_row(ui);
            separator(ui);
            ys[2] = add_row(ui);
            separator(ui);
            ys[3] = add_row(ui);
        });
        output.drop_without_applying_deltas();
        let pitch = control::h(&ctx) + 4.0;
        for pair in ys.windows(2) {
            assert!(
                (pair[1] - pair[0] - pitch).abs() < 0.1,
                "分隔线破坏了行网格: rows={ys:?}, pitch={pitch}"
            );
        }
    }

    /// 分隔线画在「下一行顶部 - 行距/2」的行间空隙中部。
    #[test]
    fn separator_line_sits_in_gap_between_rows() {
        let ctx = egui::Context::default();
        let mut first_bottom = 0.0;
        let mut second_top = 0.0;
        let output = ctx.run_ui(Default::default(), |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);
            let r = ui.add(menu_item_button(ui, false, "a"));
            first_bottom = r.rect.max.y;
            separator(ui);
            let r2 = ui.add(menu_item_button(ui, false, "b"));
            second_top = r2.rect.min.y;
        });
        output.drop_without_applying_deltas();
        let gap = second_top - first_bottom;
        assert!((gap - 4.0).abs() < 0.1, "行间距应保持 4px，实际 {gap}");
    }
}
