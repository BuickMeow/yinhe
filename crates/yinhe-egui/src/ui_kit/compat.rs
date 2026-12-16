//! 旧控件 API 的 UI Kit 兼容层：让设置分类与右栏面板保留既有调用形态，
//! 实际视觉与交互统一落到 UI Kit Tokens / controls。

use std::ops::RangeInclusive;

use eframe::egui::{self, Color32, CursorIcon, Response, Sense, Stroke, StrokeKind, WidgetInfo};
use egui_material_icons::icons::{ICON_ADD, ICON_EXPAND_MORE, ICON_REMOVE};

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

pub(crate) fn flat_button_filled(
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
    let (rect, resp) = ui.allocate_exact_size(
        egui::vec2(ui.available_width().max(1.0), tokens.px(28.0)),
        Sense::click(),
    );
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    resp.widget_info(|| WidgetInfo::selected(egui::Role::Button, true, selected, label.clone()));
    if ui.is_rect_visible(rect) {
        let bg = if selected {
            tokens.palette.accent_soft
        } else if resp.hovered() {
            tokens.palette.surface_hover
        } else {
            Color32::TRANSPARENT
        };
        if bg != Color32::TRANSPARENT {
            ui.painter().rect_filled(rect, tokens.px(6.0), bg);
        }
        let color = if selected {
            tokens.palette.accent
        } else {
            tokens.palette.text
        };
        let _ = typography::paint_line(
            ui.painter(),
            &tokens,
            TypeStyle::Body,
            color,
            &label,
            rect,
            false,
        );
    }
    resp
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
    let h = tokens.px(32.0);
    let radius = tokens.px(8.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, h), Sense::hover());
    let resp = ui.interact(rect, ui.scope_id().with(id), Sense::click());
    resp.widget_info(|| WidgetInfo::labeled(egui::Role::ComboBox, ui.is_enabled(), label.clone()));
    if ui.is_rect_visible(rect) {
        let bg = if !ui.is_enabled() {
            tokens.palette.surface_2
        } else if resp.is_pointer_button_down_on() {
            tokens.palette.surface_3
        } else if resp.hovered() {
            tokens.palette.surface_hover
        } else {
            tokens.palette.surface_2
        };
        ui.painter().rect_filled(rect, radius, bg);
        let text_w = (rect.width() - tokens.px(36.0)).max(1.0);
        let galley = typography::layout_truncated(
            ui.painter(),
            &tokens,
            TypeStyle::Body,
            tokens.palette.text,
            &label,
            text_w,
        );
        ui.painter().galley(
            egui::pos2(
                rect.min.x + tokens.px(11.0),
                rect.center().y - galley.size().y * 0.5,
            ),
            galley,
            tokens.palette.text,
        );
        ui.painter().text(
            egui::pos2(rect.max.x - tokens.px(14.0), rect.center().y),
            egui::Align2::CENTER_CENTER,
            ICON_EXPAND_MORE.codepoint,
            egui::FontId::new(tokens.px(18.0), ICON_EXPAND_MORE.font_family()),
            tokens.palette.text_3,
        );
        if resp.has_focus() {
            ui.painter().rect_stroke(
                rect,
                radius,
                Stroke::new(tokens.px(1.0), tokens.palette.accent_border),
                StrokeKind::Inside,
            );
        }
    }
    let popup = egui::Popup::from_toggle_button_response(&resp)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClick)
        .width(width)
        .show(|ui| {
            let frame = egui::Frame::new()
                .fill(tokens.palette.surface)
                .stroke(Stroke::new(tokens.px(1.0), tokens.palette.border_strong))
                .corner_radius(radius)
                .inner_margin(egui::Margin::same(tokens.px(4.0).round() as i8));
            frame.show(ui, |ui| {
                ui.set_min_width((width - tokens.px(8.0)).max(1.0));
                ui.spacing_mut().item_spacing.y = tokens.px(2.0);
                add_contents(ui);
            });
        });
    egui::InnerResponse::new(popup.map(|_| ()), resp)
}

pub(crate) fn combo_select<T: PartialEq + Clone>(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash + std::fmt::Debug,
    selected: &mut T,
    width: f32,
    options: &[(T, String)],
) -> bool {
    let display = options
        .iter()
        .find(|(v, _)| v == selected)
        .map(|(_, s)| s.clone())
        .unwrap_or_default();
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
        let h = tokens.px(32.0);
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
            let bg = if enabled {
                tokens.palette.surface_2
            } else {
                yinhe_theme::egui_colors::mix(tokens.palette.surface_2, tokens.palette.bg, 0.35)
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
            let mut mid_ui = ui.new_child(egui::UiBuilder::new().max_rect(mid_rect).layout(
                egui::Layout::centered_and_justified(egui::Direction::TopDown),
            ));
            mid_ui.visuals_mut().override_text_color = Some(if enabled {
                tokens.palette.text
            } else {
                tokens.color(ColorRole::Disabled)
            });
            mid_ui.spacing_mut().interact_size.y = h;
            let mut dv = egui::DragValue::new(self.value).speed(self.step);
            if let Some((lo, hi)) = self.range {
                dv = dv.range(lo..=hi);
            }
            if let Some(suffix) = &self.suffix {
                dv = dv.suffix(suffix.clone());
            }
            if let Some(decimals) = self.decimals {
                dv = dv.fixed_decimals(decimals);
            }
            if mid_ui.add(dv).changed() {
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
    pub(crate) fn width(mut self, width: f32) -> Self {
        self.width = Some(width);
        self
    }
}

impl<Num: egui::emath::Numeric> egui::Widget for NumericDrag<'_, Num> {
    fn ui(self, ui: &mut egui::Ui) -> Response {
        let tokens = Tokens::active(ui.ctx());
        let height = tokens.px(32.0);
        let width = self.width.map(|w| w * tokens.factor);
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
        let frame = egui::Frame::new()
            .fill(tokens.palette.surface_2)
            .corner_radius(tokens.px(8.0))
            .inner_margin(egui::Margin::symmetric(tokens.px(6.0).round() as i8, 0));
        let inner = frame.show(ui, |ui| {
            ui.set_max_height(height);
            if let Some(w) = width {
                let inner_w = (w - tokens.px(12.0)).max(1.0);
                ui.set_min_width(inner_w);
                ui.set_max_width(inner_w);
            }
            ui.spacing_mut().interact_size.y = height;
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
