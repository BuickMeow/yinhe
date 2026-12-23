//! 设置窗口专用的布局与控件原语（对齐 Yinhe Studio 设计稿）。
//!
//! 只服务设置目录：卡片 surface 圆角 12、行内边距 14×12、标题 13/600、
//! 说明 12 次要色、小按钮 28 高、图标按钮、分段控件与搜索框。
//! 共享的 `widgets::rows` 仍留给其他对话框，这里不改变其行为。

use eframe::egui;
use egui_material_icons::MaterialIcon;

use crate::scaling::scaled_font;
use crate::ui_kit::components;
use crate::ui_kit::controls;
use crate::ui_kit::layout::{Padding, SlotRow};
use crate::ui_kit::tokens::Tokens;
use crate::ui_kit::typography::{self, TypeStyle};

/// 设置分组卡片（无边框控件表面色、12px 圆角）。行自带 14×12 内边距。
pub(crate) fn set_card<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    set_card_padded(ui, 0.0, 0.0, add)
}

/// 带指定内边距的设置卡片（提示卡、设备卡、快捷键键盘卡等）。
pub(crate) fn set_card_padded<R>(
    ui: &mut egui::Ui,
    pad_x: f32,
    pad_y: f32,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let tokens = Tokens::active(ui.ctx());
    components::panel_card(ui, &tokens, pad_x, pad_y, add).inner
}

/// 仅有说明文字的提示卡片（设计稿 `.set-group padding:14` + caption）。
pub(crate) fn note_card(ui: &mut egui::Ui, text: &str) {
    let tokens = Tokens::active(ui.ctx());
    components::panel_card(ui, &tokens, 14.0, 14.0, |ui| {
        let width = ui.available_width().max(1.0);
        let _ = typography::text_wrapped(
            ui,
            &tokens,
            TypeStyle::Body,
            tokens.palette.text_2,
            text,
            width,
        );
    });
}

/// 卡片组之间的分隔：上下 16 间距 + 1px 主题边线（设计稿 `.set-sep`）。
pub(crate) fn set_separator(ui: &mut egui::Ui) {
    let tokens = Tokens::active(ui.ctx());
    let gap = tokens.px(16.0);
    ui.add_space(gap);
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.0), egui::Sense::hover());
    ui.painter().rect_filled(rect, 0.0, tokens.palette.border);
    ui.add_space(gap);
}

/// 设置行：左侧 13/600 标题 + 12 次要色说明，右侧控件（垂直居中）。
pub(crate) fn set_row(
    ui: &mut egui::Ui,
    title: &str,
    hint: &str,
    add_control: impl FnOnce(&mut egui::Ui),
) {
    row_impl(ui, title, hint, add_control);
}

/// 无说明文字的设置行。
pub(crate) fn set_row_plain(
    ui: &mut egui::Ui,
    title: &str,
    add_control: impl FnOnce(&mut egui::Ui),
) {
    row_impl(ui, title, "", add_control);
}

fn row_impl(ui: &mut egui::Ui, title: &str, hint: &str, add_control: impl FnOnce(&mut egui::Ui)) {
    let tokens = Tokens::active(ui.ctx());
    components::settings_row(ui, &tokens, title, hint, true, |ui| {
        ui.spacing_mut().item_spacing.x = tokens.px(8.0);
        ui.name_inputs(title, |ui| {
            ui.spacing_mut().item_spacing.x = tokens.px(8.0);
            add_control(ui);
        });
    });
}

/// D5 设置行（槽位版）：单行标题 + 固定宽度右侧控件列，步长 32，左右内边距 14。
/// 右侧控件宽度在排布前确定，内部控件不再反向决定行内几何。
pub(crate) fn set_row_slot(
    ui: &mut egui::Ui,
    title: &str,
    control_width: f32,
    add_control: impl FnOnce(&mut egui::Ui),
) {
    let tokens = Tokens::active(ui.ctx());
    let row = SlotRow::new()
        .fraction(1.0)
        .fixed(control_width)
        .gap(tokens.px(12.0))
        .height(tokens.px(32.0))
        .padding(Padding {
            left: tokens.px(14.0),
            right: tokens.px(14.0),
            top: 0.0,
            bottom: 0.0,
        });
    row.show(ui, &[], |cells| {
        cells.child(0, egui::Layout::left_to_right(egui::Align::Center), |ui| {
            let rect = ui.max_rect();
            let galley = typography::layout_truncated(
                ui.painter(),
                &tokens,
                TypeStyle::Body,
                tokens.palette.text,
                title,
                rect.width(),
            );
            let pos = egui::pos2(rect.min.x, rect.center().y - galley.size().y * 0.5);
            ui.painter().galley(pos, galley, tokens.palette.text);
        });
        cells.child(1, egui::Layout::top_down(egui::Align::Min), add_control);
    });
}

