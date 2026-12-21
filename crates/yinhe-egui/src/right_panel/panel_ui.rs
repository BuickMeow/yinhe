//! 右栏面板统一排版原语（UI Kit 视觉实现）。
//!
//! 规范来源 `docs/2026-12/ui-redesign/redesign/redesign.css` 的右栏 inspector：
//! - 头部：34px 圆角头像 + 15px 主标题 + 11px 副标题；
//! - 分组标题（section-kicker）：11/16、650 字重、三级文字色；
//! - 卡片：无边框、表面色、12px 圆角、6px 内边距，内部承载连续字段行；
//! - 组内行：标签列与值列分离，组内间隔 4；字段名用 secondary 色，值用 primary 色。

use crate::scaling::scaled_font;
use crate::ui_kit::components;
use crate::ui_kit::layout::{Padding, SlotRow};
use crate::ui_kit::tokens::Tokens;
use crate::ui_kit::typography::{self, TypeStyle};
use eframe::egui;
use egui_material_icons::MaterialIcon;

/// 分组间距 8 = 父级 item_spacing 4 + 自身 4；标题与首行 7 = 自身 3 + 父级 4。
pub(crate) fn group_header(ui: &mut egui::Ui, text: &str) -> egui::Rect {
    let tokens = Tokens::active(ui.ctx());
    ui.add_space(tokens.px(4.0));
    let rect = ui
        .allocate_ui_with_layout(
            egui::vec2(ui.available_width(), tokens.px(16.0)),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.add(egui::Label::new(kicker_rich_text(ui.ctx(), text)).truncate());
            },
        )
        .response
        .rect;
    ui.add_space(tokens.px(3.0));
    rect
}

/// Section kicker 文案样式：11px、650 字重、三级文字色、0.06em 字距。
pub(crate) fn kicker_rich_text(ctx: &egui::Context, text: &str) -> egui::RichText {
    let tokens = Tokens::active(ctx);
    egui::RichText::new(text)
        .font(typography::font_id(&tokens, TypeStyle::SectionKicker))
        .color(tokens.palette.text_3)
        .extra_letter_spacing(tokens.px(0.66))
}

/// 右栏字段行：固定 74px 标签列 + 12px 间距 + 右侧控件列（控件贴右）。
pub(crate) fn field_row(ui: &mut egui::Ui, title: &str, add_control: impl FnOnce(&mut egui::Ui)) {
    field_row_sized(ui, title, 0.0, add_control);
}

/// 带高度需求的字段行：`min_h` 为右侧控件的额外高度需求（逻辑点）。
///
/// 父级行高取 `max(control::h, min_h)` 一次性裁决，子控件不得反向撑开槽位；
/// 用于右侧是自定义大字号文本等高于标准控件的内容。
pub(crate) fn field_row_sized(
    ui: &mut egui::Ui,
    title: &str,
    min_h: f32,
    add_control: impl FnOnce(&mut egui::Ui),
) {
    let raw_title = title;
    let title = title.trim_end_matches([':', '：', ' ']);
    let tokens = Tokens::active(ui.ctx());
    let width = ui.available_width();
    let h = crate::widgets::control::h(ui.ctx()).max(min_h);
    let gap = tokens.px(12.0);
    let label_w = tokens.px(74.0).min(width * 0.4);
    let label_font = typography::font_id(&tokens, TypeStyle::Label);
    let label_color = tokens.palette.text_2;
    let has_label = !title.is_empty();
    // 槽位行：标签列宽固定，控件列吃剩余宽度并右对齐；空标签时控件独占整行。
    let row = if has_label {
        SlotRow::new()
            .fixed(label_w)
            .fraction(1.0)
            .gap(gap)
            .height(h)
    } else {
        SlotRow::new().fraction(1.0).height(h)
    };
    row.show(ui, &[], |cells| {
        let control_slot = if has_label { 1 } else { 0 };
        if has_label {
            cells.child_centered(0, |ui| {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(title)
                            .font(label_font)
                            .color(label_color),
                    )
                    .truncate(),
                );
            });
        }
        cells.child(
            control_slot,
            egui::Layout::right_to_left(egui::Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = gap;
                ui.push_id(raw_title, |ui| {
                    ui.name_inputs(title, add_control);
                });
            },
        );
    });
}

