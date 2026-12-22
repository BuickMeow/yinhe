//! 旧控件 API 的 UI Kit 兼容层：让设置分类与右栏面板保留既有调用形态，
//! 实际视觉与交互统一落到 UI Kit Tokens / controls。

use std::ops::RangeInclusive;

use eframe::egui::{self, Color32, Response, Sense, Stroke, StrokeKind};
use egui_material_icons::icons::{ICON_ADD, ICON_REMOVE};

use super::controls::{self, ButtonKind, ButtonSize};
use super::tokens::{ColorRole, Tokens};
use super::typography::{self, TypeStyle};

fn label_of(text: impl Into<egui::WidgetText>) -> String {
    text.into().text().to_owned()
}

pub(crate) fn switch(ui: &mut egui::Ui, checked: &mut bool) -> Response {
    let tokens = Tokens::active(ui.ctx());
    controls::switch(ui, &tokens, checked, "", true)
}

pub(crate) fn switch_compact(ui: &mut egui::Ui, checked: &mut bool) -> Response {
    switch(ui, checked)
}

pub(crate) fn checkbox(
    ui: &mut egui::Ui,
    checked: &mut bool,
    text: impl Into<egui::WidgetText>,
) -> Response {
    let tokens = Tokens::active(ui.ctx());
    let label = label_of(text);
    controls::checkbox(ui, &tokens, checked, &label, ui.is_enabled())
}

pub(crate) fn control_text_input(
    ui: &mut egui::Ui,
    text: &mut String,
    width: f32,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    hint: Option<&str>,
) -> Response {
    let tokens = Tokens::active(ui.ctx());
    controls::text_field(
        ui,
        &tokens,
        text,
        width / tokens.factor,
        hint.unwrap_or(""),
        id_salt,
        ui.is_enabled(),
    )
}

fn ui_icon_button_like(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    label: &str,
    kind: ButtonKind,
    size: ButtonSize,
    width: Option<f32>,
    enabled: bool,
) -> Response {
    controls::button_ex(ui, tokens, label, kind, size, width, enabled)
}

pub(crate) fn flat_button(ui: &mut egui::Ui, text: impl Into<egui::WidgetText>) -> Response {
    let tokens = Tokens::active(ui.ctx());
    let label = label_of(text);
    ui_icon_button_like(
        ui,
        &tokens,
        &label,
        ButtonKind::Ghost,
        ButtonSize::Small,
        None,
        ui.is_enabled(),
    )
}

pub(crate) fn flat_button_filled_ghost(
    ui: &mut egui::Ui,
    text: impl Into<egui::WidgetText>,
    size: egui::Vec2,
    selected_bg: Option<Color32>,
    enabled: bool,
) -> Response {
    let tokens = Tokens::active(ui.ctx());
    let label = label_of(text);
    let kind = if selected_bg.is_some() {
        ButtonKind::Secondary
    } else {
        ButtonKind::Ghost
    };
    ui_icon_button_like(
        ui,
        &tokens,
        &label,
        kind,
        ButtonSize::Normal,
        Some(size.x / tokens.factor),
        enabled,
    )
}

pub(crate) fn flat_button_filled_stroked(
    ui: &mut egui::Ui,
    text: impl Into<egui::WidgetText>,
    size: egui::Vec2,
    _selected_bg: Option<Color32>,
    enabled: bool,
) -> Response {
    let tokens = Tokens::active(ui.ctx());
    let label = label_of(text);
    ui_icon_button_like(
        ui,
        &tokens,
        &label,
        ButtonKind::Secondary,
        ButtonSize::Normal,
        Some(size.x / tokens.factor),
        enabled,
    )
}

pub(crate) fn flat_button_filled_auto(
    ui: &mut egui::Ui,
    text: impl Into<egui::WidgetText>,
    enabled: bool,
) -> Response {
    let tokens = Tokens::active(ui.ctx());
    let label = label_of(text);
    ui_icon_button_like(
        ui,
        &tokens,
        &label,
        ButtonKind::Secondary,
        ButtonSize::Small,
        None,
        enabled,
    )
}

