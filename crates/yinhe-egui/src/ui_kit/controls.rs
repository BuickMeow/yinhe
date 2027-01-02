//! Yinhe UI Kit 标准控件。
//!
//! 优先复用 egui 的输入/焦点/键盘语义，只接管视觉绘制以对齐 CSS 设计稿。

use std::ops::RangeInclusive;

use eframe::egui::{self, Color32, CursorIcon, Response, Sense, Stroke, StrokeKind, WidgetInfo};
use egui_material_icons::MaterialIcon;

use super::tokens::{ColorRole, Tokens};
use super::typography::{self, TypeStyle};

fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    yinhe_theme::egui_colors::mix(a, b, t)
}

fn focus_ring(painter: &egui::Painter, rect: egui::Rect, radius: f32, tokens: &Tokens) {
    painter.rect_stroke(
        rect.expand(2.5),
        radius + 2.5,
        Stroke::new(1.5, tokens.palette.accent_border),
        StrokeKind::Inside,
    );
}

fn paint_icon(
    painter: &egui::Painter,
    tokens: &Tokens,
    icon: MaterialIcon,
    color: Color32,
    center: egui::Pos2,
    size: f32,
) {
    painter.text(
        center,
        egui::Align2::CENTER_CENTER,
        icon.codepoint,
        egui::FontId::new(tokens.px(size), icon.font_family()),
        color,
    );
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ButtonKind {
    Primary,
    Secondary,
    Ghost,
    Danger,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ButtonSize {
    Normal,
    Small,
}

pub(crate) fn button(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    label: &str,
    kind: ButtonKind,
    enabled: bool,
) -> Response {
    button_ex(ui, tokens, label, kind, ButtonSize::Normal, None, enabled)
}

/// 普通按钮在给定标签与可选固定宽度下的实际占用宽度。
/// 模态底栏用它提前计算换行行数，保证按钮区高度在正文排版前确定。
pub(crate) fn normal_button_width(
    ui: &egui::Ui,
    tokens: &Tokens,
    label: &str,
    width: Option<f32>,
) -> f32 {
    if let Some(w) = width {
        return w * tokens.factor;
    }
    let galley = typography::layout_no_wrap(
        ui.painter(),
        tokens,
        TypeStyle::Button,
        tokens.palette.text,
        label,
    );
    (galley.size().x + tokens.px(14.0) * 2.0).max(tokens.px(76.0))
}

pub(crate) fn button_ex(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    label: &str,
    kind: ButtonKind,
    size: ButtonSize,
    width: Option<f32>,
    enabled: bool,
) -> Response {
    let (style, pad_x, min_width, radius) = match size {
        ButtonSize::Normal => (TypeStyle::Button, 14.0, 76.0, 8.0),
        ButtonSize::Small => (TypeStyle::SmallButton, 10.0, 0.0, 7.0),
    };
    let color = match kind {
        ButtonKind::Primary => tokens.palette.on_accent,
        ButtonKind::Danger => tokens.palette.on_danger,
        ButtonKind::Secondary => tokens.palette.text,
        ButtonKind::Ghost => tokens.palette.text_2,
    };
    let galley = typography::layout_no_wrap(ui.painter(), tokens, style, color, label);
    let h = crate::ui_kit::control::h(ui.ctx());
    let w = width
        .map(|w| w * tokens.factor)
        .unwrap_or_else(|| (galley.size().x + tokens.px(pad_x) * 2.0).max(tokens.px(min_width)));
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, mut resp) = ui.allocate_exact_size(egui::vec2(w, h), sense);
    if enabled {
        resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    }
    resp.widget_info(|| WidgetInfo::labeled(egui::Role::Button, enabled, label.to_owned()));

    if ui.is_rect_visible(rect) {
        let hovered = enabled && resp.hovered();
        let pressed = enabled && resp.is_pointer_button_down_on();
        let hover_t = if enabled {
            crate::ui_kit::animation::animate_f32(
                ui.ctx(),
                resp.id.with("hover_anim"),
                if hovered && !pressed { 1.0 } else { 0.0 },
                crate::ui_kit::animation::duration::HOVER,
                true,
            )
        } else {
            0.0
        };
        let (bg, fg) = if !enabled {
            match kind {
                ButtonKind::Primary | ButtonKind::Secondary | ButtonKind::Danger => {
                    (tokens.palette.surface_2, tokens.color(ColorRole::Disabled))
                }
                ButtonKind::Ghost => (Color32::TRANSPARENT, tokens.color(ColorRole::Disabled)),
            }
        } else {
            let lerp = crate::ui_kit::animation::lerp_color;
            match kind {
                ButtonKind::Primary => {
                    let bg = if pressed {
                        tokens.palette.accent_strong
                    } else {
                        lerp(tokens.palette.accent, tokens.palette.accent_hover, hover_t)
                    };
                    (bg, tokens.palette.on_accent)
                }
                ButtonKind::Secondary => {
                    let bg = if pressed {
                        tokens.palette.surface_3
                    } else {
                        lerp(
                            tokens.palette.surface_2,
                            tokens.palette.surface_hover,
                            hover_t,
                        )
                    };
                    (bg, tokens.palette.text)
                }
                ButtonKind::Ghost => {
                    let bg = if pressed {
                        tokens.palette.surface_3
                    } else {
                        lerp(Color32::TRANSPARENT, tokens.palette.surface_hover, hover_t)
                    };
                    let fg = lerp(tokens.palette.text_2, tokens.palette.text, hover_t);
                    (bg, fg)
                }
                ButtonKind::Danger => {
                    let bg = if pressed {
                        mix(tokens.palette.danger_hover, tokens.palette.on_danger, 0.12)
                    } else {
                        lerp(tokens.palette.danger, tokens.palette.danger_hover, hover_t)
                    };
                    (bg, tokens.palette.on_danger)
                }
            }
        };
        let r = tokens.px(radius);
        if bg != Color32::TRANSPARENT {
            ui.painter().rect_filled(rect, r, bg);
        }
        if resp.has_focus() && enabled {
            focus_ring(ui.painter(), rect, r, tokens);
        }
        let galley = typography::layout_no_wrap(ui.painter(), tokens, style, fg, label);
        let pos = egui::pos2(
            rect.center().x - galley.size().x * 0.5,
            rect.center().y - galley.size().y * 0.5,
        );
        ui.painter().galley(pos, galley, fg);
    }
    resp
}

pub(crate) fn icon_button(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    icon: MaterialIcon,
    name: &str,
    selected: bool,
    enabled: bool,
) -> Response {
    icon_button_sized(ui, tokens, icon, name, selected, enabled, 32.0)
}

pub(crate) fn icon_button_sized(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    icon: MaterialIcon,
    name: &str,
    selected: bool,
    enabled: bool,
    size_css: f32,
) -> Response {
    let size = tokens.px(size_css);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, mut resp) = ui.allocate_exact_size(egui::vec2(size, size), sense);
    if enabled {
        resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    }
    resp.widget_info(|| {
        WidgetInfo::selected(egui::Role::Button, enabled, selected, name.to_owned())
    });
    if ui.is_rect_visible(rect) {
        let radius = tokens.px(8.0);
        let hover_t = if enabled && !selected {
            crate::ui_kit::animation::animate_f32(
                ui.ctx(),
                resp.id.with("hover_anim"),
                if resp.hovered() && !resp.is_pointer_button_down_on() {
                    1.0
                } else {
                    0.0
                },
                crate::ui_kit::animation::duration::HOVER,
                true,
            )
        } else {
            0.0
        };
        let bg = if !enabled {
            Color32::TRANSPARENT
        } else if selected {
            tokens.palette.accent_soft
        } else if resp.is_pointer_button_down_on() {
            tokens.palette.surface_3
        } else {
            crate::ui_kit::animation::lerp_color(
                Color32::TRANSPARENT,
                tokens.palette.surface_hover,
                hover_t,
            )
        };
        if bg != Color32::TRANSPARENT {
            ui.painter().rect_filled(rect, radius, bg);
        }
        let color = if !enabled {
            tokens.color(ColorRole::Disabled)
        } else if selected {
            tokens.palette.accent_text
        } else if resp.hovered() {
            tokens.palette.text_2
        } else {
            tokens.palette.text_3
        };
        paint_icon(
            ui.painter(),
            tokens,
            icon,
            color,
            rect.center(),
            size_css * 0.56,
        );
        if resp.has_focus() && enabled {
            focus_ring(ui.painter(), rect, radius, tokens);
        }
    }
    resp
}

/// 单行文本输入框：CSS `.input`（独立输入底色、圆角 8、聚焦环）。
pub(crate) fn text_field(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    text: &mut String,
    width: f32,
    hint: &str,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    enabled: bool,
) -> Response {
    text_field_impl(
        ui, tokens, text, width, hint, None, id_salt, false, false, None, enabled,
    )
}

/// 输入框尾部快捷键提示：显示在控件内部右侧，并占用输入区空间。
#[derive(Clone, Copy, Debug)]
pub(crate) struct InputShortcut<'a> {
    pub label: &'a str,
    pub key: egui::Key,
}