/// 只读键值行：标签 + 值。
pub(crate) fn value_row(ui: &mut egui::Ui, label: impl Into<String>, value: impl Into<String>) {
    let tokens = Tokens::active(ui.ctx());
    value_row_styled(
        ui,
        label,
        value,
        tokens.px(13.0) / tokens.factor,
        tokens.palette.text,
    );
}

/// 自定义字号/颜色的只读值行（Summary 的大号统计数字等）。
pub(crate) fn value_row_styled(
    ui: &mut egui::Ui,
    label: impl Into<String>,
    value: impl Into<String>,
    font_size: f32,
    color: egui::Color32,
) {
    let label = label.into();
    let value = value.into();
    let tokens = Tokens::active(ui.ctx());
    if label.is_empty() || value.is_empty() {
        let text = if value.is_empty() { label } else { value };
        inline_row(ui, |ui| {
            ui.add(
                egui::Label::new(
                    egui::RichText::new(text)
                        .font(typography::font_id(&tokens, TypeStyle::Body))
                        .color(tokens.palette.text_2),
                )
                .truncate(),
            );
        });
        return;
    }
    // 尺寸需求：自定义字号的行高由字体测量得出，交给父级裁决整行高度，
    // 不让大字号 Label 反过来撑破标准 20px 控件高的槽位。
    let value_font = egui::FontId::new(tokens.px(font_size), typography::family_for_weight(500));
    let value_h = ui
        .painter()
        .layout_no_wrap(value.clone(), value_font.clone(), color)
        .size()
        .y;
    field_row_sized(ui, &label, value_h, |ui| {
        ui.add(
            egui::Label::new(egui::RichText::new(value).font(value_font).color(color)).truncate(),
        );
    });
}

/// 内联行：把「文本 + 更高控件」放在同一条水平线上时使用。
fn inline_row(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui)) {
    let h = crate::widgets::control::h(ui.ctx());
    let row = SlotRow::new().fraction(1.0).height(h);
    row.show(ui, &[], |cells| {
        cells.child_centered(0, add_contents);
    });
}

/// 右栏字段卡片：UI Kit 表面色卡片（12px 圆角、6px 内边距、组内 4 间距）。
pub(crate) fn row_card<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let tokens = Tokens::active(ui.ctx());
    components::panel_card(ui, &tokens, 6.0, 6.0, |ui| {
        ui.spacing_mut().item_spacing.y = tokens
            .px(super::super::ui_kit::tokens::density::COMPACT_ROW_STEP
                - super::super::ui_kit::tokens::density::COMPACT_CONTROL_H);
        add(ui)
    })
    .inner
}

/// 右栏说明文字（caption）：Caption 级次要文字。
pub(crate) fn caption(ui: &mut egui::Ui, text: &str) {
    let tokens = Tokens::active(ui.ctx());
    ui.add(
        egui::Label::new(
            egui::RichText::new(text)
                .font(typography::font_id(&tokens, TypeStyle::Caption))
                .color(tokens.palette.text_2),
        )
        .truncate(),
    );
}

