//! Yinhe UI Kit 复合组件：卡片、设置行、列表行、导航、弹窗标题/底栏等。

use eframe::egui::{self, Color32, CursorIcon, Response, Sense, Stroke, Ui, WidgetInfo};
use egui_material_icons::MaterialIcon;

use super::controls::{self, ButtonKind};
use super::layout::{Padding, SlotRow};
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
///
/// 行高为 D5 密度 32。若右侧控件更高（多行文本等），调用方须改用
/// `settings_row_sized` 显式声明高度需求，由父级一次性裁决行高；
/// 不能靠子控件自己撑开，否则会触发槽位越界断言。
pub(crate) fn settings_row<R>(
    ui: &mut Ui,
    tokens: &Tokens,
    title: &str,
    hint: &str,
    first: bool,
    add_control: impl FnOnce(&mut Ui) -> R,
) -> egui::InnerResponse<R> {
    settings_row_sized(
        ui,
        tokens,
        title,
        hint,
        first,
        super::tokens::density::SETTINGS_ROW_STEP,
        add_control,
    )
}

/// 带高度需求的设置式属性行：`height_css` 是右侧控件的 CSS 基准高度。
///
/// 高度契约：调用方在排布前声明控件所需高度（尺寸需求描述），父级取
/// `max(SETTINGS_ROW_STEP, height_css)` 一次性把整行高度登记给父容器，
/// 子控件只在分配到的槽位内绘制，`SlotCells` 越界断言保持有效。
pub(crate) fn settings_row_sized<R>(
    ui: &mut Ui,
    tokens: &Tokens,
    title: &str,
    hint: &str,
    first: bool,
    height_css: f32,
    add_control: impl FnOnce(&mut Ui) -> R,
) -> egui::InnerResponse<R> {
    let width = ui.available_width().max(1.0);
    // D5 设置页密度：单行标题；说明文字不在此渲染。
    let _ = hint;
    let height = tokens.px(height_css.max(super::tokens::density::SETTINGS_ROW_STEP));
    let pad_x = tokens.px(14.0);
    let inner_w = (width - pad_x * 2.0).max(0.0);
    let reserve = tokens.px(280.0).min(inner_w * 0.65);
    let row = SlotRow::new()
        .fraction(1.0)
        .fixed(reserve)
        .gap(tokens.px(12.0))
        .height(height)
        .padding(Padding {
            left: pad_x,
            right: pad_x,
            top: 0.0,
            bottom: 0.0,
        });
    let (inner, resp) = row.show(ui, &[], |cells| {
        let rect = cells.row_rect();
        let painter = cells.painter();
        if !first {
            painter.hline(
                rect.x_range(),
                rect.min.y + 0.5,
                Stroke::new(1.0, tokens.palette.border),
            );
        }
        if let Some(copy_rect) = cells.slot_rect(0) {
            row_copy(&painter, tokens, title, "", copy_rect);
        }
        drop(painter);
        let inner = cells
            .child(
                1,
                egui::Layout::right_to_left(egui::Align::Center),
                add_control,
            )
            .unwrap_or_else(|| unreachable!("settings_row: 槽位 1 必须存在"));
        let resp = cells
            .row_response()
            .unwrap_or_else(|| unreachable!("settings_row: 整行响应"));
        (inner, resp)
    });
    egui::InnerResponse::new(inner, resp)
}

