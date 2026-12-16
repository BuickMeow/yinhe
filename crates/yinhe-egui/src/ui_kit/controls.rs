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

pub(crate) fn button_sized(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    label: &str,
    kind: ButtonKind,
    width: f32,
    enabled: bool,
) -> Response {
    button_ex(
        ui,
        tokens,
        label,
        kind,
        ButtonSize::Normal,
        Some(width),
        enabled,
    )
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
    let (style, height, pad_x, min_width, radius) = match size {
        ButtonSize::Normal => (TypeStyle::Button, 32.0, 14.0, 76.0, 8.0),
        ButtonSize::Small => (TypeStyle::SmallButton, 28.0, 10.0, 0.0, 7.0),
    };
    let color = match kind {
        ButtonKind::Primary => tokens.palette.on_accent,
        ButtonKind::Secondary => tokens.palette.text,
        ButtonKind::Ghost => tokens.palette.text_2,
        ButtonKind::Danger => tokens.palette.danger,
    };
    let galley = typography::layout_no_wrap(ui.painter(), tokens, style, color, label);
    let h = tokens.px(height);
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
        let (bg, fg) = if !enabled {
            match kind {
                ButtonKind::Primary | ButtonKind::Secondary => {
                    (tokens.palette.surface_2, tokens.color(ColorRole::Disabled))
                }
                ButtonKind::Ghost | ButtonKind::Danger => {
                    (Color32::TRANSPARENT, tokens.color(ColorRole::Disabled))
                }
            }
        } else {
            match kind {
                ButtonKind::Primary => {
                    let bg = if pressed {
                        mix(tokens.palette.accent_strong, tokens.palette.on_accent, 0.12)
                    } else if hovered {
                        tokens.palette.accent_strong
                    } else {
                        tokens.palette.accent
                    };
                    (bg, tokens.palette.on_accent)
                }
                ButtonKind::Secondary => {
                    let bg = if pressed {
                        tokens.palette.surface_3
                    } else if hovered {
                        tokens.palette.surface_hover
                    } else {
                        tokens.palette.surface_2
                    };
                    (bg, tokens.palette.text)
                }
                ButtonKind::Ghost => {
                    let bg = if pressed {
                        tokens.palette.surface_3
                    } else if hovered {
                        tokens.palette.surface_hover
                    } else {
                        Color32::TRANSPARENT
                    };
                    (
                        bg,
                        if hovered {
                            tokens.palette.text
                        } else {
                            tokens.palette.text_2
                        },
                    )
                }
                ButtonKind::Danger => {
                    let bg = if pressed || hovered {
                        tokens.palette.surface_hover
                    } else {
                        Color32::TRANSPARENT
                    };
                    (bg, tokens.palette.danger)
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
        let bg = if !enabled {
            Color32::TRANSPARENT
        } else if selected {
            tokens.palette.accent_soft
        } else if resp.is_pointer_button_down_on() {
            tokens.palette.surface_3
        } else if resp.hovered() {
            tokens.palette.surface_hover
        } else {
            Color32::TRANSPARENT
        };
        if bg != Color32::TRANSPARENT {
            ui.painter().rect_filled(rect, radius, bg);
        }
        let color = if !enabled {
            tokens.color(ColorRole::Disabled)
        } else if selected {
            tokens.palette.accent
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

/// 单行文本输入框：CSS `.input`（surface-2、圆角 8、高 32、聚焦环）。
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
        ui, tokens, text, width, hint, None, id_salt, false, false, enabled,
    )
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
        enabled,
    )
}

/// 多行文本输入框：surface-2 底、圆角 8，复用 TextEdit 多行编辑。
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
    let w = width * tokens.factor;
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
            mix(tokens.palette.surface_2, tokens.palette.bg, 0.35)
        } else {
            tokens.palette.surface_2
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
        ui, tokens, text, width, hint, None, id_salt, false, true, enabled,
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
    enabled: bool,
) -> Response {
    let h = tokens.px(32.0);
    let radius = tokens.px(8.0);
    let pad_x = tokens.px(if compact_text { 10.0 } else { 11.0 });
    let text_h = tokens.px(18.0);
    let w = width * tokens.factor;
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
            mix(tokens.palette.surface_2, tokens.palette.bg, 0.35)
        } else if hovered {
            tokens.palette.surface_hover
        } else {
            tokens.palette.surface_2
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
    let right = rect.max.x - pad_x;
    let inner = egui::Rect::from_min_max(
        egui::pos2(left, rect.center().y - text_h * 0.5),
        egui::pos2(right, rect.center().y + text_h * 0.5),
    );
    if text.is_empty() && !hint.is_empty() {
        let style = if compact_text {
            TypeStyle::Label
        } else {
            TypeStyle::Body
        };
        let _ = typography::paint_line(
            ui.painter(),
            tokens,
            style,
            tokens.color(ColorRole::Disabled),
            hint,
            egui::Rect::from_min_max(inner.min, egui::pos2(inner.max.x, rect.max.y)),
            false,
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
    let height = tokens.px(22.0);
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
                mix(tokens.palette.accent, tokens.palette.text, 0.08)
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

pub(crate) fn switch(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    checked: &mut bool,
    name: &str,
    enabled: bool,
) -> Response {
    let size = egui::vec2(tokens.px(38.0), tokens.px(22.0));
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
    if resp.clicked() && enabled {
        *checked = !*checked;
        resp.mark_changed();
    }
    if ui.is_rect_visible(rect) {
        let radius = rect.height() * 0.5;
        let track = rect.shrink2(egui::vec2(tokens.px(1.0), tokens.px(1.0)));
        let track_radius = track.height() * 0.5;
        let (fill, stroke) = if !enabled {
            (
                mix(tokens.palette.surface_3, tokens.palette.bg, 0.4),
                Stroke::new(1.0, tokens.color(ColorRole::Disabled)),
            )
        } else if *checked {
            let fill = if resp.is_pointer_button_down_on() {
                tokens.palette.accent_strong
            } else if resp.hovered() {
                mix(tokens.palette.accent, tokens.palette.text, 0.08)
            } else {
                tokens.palette.accent
            };
            (fill, Stroke::NONE)
        } else if resp.hovered() {
            (
                tokens.palette.surface_hover,
                Stroke::new(1.0, tokens.palette.border_strong),
            )
        } else {
            (
                tokens.palette.surface_3,
                Stroke::new(1.0, tokens.palette.border_strong),
            )
        };
        ui.painter()
            .rect_filled(rect, radius, tokens.palette.surface_3);
        ui.painter().rect_filled(track, track_radius, fill);
        if !stroke.is_empty() {
            ui.painter()
                .rect_stroke(rect, radius, stroke, StrokeKind::Inside);
        }
        let thumb_size = tokens.px(16.0);
        let thumb_x = if *checked {
            rect.max.x - tokens.px(3.0) - thumb_size
        } else {
            rect.min.x + tokens.px(3.0)
        };
        let thumb_rect = egui::Rect::from_min_size(
            egui::pos2(thumb_x, rect.center().y - thumb_size * 0.5),
            egui::vec2(thumb_size, thumb_size),
        );
        let thumb_color = if !enabled {
            tokens.color(ColorRole::Disabled)
        } else if *checked {
            tokens.palette.on_accent
        } else {
            tokens.palette.text_2
        };
        ui.painter()
            .circle_filled(thumb_rect.center(), thumb_size * 0.5, thumb_color);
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
    if options.is_empty() {
        return false;
    }
    let pad = tokens.px(3.0);
    let gap = tokens.px(2.0);
    let seg_h = tokens.px(24.0);
    let h = tokens.px(32.0);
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
    let mut x = outer.min.x + pad;
    let mut changed = false;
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
        let selected = *active == index;
        resp.widget_info(|| {
            WidgetInfo::selected(egui::Role::Button, enabled, selected, (*label).to_owned())
        });
        let seg_radius = tokens.px(6.0);
        let bg = if !enabled {
            Color32::TRANSPARENT
        } else if selected {
            tokens.palette.accent_soft
        } else if resp.hovered() {
            tokens.palette.surface_hover
        } else {
            Color32::TRANSPARENT
        };
        if bg != Color32::TRANSPARENT {
            ui.painter().rect_filled(rect, seg_radius, bg);
        }
        let color = if !enabled {
            tokens.color(ColorRole::Disabled)
        } else if selected {
            tokens.palette.accent
        } else if resp.hovered() {
            tokens.palette.text
        } else {
            tokens.palette.text_2
        };
        let galley =
            typography::layout_no_wrap(ui.painter(), tokens, TypeStyle::SmallButton, color, label);
        let pos = egui::pos2(
            rect.center().x - galley.size().x * 0.5,
            rect.center().y - galley.size().y * 0.5,
        );
        ui.painter().galley(pos, galley, color);
        if resp.clicked() && enabled {
            clicked = Some(index);
        }
        if selected && resp.has_focus() && enabled {
            focus_ring(ui.painter(), rect, seg_radius, tokens);
        }
        x += width + gap;
    }
    if let Some(index) = clicked
        && index != *active
    {
        *active = index;
        changed = true;
    }
    changed
}

pub(crate) fn slider(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    value: &mut f32,
    range: RangeInclusive<f32>,
    width: f32,
    name: &str,
    enabled: bool,
) -> Response {
    let min = *range.start();
    let max = *range.end();
    let span = (max - min).max(f32::EPSILON);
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
    if enabled
        && (resp.dragged() || resp.clicked())
        && let Some(pos) = resp.interact_pointer_pos()
    {
        let t = ((pos.x - rect.min.x) / w.max(1.0)).clamp(0.0, 1.0);
        *value = (min + span * t).clamp(min, max);
        resp.mark_changed();
    }
    let norm = ((*value - min) / span).clamp(0.0, 1.0);
    resp.widget_info(|| WidgetInfo::slider(enabled, norm as f64, name.to_owned()));
    if ui.is_rect_visible(rect) {
        let radius = h * 0.5;
        let track_fill = if enabled {
            tokens.palette.surface_3
        } else {
            mix(tokens.palette.surface_3, tokens.palette.bg, 0.4)
        };
        ui.painter().rect_filled(rect, radius, track_fill);
        let thumb_r = tokens.px(9.0);
        let center_x =
            (rect.min.x + norm * rect.width()).clamp(rect.min.x + thumb_r, rect.max.x - thumb_r);
        let accent = if enabled {
            tokens.palette.accent
        } else {
            tokens.color(ColorRole::Disabled)
        };
        let fill_rect = egui::Rect::from_min_max(rect.min, egui::pos2(center_x, rect.max.y));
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
    let h = tokens.px(32.0);
    let radius = tokens.px(8.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(w, h), Sense::hover());
    let mut resp = ui.interact(
        rect,
        ui.scope_id().with((id_salt, "combo")),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    if enabled {
        resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    }
    let selected_label = options.get(*selected).copied().unwrap_or("");
    resp.widget_info(|| {
        WidgetInfo::labeled(egui::Role::ComboBox, enabled, selected_label.to_owned())
    });
    let mut changed = false;
    if ui.is_rect_visible(rect) {
        let bg = if !enabled {
            mix(tokens.palette.surface_2, tokens.palette.bg, 0.35)
        } else if resp.hovered() {
            tokens.palette.surface_hover
        } else {
            tokens.palette.surface_2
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
        let galley = typography::layout_no_wrap(
            ui.painter(),
            tokens,
            TypeStyle::Body,
            color,
            selected_label,
        );
        let text_rect = egui::Rect::from_min_max(
            egui::pos2(rect.min.x + tokens.px(11.0), rect.min.y),
            egui::pos2(rect.max.x - tokens.px(32.0), rect.max.y),
        );
        let pos = egui::pos2(text_rect.min.x, rect.center().y - galley.size().y * 0.5);
        ui.painter()
            .with_clip_rect(text_rect)
            .galley(pos, galley, color);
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
    let popup = egui::Popup::from_toggle_button_response(&resp)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClick)
        .width(w)
        .show(|ui| {
            let frame = egui::Frame::new()
                .fill(tokens.palette.surface)
                .stroke(Stroke::new(1.0, tokens.palette.border_strong))
                .corner_radius(radius)
                .inner_margin(egui::Margin::same(tokens.px(4.0).round() as i8));
            frame.show(ui, |ui| {
                ui.set_min_width((w - tokens.px(8.0)).max(1.0));
                ui.spacing_mut().item_spacing.y = tokens.px(2.0);
                for (index, label) in options.iter().enumerate() {
                    let row_w = (w - tokens.px(8.0)).max(1.0);
                    let row_h = tokens.px(28.0);
                    let (row_rect, row) =
                        ui.allocate_exact_size(egui::vec2(row_w, row_h), Sense::click());
                    let is_selected = *selected == index;
                    row.widget_info(|| {
                        WidgetInfo::selected(
                            egui::Role::Button,
                            true,
                            is_selected,
                            (*label).to_owned(),
                        )
                    });
                    let bg = if is_selected {
                        tokens.palette.accent_soft
                    } else if row.hovered() {
                        tokens.palette.surface_hover
                    } else {
                        Color32::TRANSPARENT
                    };
                    if bg != Color32::TRANSPARENT {
                        ui.painter().rect_filled(row_rect, tokens.px(6.0), bg);
                    }
                    let color = if is_selected {
                        tokens.palette.accent
                    } else {
                        tokens.palette.text
                    };
                    let _ = typography::paint_line(
                        ui.painter(),
                        tokens,
                        TypeStyle::Body,
                        color,
                        label,
                        row_rect,
                        false,
                    );
                    if row.clicked() {
                        *selected = index;
                        changed = true;
                        ui.close();
                    }
                }
            });
        });
    let _ = popup;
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
    let w = width * tokens.factor;
    let h = tokens.px(32.0);
    let radius = tokens.px(8.0);
    let (rect, mut resp) = ui.allocate_exact_size(egui::vec2(w, h), Sense::hover());
    resp.widget_info(|| {
        WidgetInfo::labeled(egui::Role::SpinButton, enabled, format!("{name}: {value}"))
    });
    if ui.is_rect_visible(rect) {
        let bg = if enabled {
            tokens.palette.surface_2
        } else {
            mix(tokens.palette.surface_2, tokens.palette.bg, 0.35)
        };
        ui.painter().rect_filled(rect, radius, bg);
        let btn_w = tokens.px(30.0);
        let minus_rect = egui::Rect::from_min_size(rect.min, egui::vec2(btn_w, h));
        let plus_rect = egui::Rect::from_min_size(
            egui::pos2(rect.max.x - btn_w, rect.min.y),
            egui::vec2(btn_w, h),
        );
        let minus = ui.interact(
            minus_rect,
            ui.scope_id().with((name, "minus")),
            if enabled {
                Sense::click()
            } else {
                Sense::hover()
            },
        );
        let plus = ui.interact(
            plus_rect,
            ui.scope_id().with((name, "plus")),
            if enabled {
                Sense::click()
            } else {
                Sense::hover()
            },
        );
        if minus.clicked() && enabled {
            *value = (*value - step).clamp(*range.start(), *range.end());
            resp.mark_changed();
        }
        if plus.clicked() && enabled {
            *value = (*value + step).clamp(*range.start(), *range.end());
            resp.mark_changed();
        }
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
        let value_rect = egui::Rect::from_min_max(
            egui::pos2(rect.min.x + btn_w, rect.min.y),
            egui::pos2(rect.max.x - btn_w, rect.max.y),
        );
        let color = if enabled {
            tokens.palette.text
        } else {
            tokens.color(ColorRole::Disabled)
        };
        let _ = typography::paint_line(
            ui.painter(),
            tokens,
            TypeStyle::Button,
            color,
            &value.to_string(),
            value_rect,
            true,
        );
        if resp.has_focus() && enabled {
            focus_ring(ui.painter(), rect, radius, tokens);
        }
    }
    resp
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
    let w = width * tokens.factor;
    let h = tokens.px(32.0);
    let radius = tokens.px(8.0);
    let (rect, mut resp) = ui.allocate_exact_size(egui::vec2(w, h), Sense::hover());
    resp.widget_info(|| {
        WidgetInfo::labeled(
            egui::Role::SpinButton,
            enabled,
            format!("{name}: {value:.decimals$}"),
        )
    });
    if ui.is_rect_visible(rect) {
        let bg = if enabled {
            tokens.palette.surface_2
        } else {
            mix(tokens.palette.surface_2, tokens.palette.bg, 0.35)
        };
        ui.painter().rect_filled(rect, radius, bg);
        let btn_w = tokens.px(28.0);
        let minus_rect = egui::Rect::from_min_size(rect.min, egui::vec2(btn_w, h));
        let plus_rect = egui::Rect::from_min_size(
            egui::pos2(rect.max.x - btn_w, rect.min.y),
            egui::vec2(btn_w, h),
        );
        let minus = ui.interact(
            minus_rect,
            ui.scope_id().with((name, "minus")),
            if enabled {
                Sense::click()
            } else {
                Sense::hover()
            },
        );
        let plus = ui.interact(
            plus_rect,
            ui.scope_id().with((name, "plus")),
            if enabled {
                Sense::click()
            } else {
                Sense::hover()
            },
        );
        if minus.clicked() && enabled {
            let scale = 10f32.powi(decimals as i32);
            let next = ((*value - step) * scale).round() / scale;
            *value = next.clamp(*range.start(), *range.end());
            resp.mark_changed();
        }
        if plus.clicked() && enabled {
            let scale = 10f32.powi(decimals as i32);
            let next = ((*value + step) * scale).round() / scale;
            *value = next.clamp(*range.start(), *range.end());
            resp.mark_changed();
        }
        for (r, hit, icon) in [
            (minus_rect, &minus, egui_material_icons::icons::ICON_REMOVE),
            (plus_rect, &plus, egui_material_icons::icons::ICON_ADD),
        ] {
            if hit.hovered() && enabled {
                ui.painter()
                    .rect_filled(r, tokens.px(6.0), tokens.palette.surface_3);
            }
            let color = if !enabled {
                tokens.color(ColorRole::Disabled)
            } else if hit.hovered() {
                tokens.palette.text
            } else {
                tokens.palette.text_3
            };
            paint_icon(ui.painter(), tokens, icon, color, r.center(), 16.0);
        }
        let value_rect = egui::Rect::from_min_max(
            egui::pos2(rect.min.x + btn_w, rect.min.y),
            egui::pos2(rect.max.x - btn_w, rect.max.y),
        );
        let color = if enabled {
            tokens.palette.text
        } else {
            tokens.color(ColorRole::Disabled)
        };
        let text = format!("{value:.decimals$}");
        let _ = typography::paint_line(
            ui.painter(),
            tokens,
            TypeStyle::Button,
            color,
            &text,
            value_rect,
            true,
        );
        if resp.has_focus() && enabled {
            focus_ring(ui.painter(), rect, radius, tokens);
        }
    }
    resp
}
