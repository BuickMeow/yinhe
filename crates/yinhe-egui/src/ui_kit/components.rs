//! Yinhe UI Kit 复合组件：设置行、属性行、列表行、导航、弹窗标题/底栏等。

use eframe::egui::{
    self, Color32, CursorIcon, Response, Sense, Stroke, StrokeKind, Ui, WidgetInfo,
};
use egui_material_icons::MaterialIcon;

use super::controls::{self, ButtonKind};
use super::tokens::{ColorRole, Tokens};
use super::typography::{self, TypeStyle};

/// 圆角卡片表面；padding 以 CSS 逻辑像素传入。
pub(crate) fn card<R>(
    ui: &mut Ui,
    tokens: &Tokens,
    fill: Color32,
    radius: f32,
    padding: f32,
    add: impl FnOnce(&mut Ui) -> R,
) -> egui::InnerResponse<R> {
    let mut frame = egui::Frame::new()
        .fill(fill)
        .corner_radius(egui::CornerRadius::same(tokens.px(radius).round() as u8));
    if padding > 0.0 {
        let p = tokens.px(padding).round() as i8;
        frame = frame.inner_margin(egui::Margin::same(p));
    }
    frame.show(ui, |ui| {
        ui.set_width(ui.available_width().max(1.0));
        ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
        add(ui)
    })
}

/// 不透明分组卡片（`.set-group`）：surface 底、圆角 12、可分别指定水平/垂直内边距。
pub(crate) fn panel_card<R>(
    ui: &mut Ui,
    tokens: &Tokens,
    pad_x: f32,
    pad_y: f32,
    add: impl FnOnce(&mut Ui) -> R,
) -> egui::InnerResponse<R> {
    egui::Frame::new()
        .fill(tokens.palette.surface)
        .corner_radius(egui::CornerRadius::same(tokens.px(12.0).round() as u8))
        .inner_margin(egui::Margin::symmetric(
            tokens.px(pad_x).round() as i8,
            tokens.px(pad_y).round() as i8,
        ))
        .show(ui, |ui| {
            ui.set_width(ui.available_width().max(1.0));
            ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
            add(ui)
        })
}

pub(crate) fn divider(ui: &mut Ui, tokens: &Tokens) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, tokens.palette.border);
}

fn row_copy(painter: &egui::Painter, tokens: &Tokens, title: &str, hint: &str, rect: egui::Rect) {
    let title_galley = typography::layout_truncated(
        painter,
        tokens,
        TypeStyle::Body,
        tokens.palette.text,
        title,
        rect.width(),
    );
    if hint.is_empty() {
        let pos = egui::pos2(rect.min.x, rect.center().y - title_galley.size().y * 0.5);
        painter.galley(pos, title_galley, tokens.palette.text);
        return;
    }
    let hint_galley = typography::layout_truncated(
        painter,
        tokens,
        TypeStyle::Label,
        tokens.palette.text_2,
        hint,
        rect.width(),
    );
    let title_h = tokens.px(20.0);
    let gap = tokens.px(2.0);
    let hint_h = tokens.px(18.0);
    let total = title_h + gap + hint_h;
    let top = rect.center().y - total * 0.5;
    painter.galley(
        egui::pos2(rect.min.x, top + (title_h - title_galley.size().y) * 0.5),
        title_galley,
        tokens.palette.text,
    );
    painter.galley(
        egui::pos2(
            rect.min.x,
            top + title_h + gap + (hint_h - hint_galley.size().y) * 0.5,
        ),
        hint_galley,
        tokens.palette.text_2,
    );
}

