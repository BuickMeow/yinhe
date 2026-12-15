//! 面板排版原语：章节标题 / 分隔 / 键值行 / 表单行 / 列表行。
//!
//! 右栏各面板（track/selection/anchor/layers/history/summary/event_browser）过去
//! 各写各的标题、标签值行、行高与缩进，视觉不统一。这里把共性收敛成少量原语：
//! 字号一律经 [`scaled_font`] 包装（跟随字体缩放），颜色取语义色，几何取自
//! [`crate::theme`] 的排版 token。

use eframe::egui;

use crate::scaling::scaled_font;
use crate::theme;

/// 只读键值行：标签（`BODY_FONT` + `text_label`）+ 值（`BODY_FONT` + `text_bright`）。
pub(crate) fn value_row(ui: &mut egui::Ui, label: impl Into<String>, value: impl Into<String>) {
    let label = label.into();
    let value = value.into();
    if label.is_empty() || value.is_empty() {
        let text = if value.is_empty() { label } else { value };
        inline_row(ui, |ui| {
            ui.add(
                egui::Label::new(
                    egui::RichText::new(text)
                        .size(scaled_font(ui.ctx(), theme::BODY_FONT))
                        .color(theme::text_secondary()),
                )
                .truncate(),
            );
        });
        return;
    }
    panel_row(ui, &label, |ui| {
        ui.add(
            egui::Label::new(
                egui::RichText::new(value)
                    .size(scaled_font(ui.ctx(), theme::BODY_FONT))
                    .color(theme::text_bright()),
            )
            .truncate(),
        );
    });
}

/// 表单行：固定宽标签列 + 右侧自定义控件（几何随字体缩放）。
pub(crate) fn form_row(ui: &mut egui::Ui, label: &str, add_control: impl FnOnce(&mut egui::Ui)) {
    // Yinhe Studio 弹窗表单：标签列 92、标签与值列间距 12、标签用次要文字色。
    let label = label.trim_end_matches([':', '：', ' ']);
    let w = scaled_font(ui.ctx(), 92.0);
    let h = super::control::h(ui.ctx());
    // 左右列由 StripBuilder 分配，控件不会把标签列挤走。
    crate::widgets::grid::fixed_row(ui, scaled_font(ui.ctx(), 12.0), h, w, |cells| {
        cells.cell(|ui| {
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.label(
                    egui::RichText::new(label)
                        .size(scaled_font(ui.ctx(), theme::BODY_FONT))
                        .color(theme::text_secondary()),
                );
            });
        });
        cells.cell(|ui| {
            ui.with_layout(
                egui::Layout::left_to_right(egui::Align::Center),
                add_control,
            );
        });
    });
}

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

/// 设置行：左侧标题（+ 可选的说明文字），右侧控件；组内不再逐行画分割线。
///
/// `hint` 会渲染在标题下方（设置页的既有风格）。快捷键页**不传**说明，
/// 因为那一页信息密度高、说明会和键盘图抢空间，改用 [`setting_row_plain`]。
pub(crate) fn setting_row(
    ui: &mut egui::Ui,
    title: &str,
    hint: &str,
    add_control: impl FnOnce(&mut egui::Ui),
) {
    row_impl(ui, title, hint, true, add_control);
}

/// 无说明文字的设置行（快捷键页用）。
pub(crate) fn setting_row_plain(
    ui: &mut egui::Ui,
    title: &str,
    add_control: impl FnOnce(&mut egui::Ui),
) {
    row_impl(ui, title, "", true, add_control);
}

