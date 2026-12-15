//! 分段开关（segmented control）通用绘制。
//!
//! 原属 PR 顶部工具栏私有实现，键数选择器迁到播放栏后两边共用。

use eframe::egui;
use rust_i18n::t;

/// 实测一段文字所需宽度（含按钮内边距，向上取整并留 1px 余量）。
pub(crate) fn segment_label_width(ui: &egui::Ui, label: &str, font_size: f32, min_w: f32) -> f32 {
    let text_w = ui.fonts_mut(|f| {
        f.layout_no_wrap(
            label.to_owned(),
            egui::FontId::proportional(font_size),
            egui::Color32::PLACEHOLDER,
        )
        .size()
        .x
    });
    (text_w + ui.spacing().button_padding.x * 2.0)
        .max(min_w)
        .ceil()
        + 1.0
}

/// 实测一个 Material 图标段所需宽度（口径同 [`segment_label_width`]）。
fn segment_icon_width(
    ui: &egui::Ui,
    icon: egui_material_icons::MaterialIcon,
    font_size: f32,
    min_w: f32,
) -> f32 {
    let text_w = ui.fonts_mut(|f| {
        f.layout_no_wrap(
            icon.codepoint.to_string(),
            egui::FontId::new(font_size, icon.font_family()),
            egui::Color32::PLACEHOLDER,
        )
        .size()
        .x
    });
    (text_w + ui.spacing().button_padding.x * 2.0)
        .max(min_w)
        .ceil()
        + 1.0
}

pub(crate) fn segmented_labels_width(
    ui: &egui::Ui,
    labels: &[&str],
    font_size: f32,
    min_w: f32,
) -> f32 {
    labels
        .iter()
        .map(|label| segment_label_width(ui, label, font_size, min_w))
        .sum()
}

pub(crate) fn segmented_icons_width(
    ui: &egui::Ui,
    icons: &[egui_material_icons::MaterialIcon],
    font_size: f32,
    min_w: f32,
) -> f32 {
    icons
        .iter()
        .map(|&icon| segment_icon_width(ui, icon, font_size, min_w))
        .sum()
}

/// 分段开关：整组带背景，选中段填 selected_bg；段间竖线为直角，不随圆角弯曲。
///
/// 每段宽度按实际字形测量后再分配：字体度量偏大时把整组撑到右缘外，
/// 曾被裁掉最后一个字（如「256」）。
///
/// `labels` 从左到右排列；返回被点击的段下标。
#[allow(clippy::too_many_arguments)]
pub(crate) fn segmented(
    ui: &mut egui::Ui,
    labels: &[&str],
    active: Option<usize>,
    seg_w: f32,
    h: f32,
    font_size: f32,
    id_salt: &str,
) -> Option<usize> {
    let segments: Vec<(egui::WidgetText, f32)> = labels
        .iter()
        .enumerate()
        .map(|(i, label)| {
            let color = if Some(i) == active {
                crate::theme::accent_active()
            } else {
                crate::theme::text_primary()
            };
            (
                egui::RichText::new(*label)
                    .size(font_size)
                    .color(color)
                    .into(),
                segment_label_width(ui, label, font_size, seg_w),
            )
        })
        .collect();
    segmented_widgets(ui, &segments, active, h, id_salt, &[])
}

/// 双联图标分段开关（Material Icons，用于横向/纵向切换）。
///
/// 宽度分配与 [`segmented`] 一致：先实测图标宽度，再按实测总宽分配，
/// 保证整组不会越过工具栏右缘。
#[allow(clippy::too_many_arguments)]
pub(crate) fn segmented_icons(
    ui: &mut egui::Ui,
    icons: &[egui_material_icons::MaterialIcon],
    active: Option<usize>,
    seg_w: f32,
    h: f32,
    font_size: f32,
    id_salt: &str,
) -> Option<usize> {
    let segments: Vec<(egui::WidgetText, f32)> = icons
        .iter()
        .enumerate()
        .map(|(i, &icon)| {
            let color = if Some(i) == active {
                crate::theme::accent_active()
            } else {
                crate::theme::text_primary()
            };
            (
                icon.rich_text().size(font_size).color(color).into(),
                segment_icon_width(ui, icon, font_size, seg_w),
            )
        })
        .collect();
    let hints = [
        t!("menu.orientation.horizontal").to_string(),
        t!("menu.orientation.vertical").to_string(),
    ];
    segmented_widgets(ui, &segments, active, h, id_salt, &hints)
}