/// 带搜索图标的输入框（设置侧栏搜索样式）。
pub(crate) fn search_field(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    text: &mut String,
    width: f32,
    hint: &str,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    enabled: bool,
) -> Response {
    text_field_impl(
        ui,
        tokens,
        text,
        width,
        hint,
        Some(egui_material_icons::icons::ICON_SEARCH),
        id_salt,
        true,
        false,
        None,
        enabled,
    )
}

/// 带尾部快捷键的搜索输入框：快捷键与文字共享控件真实垂直中心，
/// 输入区右侧为快捷键预留空间，按下主修饰键 + 快捷键时聚焦输入框。
#[allow(clippy::too_many_arguments)]
pub(crate) fn search_field_with_shortcut(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    text: &mut String,
    width: f32,
    hint: &str,
    shortcut: InputShortcut<'_>,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    enabled: bool,
) -> Response {
    text_field_impl(
        ui,
        tokens,
        text,
        width,
        hint,
        Some(egui_material_icons::icons::ICON_SEARCH),
        id_salt,
        true,
        false,
        Some(shortcut),
        enabled,
    )
}

/// 多行文本输入框：独立输入底色、圆角 8，复用 TextEdit 多行编辑。
#[allow(clippy::too_many_arguments)]
pub(crate) fn text_area(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    text: &mut String,
    width: f32,
    height: f32,
    hint: &str,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    enabled: bool,
) -> Response {
    // 槽位可能比固定设计宽度窄（窄窗/缩放/长文案列），控件宽度不得超过当前可用区，
    // 否则右对齐槽位里的文本域会越出 SlotCells 并压到标签列。
    let w = (width * tokens.factor).min(ui.available_width().max(1.0));
    let h = height * tokens.factor;
    let radius = tokens.px(8.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(w, h), Sense::hover());
    let te_id = ui.scope_id().with(&id_salt);
    let focused = enabled && ui.memory(|m| m.has_focus(te_id));
    if ui.is_rect_visible(rect) {
        if focused {
            ui.painter().rect_filled(
                rect.expand(tokens.px(4.0)),
                radius + tokens.px(4.0),
                tokens.palette.accent_soft,
            );
        }
        let fill = if !enabled {
            mix(tokens.palette.input, tokens.palette.bg, 0.35)
        } else {
            tokens.palette.input
        };
        ui.painter().rect_filled(rect, radius, fill);
        if focused {
            ui.painter().rect_stroke(
                rect,
                radius,
                Stroke::new(1.0, tokens.palette.accent_border),
                StrokeKind::Inside,
            );
        }
    }
    let pad_x = tokens.px(9.0);
    let pad_y = tokens.px(5.0);
    let inner = rect.shrink2(egui::vec2(pad_x, pad_y));
    if text.is_empty() && !hint.is_empty() {
        let _ = typography::paint_line(
            ui.painter(),
            tokens,
            TypeStyle::Micro,
            tokens.color(ColorRole::Disabled),
            hint,
            egui::Rect::from_min_size(inner.min, egui::vec2(inner.width(), tokens.px(18.0))),
            false,
        );
    }
    let mut te = egui::TextEdit::multiline(text)
        .frame(egui::Frame::NONE)
        .desired_width(inner.width().max(1.0))
        // 高度完全由调用方传入的 `height` 决定（尺寸需求描述），
        // 不让 TextEdit 的默认 4 行下限反过来撑大父级槽位。
        .desired_rows(1)
        .text_color(if enabled {
            tokens.palette.text
        } else {
            tokens.color(ColorRole::Disabled)
        })
        .id(te_id);
    if !enabled {
        te = te.interactive(false);
    }
    let prev_override = ui.visuals().override_text_color;
    ui.visuals_mut().override_text_color = Some(if enabled {
        tokens.palette.text
    } else {
        tokens.color(ColorRole::Disabled)
    });
    let resp = ui.put(inner, te);
    ui.visuals_mut().override_text_color = prev_override;
    let accessible_name = if hint.is_empty() {
        "多行文本输入"
    } else {
        hint
    };
    resp.widget_info(|| {
        WidgetInfo::labeled(egui::Role::TextInput, enabled, accessible_name.to_owned())
    });
    resp
}

/// 密码输入框：与 text_field 同外观，使用 egui TextEdit 遮蔽输入。
pub(crate) fn password_field(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    text: &mut String,
    width: f32,
    hint: &str,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    enabled: bool,
) -> Response {
    text_field_impl(
        ui, tokens, text, width, hint, None, id_salt, false, true, None, enabled,
    )
}

#[allow(clippy::too_many_arguments)]
fn text_field_impl(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    text: &mut String,
    width: f32,
    hint: &str,
    leading_icon: Option<MaterialIcon>,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    compact_text: bool,
    password: bool,
    trailing_shortcut: Option<InputShortcut<'_>>,
    enabled: bool,
) -> Response {
    let h = crate::ui_kit::control::h(ui.ctx());
    let radius = tokens.px(8.0);
    let pad_x = tokens.px(if compact_text { 10.0 } else { 11.0 });
    let text_h = tokens.px(18.0);
    // 与 text_area 相同：固定设计宽度在槽位内被可用宽度收口，避免越界。
    let w = (width * tokens.factor).min(ui.available_width().max(1.0));
    let (rect, _) = ui.allocate_exact_size(egui::vec2(w, h), Sense::hover());
    let te_id = ui.scope_id().with(&id_salt);
    let focused = enabled && ui.memory(|m| m.has_focus(te_id));
    let hovered = enabled && ui.rect_contains_pointer(rect);

    let ring = ui.is_rect_visible(rect);
    if ring {
        if focused {
            ui.painter().rect_filled(
                rect.expand(tokens.px(3.0)),
                radius + tokens.px(3.0),
                tokens.palette.accent_soft,
            );
        }
        let fill = if !enabled {
            mix(tokens.palette.input, tokens.palette.bg, 0.35)
        } else if hovered {
            crate::theme::hover_color(tokens.palette.input)
        } else {
            tokens.palette.input
        };
        ui.painter().rect_filled(rect, radius, fill);
        if focused {
            ui.painter().rect_stroke(
                rect,
                radius,
                Stroke::new(1.0, tokens.palette.accent_border),
                StrokeKind::Inside,
            );
        }
    }

    let leading = leading_icon.map(|icon| {
        let color = if enabled {
            tokens.palette.text_3
        } else {
            tokens.color(ColorRole::Disabled)
        };
        paint_icon(
            ui.painter(),
            tokens,
            icon,
            color,
            egui::pos2(rect.min.x + tokens.px(18.5), rect.center().y),
            17.0,
        );
    });
    let left = rect.min.x
        + if leading.is_some() {
            tokens.px(32.0)
        } else {
            pad_x
        };
    // 尾部快捷键与输入框共享控件真实垂直中心；输入区右侧为它预留空间。
    let trailing = trailing_shortcut.map(|shortcut| {
        let color = if enabled {
            tokens.palette.text_3
        } else {
            tokens.color(ColorRole::Disabled)
        };
        let galley = typography::layout_no_wrap(
            ui.painter(),
            tokens,
            TypeStyle::Micro,
            color,
            shortcut.label,
        );
        let right = rect.max.x - pad_x;
        let shortcut_left = (right - galley.size().x).max(rect.min.x);
        (shortcut, galley, shortcut_left, color)
    });
    let right = trailing
        .as_ref()
        .map_or(rect.max.x - pad_x, |t| t.2 - tokens.px(8.0));
    let right = right.max(left + 1.0);
    let inner = egui::Rect::from_min_max(
        egui::pos2(left, rect.center().y - text_h * 0.5),
        egui::pos2(right, rect.center().y + text_h * 0.5),
    );
    if let Some((_, galley, shortcut_left, color)) = &trailing {
        ui.painter().galley(
            egui::pos2(*shortcut_left, rect.center().y - galley.size().y * 0.5),
            galley.clone(),
            *color,
        );
    }
    if text.is_empty() && !hint.is_empty() {
        let style = if compact_text {
            TypeStyle::Label
        } else {
            TypeStyle::Body
        };
        // 启用中的占位/混合范围是有效信息，用正文弱色而非禁用色；
        // 真正禁用时才降到 Disabled。
        let color = if enabled {
            tokens.palette.text_3
        } else {
            tokens.color(ColorRole::Disabled)
        };
        let galley = typography::layout_truncated(
            ui.painter(),
            tokens,
            style,
            color,
            hint,
            inner.width().max(1.0),
        );
        ui.painter().galley(
            egui::pos2(inner.min.x, inner.center().y - galley.size().y * 0.5),
            galley,
            color,
        );
    }
    let mut te = egui::TextEdit::singleline(text)
        .frame(egui::Frame::NONE)
        .align(egui::Align2::LEFT_CENTER)
        .password(password)
        .text_color(if enabled {
            tokens.palette.text
        } else {
            tokens.color(ColorRole::Disabled)
        })
        .id(te_id);
    if !enabled {
        te = te.interactive(false);
    }
    let prev_interact_y = ui.spacing().interact_size.y;
    ui.spacing_mut().interact_size.y = text_h;
    let prev_override = ui.visuals().override_text_color;
    ui.visuals_mut().override_text_color = Some(if enabled {
        tokens.palette.text
    } else {
        tokens.color(ColorRole::Disabled)
    });
    let resp = ui.put(inner, te);
    ui.visuals_mut().override_text_color = prev_override;
    ui.spacing_mut().interact_size.y = prev_interact_y;
    if enabled
        && let Some(shortcut) = trailing_shortcut
        && ui.input(|i| i.key_pressed(shortcut.key) && (i.modifiers.command || i.modifiers.ctrl))
    {
        ui.memory_mut(|m| m.request_focus(te_id));
    }
    if focused {
        ui.painter().rect_stroke(
            rect,
            radius,
            Stroke::new(1.0, tokens.palette.accent_border),
            StrokeKind::Inside,
        );
    }
    let accessible_name = if hint.is_empty() {
        "文本输入"
    } else {
        hint
    };
    resp.widget_info(|| {
        WidgetInfo::labeled(egui::Role::TextInput, enabled, accessible_name.to_owned())
    });
    resp
}