/// 设置式属性行（`.set-row`）：左标题+说明，右侧控件右对齐。
pub(crate) fn settings_row<R>(
    ui: &mut Ui,
    tokens: &Tokens,
    title: &str,
    hint: &str,
    first: bool,
    add_control: impl FnOnce(&mut Ui) -> R,
) -> egui::InnerResponse<R> {
    let width = ui.available_width().max(1.0);
    // D5 设置页密度：行步长 32，单行标题；不再默认渲染第二行说明文字。
    let _ = hint;
    let height = tokens.px(super::tokens::density::SETTINGS_ROW_STEP);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(width, height), Sense::hover());
    if !first {
        ui.painter().hline(
            rect.x_range(),
            rect.min.y + 0.5,
            Stroke::new(1.0, tokens.palette.border),
        );
    }
    let pad_x = tokens.px(14.0);
    let inner = rect.shrink2(egui::vec2(pad_x, 0.0));
    let reserve = tokens.px(280.0).min(inner.width() * 0.65);
    let copy_max = (inner.width() - reserve - tokens.px(12.0)).max(tokens.px(80.0));
    let copy_rect =
        egui::Rect::from_min_max(inner.min, egui::pos2(inner.min.x + copy_max, inner.max.y));
    row_copy(ui.painter(), tokens, title, "", copy_rect);
    let control_rect = egui::Rect::from_min_max(
        egui::pos2(copy_rect.max.x + tokens.px(12.0), inner.min.y),
        inner.max,
    );
    let response = ui
        .scope_builder(
            egui::UiBuilder::new()
                .max_rect(control_rect)
                .layout(egui::Layout::right_to_left(egui::Align::Center)),
            add_control,
        )
        .inner;
    egui::InnerResponse::new(response, resp)
}

/// 表单行（`.form-row`）：92 宽标签列 + 12 间距 + 右侧弹性控件区，最小高 32。
pub(crate) fn form_row<R>(
    ui: &mut Ui,
    tokens: &Tokens,
    label: &str,
    add_control: impl FnOnce(&mut Ui) -> R,
) -> egui::InnerResponse<R> {
    let width = ui.available_width().max(1.0);
    // 行步长 = 当前作用域控件高 + 4（紧凑 24、弹窗 28）。
    let height = crate::widgets::control::h(ui.ctx()) + tokens.px(4.0);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(width, height), Sense::hover());
    let pad_left = tokens.px(4.0);
    let label_w = tokens.px(92.0);
    let gap = tokens.px(12.0);
    let label_galley = typography::layout_truncated(
        ui.painter(),
        tokens,
        TypeStyle::Label,
        tokens.palette.text_2,
        label,
        label_w,
    );
    ui.painter().galley(
        egui::pos2(
            rect.min.x + pad_left,
            rect.center().y - label_galley.size().y * 0.5,
        ),
        label_galley,
        tokens.palette.text_2,
    );
    let control_rect = egui::Rect::from_min_max(
        egui::pos2(rect.min.x + pad_left + label_w + gap, rect.min.y),
        rect.max,
    );
    let inner = ui
        .scope_builder(
            egui::UiBuilder::new()
                .max_rect(control_rect)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
            add_control,
        )
        .inner;
    egui::InnerResponse::new(inner, resp)
}

/// 右栏 Inspector 属性行（`.inspector-row`）：标签 74 + 控件，行高 48。
pub(crate) fn inspector_row<R>(
    ui: &mut Ui,
    tokens: &Tokens,
    label: &str,
    first: bool,
    add_control: impl FnOnce(&mut Ui) -> R,
) -> egui::InnerResponse<R> {
    let width = ui.available_width().max(1.0);
    let height = tokens.px(48.0);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(width, height), Sense::hover());
    if !first {
        ui.painter().hline(
            rect.x_range(),
            rect.min.y + 0.5,
            Stroke::new(1.0, tokens.palette.border),
        );
    }
    let pad_x = tokens.px(12.0);
    let label_w = tokens.px(74.0);
    let label_galley = typography::layout_no_wrap(
        ui.painter(),
        tokens,
        TypeStyle::Label,
        tokens.palette.text_2,
        label,
    );
    ui.painter().galley(
        egui::pos2(
            rect.min.x + pad_x,
            rect.center().y - label_galley.size().y * 0.5,
        ),
        label_galley,
        tokens.palette.text_2,
    );
    let control_rect = egui::Rect::from_min_max(
        egui::pos2(rect.min.x + pad_x + label_w + tokens.px(12.0), rect.min.y),
        egui::pos2(rect.max.x - pad_x, rect.max.y),
    );
    let inner = ui
        .scope_builder(
            egui::UiBuilder::new()
                .max_rect(control_rect)
                .layout(egui::Layout::right_to_left(egui::Align::Center)),
            add_control,
        )
        .inner;
    egui::InnerResponse::new(inner, resp)
}

/// 列表卡片表面（`.list-card`）：surface、圆角 12、padding 6。
pub(crate) fn list_card<R>(
    ui: &mut Ui,
    tokens: &Tokens,
    add: impl FnOnce(&mut Ui) -> R,
) -> egui::InnerResponse<R> {
    card(ui, tokens, tokens.palette.surface, 12.0, 6.0, add)
}