/// 表单行（`.form-row`）：92 宽标签列 + 12 间距 + 右侧弹性控件区，最小高 32。
pub(crate) fn form_row<R>(
    ui: &mut Ui,
    tokens: &Tokens,
    label: &str,
    add_control: impl FnOnce(&mut Ui) -> R,
) -> egui::InnerResponse<R> {
    // 行步长 = 当前作用域控件高 + 4（紧凑 24、弹窗 28）。
    let height = crate::ui_kit::control::h(ui.ctx()) + tokens.px(4.0);
    let row = SlotRow::new()
        .fixed(tokens.px(92.0))
        .fraction(1.0)
        .gap(tokens.px(12.0))
        .height(height)
        .padding(Padding {
            left: tokens.px(4.0),
            right: 0.0,
            top: 0.0,
            bottom: 0.0,
        });
    let (inner, resp) = row.show(ui, &[], |cells| {
        if let Some(label_rect) = cells.slot_rect(0) {
            let painter = cells.painter();
            let label_galley = typography::layout_truncated(
                &painter,
                tokens,
                TypeStyle::Label,
                tokens.palette.text_2,
                label,
                label_rect.width(),
            );
            painter.galley(
                egui::pos2(
                    label_rect.min.x,
                    label_rect.center().y - label_galley.size().y * 0.5,
                ),
                label_galley,
                tokens.palette.text_2,
            );
        }
        let inner = cells
            .child(
                1,
                egui::Layout::left_to_right(egui::Align::Center),
                add_control,
            )
            .unwrap_or_else(|| unreachable!("form_row: 槽位 1 必须存在"));
        let resp = cells
            .row_response()
            .unwrap_or_else(|| unreachable!("form_row: 整行响应"));
        (inner, resp)
    });
    egui::InnerResponse::new(inner, resp)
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
        let right_color = if enabled {
            tokens.palette.text_3
        } else {
            tokens.color(ColorRole::Disabled)
        };
        let right_galley =
            typography::layout_no_wrap(ui.painter(), tokens, TypeStyle::Micro, right_color, right);
        let pad_x = tokens.px(10.0);
        // 两列由槽位层分配：名称列吃剩余宽度，右侧信息列按实测宽度固定。
        let row = SlotRow::new()
            .fraction(1.0)
            .content()
            .gap(tokens.px(10.0))
            .height(height)
            .padding(Padding {
                left: pad_x,
                right: pad_x,
                top: 0.0,
                bottom: 0.0,
            });
        row.show_in_rect(ui, rect, &[0.0, right_galley.size().x], |cells| {
            let painter = cells.painter();
            let name_color = if enabled {
                tokens.palette.text
            } else {
                tokens.color(ColorRole::Disabled)
            };
            if let Some(name_rect) = cells.slot_rect(0) {
                let name_galley = typography::layout_truncated(
                    &painter,
                    tokens,
                    TypeStyle::Body,
                    name_color,
                    name,
                    name_rect.width(),
                );
                painter.galley(
                    egui::pos2(
                        name_rect.min.x,
                        name_rect.center().y - name_galley.size().y * 0.5,
                    ),
                    name_galley,
                    name_color,
                );
            }
            if let Some(right_rect) = cells.slot_rect(1) {
                painter.galley(
                    egui::pos2(
                        right_rect.min.x,
                        right_rect.center().y - right_galley.size().y * 0.5,
                    ),
                    right_galley,
                    right_color,
                );
            }
        });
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
        let row = SlotRow::new()
            .fraction(1.0)
            .content()
            .gap(tokens.px(10.0))
            .height(height)
            .padding(Padding {
                left: pad_x,
                right: pad_x,
                top: 0.0,
                bottom: 0.0,
            });
        row.show_in_rect(ui, rect, &[0.0, right_galley.size().x], |cells| {
            let painter = cells.painter();
            if let Some(name_rect) = cells.slot_rect(0) {
                let name_galley = typography::layout_truncated(
                    &painter,
                    tokens,
                    TypeStyle::Button,
                    tokens.palette.text,
                    name,
                    name_rect.width(),
                );
                painter.galley(
                    egui::pos2(
                        name_rect.min.x,
                        name_rect.center().y - name_galley.size().y * 0.5,
                    ),
                    name_galley,
                    tokens.palette.text,
                );
            }
            if let Some(right_rect) = cells.slot_rect(1) {
                painter.galley(
                    egui::pos2(
                        right_rect.min.x,
                        right_rect.center().y - right_galley.size().y * 0.5,
                    ),
                    right_galley,
                    tokens.palette.text_3,
                );
            }
        });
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
        // 文字槽位：左侧 36 留给单选圆点，右侧 10 作行尾内边距。
        let row = SlotRow::new()
            .fraction(1.0)
            .height(height)
            .padding(Padding {
                left: tokens.px(36.0),
                right: tokens.px(10.0),
                top: 0.0,
                bottom: 0.0,
            });
        row.show_in_rect(ui, rect, &[], |cells| {
            let painter = cells.painter();
            if let Some(label_rect) = cells.slot_rect(0) {
                let galley = typography::layout_truncated(
                    &painter,
                    tokens,
                    TypeStyle::Body,
                    tokens.palette.text,
                    label,
                    label_rect.width().max(1.0),
                );
                painter.galley(
                    egui::pos2(
                        label_rect.min.x,
                        label_rect.center().y - galley.size().y * 0.5,
                    ),
                    galley,
                    tokens.palette.text,
                );
            }
        });
    }
    resp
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
        if !active && resp.hovered() {
            ui.painter()
                .rect_filled(rect, tokens.px(8.0), tokens.palette.surface_hover);
        }
        let pad_x = tokens.px(10.0);
        let icon_color = if active {
            tokens.palette.accent_text
        } else {
            tokens.palette.text_3
        };
        let text_color = if active {
            tokens.palette.text
        } else {
            tokens.palette.text_2
        };
        let row = SlotRow::new()
            .fixed(tokens.px(17.0))
            .fraction(1.0)
            .gap(tokens.px(10.0))
            .height(height)
            .padding(Padding {
                left: pad_x,
                right: pad_x,
                top: 0.0,
                bottom: 0.0,
            });
        row.show_in_rect(ui, rect, &[], |cells| {
            let painter = cells.painter();
            if let Some(icon_rect) = cells.slot_rect(0) {
                painter.text(
                    icon_rect.center(),
                    egui::Align2::CENTER_CENTER,
                    icon.codepoint,
                    egui::FontId::new(tokens.px(17.0), icon.font_family()),
                    icon_color,
                );
            }
            if let Some(text_rect) = cells.slot_rect(1) {
                let galley = typography::layout_truncated(
                    &painter,
                    tokens,
                    if active {
                        TypeStyle::Button
                    } else {
                        TypeStyle::NavItem
                    },
                    text_color,
                    label,
                    text_rect.width().max(1.0),
                );
                painter.galley(
                    egui::pos2(
                        text_rect.min.x,
                        text_rect.center().y - galley.size().y * 0.5,
                    ),
                    galley,
                    text_color,
                );
            }
        });
    }
    resp
}