pub(crate) fn checkbox(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    checked: &mut bool,
    label: &str,
    enabled: bool,
) -> Response {
    checkbox_mixed(ui, tokens, checked, false, label, enabled)
}

pub(crate) fn checkbox_mixed(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    checked: &mut bool,
    mixed: bool,
    label: &str,
    enabled: bool,
) -> Response {
    let galley = typography::layout_no_wrap(
        ui.painter(),
        tokens,
        TypeStyle::Body,
        tokens.palette.text,
        label,
    );
    let side = tokens.px(16.0);
    let gap = tokens.px(8.0);
    let height = crate::ui_kit::control::h(ui.ctx());
    let width = side + gap + galley.size().x;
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
        WidgetInfo::selected(
            egui::Role::CheckBox,
            enabled,
            *checked || mixed,
            label.to_owned(),
        )
    });
    if resp.clicked() && enabled {
        *checked = !*checked;
        resp.mark_changed();
    }
    if ui.is_rect_visible(rect) {
        let box_rect = egui::Rect::from_min_size(
            egui::pos2(rect.min.x, rect.center().y - side * 0.5),
            egui::vec2(side, side),
        );
        let radius = tokens.px(4.0);
        let selected = *checked || mixed;
        let fill = if !enabled {
            mix(tokens.palette.surface_3, tokens.palette.bg, 0.4)
        } else if mixed {
            tokens.palette.accent_soft
        } else if selected {
            if resp.is_pointer_button_down_on() {
                tokens.palette.accent_strong
            } else if resp.hovered() {
                tokens.palette.accent_hover
            } else {
                tokens.palette.accent
            }
        } else if resp.hovered() {
            mix(tokens.palette.surface_3, tokens.palette.text, 0.06)
        } else {
            tokens.palette.surface_3
        };
        ui.painter().rect_filled(box_rect, radius, fill);
        if selected {
            let (icon, color) = if mixed {
                (
                    egui_material_icons::icons::ICON_REMOVE,
                    tokens.color(ColorRole::Accent),
                )
            } else {
                (
                    egui_material_icons::icons::ICON_CHECK,
                    tokens.palette.on_accent,
                )
            };
            paint_icon(ui.painter(), tokens, icon, color, box_rect.center(), 13.0);
        }
        let text_color = if enabled {
            tokens.palette.text
        } else {
            tokens.color(ColorRole::Disabled)
        };
        let galley =
            typography::layout_no_wrap(ui.painter(), tokens, TypeStyle::Body, text_color, label);
        let pos = egui::pos2(
            box_rect.max.x + gap,
            rect.center().y - galley.size().y * 0.5,
        );
        ui.painter().galley(pos, galley, text_color);
        if resp.has_focus() && enabled {
            focus_ring(ui.painter(), box_rect, radius, tokens);
        }
    }
    resp
}

/// 开关移动点的两个端点圆心与直径。
///
/// 端点圆心取胶囊两端半圆的圆心，thumb 在胶囊内上下、左右留白相同；
/// 不同控件高度（标准 24 / 紧凑 20）都按同一公式等距。
fn switch_thumb_geometry(track: egui::Rect, tokens: &Tokens) -> (f32, f32, f32) {
    let pad = tokens.px(3.0);
    let thumb_size = (track.height() - pad * 2.0).max(1.0);
    let left_center = track.min.x + track.height() * 0.5;
    let right_center = track.max.x - track.height() * 0.5;
    (left_center, right_center, thumb_size)
}

pub(crate) fn switch(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    checked: &mut bool,
    name: &str,
    enabled: bool,
) -> Response {
    let control_h = crate::ui_kit::control::h(ui.ctx());
    let size = egui::vec2(control_h + tokens.px(16.0), control_h);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, mut resp) = ui.allocate_exact_size(size, sense);
    if enabled {
        resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    }
    resp.widget_info(|| {
        WidgetInfo::selected(egui::Role::CheckBox, enabled, *checked, name.to_owned())
    });
    let mut toggled = false;
    if resp.clicked() && enabled {
        *checked = !*checked;
        resp.mark_changed();
        toggled = true;
    }
    if ui.is_rect_visible(rect) {
        // 复用旧开关的可打断动画：用户点击才播放，页面切值/列表复用 Id 时直接到位。
        let how_on =
            crate::ui_kit::switch_anim::animate_switch(ui.ctx(), resp.id, *checked, toggled);
        let radius = rect.height() * 0.5;
        let track = rect.shrink2(egui::vec2(tokens.px(1.0), tokens.px(1.0)));
        let track_radius = track.height() * 0.5;
        let lerp_color = |a: Color32, b: Color32, t: f32| {
            Color32::from_rgba_premultiplied(
                egui::lerp(a.r() as f32..=b.r() as f32, t).round() as u8,
                egui::lerp(a.g() as f32..=b.g() as f32, t).round() as u8,
                egui::lerp(a.b() as f32..=b.b() as f32, t).round() as u8,
                egui::lerp(a.a() as f32..=b.a() as f32, t).round() as u8,
            )
        };
        let off_fill = if resp.hovered() {
            tokens.palette.surface_hover
        } else {
            tokens.palette.surface_2
        };
        let on_fill = if resp.is_pointer_button_down_on() {
            tokens.palette.accent_strong
        } else if resp.hovered() {
            tokens.palette.accent_hover
        } else {
            tokens.palette.accent
        };
        let fill = if !enabled {
            mix(tokens.palette.surface_2, tokens.palette.bg, 0.4)
        } else {
            lerp_color(off_fill, on_fill, how_on)
        };
        let stroke = if !enabled {
            Stroke::new(1.0, tokens.color(ColorRole::Disabled))
        } else if *checked {
            Stroke::NONE
        } else {
            Stroke::new(1.0, tokens.palette.border_strong)
        };
        ui.painter()
            .rect_filled(rect, radius, tokens.palette.surface_3);
        ui.painter().rect_filled(track, track_radius, fill);
        if !stroke.is_empty() {
            ui.painter()
                .rect_stroke(rect, radius, stroke, StrokeKind::Inside);
        }
        let (left_center, right_center, thumb_size) = switch_thumb_geometry(track, tokens);
        let thumb_x = egui::lerp(left_center..=right_center, how_on);
        let thumb_center = egui::pos2(thumb_x, track.center().y);
        let thumb_color = if !enabled {
            tokens.color(ColorRole::Disabled)
        } else {
            egui::Color32::WHITE
        };
        ui.painter()
            .circle_filled(thumb_center, thumb_size * 0.5, thumb_color);
        if resp.has_focus() && enabled {
            focus_ring(ui.painter(), rect, radius, tokens);
        }
    }
    resp
}

pub(crate) fn segmented_control(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    options: &[&str],
    active: &mut usize,
    id_salt: &str,
    enabled: bool,
) -> bool {
    let mut selected = Some(*active);
    let changed = segmented_control_optional(ui, tokens, options, &mut selected, id_salt, enabled);
    if let Some(index) = selected {
        *active = index;
    }
    changed
}