pub(crate) fn combo_item(
    ui: &mut egui::Ui,
    selected: bool,
    label: impl Into<egui::WidgetText>,
) -> Response {
    let tokens = Tokens::active(ui.ctx());
    let label = label_of(label);
    controls::combo_item_row(ui, &tokens, selected, &label)
}

pub(crate) fn combo_box(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash + std::fmt::Debug,
    selected_text: impl Into<egui::WidgetText>,
    width: f32,
    add_contents: impl FnOnce(&mut egui::Ui),
) -> egui::InnerResponse<Option<()>> {
    let tokens = Tokens::active(ui.ctx());
    let label = label_of(selected_text);
    let resp = controls::combo_button(ui, &tokens, &label, width, id, ui.is_enabled());
    let popup = controls::combo_popup(ui, &resp, &tokens, width, add_contents);
    egui::InnerResponse::new(popup, resp)
}

/// 在 `options` 中查找 `selected` 对应的显示文本（纯函数，便于单测）。
pub(crate) fn selected_label<'a, T: PartialEq>(
    options: &'a [(T, String)],
    selected: &T,
) -> Option<&'a str> {
    options
        .iter()
        .find(|(v, _)| v == selected)
        .map(|(_, s)| s.as_str())
}

pub(crate) fn combo_select<T: PartialEq + Clone>(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash + std::fmt::Debug,
    selected: &mut T,
    width: f32,
    options: &[(T, String)],
) -> bool {
    let display = selected_label(options, selected).unwrap_or("").to_owned();
    let mut changed = false;
    combo_box(ui, id, display, width, |ui| {
        for (value, label) in options {
            if combo_item(ui, value == selected, label).clicked() {
                *selected = value.clone();
                changed = true;
            }
        }
    });
    changed
}

pub(crate) fn form_row(ui: &mut egui::Ui, label: &str, add_control: impl FnOnce(&mut egui::Ui)) {
    let tokens = Tokens::active(ui.ctx());
    let _ = super::components::form_row(ui, &tokens, label, add_control);
}

pub(crate) fn heading_row(ui: &mut egui::Ui, text: &str) -> egui::Rect {
    let tokens = Tokens::active(ui.ctx());
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width().max(1.0), tokens.px(24.0)),
        Sense::hover(),
    );
    let _ = typography::paint_line(
        ui.painter(),
        &tokens,
        TypeStyle::H2,
        tokens.palette.text,
        text,
        rect,
        false,
    );
    rect
}

pub(crate) fn setting_group_separator(ui: &mut egui::Ui) -> egui::Rect {
    let tokens = Tokens::active(ui.ctx());
    ui.add_space(tokens.px(8.0));
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width().max(1.0), 1.0),
        Sense::hover(),
    );
    ui.painter().rect_filled(rect, 0.0, tokens.palette.border);
    ui.add_space(tokens.px(8.0));
    rect
}

pub(crate) fn slider<Num: egui::emath::Numeric>(
    ui: &mut egui::Ui,
    value: &mut Num,
    range: RangeInclusive<Num>,
    width: f32,
    name: &str,
    enabled: bool,
    reset: Option<Num>,
) -> Response {
    let tokens = Tokens::active(ui.ctx());
    // 兼容层既有调用方传的是已缩放后的 egui 逻辑点；`controls::slider` 接收设计基准宽度。
    let design_w = width / tokens.factor;
    controls::slider(
        ui,
        &tokens,
        value,
        range,
        design_w,
        name,
        enabled && ui.is_enabled(),
        reset,
    )
}

pub(crate) fn stepper<Num: egui::emath::Numeric>(value: &mut Num) -> Stepper<'_, Num> {
    Stepper {
        value,
        range: None,
        step: 1.0,
        suffix: None,
        decimals: None,
        width: 110.0,
    }
}