/// 弹窗标题栏的平台布局（绘制与几何测试共用）。
fn dialog_titlebar_layout(
    rect: egui::Rect,
    tokens: &Tokens,
    side: crate::ui_kit::layout::ControlSide,
    fullscreen: bool,
) -> crate::ui_kit::layout::DialogTitleBarLayout {
    crate::ui_kit::layout::DialogTitleBarLayout::ui_kit_dialog(
        rect,
        side,
        fullscreen,
        tokens.factor,
    )
}

/// 弹窗标题栏（`.titlebar`）：D5 统一 32 高，标题居中。
/// macOS 左侧给系统红绿灯、不自绘关闭按钮；其它平台右侧自绘关闭按钮。
/// 同时负责拖动、双击最大化与关闭按钮点击（`close` 置 true）。
pub(crate) fn dialog_titlebar(
    ui: &mut Ui,
    tokens: &Tokens,
    title: &str,
    id_salt: &str,
    allow_maximize: bool,
    close: &mut bool,
) -> Response {
    dialog_titlebar_for_side(
        ui,
        tokens,
        title,
        id_salt,
        allow_maximize,
        close,
        crate::ui_kit::layout::ControlSide::current(),
    )
}

fn dialog_titlebar_for_side(
    ui: &mut Ui,
    tokens: &Tokens,
    title: &str,
    id_salt: &str,
    allow_maximize: bool,
    close: &mut bool,
    side: crate::ui_kit::layout::ControlSide,
) -> Response {
    let width = ui.available_width().max(1.0);
    let height = tokens.px(super::tokens::density::TITLE_BAR_H);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(width, height), Sense::hover());
    let fullscreen = ui.input(|i| i.viewport().fullscreen).unwrap_or(false);
    let layout = dialog_titlebar_layout(rect, tokens, side, fullscreen);
    crate::ui_kit::a11y::node(
        ui,
        ui.scope_id().with((id_salt, "a11y_title_bar")),
        egui::Role::TitleBar,
        title,
        rect,
    );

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
            TypeStyle::TitleBar,
            tokens.palette.text_2,
            title,
            layout.title_max_width,
        );
        ui.painter().galley(
            egui::pos2(
                layout.title_center.x - title_galley.size().x * 0.5,
                layout.title_center.y - title_galley.size().y * 0.5,
            ),
            title_galley,
            tokens.palette.text_2,
        );
    }

    let drag = ui.interact(
        layout.drag_rect,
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

    if let Some(close_rect) = layout.close_rect {
        let close_resp = ui.interact(
            close_rect,
            ui.scope_id().with((id_salt, "close")),
            Sense::click(),
        );
        let label = rust_i18n::t!("hint.title_bar.close").to_string();
        close_resp.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, label.clone()));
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui_kit::layout::ControlSide;
    use egui_kittest::kittest::Queryable as _;

    #[derive(Default)]
    struct TitleBarState {
        height: f32,
        closed: bool,
    }

    fn harness_for_side(side: ControlSide) -> egui_kittest::Harness<'static, TitleBarState> {
        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(egui::vec2(360.0, 120.0))
            .build_ui_state(
                move |ui, st: &mut TitleBarState| {
                    let tokens = Tokens::new(ui.ctx(), true);
                    let bar = dialog_titlebar_for_side(
                        ui,
                        &tokens,
                        "设置",
                        "test_tb",
                        false,
                        &mut st.closed,
                        side,
                    );
                    st.height = bar.rect.height();
                },
                TitleBarState::default(),
            );
        h.step();
        h.step();
        h
    }

    /// DTOKENS：弹窗标题栏在 macOS（红绿灯左）与其它平台（关闭按钮右）统一 32 高。
    #[test]
    fn dialog_titlebar_height_unified_at_32() {
        for side in [ControlSide::Left, ControlSide::Right] {
            let h = harness_for_side(side);
            let height = h.state().height;
            assert!(
                (height - 32.0).abs() <= 0.5,
                "{side:?} 子窗口标题栏应为 32，实际 {height}"
            );
        }
    }

    /// 标题栏暴露 `TitleBar` 语义节点，读屏与 Agent 可按角色 + 标题找到窗口。
    #[test]
    fn dialog_titlebar_exposes_titlebar_role() {
        for side in [ControlSide::Left, ControlSide::Right] {
            let h = harness_for_side(side);
            let bar = h.get_by_role_and_label(egui::Role::TitleBar, "设置");
            let rect = bar.rect();
            assert!(
                (rect.height() - 32.0).abs() <= 0.5,
                "{side:?} 标题栏节点应高 32：{rect:?}"
            );
            assert!(
                rect.width() > 0.0,
                "{side:?} 标题栏节点应覆盖整条：{rect:?}"
            );
        }
    }

    /// 标题在整条标题栏居中，不因红绿灯/关闭按钮偏移，也不侵入两侧控制区。
    #[test]
    fn dialog_titlebar_title_stays_centered() {
        let ctx = egui::Context::default();
        ctx.begin_pass(egui::RawInput::default());
        let tokens = Tokens::new(&ctx, true);
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(360.0, 32.0));
        for side in [ControlSide::Left, ControlSide::Right] {
            let layout = dialog_titlebar_layout(rect, &tokens, side, false);
            assert_eq!(
                layout.title_center.x,
                rect.center().x,
                "{side:?} 标题应居中"
            );
            let half = layout.title_max_width * 0.5;
            let insets = crate::ui_kit::layout::TitleBarInsets::dialog(side, false, tokens.factor);
            assert!(layout.title_center.x - half >= insets.left - 0.01);
            if side == ControlSide::Right {
                let close = layout.close_rect.expect("右侧平台应绘制关闭按钮");
                assert!(layout.title_center.x + half <= close.min.x + 0.01);
            } else {
                assert!(layout.close_rect.is_none(), "macOS 不绘制自绘关闭按钮");
                assert!(
                    layout.drag_rect.min.x >= insets.left,
                    "macOS 拖动区应避开左侧红绿灯：{:?}",
                    layout.drag_rect
                );
            }
        }
        let mut out = ctx.end_pass();
        out.textures_delta.clear();
    }

    /// macOS 红绿灯负责关闭，不额外绘制自绘关闭按钮；其它平台有关闭按钮且可点击。
    #[test]
    fn dialog_titlebar_close_button_only_on_right_side() {
        let label = rust_i18n::t!("hint.title_bar.close").to_string();

        let h = harness_for_side(ControlSide::Left);
        assert!(
            h.query_by_role_and_label(egui::Role::Button, &label)
                .is_none(),
            "macOS 不应再绘制重复的自绘关闭按钮"
        );

        let mut h = harness_for_side(ControlSide::Right);
        let close = h.get_by_role_and_label(egui::Role::Button, &label).rect();
        assert!(close.min.x > 360.0 - 48.0, "关闭按钮应贴右：{close:?}");
        assert!(close.max.x <= 360.0 - 6.0, "关闭按钮应留右边距：{close:?}");
        h.get_by_role_and_label(egui::Role::Button, &label).click();
        h.run();
        assert!(h.state().closed, "点击自绘关闭按钮应置 close");
    }

    /// 高度契约：高控件须用 `settings_row_sized` 声明高度，父级一次性裁决整行高度，
    /// text_area 在分配槽内绘制不越界（越界断言保持有效且能通过）。
    #[test]
    fn settings_row_sized_keeps_tall_text_area_inside_slot() {
        #[derive(Default)]
        struct State {
            text: String,
            tall_top: f32,
            normal_top: f32,
        }
        let mut harness = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(egui::vec2(600.0, 400.0))
            .build_ui_state(
                move |ui, st: &mut State| {
                    let tokens = Tokens::new(ui.ctx(), true);
                    ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
                    settings_row_sized(ui, &tokens, "描述", "", true, 60.0, |ui| {
                        st.tall_top = ui.max_rect().min.y;
                        let _ = controls::text_area(
                            ui,
                            &tokens,
                            &mut st.text,
                            220.0,
                            60.0,
                            "",
                            "contract_desc",
                            true,
                        );
                    });
                    settings_row(ui, &tokens, "名称", "", false, |ui| {
                        st.normal_top = ui.max_rect().min.y;
                        ui.label("value");
                    });
                },
                State::default(),
            );
        harness.run();
        let st = harness.state();
        let step = st.normal_top - st.tall_top;
        let expected = Tokens::new(&harness.ctx, true).px(60.0);
        assert!(
            (step - expected).abs() <= 0.5,
            "高控件行高 {step} 应由父级裁决为 {expected}"
        );
    }

    /// 窄槽位下固定设计宽度的文本控件不得越出 settings_row 右侧槽位（150% 缩放
    /// ProjectSettings 回归：text_area 220 宽放进 202 宽槽位会向左压住标签列）。
    #[test]
    fn narrow_settings_row_shrinks_fixed_width_text_controls_inside_slot() {
        #[derive(Default)]
        struct State {
            text: String,
            area_w: f32,
            field_w: f32,
        }
        let mut harness = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(egui::vec2(300.0, 300.0))
            .build_ui_state(
                move |ui, st: &mut State| {
                    let tokens = Tokens::new(ui.ctx(), true);
                    settings_row_sized(ui, &tokens, "描述", "", true, 60.0, |ui| {
                        let r = controls::text_area(
                            ui,
                            &tokens,
                            &mut st.text,
                            220.0,
                            60.0,
                            "",
                            "narrow_area",
                            true,
                        );
                        st.area_w = r.rect.width();
                    });
                    settings_row(ui, &tokens, "名称", "", false, |ui| {
                        let r = controls::text_field(
                            ui,
                            &tokens,
                            &mut st.text,
                            220.0,
                            "",
                            "narrow_field",
                            true,
                        );
                        st.field_w = r.rect.width();
                    });
                },
                State::default(),
            );
        harness.run();
        let tokens = Tokens::new(&harness.ctx, true);
        // settings_row_sized：width=300, pad=28, inner=272, reserve=min(280, 272*0.65)
        let reserve = tokens.px(280.0).min((300.0 - tokens.px(28.0)) * 0.65);
        assert!(
            harness.state().area_w <= reserve + 0.5,
            "text_area 宽 {} 应被槽位宽 {reserve} 收口",
            harness.state().area_w
        );
        assert!(
            harness.state().field_w <= reserve + 0.5,
            "text_field 宽 {} 应被槽位宽 {reserve} 收口",
            harness.state().field_w
        );
    }

    /// 断言保持有效：标准 32 高 `settings_row` 里放 60 高控件仍须触发槽位越界断言，
    /// 证明高度契约没有被放宽、健康检查仍在。
    #[test]
    #[should_panic(expected = "SlotCells[1]")]
    fn settings_row_assertion_still_catches_oversized_child() {
        let mut harness = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(egui::vec2(600.0, 200.0))
            .build_ui(move |ui| {
                let tokens = Tokens::new(ui.ctx(), true);
                settings_row(ui, &tokens, "标题", "", true, |ui| {
                    ui.allocate_exact_size(
                        egui::vec2(220.0 * tokens.factor, 60.0 * tokens.factor),
                        egui::Sense::hover(),
                    );
                });
            });
        harness.run();
    }
}