/// 支持混合态（`active == None` 不显示选中段）的分段控件；点击后写入选中项。
pub(crate) fn segmented_control_optional(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    options: &[&str],
    active: &mut Option<usize>,
    id_salt: &str,
    enabled: bool,
) -> bool {
    if options.is_empty() {
        return false;
    }
    let h = crate::ui_kit::control::h(ui.ctx());
    let pad = tokens.px(2.0);
    let gap = tokens.px(2.0);
    let seg_h = (h - pad * 2.0).max(1.0);
    let widths: Vec<f32> = options
        .iter()
        .map(|label| {
            let galley = typography::layout_no_wrap(
                ui.painter(),
                tokens,
                TypeStyle::SmallButton,
                tokens.palette.text_2,
                label,
            );
            galley.size().x + tokens.px(24.0)
        })
        .collect();
    let total_w = widths.iter().sum::<f32>() + gap * (options.len() - 1) as f32 + pad * 2.0;
    let (outer, _) = ui.allocate_exact_size(egui::vec2(total_w, h), Sense::hover());
    let radius = tokens.px(8.0);
    ui.painter()
        .rect_filled(outer, radius, tokens.palette.surface_2);

    let mut clicked: Option<usize> = None;
    let mut rects = Vec::with_capacity(options.len());
    let mut responses = Vec::with_capacity(options.len());
    let mut x = outer.min.x + pad;
    for (index, label) in options.iter().enumerate() {
        let width = widths[index];
        let rect = egui::Rect::from_min_size(
            egui::pos2(x, outer.center().y - seg_h * 0.5),
            egui::vec2(width, seg_h),
        );
        let sense = if enabled {
            Sense::click()
        } else {
            Sense::hover()
        };
        let resp = ui.interact(rect, ui.scope_id().with((id_salt, index)), sense);
        let selected = *active == Some(index);
        resp.widget_info(|| {
            WidgetInfo::selected(egui::Role::Button, enabled, selected, (*label).to_owned())
        });
        if resp.clicked() && enabled {
            clicked = Some(index);
        }
        rects.push(rect);
        responses.push(resp);
        x += width + gap;
    }

    let mut changed = false;
    if let Some(index) = clicked
        && *active != Some(index)
    {
        *active = Some(index);
        changed = true;
    }

    // 选中背景在目标段之间平滑移动，宽度随文字宽度变化；程序改变选中项时直接落位。
    let indicator = if enabled
        && let Some(active_index) = *active
        && active_index < rects.len()
    {
        Some(crate::ui_kit::animation::animate_rect(
            ui.ctx(),
            ui.scope_id().with((id_salt, "segment_indicator")),
            rects[active_index],
            crate::ui_kit::animation::duration::MOVE,
            changed,
        ))
    } else {
        None
    };

    let seg_radius = tokens.px(6.0);
    if enabled {
        for (index, resp) in responses.iter().enumerate() {
            if *active != Some(index) && resp.hovered() {
                ui.painter()
                    .rect_filled(rects[index], seg_radius, tokens.palette.surface_hover);
            }
        }
    }
    if let Some(rect) = indicator {
        ui.painter()
            .rect_filled(rect, seg_radius, tokens.palette.accent_soft);
    }
    for (index, (label, resp)) in options.iter().zip(responses.iter()).enumerate() {
        let selected = *active == Some(index);
        let color = if !enabled {
            tokens.color(ColorRole::Disabled)
        } else if selected {
            tokens.palette.accent_text
        } else if resp.hovered() {
            tokens.palette.text
        } else {
            tokens.palette.text_2
        };
        let galley =
            typography::layout_no_wrap(ui.painter(), tokens, TypeStyle::SmallButton, color, label);
        let rect = rects[index];
        let pos = egui::pos2(
            rect.center().x - galley.size().x * 0.5,
            rect.center().y - galley.size().y * 0.5,
        );
        ui.painter().galley(pos, galley, color);
        if selected && resp.has_focus() && enabled {
            focus_ring(ui.painter(), rect, seg_radius, tokens);
        }
    }
    changed
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn slider<Num: egui::emath::Numeric>(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    value: &mut Num,
    range: RangeInclusive<Num>,
    width: f32,
    name: &str,
    enabled: bool,
    reset: Option<Num>,
) -> Response {
    let min = range.start().to_f64();
    let max = range.end().to_f64();
    let span = (max - min).max(f64::EPSILON);
    let w = width * tokens.factor;
    let h = tokens.px(22.0);
    let sense = if enabled {
        Sense::click_and_drag()
    } else {
        Sense::hover()
    };
    let (rect, mut resp) = ui.allocate_exact_size(egui::vec2(w, h), sense);
    if enabled {
        resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    }
    // 数值映射与拇指中心共用同一段有效行程 [min + 轨半圆半径, max - 轨半圆半径]：
    // 指针在拇指中心上时数值与拇指严格 1:1；两端拇指圆心与轨道半圆同心。
    let thumb_r = tokens.px(9.0);
    let track_r = h * 0.5;
    let (track_min, track_w) = if rect.width() > track_r * 2.0 {
        (rect.min.x + track_r, rect.width() - track_r * 2.0)
    } else {
        (rect.min.x, rect.width().max(1.0))
    };
    if enabled
        && (resp.dragged() || resp.clicked())
        && let Some(pos) = resp.interact_pointer_pos()
    {
        let t = ((pos.x - track_min) / track_w).clamp(0.0, 1.0) as f64;
        let next = (min + span * t).clamp(min, max);
        if next != value.to_f64() {
            *value = Num::from_f64(next);
            resp.mark_changed();
        }
    }
    // 双击拇指圆重置：命中范围只限拇指圆附近（避免双击滑轨其它位置误重置）。
    if enabled
        && let Some(default) = reset
        && resp.double_clicked()
        && let Some(pos) = resp
            .interact_pointer_pos()
            .or_else(|| ui.input(|i| i.pointer.interact_pos()))
    {
        let cur_norm = ((value.to_f64() - min) / span).clamp(0.0, 1.0) as f32;
        let thumb_center = egui::pos2(track_min + cur_norm * track_w, rect.center().y);
        if (pos - thumb_center).length() <= thumb_r + tokens.px(2.0) {
            let next = default.to_f64().clamp(min, max);
            if next != value.to_f64() {
                *value = Num::from_f64(next);
                resp.mark_changed();
            }
        }
    }
    // 键盘 / 读屏动作：与 egui 原生 Slider 一致（方向键、PageUp/Down、
    // Home/End、AccessKit Increment/Decrement）。自绘 Slider 不接这些，
    // 读屏的「增大/减小」手势和键盘用户都完全无效。
    if enabled && resp.has_focus() && !resp.dragged() {
        let step = span / 100.0;
        let current = value.to_f64();
        let mut delta = 0.0f64;
        ui.input(|i| {
            if i.key_pressed(egui::Key::ArrowRight) || i.key_pressed(egui::Key::ArrowUp) {
                delta += step;
            }
            if i.key_pressed(egui::Key::ArrowLeft) || i.key_pressed(egui::Key::ArrowDown) {
                delta -= step;
            }
            if i.key_pressed(egui::Key::PageUp) {
                delta += step * 10.0;
            }
            if i.key_pressed(egui::Key::PageDown) {
                delta -= step * 10.0;
            }
            if i.key_pressed(egui::Key::Home) {
                delta = min - current;
            }
            if i.key_pressed(egui::Key::End) {
                delta = max - current;
            }
            delta += i.num_accesskit_action_requests(resp.id, egui::accesskit::Action::Increment)
                as f64
                * step;
            delta -= i.num_accesskit_action_requests(resp.id, egui::accesskit::Action::Decrement)
                as f64
                * step;
        });
        if delta != 0.0 {
            let next = (current + delta).clamp(min, max);
            if next != current {
                *value = Num::from_f64(next);
                resp.mark_changed();
            }
        }
    }
    let norm = ((value.to_f64() - min) / span).clamp(0.0, 1.0);
    let norm_f = norm as f32;
    resp.widget_info(|| WidgetInfo::slider(enabled, norm, name.to_owned()));
    if ui.is_rect_visible(rect) {
        let radius = h * 0.5;
        let track_fill = if enabled {
            tokens.palette.surface_3
        } else {
            mix(tokens.palette.surface_3, tokens.palette.bg, 0.4)
        };
        ui.painter().rect_filled(rect, radius, track_fill);
        let center_x = track_min + norm_f * track_w;
        let accent = if enabled {
            tokens.palette.accent
        } else {
            tokens.color(ColorRole::Disabled)
        };
        // 蓝条是胶囊而不是以数值点为右缘的圆角矩形：
        // 右端半圆的圆心必须与滑块圆心重合（右缘要多出一个半径），
        // 最小值时蓝条也是一个直径等于轨道高度的圆，不会缩成纵向胶囊。
        let fill_right = (center_x + radius).min(rect.max.x);
        let fill_rect = egui::Rect::from_min_max(rect.min, egui::pos2(fill_right, rect.max.y));
        ui.painter().rect_filled(fill_rect, radius, accent);
        let center = egui::pos2(center_x, rect.center().y);
        ui.painter().circle_filled(
            center,
            thumb_r,
            if enabled {
                tokens.palette.surface
            } else {
                tokens.palette.surface_2
            },
        );
        ui.painter().circle_stroke(
            center,
            thumb_r,
            Stroke::new(1.0, tokens.palette.border_strong),
        );
        if resp.has_focus() && enabled {
            focus_ring(ui.painter(), rect, radius, tokens);
        }
    }
    resp
}

/// ComboBox 文字左内边距（缩放后）。
pub(crate) const COMBO_TEXT_INSET_X: f32 = 11.0;
/// ComboBox 右侧箭头保留区宽度（缩放后）：箭头中心距右边 14、图标宽 18，另留 2px 文字间隙。
pub(crate) const COMBO_ARROW_RESERVE: f32 = 25.0;

/// 按候选文案实测下拉自然宽度（物理像素，含内边距与箭头保留区，限制在可用宽度内）。
/// 所有内容自适应下拉都走这一份计算，绘制端使用同一组水平度量常量。
pub(crate) fn combo_natural_width<'a>(
    ctx: &egui::Context,
    tokens: &Tokens,
    labels: impl IntoIterator<Item = &'a str>,
    max_width: f32,
) -> f32 {
    let font = typography::font_id(tokens, TypeStyle::Body);
    let mut max_text = 0.0f32;
    for label in labels {
        let w = ctx.fonts_mut(|f| {
            f.layout_no_wrap(label.to_owned(), font.clone(), Color32::PLACEHOLDER)
                .size()
                .x
        });
        max_text = max_text.max(w);
    }
    let chrome = tokens.px(COMBO_TEXT_INSET_X + COMBO_ARROW_RESERVE);
    let natural = (max_text + chrome).max(tokens.px(64.0));
    natural.min(max_width.max(tokens.px(64.0)))
}