/// 插件选择器列表行（`.list-row`）：36 高、圆角 8、左侧名称、右侧格式/附加信息。
pub(crate) fn list_row(
    ui: &mut Ui,
    tokens: &Tokens,
    name: &str,
    right: &str,
    selected: bool,
    enabled: bool,
) -> Response {
    list_row_sized(ui, tokens, name, right, selected, enabled, 36.0)
}

/// 指定高度的列表行（调式等紧凑列表使用 26~30 逻辑像素）。
pub(crate) fn list_row_sized(
    ui: &mut Ui,
    tokens: &Tokens,
    name: &str,
    right: &str,
    selected: bool,
    enabled: bool,
    height_css: f32,
) -> Response {
    let width = ui.available_width().max(1.0);
    let height = tokens.px(height_css);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, mut resp) = ui.allocate_exact_size(egui::vec2(width, height), sense);
    if enabled {
        resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    }
    resp.widget_info(|| {
        WidgetInfo::selected(egui::Role::Button, enabled, selected, name.to_owned())
    });
    if ui.is_rect_visible(rect) {
        let radius = tokens.px(8.0);
        if selected {
            ui.painter()
                .rect_filled(rect, radius, tokens.palette.accent_soft);
        } else if enabled && resp.hovered() {
            ui.painter()
                .rect_filled(rect, radius, tokens.palette.surface_hover);
        }
        let pad_x = tokens.px(10.0);
        let right_galley = typography::layout_no_wrap(
            ui.painter(),
            tokens,
            TypeStyle::Micro,
            tokens.palette.text_3,
            right,
        );
        let name_max =
            (rect.width() - pad_x * 2.0 - right_galley.size().x - tokens.px(10.0)).max(1.0);
        let name_color = if enabled {
            tokens.palette.text
        } else {
            tokens.color(ColorRole::Disabled)
        };
        let name_galley = typography::layout_truncated(
            ui.painter(),
            tokens,
            TypeStyle::Body,
            name_color,
            name,
            name_max,
        );
        let name_pos = egui::pos2(
            rect.min.x + pad_x,
            rect.center().y - name_galley.size().y * 0.5,
        );
        let clip = egui::Rect::from_min_max(
            egui::pos2(rect.min.x + pad_x, rect.min.y),
            egui::pos2(rect.min.x + pad_x + name_max, rect.max.y),
        );
        ui.painter()
            .with_clip_rect(clip)
            .galley(name_pos, name_galley, name_color);
        let right_color = if enabled {
            tokens.palette.text_3
        } else {
            tokens.color(ColorRole::Disabled)
        };
        let right_galley =
            typography::layout_no_wrap(ui.painter(), tokens, TypeStyle::Micro, right_color, right);
        let right_pos = egui::pos2(
            rect.max.x - pad_x - right_galley.size().x,
            rect.center().y - right_galley.size().y * 0.5,
        );
        ui.painter().galley(right_pos, right_galley, right_color);
    }
    resp
}

/// 只读信息列表行：无点击语义，左侧名称加粗、右侧辅助信息。
pub(crate) fn list_info_row(
    ui: &mut Ui,
    tokens: &Tokens,
    name: &str,
    right: &str,
    height_css: f32,
) -> Response {
    let width = ui.available_width().max(1.0);
    let height = tokens.px(height_css);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(width, height), Sense::hover());
    if ui.is_rect_visible(rect) {
        let pad_x = tokens.px(10.0);
        let right_galley = typography::layout_no_wrap(
            ui.painter(),
            tokens,
            TypeStyle::Micro,
            tokens.palette.text_3,
            right,
        );
        let name_max =
            (rect.width() - pad_x * 2.0 - right_galley.size().x - tokens.px(10.0)).max(1.0);
        let name_galley = typography::layout_truncated(
            ui.painter(),
            tokens,
            TypeStyle::Button,
            tokens.palette.text,
            name,
            name_max,
        );
        ui.painter().galley(
            egui::pos2(
                rect.min.x + pad_x,
                rect.center().y - name_galley.size().y * 0.5,
            ),
            name_galley,
            tokens.palette.text,
        );
        ui.painter().galley(
            egui::pos2(
                rect.max.x - pad_x - right_galley.size().x,
                rect.center().y - right_galley.size().y * 0.5,
            ),
            right_galley,
            tokens.palette.text_3,
        );
    }
    resp
}