/// 弹窗/设置卡片内的可选列表行：整行可点、选中柔色强调底、8px 圆角。
pub(crate) fn option_row(
    ui: &mut egui::Ui,
    selected: bool,
    label: &str,
    row_h: f32,
) -> egui::Response {
    let ctx = ui.ctx().clone();
    let scale = |v: f32| scaled_font(&ctx, v);
    let (rect, resp) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), row_h),
        egui::Sense::click(),
    );
    let radius = scale(8.0);
    if selected {
        let tint = yinhe_theme::egui_colors::mix(theme::control_bg(), theme::accent_active(), 0.14);
        ui.painter().rect_filled(rect, radius, tint);
    } else if resp.hovered() {
        ui.painter()
            .rect_filled(rect, radius, theme::hover_color(theme::control_bg()));
    }
    let text_rect = rect.shrink2(egui::vec2(scale(10.0), 0.0));
    let galley = ui.painter().layout(
        label.to_owned(),
        egui::FontId::proportional(scale(theme::SUB_TITLE_FONT)),
        theme::text_primary(),
        text_rect.width(),
    );
    let pos = egui::pos2(text_rect.min.x, rect.center().y - galley.size().y * 0.5);
    ui.painter()
        .with_clip_rect(rect)
        .galley(pos, galley, theme::text_primary());
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, label)
    });
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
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

/// 设置分组卡片：无边框控件表面色卡片，承载一组连续设置行。
pub(crate) fn setting_card<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let ctx = ui.ctx().clone();
    let radius = scaled_font(&ctx, 12.0).round() as u8;
    let pad_x = scaled_font(&ctx, 8.0).round() as i8;
    let pad_y = scaled_font(&ctx, 4.0).round() as i8;
    egui::Frame::new()
        .fill(theme::control_bg())
        .corner_radius(egui::CornerRadius::same(radius))
        .inner_margin(egui::Margin::symmetric(pad_x, pad_y))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

/// 设置分组之间：上下各留 8，中间画 1 像素细线。
///
/// 返回细线矩形，供几何回归断言使用。
pub(crate) fn setting_group_separator(ui: &mut egui::Ui) -> egui::Rect {
    let gap = (theme::GAP - ui.spacing().item_spacing.y).max(0.0);
    ui.add_space(gap);
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.0), egui::Sense::hover());
    ui.painter().rect_filled(rect, 0.0, theme::line_fg());
    ui.add_space(gap);
    rect
}

/// 页面主标题行：18 号主文字，用于设置等独立页面。
pub(crate) fn page_title_row(ui: &mut egui::Ui, text: &str) -> egui::Rect {
    ui.allocate_ui_with_layout(
        egui::vec2(
            ui.available_width(),
            scaled_font(ui.ctx(), theme::SUB_TITLE_FONT) + theme::GAP,
        ),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.add(
                egui::Label::new(
                    egui::RichText::new(text)
                        .size(scaled_font(ui.ctx(), theme::SUB_TITLE_FONT + 5.0))
                        .color(theme::text_primary()),
                )
                .truncate(),
            );
        },
    )
    .response
    .rect
}

/// 页面/分组标题行：13 号主文字、行高 24，靠位置和组前空白建立层级。
pub(crate) fn heading_row(ui: &mut egui::Ui, text: &str) -> egui::Rect {
    ui.allocate_ui_with_layout(
        egui::vec2(
            ui.available_width(),
            scaled_font(ui.ctx(), theme::ROW_H_LIST),
        ),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.add(
                egui::Label::new(
                    egui::RichText::new(text)
                        .size(scaled_font(ui.ctx(), theme::SUB_TITLE_FONT))
                        .color(theme::text_primary()),
                )
                .truncate(),
            );
        },
    )
    .response
    .rect
}

/// 面板行：左侧标题、右侧控件、垂直居中；**无**行间分割线（右栏面板用，省空间）。
pub(crate) fn panel_row(ui: &mut egui::Ui, title: &str, add_control: impl FnOnce(&mut egui::Ui)) {
    row_impl(ui, title, "", false, add_control);
}