/// ComboBox 按钮本体（compat 与 controls 共用同一份绘制、命中与提示语义）。
///
/// `width` 为 egui 逻辑点（调用方已乘缩放因子）。
pub(crate) fn combo_button(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    label: &str,
    width: f32,
    id: impl std::hash::Hash + std::fmt::Debug,
    enabled: bool,
) -> Response {
    let h = crate::ui_kit::control::h(ui.ctx());
    let radius = tokens.px(8.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, h), Sense::hover());
    let mut resp = ui.interact(
        rect,
        ui.scope_id().with(id),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    if enabled {
        resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    }
    resp.widget_info(|| WidgetInfo::labeled(egui::Role::ComboBox, enabled, label.to_owned()));
    if ui.is_rect_visible(rect) {
        let bg = if !enabled {
            mix(tokens.palette.input, tokens.palette.bg, 0.35)
        } else if resp.hovered() {
            crate::theme::hover_color(tokens.palette.input)
        } else {
            tokens.palette.input
        };
        ui.painter().rect_filled(rect, radius, bg);
        if resp.has_focus() && enabled {
            focus_ring(ui.painter(), rect, radius, tokens);
        }
        let color = if enabled {
            tokens.palette.text
        } else {
            tokens.color(ColorRole::Disabled)
        };
        let text_w =
            (rect.width() - tokens.px(COMBO_TEXT_INSET_X) - tokens.px(COMBO_ARROW_RESERVE))
                .max(1.0);
        let galley = typography::layout_truncated(
            ui.painter(),
            tokens,
            TypeStyle::Body,
            color,
            label,
            text_w,
        );
        ui.painter().galley(
            egui::pos2(
                rect.min.x + tokens.px(COMBO_TEXT_INSET_X),
                rect.center().y - galley.size().y * 0.5,
            ),
            galley,
            color,
        );
        paint_icon(
            ui.painter(),
            tokens,
            egui_material_icons::icons::ICON_EXPAND_MORE,
            if enabled {
                tokens.palette.text_3
            } else {
                tokens.color(ColorRole::Disabled)
            },
            egui::pos2(rect.max.x - tokens.px(16.0), rect.center().y),
            18.0,
        );
    }
    resp
}

/// ComboBox 弹出层外壳：统一主题 `Frame::popup`（描边/圆角/阴影/对称内边距）。
///
/// `width` 为 egui 逻辑点；返回弹窗响应映射后的 `()`（未打开时为 `None`）。
/// 上/下展开方向与最大高度按父容器当前裁剪区（如导出对话框的立即视口）计算，
/// 避免小窗口里按主窗口空间误判而被裁掉半截；行内容包在按整行取高的滚动容器里，
/// 视口底边始终压在行边界上，不出现半截行。
pub(crate) fn combo_popup(
    ui: &egui::Ui,
    resp: &Response,
    tokens: &Tokens,
    width: f32,
    add_contents: impl FnOnce(&mut egui::Ui),
) -> Option<()> {
    let width = crate::ui_kit::popup::clamp_width(&resp.ctx, width);
    let popup_margin = resp.ctx.global_style().spacing.menu_margin;
    let inner_w = (width - (popup_margin.left + popup_margin.right) as f32).max(1.0);
    let clip = crate::ui_kit::layout::ambient_clip_rect(ui);
    let space_below = (clip.max.y - resp.rect.max.y).max(0.0);
    let space_above = (resp.rect.min.y - clip.min.y).max(0.0);
    let open_up = space_above > space_below;
    let max_h = (if open_up { space_above } else { space_below })
        .min(crate::ui_kit::popup::max_scroll_height(&resp.ctx));
    let popup = egui::Popup::from_toggle_button_response(resp)
        .align(if open_up {
            egui::RectAlign::TOP_START
        } else {
            egui::RectAlign::BOTTOM_START
        })
        .close_behavior(egui::PopupCloseBehavior::CloseOnClick)
        .width(width)
        .show(|ui| {
            ui.set_min_width(inner_w);
            ui.set_max_width(inner_w);
            ui.set_max_height(max_h);
            ui.spacing_mut().item_spacing.y = tokens.px(2.0);
            let row_h = crate::ui_kit::control::h(ui.ctx()) + tokens.px(4.0);
            crate::ui_kit::scroll::rows_scroll(ui, "combo_popup_scroll", row_h, Some(7), |ui| {
                ui.set_min_width(inner_w);
                add_contents(ui);
            });
        });
    popup.map(|_| ())
}

/// 下拉项（compat 与 controls 共用的单行绘制；文字与上下边距采用同一 `item_pad`）。
pub(crate) fn combo_item_row(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    selected: bool,
    label: &str,
) -> Response {
    let row_h = crate::ui_kit::control::h(ui.ctx()) + tokens.px(4.0);
    let (rect, resp) = ui.allocate_exact_size(
        egui::vec2(ui.available_width().max(1.0), row_h),
        Sense::click(),
    );
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    resp.widget_info(|| WidgetInfo::selected(egui::Role::Button, true, selected, label.to_owned()));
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
        let text_pad = crate::ui_kit::layout::item_pad(ui.ctx(), row_h);
        let color = if selected {
            tokens.palette.accent_text
        } else {
            tokens.palette.text
        };
        let text_rect = egui::Rect::from_min_max(
            egui::pos2(rect.min.x + text_pad, rect.min.y),
            egui::pos2(rect.max.x - text_pad, rect.max.y),
        );
        let _ = typography::paint_line(
            ui.painter(),
            tokens,
            TypeStyle::Body,
            color,
            label,
            text_rect,
            false,
        );
    }
    resp
}

pub(crate) fn combo_box(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    selected: &mut usize,
    options: &[&str],
    width: f32,
    id_salt: &str,
    enabled: bool,
) -> bool {
    let w = width * tokens.factor;
    let selected_label = options.get(*selected).copied().unwrap_or("");
    let resp = combo_button(ui, tokens, selected_label, w, (id_salt, "combo"), enabled);
    let mut changed = false;
    let _ = combo_popup(ui, &resp, tokens, w, |ui| {
        for (index, label) in options.iter().enumerate() {
            let row = combo_item_row(ui, tokens, *selected == index, label);
            if row.clicked() {
                *selected = index;
                changed = true;
                ui.close();
            }
        }
    });
    changed
}
#[allow(clippy::too_many_arguments)]
pub(crate) fn number_field(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    value: &mut i32,
    range: RangeInclusive<i32>,
    step: i32,
    width: f32,
    name: &str,
    enabled: bool,
) -> Response {
    let mut wide = i64::from(*value);
    let resp = number_field_i64(
        ui,
        tokens,
        &mut wide,
        i64::from(*range.start())..=i64::from(*range.end()),
        i64::from(step),
        width,
        name,
        enabled,
    );
    if resp.changed() {
        *value = wide.clamp(i64::from(*range.start()), i64::from(*range.end())) as i32;
    }
    resp
}