pub(crate) struct Stepper<'a, Num> {
    value: &'a mut Num,
    range: Option<(f64, f64)>,
    step: f64,
    suffix: Option<String>,
    decimals: Option<usize>,
    width: f32,
}

impl<Num: egui::emath::Numeric> Stepper<'_, Num> {
    pub(crate) fn range<Num2: egui::emath::Numeric>(mut self, range: RangeInclusive<Num2>) -> Self {
        self.range = Some((range.start().to_f64(), range.end().to_f64()));
        self
    }
    pub(crate) fn step(mut self, step: impl Into<f64>) -> Self {
        self.step = step.into();
        self
    }
    pub(crate) fn suffix(mut self, suffix: impl Into<String>) -> Self {
        self.suffix = Some(suffix.into());
        self
    }
    pub(crate) fn decimals(mut self, decimals: usize) -> Self {
        self.decimals = Some(decimals);
        self
    }
    pub(crate) fn width(mut self, width: f32) -> Self {
        self.width = width;
        self
    }
    pub(crate) fn show(self, ui: &mut egui::Ui) -> Response {
        let tokens = Tokens::active(ui.ctx());
        let h = crate::widgets::control::h(ui.ctx());
        let radius = tokens.px(8.0);
        let w = self.width * tokens.factor;
        let (lo, hi) = self.range.unwrap_or((f64::NEG_INFINITY, f64::INFINITY));
        let round = |v: f64| match self.decimals {
            Some(n) => {
                let f = 10f64.powi(n as i32);
                (v * f).round() / f
            }
            None => v,
        };
        let (rect, mut resp) = ui.allocate_exact_size(egui::vec2(w, h), Sense::hover());
        let id = resp.id;
        let btn_w = tokens.px(30.0);
        let minus_rect = egui::Rect::from_min_size(rect.min, egui::vec2(btn_w, h));
        let plus_rect = egui::Rect::from_min_size(
            egui::pos2(rect.max.x - btn_w, rect.min.y),
            egui::vec2(btn_w, h),
        );
        let minus = ui.interact(minus_rect, id.with("minus"), Sense::click());
        let plus = ui.interact(plus_rect, id.with("plus"), Sense::click());
        crate::widgets::a11y::name_button(&minus, "-");
        crate::widgets::a11y::name_button(&plus, "+");
        let enabled = ui.is_enabled();
        if enabled && minus.clicked() {
            *self.value = Num::from_f64(round(self.value.to_f64() - self.step).max(lo));
            resp.mark_changed();
        }
        if enabled && plus.clicked() {
            *self.value = Num::from_f64(round(self.value.to_f64() + self.step).min(hi));
            resp.mark_changed();
        }
        if ui.is_rect_visible(rect) {
            // 与下拉框/数字框同用 input 底色，避免同一排控件深浅不一。
            let bg = if enabled {
                tokens.palette.input
            } else {
                yinhe_theme::egui_colors::mix(tokens.palette.input, tokens.palette.bg, 0.35)
            };
            ui.painter().rect_filled(rect, radius, bg);
            for (btn_rect, btn, icon) in [
                (minus_rect, &minus, ICON_REMOVE),
                (plus_rect, &plus, ICON_ADD),
            ] {
                if btn.hovered() && enabled {
                    ui.painter()
                        .rect_filled(btn_rect, tokens.px(6.0), tokens.palette.surface_3);
                }
                let color = if !enabled {
                    tokens.color(ColorRole::Disabled)
                } else if btn.hovered() {
                    tokens.palette.text
                } else {
                    tokens.palette.text_3
                };
                ui.painter().text(
                    btn_rect.center(),
                    egui::Align2::CENTER_CENTER,
                    icon.codepoint,
                    egui::FontId::new(tokens.px(17.0), icon.font_family()),
                    color,
                );
            }
            let mid_rect = egui::Rect::from_min_max(
                egui::pos2(rect.min.x + btn_w, rect.min.y),
                egui::pos2(rect.max.x - btn_w, rect.max.y),
            );
            // 与 numeric_field_impl 相同：内部数值区不能回退父级水平游标。
            let mut mid_ui = ui.new_child(egui::UiBuilder::new().max_rect(mid_rect).layout(
                egui::Layout::centered_and_justified(egui::Direction::TopDown),
            ));
            crate::widgets::numeric_input::apply_frameless_drag_visuals(&mut mid_ui);
            mid_ui.visuals_mut().override_text_color = Some(if enabled {
                tokens.palette.text
            } else {
                tokens.color(ColorRole::Disabled)
            });
            mid_ui.spacing_mut().interact_size.y = h;
            let base = self.value.to_f64();
            let mut dv = egui::DragValue::new(self.value)
                .custom_parser(move |s| {
                    crate::widgets::numeric_input::decimal_parser_with_base(s, base)
                })
                .update_while_editing(false)
                .speed(self.step);
            if let Some((lo, hi)) = self.range {
                dv = dv.range(lo..=hi);
            }
            if let Some(suffix) = &self.suffix {
                dv = dv.suffix(suffix.clone());
            }
            if let Some(decimals) = self.decimals {
                dv = dv.fixed_decimals(decimals);
            }
            let mid_resp = mid_ui.add(dv);
            if mid_resp.changed() {
                resp.mark_changed();
            }
            if resp.has_focus() && enabled {
                ui.painter().rect_stroke(
                    rect,
                    radius,
                    Stroke::new(tokens.px(1.0), tokens.palette.accent_border),
                    StrokeKind::Inside,
                );
            }
        }
        resp
    }
}