pub(crate) fn section_kicker(ui: &mut egui::Ui, text: &str) {
    let tokens = Tokens::active(ui.ctx());
    let _ = typography::text_colored(
        ui,
        &tokens,
        TypeStyle::SectionKicker,
        tokens.palette.text_3,
        text,
    );
}

/// 右侧小号弱化文字（百分比、路径等），固定宽度右对齐。
pub(crate) fn value_text(ui: &mut egui::Ui, text: &str, width: f32) -> egui::Response {
    let tokens = Tokens::active(ui.ctx());
    let h = crate::widgets::control::h(ui.ctx());
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(width, h), egui::Sense::hover());
    let galley = typography::layout_no_wrap(
        ui.painter(),
        &tokens,
        TypeStyle::Micro,
        tokens.palette.text_3,
        text,
    );
    let pos = egui::pos2(
        rect.max.x - galley.size().x,
        rect.center().y - galley.size().y * 0.5,
    );
    ui.painter().galley(pos, galley, tokens.palette.text_3);
    resp
}

#[derive(Clone, Copy)]
pub(crate) enum ButtonTone {
    Primary,
    Ghost,
    Neutral,
    Danger,
}

/// 图标 + 文案按钮的布局作业：`icon_text_button` 与其槽位宽度测量共用。
fn icon_text_button_job(
    ctx: &egui::Context,
    icon: Option<MaterialIcon>,
    text: &str,
    small: bool,
) -> egui::text::LayoutJob {
    let scale = |v: f32| scaled_font(ctx, v);
    let font_size = scale(if small {
        crate::theme::BODY_FONT
    } else {
        crate::theme::SUB_TITLE_FONT
    });
    let gap = scale(if small { 5.0 } else { 6.0 });
    let icon_size = scale(if small { 15.0 } else { 16.0 });

    let mut job = egui::text::LayoutJob::default();
    job.wrap.max_width = f32::INFINITY;
    job.wrap.max_rows = 1;
    if let Some(icon) = icon {
        job.append(
            icon.codepoint,
            0.0,
            egui::text::TextFormat {
                font_id: egui::FontId::new(icon_size, icon.font_family()),
                color: egui::Color32::PLACEHOLDER,
                valign: egui::Align::Center,
                ..Default::default()
            },
        );
        if !text.is_empty() {
            job.append(
                text,
                gap,
                egui::text::TextFormat {
                    font_id: egui::FontId::proportional(font_size),
                    color: egui::Color32::PLACEHOLDER,
                    valign: egui::Align::Center,
                    ..Default::default()
                },
            );
        }
    } else {
        job.append(
            text,
            0.0,
            egui::text::TextFormat {
                font_id: egui::FontId::proportional(font_size),
                color: egui::Color32::PLACEHOLDER,
                valign: egui::Align::Center,
                ..Default::default()
            },
        );
    }
    job
}

/// 图标按钮的自然宽度（含两侧内边距），供槽位列测量复用。
pub(crate) fn icon_text_button_width(
    ui: &egui::Ui,
    icon: Option<MaterialIcon>,
    text: &str,
    small: bool,
) -> f32 {
    let ctx = ui.ctx();
    let pad_x = scaled_font(ctx, if small { 10.0 } else { 14.0 });
    let job = icon_text_button_job(ctx, icon, text, small);
    let galley = ui.fonts_mut(|f| f.layout_job(job));
    galley.size().x + pad_x * 2.0
}

