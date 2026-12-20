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
    }
}

/// 命令层菜单项：与 [`menu_item_button`] 相同，但按动作 id 自动补上快捷键文本。
///
/// 快捷键从 `egui::Context` 的临时数据读取（由 `App` 每帧写入一份），
/// 这样深层的右键菜单不必为了显示一个快捷键而把整个 `App` 透传下来。
/// 没有绑定快捷键的动作不显示右侧文本。
pub(crate) fn menu_item_action(
    ui: &egui::Ui,
    selected: bool,
    text: impl Into<egui::WidgetText>,
    action_id: &str,
) -> MenuItemButton {
    let item = menu_item_button(ui, selected, text);
    match crate::shortcuts::shortcut_text_for(ui.ctx(), action_id) {
        Some(label) => item.shortcut_text(label),
        None => item,
    }
}

/// 右键菜单项：点击后执行 `on_click` 并关闭菜单。
///
/// 统一「加菜单项 → clicked → 执行 → ui.close()」的样板，避免每个菜单
/// 重复五段式代码，也保证所有右键菜单的关闭语义一致。
pub(crate) fn action(
    ui: &mut egui::Ui,
    text: impl Into<egui::WidgetText>,
    action_id: &str,
    on_click: impl FnOnce(&mut egui::Ui),
) {
    if ui
        .add(menu_item_action(ui, false, text, action_id))
        .clicked()
    {
        on_click(ui);
        ui.close();
    }
}

/// 弹窗菜单统一滚动容器：行距 4、行高 24，视口高度取「行高+行距」整数倍。
///
/// 所有 popup / 右键菜单都走这里，避免矮窗口下 ScrollArea 按像素硬裁出
/// 半截行或底部内容溢出圆角；内容不足时自动收缩，尽量整个放下不滚动。
pub(crate) fn popup_scroll<R>(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    ui.spacing_mut().item_spacing.y = 4.0;
    ui.spacing_mut().item_spacing.x = 4.0;
    let row_h = control::h(ui.ctx());
    let pitch = row_h + ui.spacing().item_spacing.y;
    // 可用高度只由视口决定，不依赖弹层当前落点（cursor.min.y）：
    // 弹层落点由上一帧尺寸决定，若高度又反过来依赖落点，上下翻转时会
    // 一帧变矮、一帧变高，导致首帧跳动和测量震荡。
    let screen = ui.ctx().content_rect();
    let edge = crate::scaling::scaled_font(ui.ctx(), 8.0);
    let avail = (screen.height() - edge * 2.0).max(pitch);
    let max_h = super::scroll::snap_rows(avail, pitch, None);
    egui::ScrollArea::vertical()
        .id_salt(id_salt)
        .max_height(max_h)
        .auto_shrink([false, true])
        .show(ui, add_contents)
        .inner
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

/// 固定宽度的右键菜单。
///
/// egui 0.37 的 `Response::context_menu` 不再读取 `spacing.menu_width`，弹窗内容
/// 会按 `available_width`（通常是整块屏幕）铺开。这里与 transport bar 的
/// `Popup::width(menu_w)` 一致，在 popup 层直接给定宽度，菜单项仍铺满菜单。
pub(crate) fn context_menu(
    response: &egui::Response,
    width: f32,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    egui::Popup::context_menu(response).width(width).show(|ui| {
        ui.set_min_width(width);
        ui.set_max_width(width);
        popup_scroll(ui, ("context_menu_scroll", response.id), add_contents);
    });
}

/// 固定宽度的容器右键菜单（等价 `Response::container_context_menu`，
/// 但在 popup 层给定宽度，避免 egui 0.37 按屏幕宽度铺开）。
pub(crate) fn container_context_menu(
    response: &egui::Response,
    width: f32,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    use egui::SetOpenCommand;
    let open = if response.container_secondary_clicked() {
        Some(SetOpenCommand::Bool(true))
    } else if response.container_clicked() {
        Some(SetOpenCommand::Bool(false))
    } else {
        None
    };
    egui::Popup::menu(response)
        .open_memory(open)
        .at_pointer_fixed()
        .width(width)
        .show(|ui| {
            ui.set_min_width(width);
            ui.set_max_width(width);
            popup_scroll(ui, ("container_menu_scroll", response.id), add_contents);
        });
}

pub(crate) struct MenuItemButton {
    selected: bool,
    text: egui::WidgetText,
    width: f32,
    height: f32,
    wrap: Option<egui::TextWrapMode>,
    shortcut: Option<egui::WidgetText>,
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
                    let galley = self.text.into_galley(
                        cells.ui_ref(),
                        Some(wrap),
                        main_slot.width(),
                        egui::TextStyle::Button,
                    );
                    let painter = cells.painter();
                    let center_y = main_slot.center().y;
                    painter.galley(
                        egui::pos2(main_slot.min.x, center_y - galley.size().y * 0.5),
                        galley,
                        text_color,
                    );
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
                    let galley = self.text.into_galley(
                        cells.ui_ref(),
                        Some(wrap),
                        main_slot.width(),
                        egui::TextStyle::Button,
                    );
                    let painter = cells.painter();
                    painter.galley(
                        egui::pos2(
                            main_slot.min.x,
                            main_slot.center().y - galley.size().y * 0.5,
                        ),
                        galley,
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

    /// 右键菜单由真实右键指针打开，菜单项可由真实左键指针点击。
    #[test]
    fn context_menu_opens_on_right_click_and_item_accepts_pointer_click() {
        use egui_kittest::Harness;
        use egui_kittest::kittest::Queryable as _;

        #[derive(Default)]
        struct St {
            rect: Option<egui::Rect>,
            clicked: usize,
        }

        let mut h = Harness::builder()
            .allow_missing_glyphs()
            .with_size(egui::vec2(320.0, 200.0))
            .build_ui_state(
                |ui, st: &mut St| {
                    let rect =
                        egui::Rect::from_min_size(egui::pos2(20.0, 20.0), egui::vec2(160.0, 80.0));
                    st.rect = Some(rect);
                    let resp = ui.interact(
                        rect,
                        ui.scope_id().with("menu_test_area"),
                        egui::Sense::click(),
                    );
                    context_menu(&resp, 180.0, |ui| {
                        if ui.add(menu_item_button(ui, false, "Run")).clicked() {
                            st.clicked += 1;
                            ui.close();
                        }
                    });
                },
                St::default(),
            );
        h.run();
        let area = h.state().rect.expect("测试区域矩形");
        crate::test_support::right_click_at(&mut h, area.center());
        assert!(h.query_by_label("Run").is_some(), "右键应打开上下文菜单");
        let item = h.get_by_label("Run").rect();
        crate::test_support::click_at(&mut h, item.center());
        assert_eq!(h.state().clicked, 1, "左键点击菜单项应触发动作");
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