/// 64 位整数步进框：用于 gate 等 u32 范围参数。
/// 中间数值区使用无框 DragValue，支持点击输入与中文句号折算，不再是只能看不能改的纯绘制。
#[allow(clippy::too_many_arguments)]
pub(crate) fn number_field_i64(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    value: &mut i64,
    range: RangeInclusive<i64>,
    step: i64,
    width: f32,
    name: &str,
    enabled: bool,
) -> Response {
    numeric_field_impl(
        ui,
        tokens,
        value,
        (*range.start()) as f64..=(*range.end()) as f64,
        step as f64,
        None,
        width,
        name,
        enabled,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn number_field_f32(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    value: &mut f32,
    range: RangeInclusive<f32>,
    step: f32,
    decimals: usize,
    width: f32,
    name: &str,
    enabled: bool,
) -> Response {
    numeric_field_impl(
        ui,
        tokens,
        value,
        f64::from(*range.start())..=f64::from(*range.end()),
        f64::from(step),
        Some(decimals),
        width,
        name,
        enabled,
    )
}

fn round_decimals(v: f64, decimals: Option<usize>) -> f64 {
    match decimals {
        Some(n) => {
            let f = 10f64.powi(n as i32);
            (v * f).round() / f
        }
        None => v.round(),
    }
}

/// 步进数字框公共实现：外框/加减按钮由 Tokens 绘制，中间复用 `DragValue` 的
/// 文本编辑、拖动与中文小数解析；外框只画一次，内部 DragValue 无框无双背景。
#[allow(clippy::too_many_arguments)]
fn numeric_field_impl<Num: egui::emath::Numeric>(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    value: &mut Num,
    range: RangeInclusive<f64>,
    step: f64,
    decimals: Option<usize>,
    width: f32,
    name: &str,
    enabled: bool,
) -> Response {
    let w = width * tokens.factor;
    let h = crate::ui_kit::control::h(ui.ctx());
    let radius = tokens.px(8.0);
    let lo = *range.start();
    let hi = *range.end();
    let (rect, mut resp) = ui.allocate_exact_size(egui::vec2(w, h), Sense::hover());
    let btn_w = tokens.px(30.0);
    let minus_rect = egui::Rect::from_min_size(rect.min, egui::vec2(btn_w, h));
    let plus_rect = egui::Rect::from_min_size(
        egui::pos2(rect.max.x - btn_w, rect.min.y),
        egui::vec2(btn_w, h),
    );
    let mid_rect = egui::Rect::from_min_max(
        egui::pos2(rect.min.x + btn_w, rect.min.y),
        egui::pos2(rect.max.x - btn_w, rect.max.y),
    );
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let minus = ui.interact(minus_rect, ui.scope_id().with((name, "minus")), sense);
    let plus = ui.interact(plus_rect, ui.scope_id().with((name, "plus")), sense);
    if enabled && minus.clicked() {
        let next = round_decimals(value.to_f64() - step, decimals);
        *value = Num::from_f64(next.clamp(lo, hi));
        resp.mark_changed();
    }
    if enabled && plus.clicked() {
        let next = round_decimals(value.to_f64() + step, decimals);
        *value = Num::from_f64(next.clamp(lo, hi));
        resp.mark_changed();
    }

    if ui.is_rect_visible(rect) {
        let bg = if enabled {
            tokens.palette.input
        } else {
            mix(tokens.palette.input, tokens.palette.bg, 0.35)
        };
        ui.painter().rect_filled(rect, radius, bg);
        for (r, interaction, icon) in [
            (minus_rect, &minus, egui_material_icons::icons::ICON_REMOVE),
            (plus_rect, &plus, egui_material_icons::icons::ICON_ADD),
        ] {
            if interaction.hovered() && enabled {
                ui.painter()
                    .rect_filled(r, tokens.px(6.0), tokens.palette.surface_3);
            }
            let color = if !enabled {
                tokens.color(ColorRole::Disabled)
            } else if interaction.hovered() {
                tokens.palette.text
            } else {
                tokens.palette.text_3
            };
            paint_icon(ui.painter(), tokens, icon, color, r.center(), 17.0);
        }
    }

    // 用 new_child 而不是 scope_builder：父游标已由上方 allocate_exact_size 推进，
    // scope_builder 会把水平布局的父游标回退到中间数值区的右缘，导致后续控件压进本控件。
    let mut mid_ui = ui.new_child(egui::UiBuilder::new().max_rect(mid_rect).layout(
        egui::Layout::centered_and_justified(egui::Direction::TopDown),
    ));
    crate::ui_kit::numeric_input::apply_frameless_drag_visuals(&mut mid_ui);
    mid_ui.visuals_mut().override_text_color = Some(if enabled {
        tokens.palette.text
    } else {
        tokens.color(ColorRole::Disabled)
    });
    mid_ui.spacing_mut().interact_size.y = h;
    let base = value.to_f64();
    let mut dv = egui::DragValue::new(value)
        .custom_parser(move |s| crate::ui_kit::numeric_input::decimal_parser_with_base(s, base))
        .speed(step)
        .range(lo..=hi);
    if let Some(decimals) = decimals {
        dv = dv.fixed_decimals(decimals);
    }
    let dv_resp = mid_ui.add_enabled(enabled, dv);
    if dv_resp.changed() {
        resp.mark_changed();
    }
    let shown = match decimals {
        Some(d) => format!("{name}: {:.*}", d, value.to_f64()),
        None => format!("{name}: {}", value.to_f64().round() as i64),
    };
    dv_resp.widget_info(|| WidgetInfo::labeled(egui::Role::SpinButton, enabled, shown.clone()));
    if enabled && (dv_resp.has_focus() || minus.has_focus() || plus.has_focus()) {
        focus_ring(ui.painter(), rect, radius, tokens);
    }
    resp
}

#[cfg(test)]
mod tests {
    use egui_kittest::kittest::Queryable;

    use super::*;

    fn thumb_xs(h: &egui_kittest::Harness<'_, bool>) -> Vec<f32> {
        h.output()
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Circle(c) if (c.radius - 8.0).abs() < 1.0 => Some(c.center.x),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn switch_animates_on_user_click_and_skips_on_programmatic_change() {
        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_step_dt(1.0 / 60.0)
            .with_size(egui::vec2(120.0, 60.0))
            .build_ui_state(
                |ui, checked: &mut bool| {
                    let tokens = Tokens::new(ui.ctx(), false);
                    switch(ui, &tokens, checked, "动画开关", true);
                },
                false,
            );
        h.step();
        h.step();
        let before = thumb_xs(&h);
        assert_eq!(before.len(), 1, "应只绘制一个开关拇指");
        let start_x = before[0];

        // 程序化改值：页面切换/列表复用 Id，直接跳到目标不播动画。
        *h.state_mut() = true;
        h.step();
        let jumped = thumb_xs(&h);
        assert!(
            jumped[0] > start_x + 5.0,
            "非交互改值应立即到位，实际 {} -> {}",
            start_x,
            jumped[0]
        );

        // 重置为关，再用户点击：首帧必须仍在途中，随后动画到终点。
        *h.state_mut() = false;
        h.step();
        h.step();
        let off_x = thumb_xs(&h)[0];
        h.get_by_role_and_label(egui::Role::CheckBox, "动画开关")
            .click();
        h.step();
        h.step();
        let mid_x = thumb_xs(&h)[0];
        assert!(
            mid_x > off_x + 0.1 && mid_x < jumped[0] - 0.5,
            "点击后首帧应在动画途中：off={off_x} mid={mid_x} on={}",
            jumped[0]
        );
        for _ in 0..30 {
            h.step();
        }
        let end_x = thumb_xs(&h)[0];
        assert!(
            (end_x - jumped[0]).abs() < 1.0,
            "动画结束应到达目标位置：{end_x} vs {}",
            jumped[0]
        );
    }

    #[test]
    fn number_field_accepts_typed_text_including_chinese_period() {
        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(egui::vec2(240.0, 80.0))
            .build_ui_state(
                |ui, value: &mut f32| {
                    let tokens = Tokens::new(ui.ctx(), false);
                    number_field_f32(
                        ui,
                        &tokens,
                        value,
                        0.0..=10.0,
                        0.1,
                        2,
                        160.0,
                        "最小边框宽度",
                        true,
                    );
                },
                1.5f32,
            );
        h.step();
        h.step();
        let spin = h
            .query_all_by_role(egui::Role::SpinButton)
            .next()
            .expect("数字框应暴露 SpinButton");
        spin.click();
        h.step();
        h.event(egui::Event::Text("2。5".into()));
        h.key_press(egui::Key::Enter);
        h.step();
        h.step();
        assert!(
            (*h.state() - 2.5).abs() < 0.001,
            "点击后输入中文句号小数应生效，实际 {}",
            h.state()
        );
    }

    fn collect_text_rects(shape: &egui::Shape, out: &mut Vec<(String, egui::Rect)>) {
        match shape {
            egui::Shape::Text(t) => out.push((
                t.galley.text().to_owned(),
                egui::Rect::from_min_size(t.pos, t.galley.size()),
            )),
            egui::Shape::Vec(items) => {
                for item in items {
                    collect_text_rects(item, out);
                }
            }
            _ => {}
        }
    }

    fn painted_text_rects(h: &egui_kittest::Harness<'_, String>) -> Vec<(String, egui::Rect)> {
        let mut out = Vec::new();
        for clipped in &h.output().shapes {
            collect_text_rects(&clipped.shape, &mut out);
        }
        out
    }

    fn painted_text_center_y(h: &egui_kittest::Harness<'_, String>, text: &str) -> f32 {
        painted_text_rects(h)
            .into_iter()
            .find_map(|(painted, rect)| (painted == text).then_some(rect.center().y))
            .unwrap_or_else(|| panic!("未绘制文字 {text:?}"))
    }

    #[test]
    fn search_placeholder_centered_with_input_text() {
        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(egui::vec2(260.0, 80.0))
            .build_ui_state(
                |ui, text: &mut String| {
                    let tokens = Tokens::new(ui.ctx(), false);
                    search_field(ui, &tokens, text, 200.0, "搜索设置", "search_hint", true);
                },
                String::new(),
            );
        h.step();
        h.step();
        let input_cy = h.get_by_role(egui::Role::TextInput).rect().center().y;
        let hint_cy = painted_text_center_y(&h, "搜索设置");
        assert!(
            (hint_cy - input_cy).abs() < 0.75,
            "占位提示应与输入文字槽同中心：hint_cy={hint_cy} input_cy={input_cy}"
        );

        *h.state_mut() = "abc".to_owned();
        h.step();
        h.step();
        let typed_cy = painted_text_center_y(&h, "abc");
        assert!(
            (typed_cy - hint_cy).abs() < 0.75,
            "输入文字中心应与占位提示一致：typed_cy={typed_cy} hint_cy={hint_cy}"
        );

        *h.state_mut() = String::new();
        h.step();
        h.step();
        let cleared_hint_cy = painted_text_center_y(&h, "搜索设置");
        assert!(
            (cleared_hint_cy - hint_cy).abs() < 0.75,
            "清空后占位提示应回到原位：cleared={cleared_hint_cy} first={hint_cy}"
        );
    }

    #[test]
    fn search_shortcut_label_matches_platform() {
        let expected = if cfg!(target_os = "macos") {
            "⌘K"
        } else {
            "Ctrl+K"
        };
        assert_eq!(crate::shortcuts::search_shortcut_label(), expected);
    }

    #[test]
    fn search_shortcut_shares_control_center_reserves_input_space_and_focuses() {
        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(egui::vec2(260.0, 120.0))
            .build_ui_state(
                |ui, text: &mut String| {
                    let tokens = Tokens::new(ui.ctx(), false);
                    // 模拟设置侧栏：父槽位 32 高，真实输入控件 24 高并贴槽位顶部。
                    let slot =
                        egui::Rect::from_min_size(egui::pos2(10.0, 10.0), egui::vec2(220.0, 32.0));
                    ui.scope_builder(
                        egui::UiBuilder::new()
                            .max_rect(slot)
                            .layout(egui::Layout::top_down(egui::Align::Min)),
                        |ui| {
                            let label = crate::shortcuts::search_shortcut_label();
                            search_field_with_shortcut(
                                ui,
                                &tokens,
                                text,
                                200.0,
                                "这是一个非常非常长的搜索提示文字，用来验证不会压到快捷键",
                                InputShortcut {
                                    label: &label,
                                    key: egui::Key::K,
                                },
                                "shortcut_search",
                                true,
                            );
                        },
                    );
                },
                String::new(),
            );
        h.step();
        h.step();
        let shortcut_label = crate::shortcuts::search_shortcut_label();
        let shortcut = painted_text_rects(&h)
            .into_iter()
            .find_map(|(text, rect)| (text == shortcut_label).then_some(rect))
            .expect("应绘制平台搜索快捷键");
        let input_rect = h.get_by_role(egui::Role::TextInput).rect();
        assert!(
            (shortcut.center().y - input_rect.center().y).abs() < 0.5,
            "快捷键应与真实控件同垂直中心：shortcut={shortcut:?} input={input_rect:?}"
        );
        let tokens = Tokens::new(&h.ctx, false);
        let reserved_gap = tokens.px(8.0);
        assert!(
            input_rect.max.x <= shortcut.min.x - reserved_gap + 0.5,
            "输入区应为尾部快捷键预留空间：input={input_rect:?} shortcut={shortcut:?}"
        );
        let placeholder = painted_text_rects(&h)
            .into_iter()
            .find(|(text, _)| text.contains('…'))
            .expect("长占位提示应截断");
        assert!(
            placeholder.1.max.x <= input_rect.max.x + 0.5,
            "长占位提示不得压到快捷键：placeholder={:?} input={input_rect:?}",
            placeholder.1
        );

        assert!(!h.get_by_role(egui::Role::TextInput).is_focused());
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::K);
        h.step();
        h.step();
        assert!(
            h.get_by_role(egui::Role::TextInput).is_focused(),
            "平台搜索快捷键应聚焦输入框"
        );
    }

    #[test]
    fn integer_field_accepts_typed_text() {
        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(egui::vec2(240.0, 80.0))
            .build_ui_state(
                |ui, value: &mut i64| {
                    let tokens = Tokens::new(ui.ctx(), false);
                    number_field_i64(ui, &tokens, value, 0..=999, 1, 160.0, "轨道号", true);
                },
                7i64,
            );
        h.step();
        h.step();
        let spin = h
            .query_all_by_role(egui::Role::SpinButton)
            .next()
            .expect("整数框应暴露 SpinButton");
        spin.click();
        h.step();
        h.event(egui::Event::Text("42".into()));
        h.key_press(egui::Key::Enter);
        h.step();
        h.step();
        assert_eq!(*h.state(), 42, "整数框应支持点击后直接输入");
    }

    #[test]
    fn numeric_field_keeps_row_cursor_after_itself() {
        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(egui::vec2(360.0, 60.0))
            .build_ui(|ui| {
                let tokens = Tokens::active(ui.ctx());
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = tokens.px(10.0);
                    let mut value = 4;
                    let field = number_field(ui, &tokens, &mut value, 1..=32, 1, 86.0, "num", true);
                    let slash = typography::text_colored(
                        ui,
                        &tokens,
                        TypeStyle::H1,
                        tokens.palette.text_2,
                        "/",
                    );
                    assert!(
                        slash.rect.min.x >= field.rect.max.x + tokens.px(10.0) - 0.5,
                        "数字框后的控件被压回框内：field={:?} slash={:?}",
                        field.rect,
                        slash.rect
                    );
                });
            });
        h.run();
    }

    /// 滑块数值映射与拇指中心共用同一有效行程：指针停在拇指中心时数值严格对应，
    /// 两端低速拖动不再出现数值变化而拇指不动。
    #[test]
    fn slider_value_and_thumb_share_effective_travel() {
        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(egui::vec2(240.0, 60.0))
            .build_ui_state(
                |ui, value: &mut f32| {
                    let tokens = Tokens::active(ui.ctx());
                    slider(ui, &tokens, value, 0.0..=1.0, 170.0, "缩放", true, None);
                },
                0.5f32,
            );
        h.run();
        let rect = h
            .query_all_by_role(egui::Role::Slider)
            .next()
            .expect("滑块应可查询")
            .rect();
        let tokens = Tokens::active(&h.ctx);
        let r = tokens.px(11.0);
        let travel = rect.width() - r * 2.0;
        let click = |h: &mut egui_kittest::Harness<'_, f32>, pos: egui::Pos2| {
            h.event(egui::Event::PointerMoved(pos));
            h.step();
            h.event(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            });
            h.step();
            h.event(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            });
            h.step();
        };
        // 拇指中心落在 25% 位置：数值应恰好是 0.25。
        click(
            &mut h,
            egui::pos2(rect.min.x + r + travel * 0.25, rect.center().y),
        );
        assert!(
            (*h.state() - 0.25).abs() < 0.005,
            "拇指中心在 25% 时数值应为 0.25，实际 {}",
            *h.state()
        );
        // 左端有效行程内（拇指左缘附近）仍能拖到最小值。
        click(&mut h, egui::pos2(rect.min.x + 1.0, rect.center().y));
        assert!(
            (*h.state()).abs() < 0.001,
            "拖到最左应到最小值，实际 {}",
            *h.state()
        );
        // 右端有效行程内拖到最大值。
        click(&mut h, egui::pos2(rect.max.x - 1.0, rect.center().y));
        assert!(
            (1.0 - *h.state()).abs() < 0.001,
            "拖到最右应到最大值，实际 {}",
            *h.state()
        );
    }

    /// 拇指圆心与轨道末端半圆同心（两端不探出轨道）。
    #[test]
    fn slider_thumb_centers_in_track_caps() {
        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(egui::vec2(240.0, 60.0))
            .build_ui_state(
                |ui, value: &mut f32| {
                    let tokens = Tokens::active(ui.ctx());
                    slider(ui, &tokens, value, 0.0..=1.0, 170.0, "缩放", true, None);
                },
                1.0f32,
            );
        let thumb_center = |h: &egui_kittest::Harness<'_, f32>| -> f32 {
            h.output()
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Circle(c) if (c.radius - 9.0).abs() < 0.1 => Some(c.center.x),
                    _ => None,
                })
                .expect("应绘制滑块拇指圆")
        };
        h.run();
        let rect = h
            .query_all_by_role(egui::Role::Slider)
            .next()
            .expect("滑块应可查询")
            .rect();
        let tokens = Tokens::active(&h.ctx);
        let r = tokens.px(11.0);
        let max_center = thumb_center(&h);
        assert!(
            (max_center - (rect.max.x - r)).abs() < 0.1,
            "最大值时拇指圆心应与右半圆同心：{max_center} vs {}",
            rect.max.x - r
        );
        *h.state_mut() = 0.0;
        h.step();
        h.step();
        let min_center = thumb_center(&h);
        assert!(
            (min_center - (rect.min.x + r)).abs() < 0.1,
            "最小值时拇指圆心应与左半圆同心：{min_center} vs {}",
            rect.min.x + r
        );
    }

    /// 蓝色填充胶囊的右半圆圆心与滑块圆心重合，且任何值下都不会窄成纵向胶囊。
    #[test]
    fn slider_fill_capsule_aligns_with_thumb_and_never_turns_vertical() {
        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(egui::vec2(240.0, 60.0))
            .build_ui_state(
                |ui, value: &mut f32| {
                    let tokens = Tokens::active(ui.ctx());
                    slider(ui, &tokens, value, 0.0..=1.0, 170.0, "缩放", true, None);
                },
                0.0f32,
            );
        h.run();
        let rect = h
            .query_all_by_role(egui::Role::Slider)
            .next()
            .expect("滑块应可查询")
            .rect();
        let accent = Tokens::active(&h.ctx).palette.accent;

        fn collect(
            shape: &egui::Shape,
            accent: egui::Color32,
            thumb_x: &mut Option<f32>,
            fill: &mut Option<egui::epaint::RectShape>,
        ) {
            match shape {
                egui::Shape::Circle(circle) if (circle.radius - 9.0).abs() < 0.1 => {
                    *thumb_x = Some(circle.center.x);
                }
                egui::Shape::Rect(shape) if shape.fill == accent => {
                    *fill = Some(shape.clone());
                }
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        collect(shape, accent, thumb_x, fill);
                    }
                }
                _ => {}
            }
        }

        for value in [0.0f32, 0.05, 0.5, 0.8, 1.0] {
            *h.state_mut() = value;
            h.step();
            h.step();
            let mut thumb_x = None;
            let mut fill = None;
            for clipped in &h.output().shapes {
                collect(&clipped.shape, accent, &mut thumb_x, &mut fill);
            }
            let thumb_x = thumb_x.expect("应绘制滑块拇指圆");
            let fill = fill.expect("应绘制蓝色填充胶囊");
            assert!(
                fill.rect.width() >= fill.rect.height() - 0.5,
                "value={value} 蓝色胶囊不应窄成纵向: {:?}",
                fill.rect
            );
            let cap_radius = f32::from(fill.corner_radius.ne);
            let fill_cap_center = fill.rect.max.x - cap_radius;
            assert!(
                (fill_cap_center - thumb_x).abs() < 0.6,
                "value={value} 蓝色胶囊右半圆圆心应与滑块圆心重合: \
                 fill_cap={fill_cap_center} thumb={thumb_x} fill={:?}",
                fill.rect
            );
            assert!(
                fill.rect.min.x >= rect.min.x - 0.01 && fill.rect.max.x <= rect.max.x + 0.01,
                "value={value} 蓝色胶囊应留在轨道内: {:?} vs {rect:?}",
                fill.rect
            );
        }
    }

    /// 双击拇指圆重置到默认值（双击滑轨其它位置不改值）。
    #[test]
    fn slider_double_click_thumb_resets_to_default() {
        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_step_dt(1.0 / 60.0)
            .with_size(egui::vec2(240.0, 60.0))
            .build_ui_state(
                |ui, value: &mut f32| {
                    let tokens = Tokens::active(ui.ctx());
                    slider(
                        ui,
                        &tokens,
                        value,
                        0.0..=1.0,
                        170.0,
                        "缩放",
                        true,
                        Some(0.3),
                    );
                },
                0.8f32,
            );
        h.run();
        let rect = h
            .query_all_by_role(egui::Role::Slider)
            .next()
            .expect("滑块应可查询")
            .rect();
        let tokens = Tokens::active(&h.ctx);
        let r = tokens.px(11.0);
        let pos = egui::pos2(
            rect.min.x + r + (rect.width() - r * 2.0) * 0.8,
            rect.center().y,
        );
        let double_click = |h: &mut egui_kittest::Harness<'_, f32>, pos: egui::Pos2| {
            h.event(egui::Event::PointerMoved(pos));
            for _ in 0..2 {
                h.event(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                });
                h.step();
                h.event(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                });
                h.step();
            }
        };
        double_click(&mut h, pos);
        assert!(
            (*h.state() - 0.3).abs() < 0.02,
            "双击拇指圆应重置为默认值 0.3，实际 {}",
            *h.state()
        );
    }

    /// 多选值集合归纳：空 = 未选，全 = 已选，介于两者之间 = 混合态。
    fn mixed_state(checked_count: usize, total: usize) -> (bool, bool) {
        if total == 0 {
            return (false, false);
        }
        (
            checked_count == total,
            checked_count > 0 && checked_count < total,
        )
    }

    #[test]
    fn mixed_state_distinguishes_empty_partial_and_full() {
        assert_eq!(mixed_state(0, 0), (false, false));
        assert_eq!(mixed_state(0, 3), (false, false));
        assert_eq!(mixed_state(2, 3), (false, true));
        assert_eq!(mixed_state(3, 3), (true, false));
    }

    #[test]
    fn mixed_checkbox_click_toggles_once() {
        let mut first = true;
        let mut harness = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_size(egui::vec2(240.0, 80.0))
            .build_ui_state(
                move |ui, checked: &mut bool| {
                    if std::mem::take(&mut first) {
                        return;
                    }
                    let tokens = Tokens::active(ui.ctx());
                    checkbox_mixed(ui, &tokens, checked, true, "部分", true);
                },
                false,
            );
        harness.step();
        harness.step();
        let node = harness.get_by_role(egui::Role::CheckBox);
        node.click();
        harness.step();
        assert!(*harness.state(), "点击混合态复选框应只翻转一次");
    }

    /// 回归：聚焦开关后按 Space 只能翻转一次。
    ///
    /// egui 会把聚焦可点击控件的 Space/Enter 合成为 `FAKE_PRIMARY_CLICKED`，
    /// `resp.clicked()` 已经包含它；如果组件再手动翻一次，两次切换会抵消。
    #[test]
    fn switch_space_toggles_exactly_once() {
        let ctx = egui::Context::default();
        let mut checked = false;
        let mut switch_id = None;
        let run =
            |events: Vec<egui::Event>, checked: &mut bool, switch_id: &mut Option<egui::Id>| {
                let mut input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::pos2(0.0, 0.0),
                        egui::vec2(200.0, 100.0),
                    )),
                    ..Default::default()
                };
                input.events = events;
                ctx.run_ui(input, |ui| {
                    let resp = crate::ui_kit::compat::switch(ui, checked);
                    *switch_id = Some(resp.id);
                })
                .drop_without_applying_deltas();
            };

        run(Vec::new(), &mut checked, &mut switch_id);
        let id = switch_id.expect("switch 应返回 Response");
        ctx.memory_mut(|m| m.request_focus(id));
        run(
            vec![egui::Event::Key {
                key: egui::Key::Space,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::default(),
            }],
            &mut checked,
            &mut switch_id,
        );

        assert!(checked, "Space 应只切换一次，不能翻回 false");
    }

    /// 回归：聚焦滑块后，方向键必须能按一步（量程/100）改值。
    #[test]
    fn arrow_key_changes_slider_value() {
        let ctx = egui::Context::default();
        let mut value = 0.5f32;
        let mut id = None;
        let run = |events: Vec<egui::Event>, value: &mut f32, id: &mut Option<egui::Id>| {
            let mut input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::pos2(0.0, 0.0),
                    egui::vec2(300.0, 100.0),
                )),
                ..Default::default()
            };
            input.events = events;
            ctx.run_ui(input, |ui| {
                let tokens = Tokens::active(ui.ctx());
                let resp = slider(ui, &tokens, value, 0.0..=1.0, 120.0, "测试滑块", true, None);
                *id = Some(resp.id);
            })
            .drop_without_applying_deltas();
        };

        run(Vec::new(), &mut value, &mut id);
        ctx.memory_mut(|m| m.request_focus(id.expect("slider id")));
        run(
            vec![egui::Event::Key {
                key: egui::Key::ArrowRight,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::default(),
            }],
            &mut value,
            &mut id,
        );
        assert!(
            (value - 0.51).abs() < 1e-5,
            "ArrowRight 应加一个默认步长（量程/100）: {value}"
        );
    }
    /// 不同高度下开关移动点两端圆心与胶囊两端半圆圆心重合，且上下左右留白一致。
    #[test]
    fn switch_thumb_endpoints_match_capsule_centers_for_all_sizes() {
        let ctx = egui::Context::default();
        let tokens = Tokens::new(&ctx, false);
        for h in [tokens.px(24.0), tokens.px(20.0), tokens.px(28.0)] {
            let rect = egui::Rect::from_min_size(
                egui::pos2(10.0, 20.0),
                egui::vec2(h + tokens.px(16.0), h),
            );
            let track = rect.shrink2(egui::vec2(tokens.px(1.0), tokens.px(1.0)));
            let (left, right, thumb) = switch_thumb_geometry(track, &tokens);
            assert!((left - (track.min.x + track.height() * 0.5)).abs() < 0.01);
            assert!((right - (track.max.x - track.height() * 0.5)).abs() < 0.01);
            let pad = (track.height() - thumb) * 0.5;
            assert!(
                (pad - tokens.px(3.0)).abs() < 0.01,
                "上下留白应等于水平留白"
            );
            assert!((left - thumb * 0.5 - (track.min.x + pad)).abs() < 0.01);
            assert!((right + thumb * 0.5 - (track.max.x - pad)).abs() < 0.01);
            assert!((rect.center().y - track.center().y).abs() < 0.01);
        }
    }
}