pub(crate) fn decimal_drag_value<'a, Num: egui::emath::Numeric>(
    value: &'a mut Num,
) -> NumericDrag<'a, Num> {
    NumericDrag {
        value,
        range: None,
        speed: None,
        suffix: None,
        fixed_decimals: None,
        width: None,
    }
}

pub(crate) struct NumericDrag<'a, Num: egui::emath::Numeric> {
    value: &'a mut Num,
    range: Option<(f64, f64)>,
    speed: Option<f64>,
    suffix: Option<String>,
    fixed_decimals: Option<usize>,
    width: Option<f32>,
}

impl<Num: egui::emath::Numeric> NumericDrag<'_, Num> {
    pub(crate) fn range<Num2: egui::emath::Numeric>(mut self, range: RangeInclusive<Num2>) -> Self {
        self.range = Some((range.start().to_f64(), range.end().to_f64()));
        self
    }
    pub(crate) fn speed(mut self, speed: impl Into<f64>) -> Self {
        self.speed = Some(speed.into());
        self
    }
    pub(crate) fn suffix(mut self, suffix: impl Into<String>) -> Self {
        self.suffix = Some(suffix.into());
        self
    }
    pub(crate) fn fixed_decimals(mut self, n: usize) -> Self {
        self.fixed_decimals = Some(n);
        self
    }

    /// 控件总宽（含左右内边距），用于槽位表格内与列宽对齐。
    pub(crate) fn width(mut self, width: f32) -> Self {
        self.width = Some(width);
        self
    }
}