/// 设计稿按钮：可选前置 Material 图标 + 文案、无边框、小号 28 / 标准 32 高。
pub(crate) fn icon_text_button(
    ui: &mut egui::Ui,
    icon: Option<MaterialIcon>,
    text: &str,
    tone: ButtonTone,
    small: bool,
) -> egui::Response {
    let ctx = ui.ctx().clone();
    let scale = |v: f32| scaled_font(&ctx, v);
    let h = scale(if small { 28.0 } else { 32.0 });

    let job = icon_text_button_job(&ctx, icon, text, small);
    let galley = ui.fonts_mut(|f| f.layout_job(job));
    let size = egui::vec2(
        galley.size().x + scale(if small { 10.0 } else { 14.0 }) * 2.0,
        h,
    );
    let enabled = ui.is_enabled();
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    let resp = if enabled {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    };
    resp.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::Role::Button,
            enabled,
            if text.is_empty() {
                icon.map(|i| i.codepoint).unwrap_or("")
            } else {
                text
            },
        )
    });

    if ui.is_rect_visible(rect) {
        let accent = crate::theme::accent();
        let radius = scale(if small { 7.0 } else { 8.0 });
        let (bg, fg) = match tone {
            ButtonTone::Primary => {
                let bg = if !enabled {
                    accent.gamma_multiply(0.45)
                } else if resp.is_pointer_button_down_on() {
                    crate::theme::accent_strong()
                } else if resp.hovered() {
                    crate::theme::accent_hover()
                } else {
                    accent
                };
                (bg, crate::theme::contrast_text(accent))
            }
            ButtonTone::Ghost => {
                let bg = if !enabled {
                    egui::Color32::TRANSPARENT
                } else if resp.is_pointer_button_down_on() || resp.hovered() {
                    crate::theme::hover_color(crate::theme::btn_bg())
                } else {
                    egui::Color32::TRANSPARENT
                };
                let fg = if !enabled {
                    crate::theme::text_disabled()
                } else if resp.hovered() {
                    crate::theme::text_primary()
                } else {
                    crate::theme::text_secondary()
                };
                (bg, fg)
            }
            ButtonTone::Neutral => {
                let base = crate::theme::btn_bg();
                let bg = if !enabled {
                    base
                } else if resp.is_pointer_button_down_on() {
                    crate::theme::pressed_color(base)
                } else if resp.hovered() {
                    crate::theme::hover_color(base)
                } else {
                    base
                };
                let fg = if enabled {
                    crate::theme::text_primary()
                } else {
                    crate::theme::text_disabled()
                };
                (bg, fg)
            }
            ButtonTone::Danger => {
                let bg = if !enabled {
                    egui::Color32::TRANSPARENT
                } else if resp.is_pointer_button_down_on() {
                    crate::theme::hover_color(crate::theme::danger_soft())
                } else if resp.hovered() {
                    crate::theme::danger_soft()
                } else {
                    egui::Color32::TRANSPARENT
                };
                let fg = if enabled {
                    crate::theme::danger_text_bright()
                } else {
                    crate::theme::text_disabled()
                };
                (bg, fg)
            }
        };
        if bg != egui::Color32::TRANSPARENT {
            ui.painter().rect_filled(rect, radius, bg);
        }
        ui.painter()
            .galley(rect.center() - galley.size() * 0.5, galley, fg);
        if resp.has_focus() {
            crate::widgets::a11y::paint_focus_ring(ui, rect, radius);
        }
    }
    resp
}

/// 方形图标按钮（快捷键行的 +/×、列表删除等），复用 UI Kit IconButton。
pub(crate) fn square_icon_button(
    ui: &mut egui::Ui,
    icon: MaterialIcon,
    size: f32,
    label: &str,
    enabled: bool,
) -> egui::Response {
    let tokens = Tokens::active(ui.ctx());
    controls::icon_button_sized(ui, &tokens, icon, label, false, enabled, size)
}