/// 单选列表行（`.list-row` 内 radio-dot）：36 高、圆角 8、整行可点。
pub(crate) fn radio_row(
    ui: &mut Ui,
    tokens: &Tokens,
    selected: bool,
    label: &str,
    height_css: f32,
) -> Response {
    let width = ui.available_width().max(1.0);
    let height = tokens.px(height_css);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(width, height), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    resp.widget_info(|| {
        WidgetInfo::selected(egui::Role::RadioButton, true, selected, label.to_owned())
    });
    if ui.is_rect_visible(rect) {
        let radius = tokens.px(8.0);
        if selected {
            ui.painter()
                .rect_filled(rect, radius, tokens.palette.accent_soft);
        } else if resp.hovered() {
            ui.painter()
                .rect_filled(rect, radius, tokens.palette.surface_hover);
        }
        let center = egui::pos2(rect.min.x + tokens.px(18.0), rect.center().y);
        let outer = tokens.px(14.0) * 0.5;
        ui.painter().circle_stroke(
            center,
            outer,
            Stroke::new(
                tokens.px(1.5),
                if selected {
                    tokens.palette.accent
                } else {
                    tokens.palette.border_strong
                },
            ),
        );
        if selected {
            ui.painter()
                .circle_filled(center, tokens.px(7.0) * 0.5, tokens.palette.accent);
        }
        let galley = typography::layout_truncated(
            ui.painter(),
            tokens,
            TypeStyle::Body,
            tokens.palette.text,
            label,
            (rect.width() - tokens.px(36.0) - tokens.px(10.0)).max(1.0),
        );
        ui.painter().galley(
            egui::pos2(
                center.x + tokens.px(18.0),
                rect.center().y - galley.size().y * 0.5,
            ),
            galley,
            tokens.palette.text,
        );
    }
    resp
}

/// 左侧设置/页面导航行（`.nav-item`）：选中强调底 + 左竖条。
pub(crate) fn nav_item(
    ui: &mut Ui,
    tokens: &Tokens,
    icon: MaterialIcon,
    label: &str,
    active: bool,
) -> Response {
    nav_item_sized(ui, tokens, icon, label, active, 30.0)
}

pub(crate) fn nav_item_sized(
    ui: &mut Ui,
    tokens: &Tokens,
    icon: MaterialIcon,
    label: &str,
    active: bool,
    height_css: f32,
) -> Response {
    let width = ui.available_width().max(1.0);
    let height = tokens.px(height_css);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(width, height), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    resp.widget_info(|| WidgetInfo::selected(egui::Role::Button, true, active, label.to_owned()));
    if ui.is_rect_visible(rect) {
        let radius = tokens.px(8.0);
        if active {
            ui.painter()
                .rect_filled(rect, radius, tokens.palette.accent_soft);
            let bar = egui::Rect::from_min_size(
                egui::pos2(rect.min.x, rect.min.y + tokens.px(7.0)),
                egui::vec2(tokens.px(3.0), rect.height() - tokens.px(14.0)),
            );
            ui.painter()
                .rect_filled(bar, tokens.px(3.0), tokens.palette.accent);
        } else if resp.hovered() {
            ui.painter()
                .rect_filled(rect, radius, tokens.palette.surface_hover);
        }
        let pad_x = tokens.px(10.0);
        let icon_color = if active {
            tokens.palette.accent
        } else {
            tokens.palette.text_3
        };
        let icon_center = egui::pos2(rect.min.x + pad_x + tokens.px(8.5), rect.center().y);
        ui.painter().text(
            icon_center,
            egui::Align2::CENTER_CENTER,
            icon.codepoint,
            egui::FontId::new(tokens.px(17.0), icon.font_family()),
            icon_color,
        );
        let text_color = if active {
            tokens.palette.text
        } else {
            tokens.palette.text_2
        };
        let galley = typography::layout_no_wrap(
            ui.painter(),
            tokens,
            if active {
                TypeStyle::Button
            } else {
                TypeStyle::NavItem
            },
            text_color,
            label,
        );
        ui.painter().galley(
            egui::pos2(
                rect.min.x + pad_x + tokens.px(17.0) + tokens.px(10.0),
                rect.center().y - galley.size().y * 0.5,
            ),
            galley,
            text_color,
        );
    }
    resp
}