impl<Num: egui::emath::Numeric> egui::Widget for NumericDrag<'_, Num> {
    fn ui(self, ui: &mut egui::Ui) -> Response {
        let tokens = Tokens::active(ui.ctx());
        let height = crate::widgets::control::h(ui.ctx());
        let base = self.value.to_f64();
        let mut dv = egui::DragValue::new(self.value);
        if let Some((lo, hi)) = self.range {
            dv = dv.range(lo..=hi);
        }
        if let Some(speed) = self.speed {
            dv = dv.speed(speed);
        }
        if let Some(suffix) = self.suffix {
            dv = dv.suffix(suffix);
        }
        if let Some(n) = self.fixed_decimals {
            dv = dv.fixed_decimals(n);
        }
        let pad_x = tokens.px(6.0).round();
        if let Some(width) = self.width {
            // 扣掉 Frame 左右内边距与取整余量，保证总宽不超出槽位。
            let inner_w = (width - 2.0 * pad_x - 4.0).max(1.0);
            dv = dv.min_size(egui::vec2(inner_w, height));
        }
        dv = dv
            .custom_parser(move |s| {
                crate::widgets::numeric_input::decimal_parser_with_base(s, base)
            })
            .update_while_editing(false);
        let frame = egui::Frame::new()
            .fill(tokens.palette.surface_2)
            .corner_radius(tokens.px(8.0))
            .inner_margin(egui::Margin::symmetric(pad_x as i8, 0));
        let inner = frame.show(ui, |ui| {
            ui.set_max_height(height);
            ui.spacing_mut().interact_size.y = height;
            crate::widgets::numeric_input::apply_frameless_drag_visuals(ui);
            ui.visuals_mut().override_text_color = Some(tokens.palette.text);
            ui.add(dv)
        });
        let resp = inner.inner;
        if resp.has_focus() {
            ui.painter().rect_stroke(
                inner.response.rect,
                tokens.px(8.0),
                Stroke::new(tokens.px(1.0), tokens.palette.accent_border),
                StrokeKind::Inside,
            );
        }
        resp
    }
}

#[cfg(test)]
mod tests {
    use egui_kittest::kittest::Queryable;

    use super::*;

