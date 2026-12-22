//! AR / PR 独立量化选择器：磁吸开关 + 当前网格下拉。
//!
//! 两个选择器始终并列显示、各自记忆，避免跟随鼠标焦点错误改到另一个视图。
//! 磁吸关闭时保留并显示上次的非 Off 网格档位（`last`）。

use eframe::egui;
use egui_material_icons::icons::ICON_GRID_ON;
use rust_i18n::t;
use yinhe_editor_core::quantize::QuantizePreset;

/// 控件高与磁吸按钮宽都取 32：放进 36px 高岛里上下左右各留 2px，等距。
const CONTROL_H: f32 = crate::theme::ICON_BTN_SIZE;
const MAGNET_W: f32 = crate::theme::ICON_BTN_SIZE;
const FONT: f32 = 12.0;

/// 单个量化控件固定宽度（跟随界面字体缩放）。
pub(crate) fn width(ui: &egui::Ui) -> f32 {
    crate::scaling::scaled_font(ui.ctx(), 106.0)
}

/// 绘制并交互一个量化选择器；返回 true 表示 current/last 有变化。
#[allow(clippy::too_many_arguments)]
pub(crate) fn show(
    ui: &mut egui::Ui,
    prefix: &str,
    current: &mut QuantizePreset,
    last: &mut QuantizePreset,
    ppq: u32,
    auto_resolved: QuantizePreset,
    id_salt: &str,
    interactive: bool,
) -> (bool, bool) {
    let mut changed = false;
    let width = width(ui);
    let before = (*current, *last);
    let ctx = ui.ctx().clone();
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, CONTROL_H), egui::Sense::hover());
    let magnet_rect = egui::Rect::from_min_size(rect.min, egui::vec2(MAGNET_W, rect.height()));
    let value_rect =
        egui::Rect::from_min_max(egui::pos2(rect.min.x + MAGNET_W, rect.min.y), rect.max);
    let magnet_id = ui.make_persistent_id((id_salt, "magnet"));
    let value_id = ui.make_persistent_id((id_salt, "value"));
    let sense = if interactive {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let magnet = ui.interact(magnet_rect, magnet_id, sense);
    let value = ui.interact(value_rect, value_id, sense);
    let on = *current != QuantizePreset::Off;

    // 不再给整个选择器铺 control_bg：外层操作栏已经是岛，再铺一层会形成
    // 岛中岛。只有磁吸开启/悬停时给 32×32 的磁吸按钮本身一层底色，
    // 与岛边缘保持上下左右各 2px 等距。
    if on {
        ui.painter()
            .rect_filled(magnet_rect, 6.0, crate::theme::accent_soft());
    } else if magnet.hovered() {
        ui.painter().rect_filled(
            magnet_rect,
            6.0,
            crate::theme::hover_color(crate::theme::island_bg()),
        );
    }
    let magnet_color = if on {
        crate::theme::accent_text()
    } else if magnet.hovered() {
        crate::theme::text_primary()
    } else {
        crate::theme::text_secondary()
    };
    ui.painter().text(
        magnet_rect.center(),
        egui::Align2::CENTER_CENTER,
        ICON_GRID_ON.codepoint,
        egui::FontId::new(16.0, ICON_GRID_ON.font_family()),
        magnet_color,
    );
    let magnet_name = format!("{prefix} {}", t!("hint.quantize.magnet"));
    crate::widgets::a11y::name_button(&magnet, magnet_name.clone());
    crate::widgets::hint::hover(ui.ctx(), &magnet, magnet_name);
    if magnet.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if magnet.clicked() {
        if on {
            if *current != QuantizePreset::Off {
                *last = *current;
            }
            *current = QuantizePreset::Off;
        } else {
            *current = if *last == QuantizePreset::Off {
                QuantizePreset::Fraction(1, 16)
            } else {
                *last
            };
        }
    }

    // 值区域：`AR 1/16 ▾`，关闭吸附时仍显示上次网格值。
    let value_color = crate::theme::text_primary();
    let text = format!("{prefix} {} ▾", super::quantize_button::label(*last));
    let galley = ui
        .painter()
        .layout_no_wrap(text, egui::FontId::proportional(FONT), value_color);
    let clip_rect = value_rect.shrink2(egui::vec2(4.0, 0.0));
    let pos = egui::pos2(
        clip_rect.min.x,
        value_rect.center().y - galley.size().y * 0.5,
    );
    ui.painter()
        .with_clip_rect(clip_rect)
        .galley(pos, galley, value_color);
    let value_hint = if prefix == "AR" {
        t!("hint.quantize.ar").to_string()
    } else {
        t!("hint.quantize.pr").to_string()
    };
    crate::widgets::a11y::name_button(&value, value_hint.clone());
    crate::widgets::hint::hover(ui.ctx(), &value, value_hint);
    if value.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }

    let mut pending = None;
    let popup_w = crate::widgets::popup::clamp_width(&ctx, crate::widgets::quantize_popup::POPUP_W);
    egui::Popup::from_toggle_button_response(&value)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .width(popup_w)
        .show(|ui| {
            super::quantize_popup::show(ui, ppq, *current, auto_resolved, &mut pending);
        });
    if let Some(preset) = pending {
        if preset == QuantizePreset::Off {
            *current = QuantizePreset::Off;
            if *last == QuantizePreset::Off {
                *last = QuantizePreset::Fraction(1, 16);
            }
        } else {
            *current = preset;
            *last = preset;
        }
    }
    changed |= (*current, *last) != before;
    let hovered = magnet.contains_pointer() || value.contains_pointer();
    (changed, hovered)
}