/// 弹窗标题栏（`.titlebar`）：D5 统一 32 高，居中标题与右侧关闭按钮。
pub(crate) fn dialog_titlebar(
    ui: &mut Ui,
    tokens: &Tokens,
    title: &str,
    draw_close: bool,
) -> Response {
    let width = ui.available_width().max(1.0);
    let height = tokens.px(super::tokens::density::TITLE_BAR_H);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(width, height), Sense::hover());
    if ui.is_rect_visible(rect) {
        ui.painter()
            .rect_filled(rect, 0.0, tokens.palette.bg_elevated);
        ui.painter().hline(
            rect.x_range(),
            rect.max.y - 0.5,
            Stroke::new(1.0, tokens.palette.border),
        );
        let title_galley = typography::layout_no_wrap(
            ui.painter(),
            tokens,
            TypeStyle::TitleBar,
            tokens.palette.text_2,
            title,
        );
        ui.painter().galley(
            egui::pos2(
                rect.center().x - title_galley.size().x * 0.5,
                rect.center().y - title_galley.size().y * 0.5,
            ),
            title_galley,
            tokens.palette.text_2,
        );
        if draw_close {
            let close_rect = egui::Rect::from_min_size(
                egui::pos2(
                    rect.max.x - tokens.px(8.0) - tokens.px(28.0),
                    rect.min.y + (height - tokens.px(28.0)) * 0.5,
                ),
                egui::vec2(tokens.px(28.0), tokens.px(28.0)),
            );
            ui.painter().text(
                close_rect.center(),
                egui::Align2::CENTER_CENTER,
                egui_material_icons::icons::ICON_CLOSE.codepoint,
                egui::FontId::new(
                    tokens.px(18.0),
                    egui_material_icons::icons::ICON_CLOSE.font_family(),
                ),
                tokens.palette.text_3,
            );
        }
    }
    resp
}

/// 弹窗底栏（`.dialog-footer`）：右侧主操作 + 取消，左侧可选提示。
pub(crate) fn dialog_footer(
    ui: &mut Ui,
    tokens: &Tokens,
    width: f32,
    hint: Option<&str>,
    primary_label: &str,
    cancel_label: &str,
    primary_enabled: bool,
) -> (bool, bool) {
    let w = width * tokens.factor;
    let h = tokens.px(66.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(w, h), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, tokens.palette.bg);
    if let Some(hint) = hint {
        let _ = typography::paint_line(
            ui.painter(),
            tokens,
            TypeStyle::Micro,
            tokens.palette.text_3,
            hint,
            egui::Rect::from_min_max(
                egui::pos2(rect.min.x + tokens.px(20.0), rect.min.y + tokens.px(16.0)),
                egui::pos2(rect.max.x - tokens.px(20.0), rect.max.y - tokens.px(18.0)),
            ),
            false,
        );
    }
    let inner = egui::Rect::from_min_max(
        egui::pos2(rect.min.x + tokens.px(20.0), rect.min.y + tokens.px(16.0)),
        egui::pos2(
            rect.max.x - tokens.px(20.0),
            rect.min.y + tokens.px(16.0) + tokens.px(32.0),
        ),
    );
    let mut primary = None;
    let mut cancel = None;
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(inner)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = tokens.px(8.0);
            let p = controls::button(
                ui,
                tokens,
                primary_label,
                ButtonKind::Primary,
                primary_enabled,
            );
            let c = controls::button(ui, tokens, cancel_label, ButtonKind::Ghost, true);
            primary = Some(p);
            cancel = Some(c);
        },
    );
    (
        cancel.is_some_and(|r| r.clicked()),
        primary.is_some_and(|r| r.clicked()),
    )
}

/// 颜色样本（`.color-chip`）：30×30、圆角 8，可点击。
pub(crate) fn color_swatch(ui: &mut Ui, tokens: &Tokens, color: egui::Color32) -> Response {
    let size = tokens.px(30.0);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(size, size), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    resp.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, "颜色样本".to_owned()));
    if ui.is_rect_visible(rect) {
        let radius = tokens.px(8.0);
        ui.painter().rect_filled(rect, radius, color);
        ui.painter().rect_stroke(
            rect,
            radius,
            Stroke::new(1.0, tokens.palette.border_strong),
            StrokeKind::Inside,
        );
    }
    resp
}