    #[test]
    fn combo_popup_has_single_background_and_theme_border() {
        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_context_setup(crate::theme::apply_to_ctx)
            .with_size(egui::vec2(260.0, 180.0))
            .build_ui_state(
                |ui, selected: &mut usize| {
                    ui.spacing_mut().item_spacing.y = 4.0;
                    let label = ["选项 A", "选项 B"][*selected];
                    combo_box(ui, "combo_popup_test", label, 160.0, |ui| {
                        for (index, text) in ["选项 A", "选项 B"].iter().enumerate() {
                            if combo_item(ui, *selected == index, *text).clicked() {
                                *selected = index;
                            }
                        }
                    });
                },
                0usize,
            );
        h.step();
        h.step();
        h.get_by_role_and_label(egui::Role::ComboBox, "选项 A")
            .click();
        h.step();
        h.step();
        let item = h
            .query_by_role_and_label(egui::Role::Button, "选项 B")
            .expect("下拉弹窗应展开选项");
        let popup_rect = item.rect();

        let expected_fill = crate::theme::app_bg();
        let expected_stroke = h.ctx.global_style().visuals.window_stroke;
        // 主题阴影会把背景+描边包进 `Shape::Vec`，递归平铺后再统计。
        fn visit_rects(
            shape: &egui::Shape,
            out: &mut Vec<(egui::Rect, egui::Color32, egui::Stroke)>,
        ) {
            match shape {
                egui::Shape::Rect(r) => out.push((r.rect, r.fill, r.stroke)),
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        visit_rects(shape, out);
                    }
                }
                _ => {}
            }
        }
        let mut rects = Vec::new();
        for clipped in &h.output().shapes {
            visit_rects(&clipped.shape, &mut rects);
        }
        let mut popup_backgrounds = 0usize;
        let mut theme_strokes = 0usize;
        for (rect, fill, stroke) in &rects {
            let overlaps = rect.intersects(popup_rect.expand(4.0));
            if overlaps && *fill == expected_fill {
                popup_backgrounds += 1;
                if *stroke == expected_stroke {
                    theme_strokes += 1;
                }
            }
        }
        assert_eq!(
            popup_backgrounds, 1,
            "弹窗应只有一层主题背景，实际 {popup_backgrounds} 层"
        );
        assert_eq!(
            theme_strokes, 1,
            "弹窗应有且仅有一圈主题描边，实际 {theme_strokes} 个"
        );
    }

    /// 下拉弹窗行文字左内边距 = 菜单行内边距（左=上=下对称），不再贴弹窗左缘。
    #[test]
    fn combo_popup_item_text_uses_menu_symmetric_pad() {
        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_context_setup(crate::theme::apply_to_ctx)
            .with_size(egui::vec2(260.0, 180.0))
            .build_ui_state(
                |ui, selected: &mut usize| {
                    let label = ["选项 A", "选项 B"][*selected];
                    combo_box(ui, "combo_pad_test", label, 160.0, |ui| {
                        for (index, text) in ["选项 A", "选项 B"].iter().enumerate() {
                            if combo_item(ui, *selected == index, *text).clicked() {
                                *selected = index;
                            }
                        }
                    });
                },
                0usize,
            );
        h.step();
        h.step();
        h.get_by_role_and_label(egui::Role::ComboBox, "选项 A")
            .click();
        h.step();
        h.step();
        let item_rect = h
            .query_by_role_and_label(egui::Role::Button, "选项 B")
            .expect("下拉弹窗应展开选项")
            .rect();
        let expected_pad = crate::widgets::menu::item_pad(&h.ctx, item_rect.height());
        assert!(expected_pad >= 6.0, "弹窗行文字内边距应至少 6px");
        let text_pos = h
            .output()
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                egui::Shape::Text(t)
                    if t.galley.text() == "选项 B"
                        && t.pos.y >= item_rect.top()
                        && t.pos.y <= item_rect.bottom() =>
                {
                    Some(t.pos)
                }
                _ => None,
            })
            .expect("应绘制选项 B 文本");
        assert!(
            (text_pos.x - item_rect.left() - expected_pad).abs() < 0.2,
            "选项文字左边距应为 {expected_pad}（与上下对称），实际 {}",
            text_pos.x - item_rect.left()
        );
    }

    #[test]
    fn combo_text_not_clipped() {
        let labels = ["短选项", "这是一个很长的选项标签用于检查宽度", "中选项"];
        let options: Vec<(usize, String)> = labels
            .iter()
            .enumerate()
            .map(|(i, label)| (i, (*label).to_owned()))
            .collect();
        let label_refs = labels.to_vec();
        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(egui::vec2(600.0, 120.0))
            .build_ui_state(
                move |ui, selected: &mut usize| {
                    let width = crate::ui_kit::controls::combo_natural_width(
                        ui.ctx(),
                        &Tokens::active(ui.ctx()),
                        label_refs.iter().copied(),
                        ui.available_width(),
                    );
                    combo_select(ui, "compat_combo_width", selected, width, &options);
                },
                1usize,
            );
        h.step();
        h.step();
        let combo_rect = h
            .get_by_role_and_label(egui::Role::ComboBox, labels[1])
            .rect();
        let text = h
            .output()
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                egui::Shape::Text(t) if t.galley.text() == labels[1] => {
                    Some((t.pos.x, t.galley.size().x))
                }
                _ => None,
            })
            .unwrap_or_else(|| {
                let texts: Vec<String> = h
                    .output()
                    .shapes
                    .iter()
                    .filter_map(|c| match &c.shape {
                        egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                        _ => None,
                    })
                    .collect();
                panic!("兼容层下拉完整文本未绘制（可能被截断）：{texts:?}")
            });
        let tokens = Tokens::active(&h.ctx);
        let right_limit = combo_rect.max.x - tokens.px(25.0) + 0.5;
        assert!(
            text.0 + text.1 <= right_limit,
            "兼容层下拉文字超出文字区：right={} limit={right_limit} combo={combo_rect:?}",
            text.0 + text.1
        );
    }

    #[test]
    fn stepper_keeps_row_cursor_after_itself() {
        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(egui::vec2(360.0, 60.0))
            .build_ui(|ui| {
                let tokens = Tokens::active(ui.ctx());
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = tokens.px(10.0);
                    let mut value = 4;
                    let field = stepper(&mut value).range(1..=32).width(86.0).show(ui);
                    let slash = crate::ui_kit::typography::text_colored(
                        ui,
                        &tokens,
                        crate::ui_kit::typography::TypeStyle::H1,
                        tokens.palette.text_2,
                        "/",
                    );
                    assert!(
                        slash.rect.min.x >= field.rect.max.x + tokens.px(10.0) - 0.5,
                        "步进框后的控件被压回框内：field={:?} slash={:?}",
                        field.rect,
                        slash.rect
                    );
                });
            });
        h.run();
    }

    const DEFAULT_WIDTH: f32 = 200.0;

    #[test]
    fn selected_label_found() {
        let opts = vec![(1u8, "a".to_owned()), (2, "b".to_owned())];
        assert_eq!(super::selected_label(&opts, &2), Some("b"));
    }

    #[test]
    fn selected_label_missing_returns_none() {
        let opts = vec![(1u8, "a".to_owned())];
        assert_eq!(super::selected_label(&opts, &9), None);
    }

    #[test]
    fn selected_label_empty_options() {
        let opts: Vec<(u8, String)> = vec![];
        assert_eq!(super::selected_label(&opts, &1), None);
    }

    #[test]
    fn default_width_is_200() {
        assert_eq!(DEFAULT_WIDTH, 200.0);
    }

    /// 回归测试：含滚动条的 combo popup 不得出现半截行。
    ///
    /// 背景：ComboBox popup 内容包在 `ScrollArea` 里，默认 `max_height = spacing.combo_height = 200`。
    /// popup 是挂在 ctx 根上的独立 `Area`，行距取全局 style（默认 `item_spacing.y = 3.0`，
    /// 步长 24+3 = 27），200 = 7×27+11，viewport 底部会把第 8 行切出 11px 高的半截行
    /// （视觉上“最后一项特别窄”；`menu_item_button` 跟随剩余高度把它压成 h=11，
    /// 所以几何上它恰好顶着 clip 底、必须用行高断言才能抓住）。
    /// popup 按整行取高（7×步长）后 viewport 底部恰好顶着下一行上沿，无半截行。
    /// 10 个长文本选项保证内容超出 viewport（必出滚动条）。断言：
    /// a. 所有行宽度两两相等（容差 1px）；
    /// b. 没有任何一行横跨 clip 底边（`bottom ≤ clip_b+0.5` 或 `top ≥ clip_b-0.5`）；
    /// c. 每一行都是完整行高（容差 1px）——半截行的真正信号。
    #[test]
    fn popup_rows_have_no_half_clipped_row() {
        use std::cell::RefCell;
        use std::rc::Rc;

        struct RowGeo {
            w: f32,
            h: f32,
            top: f32,
            bottom: f32,
            clip_b: f32,
        }

        type RowRuns = Rc<RefCell<Vec<(usize, Vec<RowGeo>)>>>;

        let ctx = egui::Context::default();
        ctx.add_font(egui_material_icons::font_insert());
        // `add_font` 下一 pass 才生效，先空跑两帧让字体度量稳定（行宽断言容差 1px）。
        for _ in 0..2 {
            let mut out = ctx.run_ui(egui::RawInput::default(), |_| {});
            out.textures_delta.clear();
        }

        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0));
        // （测试帧，popup 内容闭包记录的各行几何）：闭包只在打开帧运行，以此映射回测试帧。
        let runs: RowRuns = Rc::new(RefCell::new(Vec::new()));
        // `resp.inner.is_some()` 为真的测试帧（popup 打开，已验证可靠）。
        let opened: Rc<RefCell<Vec<usize>>> = Rc::new(RefCell::new(Vec::new()));
        let btn_center: Rc<RefCell<egui::Pos2>> = Rc::new(RefCell::new(egui::pos2(0.0, 0.0)));

        // frame 0 实测按钮位置；frame 1 hover；frame 2 按下；frame 3 松开（click 完成弹出）；
        // frame 4/5 保持 hover 让 popup 稳定。
        for frame in 0..6usize {
            let frame_now = frame;
            let mut raw = egui::RawInput {
                screen_rect: Some(screen),
                focused: true,
                ..Default::default()
            };
            let pos = *btn_center.borrow();
            match frame_now {
                1 | 4 | 5 => {
                    raw.events.push(egui::Event::PointerMoved(pos));
                }
                2 => {
                    raw.events.push(egui::Event::PointerMoved(pos));
                    raw.events.push(egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::default(),
                    });
                }
                3 => {
                    raw.events.push(egui::Event::PointerMoved(pos));
                    raw.events.push(egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers: egui::Modifiers::default(),
                    });
                }
                _ => {}
            }
            let runs_c = runs.clone();
            let opened_c = opened.clone();
            let btn_c = btn_center.clone();
            let mut out = ctx.run_ui(raw, |ui| {
                // 定点 Area：按钮位置逐帧稳定，click 坐标可用第 0 帧实测值。
                egui::Area::new(egui::Id::unique("combo_half_row_reg"))
                    .fixed_pos(egui::pos2(60.0, 80.0))
                    .show(ui.ctx(), |ui| {
                        // 与设置页一致的行距：复现默认 200px 高度切出半截行的条件。
                        ui.spacing_mut().item_spacing.y = 4.0;
                        let resp = super::combo_box(
                            ui,
                            "combo_half_row_reg",
                            "sel",
                            DEFAULT_WIDTH,
                            |ui| {
                                let mut rows = Vec::new();
                                for i in 0..10 {
                                    let clip_b = ui.clip_rect().max.y;
                                    let r = super::combo_item(
                                        ui,
                                        i == 0,
                                        format!("很长很长很长的选项文本 option {i} tail tail"),
                                    );
                                    rows.push(RowGeo {
                                        w: r.rect.width(),
                                        h: r.rect.height(),
                                        top: r.rect.min.y,
                                        bottom: r.rect.max.y,
                                        clip_b,
                                    });
                                }
                                runs_c.borrow_mut().push((frame_now, rows));
                            },
                        );
                        if resp.inner.is_some() {
                            opened_c.borrow_mut().push(frame_now);
                        }
                        *btn_c.borrow_mut() = resp.response.rect.center();
                    });
            });
            out.textures_delta.clear();
        }

        assert!(!opened.borrow().is_empty(), "popup 未打开，回归测试失败");
        let all_runs = runs.borrow();
        assert!(!all_runs.is_empty(), "popup 内容闭包未运行，回归测试失败");
        let tokens = Tokens::active(&ctx);
        let expected_h = crate::widgets::control::h(&ctx) + tokens.px(4.0);
        for (frame_now, rows) in all_runs.iter() {
            assert_eq!(rows.len(), 10, "第 {frame_now} 帧 popup 行数异常");
            // a. 所有行宽度两两相等（容差 1px）。
            let mut min_w = f32::MAX;
            let mut max_w = f32::MIN;
            for r in rows.iter() {
                if r.w < min_w {
                    min_w = r.w;
                }
                if r.w > max_w {
                    max_w = r.w;
                }
            }
            assert!(
                max_w - min_w <= 1.0,
                "第 {frame_now} 帧各行宽度不一致：min={min_w:.1} max={max_w:.1}"
            );
            // b. 没有任何一行横跨 clip 底边（要么完全在内，要么完全在下）。
            for (i, r) in rows.iter().enumerate() {
                let inside = r.bottom <= r.clip_b + 0.5;
                let below = r.top >= r.clip_b - 0.5;
                assert!(
                    inside || below,
                    "第 {frame_now} 帧第 {i} 行是半截行：top={:.1} bottom={:.1} clip_b={:.1}",
                    r.top,
                    r.bottom,
                    r.clip_b
                );
            }
            // c. 每一行都是完整行高（容差 1px）：半截行会被压成剩余高度，
            // 几何上顶着 clip 底而不横跨它，只有行高能抓住。
            for (i, r) in rows.iter().enumerate() {
                assert!(
                    (r.h - expected_h).abs() <= 1.0,
                    "第 {frame_now} 帧第 {i} 行高异常（半截行）：h={:.1} expected={expected_h:.1}",
                    r.h
                );
            }
        }
    }
}