/// 分段开关的公共绘制：`segments` = (每段内容, 实测段宽)，`hints` 为逐段悬停提示。
pub(crate) fn segmented_widgets(
    ui: &mut egui::Ui,
    segments: &[(egui::WidgetText, f32)],
    active: Option<usize>,
    h: f32,
    id_salt: &str,
    hints: &[String],
) -> Option<usize> {
    let mut clicked = None;
    ui.push_id(id_salt, |ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        let width: f32 = segments.iter().map(|(_, w)| *w).sum();
        ui.allocate_ui_with_layout(
            egui::vec2(width, h),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                for (i, (text, w)) in segments.iter().enumerate() {
                    let radius = egui::CornerRadius {
                        nw: if i == 0 { 3 } else { 0 },
                        sw: if i == 0 { 3 } else { 0 },
                        ne: if i + 1 == segments.len() { 3 } else { 0 },
                        se: if i + 1 == segments.len() { 3 } else { 0 },
                    };
                    let resp = ui.add(
                        egui::Button::new(text.clone())
                            .selected(Some(i) == active)
                            .min_size(egui::vec2(*w, h))
                            .corner_radius(radius),
                    );
                    if resp.hovered() {
                        let resp = resp.clone().on_hover_cursor(egui::CursorIcon::PointingHand);
                        if let Some(hint) = hints.get(i) {
                            resp.on_hover_text(hint);
                        }
                    }
                    if resp.clicked() {
                        clicked = Some(i);
                    }
                }
            },
        );
    });
    clicked
}

/// Yinhe Studio 分段控件（仅弹窗/设置等新设计作用域使用，不改主工具栏旧样式）。
///
/// 外层为控件表面柔色容器，活跃段使用浅强调底与强调色文字，内段 6px 圆角。
#[allow(clippy::too_many_arguments)]
pub(crate) fn segmented_pill(
    ui: &mut egui::Ui,
    labels: &[&str],
    active: Option<usize>,
    seg_w: f32,
    h: f32,
    font_size: f32,
    id_salt: &str,
) -> Option<usize> {
    let segments: Vec<(egui::WidgetText, f32)> = labels
        .iter()
        .map(|label| {
            (
                egui::RichText::new(*label).size(font_size).into(),
                segment_label_width(ui, label, font_size, seg_w),
            )
        })
        .collect();
    segmented_pill_widgets(ui, &segments, active, h, id_salt)
}

fn segmented_pill_widgets(
    ui: &mut egui::Ui,
    segments: &[(egui::WidgetText, f32)],
    active: Option<usize>,
    h: f32,
    id_salt: &str,
) -> Option<usize> {
    let mut clicked = None;
    let ctx = ui.ctx().clone();
    let scale = |v: f32| crate::scaling::scaled_font(&ctx, v);
    let width: f32 = segments.iter().map(|(_, w)| *w).sum();
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, h), egui::Sense::hover());
    let pad = scale(2.0);
    let painter = ui.painter().clone();
    painter.rect_filled(rect, scale(8.0), crate::theme::btn_bg());
    let avail_w = (rect.width() - pad * 2.0).max(1.0);
    let total_w: f32 = segments.iter().map(|(_, w)| *w).sum::<f32>().max(1.0);
    let mut x = rect.min.x + pad;
    for (i, (text, w)) in segments.iter().enumerate() {
        let seg_w = avail_w * (*w / total_w);
        let seg_rect = egui::Rect::from_min_size(
            egui::pos2(x, rect.min.y + pad),
            egui::vec2(seg_w, h - pad * 2.0),
        );
        let resp = ui.interact(
            seg_rect,
            ui.scope_id().with(("segmented_pill_seg", id_salt, i)),
            egui::Sense::click(),
        );
        resp.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::Role::Button,
                ui.is_enabled(),
                Some(i) == active,
                text.text(),
            )
        });
        let selected = Some(i) == active;
        if selected {
            let tint = yinhe_theme::egui_colors::mix(
                crate::theme::control_bg(),
                crate::theme::accent_active(),
                0.16,
            );
            painter.rect_filled(seg_rect, scale(6.0), tint);
        } else if resp.hovered() {
            painter.rect_filled(
                seg_rect,
                scale(6.0),
                crate::theme::hover_color(crate::theme::btn_bg()),
            );
        }
        let color = if selected {
            crate::theme::accent_active()
        } else {
            crate::theme::text_secondary()
        };
        let galley = text.clone().into_galley(
            ui,
            Some(egui::TextWrapMode::Truncate),
            seg_rect.width(),
            egui::TextStyle::Body,
        );
        painter.galley(seg_rect.center() - galley.size() / 2.0, galley, color);
        if resp.has_focus() {
            crate::widgets::a11y::paint_focus_ring(ui, seg_rect, scale(6.0));
        }
        if resp.hovered() {
            resp.clone().on_hover_cursor(egui::CursorIcon::PointingHand);
        }
        if resp.clicked() {
            clicked = Some(i);
        }
        x += seg_w;
    }
    clicked
}