/// 左对齐标题栏（`.titlebar.left`）：D5 统一 32 高、左侧 DialogTitle、右侧关闭。
/// 支持标题区域拖动窗口；`id_salt` 用于区分不同弹窗的交互 id。
pub(crate) fn dialog_titlebar_left(
    ui: &mut Ui,
    tokens: &Tokens,
    title: &str,
    id_salt: &str,
    allow_maximize: bool,
    close: &mut bool,
) -> Response {
    let width = ui.available_width().max(1.0);
    let height = tokens.px(super::tokens::density::TITLE_BAR_H);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(width, height), Sense::hover());
    if ui.is_rect_visible(rect) {
        ui.painter()
            .rect_filled(rect, 0.0, tokens.palette.bg_elevated);
        ui.painter().hline(
            rect.x_range(),
            rect.max.y - 0.5,
            Stroke::new(1.0, tokens.palette.border),
        );
        let title_galley = typography::layout_truncated(
            ui.painter(),
            tokens,
            TypeStyle::DialogTitle,
            tokens.palette.text,
            title,
            (rect.width() - tokens.px(20.0) - tokens.px(44.0)).max(1.0),
        );
        ui.painter().galley(
            egui::pos2(
                rect.min.x + tokens.px(20.0),
                rect.center().y - title_galley.size().y * 0.5,
            ),
            title_galley,
            tokens.palette.text,
        );
    }
    let close_rect = egui::Rect::from_min_size(
        egui::pos2(
            rect.max.x - tokens.px(8.0) - tokens.px(28.0),
            rect.min.y + (height - tokens.px(28.0)) * 0.5,
        ),
        egui::vec2(tokens.px(28.0), tokens.px(28.0)),
    );
    let drag_rect = egui::Rect::from_min_max(
        rect.min,
        egui::pos2(close_rect.min.x - tokens.px(2.0), rect.max.y),
    );
    let drag = ui.interact(
        drag_rect,
        ui.scope_id().with((id_salt, "drag")),
        Sense::click_and_drag(),
    );
    if drag.dragged_by(egui::PointerButton::Primary) {
        ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
    }
    if allow_maximize && drag.clicked_by(egui::PointerButton::Primary) {
        const DOUBLE_CLICK_MS: f64 = 400.0;
        let dbl_id = ui.scope_id().with((id_salt, "dbl"));
        let now = ui.input(|i| i.time);
        let last: f64 = ui.data_mut(|d| d.get_persisted(dbl_id)).unwrap_or(0.0);
        if now - last < DOUBLE_CLICK_MS / 1000.0 {
            let maximized = ui.input(|i| i.viewport().maximized.unwrap_or(false));
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
            ui.data_mut(|d| d.insert_persisted(dbl_id, 0.0));
        } else {
            ui.data_mut(|d| d.insert_persisted(dbl_id, now));
        }
    }
    let close_resp = ui.interact(
        close_rect,
        ui.scope_id().with((id_salt, "close")),
        Sense::click(),
    );
    close_resp.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, "关闭".to_owned()));
    if ui.is_rect_visible(close_rect) {
        if close_resp.hovered() {
            ui.painter()
                .rect_filled(close_rect, tokens.px(6.0), tokens.palette.surface_3);
        }
        let icon = egui_material_icons::icons::ICON_CLOSE;
        ui.painter().text(
            close_rect.center(),
            egui::Align2::CENTER_CENTER,
            icon.codepoint,
            egui::FontId::new(tokens.px(18.0), icon.font_family()),
            if close_resp.hovered() {
                tokens.palette.text
            } else {
                tokens.palette.text_3
            },
        );
    }
    if close_resp.clicked() {
        *close = true;
    }
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    /// DTOKENS：左侧/居中子窗口标题栏统一 32 高。
    #[test]
    fn dialog_titlebar_height_unified_at_32() {
        let heights = std::rc::Rc::new(std::cell::RefCell::new(Vec::<f32>::new()));
        let out = heights.clone();
        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(egui::vec2(360.0, 200.0))
            .build_ui(move |ui| {
                let tokens = Tokens::new(ui.ctx(), false);
                let a = dialog_titlebar(ui, &tokens, "设置", true).rect.height();
                let mut close = false;
                let b = dialog_titlebar_left(ui, &tokens, "导出", "test_tb", false, &mut close)
                    .rect
                    .height();
                let mut v = out.borrow_mut();
                v.clear();
                v.push(a);
                v.push(b);
            });
        h.step();
        h.step();
        let heights = heights.borrow();
        let expected = 32.0;
        assert_eq!(heights.len(), 2);
        for height in heights.iter() {
            assert!(
                (height - expected).abs() <= 0.5,
                "子窗口标题栏应为 {expected}，实际 {height}"
            );
        }
    }
}