/// 右栏 inspector 头部：34px 圆角头像 + 标题 + 副标题。
pub(crate) fn inspector_head(ui: &mut egui::Ui, icon: MaterialIcon, title: &str, subtitle: &str) {
    let tokens = Tokens::active(ui.ctx());
    let avatar = tokens.px(34.0);
    let gap = tokens.px(10.0);
    let title_h = tokens.px(20.0);
    let sub_h = tokens.px(16.0);
    let line_gap = tokens.px(2.0);
    let text_h = if subtitle.is_empty() {
        title_h
    } else {
        title_h + line_gap + sub_h
    };
    let h = avatar.max(text_h);
    let width = ui.available_width();
    ui.allocate_ui_with_layout(
        egui::vec2(width, h),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = gap;
            let (rect, _) =
                ui.allocate_exact_size(egui::vec2(avatar, avatar), egui::Sense::hover());
            let avatar_radius = tokens.px(9.0);
            ui.painter()
                .rect_filled(rect, avatar_radius, tokens.palette.surface_3);
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                icon.codepoint,
                egui::FontId::new(tokens.px(19.0), icon.font_family()),
                tokens.palette.text_2,
            );
            let avail = ui.available_width();
            ui.allocate_ui_with_layout(
                egui::vec2(avail, text_h),
                egui::Layout::top_down(egui::Align::LEFT),
                |ui| {
                    ui.spacing_mut().item_spacing.y = line_gap;
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(title)
                                .font(typography::font_id(&tokens, TypeStyle::InspectorTitle))
                                .color(tokens.palette.text),
                        )
                        .truncate(),
                    );
                    if !subtitle.is_empty() {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(subtitle)
                                    .font(typography::font_id(&tokens, TypeStyle::Micro))
                                    .color(tokens.palette.text_3),
                            )
                            .truncate(),
                        );
                    }
                },
            );
        },
    );
}

/// 右栏列表/历史行：整行可点，选中 accent-soft 底、hover surface-hover。
pub(crate) fn selectable_row(
    ui: &mut egui::Ui,
    selected: bool,
    height: f32,
    add_contents: impl FnOnce(&mut egui::Ui),
) -> egui::Response {
    let tokens = Tokens::active(ui.ctx());
    let (rect, resp) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), height),
        egui::Sense::click(),
    );
    paint_row_state(ui, &resp, selected);
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let pad = tokens.px(10.0).min(rect.width() * 0.5);
    let row = SlotRow::new()
        .fraction(1.0)
        .height(height)
        .padding(Padding {
            left: pad,
            right: pad,
            top: 0.0,
            bottom: 0.0,
        });
    row.show_in_rect(ui, rect, &[], |cells| {
        cells.child(0, egui::Layout::left_to_right(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = tokens.px(4.0);
            add_contents(ui);
        });
    });
    resp
}

/// 右栏列表行选中/悬停底。
pub(crate) fn paint_row_state(ui: &egui::Ui, resp: &egui::Response, selected: bool) {
    let tokens = Tokens::active(ui.ctx());
    let rect = resp.rect;
    let radius = tokens.px(8.0);
    if selected {
        ui.painter()
            .rect_filled(rect, radius, tokens.palette.accent_soft);
    } else if resp.hovered() {
        ui.painter()
            .rect_filled(rect, radius, tokens.palette.surface_hover);
    }
    if resp.has_focus() {
        ui.painter().rect_stroke(
            rect.expand(tokens.px(2.0)),
            radius + tokens.px(2.0),
            egui::Stroke::new(tokens.px(1.5), tokens.palette.accent_border),
            egui::StrokeKind::Inside,
        );
    }
}

/// 右栏小胶囊（历史记录「当前」等）。
pub(crate) fn pill(ui: &mut egui::Ui, text: &str, height: f32) -> egui::Response {
    let tokens = Tokens::active(ui.ctx());
    let galley = typography::layout_no_wrap(
        ui.painter(),
        &tokens,
        TypeStyle::Micro,
        tokens.palette.accent_text,
        text,
    );
    let pad_x = tokens.px(8.0);
    let width = galley.size().x + pad_x * 2.0;
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
    ui.painter()
        .rect_filled(rect, height * 0.5, tokens.palette.accent_soft);
    ui.painter().galley(
        egui::pos2(
            rect.center().x - galley.size().x * 0.5,
            rect.center().y - galley.size().y * 0.5,
        ),
        galley,
        tokens.palette.accent_text,
    );
    resp
}

/// 列表行高：右栏紧凑控件 28 之外，列表行采用 32px 密度。
pub(crate) fn list_row_h(ctx: &egui::Context) -> f32 {
    scaled_font(ctx, 32.0)
}