/// 分段控件：Material 图标 + 文字，容器柔色底、活跃段浅强调底。
pub(crate) fn icon_segmented(
    ui: &mut egui::Ui,
    items: &[(MaterialIcon, &str)],
    active: Option<usize>,
    h: f32,
    id_salt: &str,
) -> Option<usize> {
    let ctx = ui.ctx().clone();
    let scale = |v: f32| scaled_font(&ctx, v);
    let font_size = scale(crate::theme::BODY_FONT);
    let icon_size = scale(15.0);
    let seg_pad_x = scale(12.0);
    let seg_gap = scale(5.0);
    let container_pad = scale(3.0);

    let mut seg_widths = Vec::with_capacity(items.len());
    for (icon, label) in items {
        let mut job = egui::text::LayoutJob::default();
        job.wrap.max_width = f32::INFINITY;
        job.wrap.max_rows = 1;
        job.append(
            icon.codepoint,
            0.0,
            egui::text::TextFormat {
                font_id: egui::FontId::new(icon_size, icon.font_family()),
                color: egui::Color32::PLACEHOLDER,
                valign: egui::Align::Center,
                ..Default::default()
            },
        );
        job.append(
            label,
            seg_gap,
            egui::text::TextFormat {
                font_id: egui::FontId::proportional(font_size),
                color: egui::Color32::PLACEHOLDER,
                valign: egui::Align::Center,
                ..Default::default()
            },
        );
        let galley = ui.fonts_mut(|f| f.layout_job(job));
        seg_widths.push(galley.size().x + seg_pad_x * 2.0);
    }
    let total_w: f32 = seg_widths.iter().sum::<f32>() + container_pad * 2.0;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(total_w, h), egui::Sense::hover());
    let painter = ui.painter().clone();
    painter.rect_filled(rect, scale(8.0), crate::theme::btn_bg());

    let mut clicked = None;
    let mut seg_rects = Vec::with_capacity(items.len());
    let mut seg_responses = Vec::with_capacity(items.len());
    let mut x = rect.min.x + container_pad;
    let inner_h = (h - container_pad * 2.0).max(1.0);
    for (i, seg_w) in seg_widths.iter().enumerate() {
        let seg_rect = egui::Rect::from_min_size(
            egui::pos2(x, rect.min.y + container_pad),
            egui::vec2(*seg_w, inner_h),
        );
        let resp = ui.interact(
            seg_rect,
            ui.scope_id().with(("settings_segmented_seg", id_salt, i)),
            egui::Sense::click(),
        );
        resp.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::Role::Button,
                ui.is_enabled(),
                Some(i) == active,
                items[i].1,
            )
        });
        if resp.hovered() {
            resp.clone().on_hover_cursor(egui::CursorIcon::PointingHand);
        }
        if resp.clicked() {
            clicked = Some(i);
        }
        seg_rects.push(seg_rect);
        seg_responses.push(resp);
        x += seg_w;
    }

    let selected_idx = clicked.or(active);
    let tint = yinhe_theme::egui_colors::mix(crate::theme::btn_bg(), crate::theme::accent(), 0.16);
    for (i, seg_rect) in seg_rects.iter().enumerate() {
        if Some(i) != selected_idx && seg_responses[i].hovered() {
            painter.rect_filled(
                *seg_rect,
                scale(6.0),
                crate::theme::hover_color(crate::theme::btn_bg()),
            );
        }
    }
    if let Some(i) = selected_idx
        && let Some(seg_rect) = seg_rects.get(i)
    {
        let indicator = crate::ui_kit::animation::animate_rect(
            &ctx,
            ui.scope_id()
                .with(("settings_segmented_indicator", id_salt)),
            *seg_rect,
            crate::ui_kit::animation::duration::MOVE,
            clicked.is_some() && clicked != active,
        );
        painter.rect_filled(indicator, scale(6.0), tint);
    }

    for (i, ((icon, label), seg_rect)) in items.iter().zip(seg_rects.iter()).enumerate() {
        let selected = Some(i) == selected_idx;
        let color = if selected {
            crate::theme::accent_text()
        } else {
            crate::theme::text_secondary()
        };
        let mut job = egui::text::LayoutJob::default();
        job.wrap.max_width = f32::INFINITY;
        job.wrap.max_rows = 1;
        job.append(
            icon.codepoint,
            0.0,
            egui::text::TextFormat {
                font_id: egui::FontId::new(icon_size, icon.font_family()),
                color,
                valign: egui::Align::Center,
                ..Default::default()
            },
        );
        job.append(
            label,
            seg_gap,
            egui::text::TextFormat {
                font_id: egui::FontId::proportional(font_size),
                color,
                valign: egui::Align::Center,
                ..Default::default()
            },
        );
        let galley = ui.fonts_mut(|f| f.layout_job(job));
        painter.galley(seg_rect.center() - galley.size() * 0.5, galley, color);
        if seg_responses[i].has_focus() {
            crate::widgets::a11y::paint_focus_ring(ui, *seg_rect, scale(6.0));
        }
    }
    clicked
}