fn row_impl(
    ui: &mut egui::Ui,
    title: &str,
    hint: &str,
    setting: bool,
    add_control: impl FnOnce(&mut egui::Ui),
) {
    // 设置控件有各自的自然宽度，先贴右排，再让标题使用剩余宽度。
    // 属性输入框会吞满可用宽度，反过来先为标签留列。
    let width = ui.available_width();
    let h = super::control::h(ui.ctx());
    let rtl = egui::Layout::right_to_left(egui::Align::Center);
    let ltr = egui::Layout::left_to_right(egui::Align::Center);
    ui.allocate_ui_with_layout(
        egui::vec2(width, h),
        if setting { rtl } else { ltr },
        |ui| {
            ui.spacing_mut().item_spacing.x = theme::GAP;
            let control = |ui: &mut egui::Ui| {
                ui.push_id(title, |ui| {
                    // 路径等伸缩控件也必须为标题留下可见空间。
                    if setting && !title.is_empty() {
                        let reserve = scaled_font(ui.ctx(), theme::FIELD_LABEL_W).min(width * 0.4);
                        ui.set_max_width((width - reserve - theme::GAP).max(0.0));
                    }
                    ui.name_inputs(title, add_control)
                });
            };
            let label = |ui: &mut egui::Ui| {
                let (size, color) = if setting {
                    (theme::SUB_TITLE_FONT, theme::text_bright())
                } else {
                    (theme::BODY_FONT, theme::text_label())
                };
                let text = egui::RichText::new(title)
                    .size(scaled_font(ui.ctx(), size))
                    .color(color);
                ui.add(egui::Label::new(text).truncate());
            };
            if setting {
                control(ui);
                ui.with_layout(ltr, label);
            } else {
                if !title.is_empty() {
                    let w = scaled_font(ui.ctx(), theme::FIELD_LABEL_W).min(width * 0.4);
                    ui.allocate_ui_with_layout(egui::vec2(w, h), ltr, |ui| {
                        ui.set_min_width(w);
                        label(ui);
                    });
                }
                ui.with_layout(rtl, control);
            }
        },
    );
    if !hint.is_empty() {
        ui.add_space(theme::GAP_TIGHT);
        ui.add(
            egui::Label::new(
                egui::RichText::new(hint)
                    .size(scaled_font(ui.ctx(), theme::BODY_FONT))
                    .color(theme::text_secondary()),
            )
            .wrap(),
        );
    }
    // 属性行沿用父布局的行间距，只有设置行额外留白。
    if setting {
        ui.add_space(theme::GAP_TIGHT);
    }
}

/// 列表/树行：整行可点，选中/悬停底色 + 圆角。
///
/// 返回行 [`egui::Response`]；内容由 `add_contents` 在行内水平排布（垂直居中）。
/// 悬停用几何判定（`rect_contains_pointer`），避免行内交互控件顶掉行级 hover。
pub(crate) fn list_row(
    ui: &mut egui::Ui,
    selected: bool,
    add_contents: impl FnOnce(&mut egui::Ui),
) -> egui::Response {
    let h = super::control::h(ui.ctx());
    let (rect, resp) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), h), egui::Sense::click());
    paint_list_state(ui, &resp, selected);
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let pad = scaled_font(ui.ctx(), theme::PAD_X);
    let inner = rect.shrink2(egui::vec2(pad.min(rect.width() * 0.5), 0.0));
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(inner)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = theme::GAP_TIGHT;
            add_contents(ui);
        },
    );
    resp
}

/// 自绘列表保留自己的拖拽与图标命中区域，共用选中、悬停和焦点反馈。
pub(crate) fn paint_list_state(ui: &egui::Ui, resp: &egui::Response, selected: bool) {
    let rect = resp.rect;
    if selected {
        ui.painter()
            .rect_filled(rect, theme::ROW_RADIUS, theme::selected_bg());
    } else if resp.hovered() {
        ui.painter()
            .rect_filled(rect, theme::ROW_RADIUS, theme::hover_color(theme::app_bg()));
    }
    if resp.has_focus() {
        super::a11y::paint_focus_ring(ui, rect, theme::ROW_RADIUS);
    }
}