/// 主题筛选标签（全部 / 收藏）：26 高 UI Kit 小型页签。
pub(crate) fn filter_tab(ui: &mut egui::Ui, text: &str, active: bool) -> egui::Response {
    let tokens = Tokens::active(ui.ctx());
    let galley = typography::layout_no_wrap(
        ui.painter(),
        &tokens,
        TypeStyle::Label,
        tokens.palette.text,
        text,
    );
    let pad_x = tokens.px(10.0);
    let h = tokens.px(26.0);
    let (rect, resp) = ui.allocate_exact_size(
        egui::vec2(galley.size().x + pad_x * 2.0, h),
        egui::Sense::click(),
    );
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), active, text)
    });
    if ui.is_rect_visible(rect) {
        let radius = tokens.px(7.0);
        if active {
            ui.painter()
                .rect_filled(rect, radius, tokens.palette.accent_soft);
        } else if resp.hovered() {
            ui.painter()
                .rect_filled(rect, radius, tokens.palette.surface_hover);
        }
        let color = if active {
            tokens.palette.accent_text
        } else if resp.hovered() {
            tokens.palette.text
        } else {
            tokens.palette.text_3
        };
        let galley =
            typography::layout_no_wrap(ui.painter(), &tokens, TypeStyle::Label, color, text);
        ui.painter()
            .galley(rect.center() - galley.size() * 0.5, galley, color);
        if resp.has_focus() {
            ui.painter().rect_stroke(
                rect.expand(tokens.px(2.0)),
                radius + tokens.px(2.0),
                egui::Stroke::new(tokens.px(1.5), tokens.palette.accent_border),
                egui::StrokeKind::Inside,
            );
        }
    }
    resp
}

/// 纯文字链接按钮（如「查看全部 18 ›」），UI Kit tokens 颜色与字体。
pub(crate) fn text_link_button(
    ui: &mut egui::Ui,
    text: &str,
    icon: MaterialIcon,
) -> egui::Response {
    let tokens = Tokens::active(ui.ctx());
    let font_size = tokens.px(13.0);
    let icon_size = tokens.px(14.0);
    let gap = tokens.px(2.0);
    let mut job = egui::text::LayoutJob::default();
    job.wrap.max_width = f32::INFINITY;
    job.wrap.max_rows = 1;
    job.append(
        text,
        0.0,
        egui::text::TextFormat {
            font_id: egui::FontId::new(font_size, typography::family_for_weight(500)),
            color: egui::Color32::PLACEHOLDER,
            ..Default::default()
        },
    );
    job.append(
        icon.codepoint,
        gap,
        egui::text::TextFormat {
            font_id: egui::FontId::new(icon_size, icon.font_family()),
            color: egui::Color32::PLACEHOLDER,
            ..Default::default()
        },
    );
    let galley = ui.fonts_mut(|f| f.layout_job(job));
    let h = tokens.px(26.0);
    let pad_x = tokens.px(6.0);
    let (rect, resp) = ui.allocate_exact_size(
        egui::vec2(galley.size().x + pad_x * 2.0, h),
        egui::Sense::click(),
    );
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), text));
    if ui.is_rect_visible(rect) {
        if resp.hovered() {
            ui.painter()
                .rect_filled(rect, tokens.px(7.0), tokens.palette.surface_hover);
        }
        let color = if resp.hovered() {
            tokens.palette.accent_text
        } else {
            tokens.palette.text_2
        };
        ui.painter()
            .galley(rect.center() - galley.size() * 0.5, galley, color);
        if resp.has_focus() {
            ui.painter().rect_stroke(
                rect.expand(tokens.px(2.0)),
                tokens.px(9.0),
                egui::Stroke::new(tokens.px(1.5), tokens.palette.accent_border),
                egui::StrokeKind::Inside,
            );
        }
    }
    resp
}

/// 按候选文案实测下拉宽度（含左右内边距与右侧箭头），贴合设计稿的内容宽度。
pub(crate) fn combo_width_for<'a>(ui: &egui::Ui, labels: impl IntoIterator<Item = &'a str>) -> f32 {
    let tokens = crate::ui_kit::tokens::Tokens::active(ui.ctx());
    crate::ui_kit::controls::combo_natural_width(ui.ctx(), &tokens, labels, ui.available_width())
}

/// 内容宽度自适应下拉（UI Kit ComboBox）。
pub(crate) fn settings_combo_select<T: PartialEq + Clone>(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash + std::fmt::Debug,
    selected: &mut T,
    options: &[(T, String)],
) -> bool {
    let tokens = Tokens::active(ui.ctx());
    if options.is_empty() {
        return false;
    }
    let labels: Vec<String> = options.iter().map(|(_, label)| label.clone()).collect();
    let label_refs: Vec<&str> = labels.iter().map(String::as_str).collect();
    let mut index = options
        .iter()
        .position(|(value, _)| *value == *selected)
        .unwrap_or(0);
    let width = combo_width_for(ui, labels.iter().map(String::as_str)) / tokens.factor;
    let salt = format!("{id:?}");
    if controls::combo_box(ui, &tokens, &mut index, &label_refs, width, &salt, true) {
        *selected = options[index.min(options.len() - 1)].0.clone();
        true
    } else {
        false
    }
}
