//! PR 工具栏「方形比例锁定」入口：图标按钮 + 弹窗。
//!
//! 锁定后基准时值（N 分音符 / N tick）的音符在屏幕上显示为正方形
//! （宽 = 行高），缩放时两者按同一比例一起变。缩放收口在
//! `piano_view::aspect`，这里只负责选择基准时值与开关。

use eframe::egui;
use egui_material_icons::icons::ICON_GRADIENT;
use rust_i18n::t;

use super::{control, menu, scroll, stepper, switch};
use crate::audio_settings::AudioSettings;
use yinhe_editor_core::quantize::{QuantizePreset, presets_for_ppq};

/// 工具栏按钮宽/高：与右侧分段开关同高（22）。
pub(crate) const BTN_W: f32 = 26.0;
pub(crate) const BTN_H: f32 = 22.0;
/// 按钮图标字号：比工具按钮（16）小一号，贴合 22 高的矮按钮。
pub(crate) const BTN_FONT: f32 = 14.0;
/// 弹窗宽度：与量化弹窗一致，档位列表带 tick 折算文字。
const POPUP_W: f32 = 210.0;

/// 工具栏入口。返回按钮 `Response`（供既有的宽度预留逻辑复用）。
///
/// 改动直接落在设置上并立即写盘（与插入菜单图钉同款：改完就 `save`）。
pub(crate) fn show_toolbar(
    ui: &mut egui::Ui,
    settings: &mut AudioSettings,
    ppq: u32,
) -> egui::Response {
    let enabled = settings.square_note_lock;
    let color = if enabled {
        crate::theme::accent_active()
    } else {
        crate::theme::text_primary()
    };
    let resp = crate::widgets::flat::flat_button_filled_ghost(
        ui,
        ICON_GRADIENT.rich_text().size(BTN_FONT).color(color),
        egui::vec2(BTN_W, BTN_H),
        enabled.then_some(crate::theme::selected_bg()),
        true,
    );
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    crate::widgets::hint::hover(ui.ctx(), &resp, t!("hint.pr.square_lock"));
    // 图标按钮的默认可读标签是字形码位，补一个人话名称 + 选中态。
    resp.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::Button,
            resp.enabled(),
            enabled,
            t!("menu.square_lock.enable"),
        )
    });

    let mut changed = false;
    egui::Popup::from_toggle_button_response(&resp)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            if show_popup(ui, settings, ppq) {
                changed = true;
            }
        });
    if changed {
        settings.save();
    }
    resp
}

/// 弹窗内容：启用开关 → 基准档位列表 → 自定义 tick。返回是否有改动。
fn show_popup(ui: &mut egui::Ui, settings: &mut AudioSettings, ppq: u32) -> bool {
    ui.spacing_mut().item_spacing.y = 4.0;
    ui.spacing_mut().item_spacing.x = 4.0;
    ui.set_min_width(POPUP_W);
    ui.set_max_width(POPUP_W);
    let mut changed = false;

    // ── 启用 / 关闭 ──
    ui.horizontal(|ui| {
        ui.label(t!("menu.square_lock.enable"));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if switch::switch(ui, &mut settings.square_note_lock).changed() {
                changed = true;
            }
        });
    });

    // ── 基准档位（按 PPQ 推导的常用时值）──
    ui.label(
        egui::RichText::new(t!("menu.square_lock.base")).color(crate::theme::text_secondary()),
    );
    let row_h = control::h(ui.ctx());
    let pitch = row_h + ui.spacing().item_spacing.y;
    // 下方还要留一行 tick 输入，滚动视口只吃掉剩下的高度。
    let avail =
        (ui.ctx().content_rect().max.y - ui.cursor().min.y - 12.0 - pitch * 2.0).max(pitch * 4.0);
    let max_h = scroll::snap_rows(avail, pitch, None);
    egui::ScrollArea::vertical()
        .id_salt("square_lock_base_scroll")
        .max_height(max_h)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            for preset in presets_for_ppq(ppq) {
                if ui
                    .add(menu::menu_item_button(
                        ui,
                        preset == settings.square_note_base,
                        preset.display_item(ppq),
                    ))
                    .clicked()
                {
                    // 选基准 = 立即启用方形锁定。
                    settings.square_note_base = preset;
                    settings.square_note_lock = true;
                    changed = true;
                    ui.close();
                }
            }
        });

    // ── 自定义 tick：直接以 Absolute(n) 作为基准 ──
    let ticks = match settings.square_note_base {
        QuantizePreset::Absolute(n) => n.max(1),
        other => other.tick_interval(ppq).max(1),
    };
    let mut edited = ticks;
    let left_w = crate::scaling::scaled_font(ui.ctx(), 72.0);
    let stepper_w = crate::scaling::scaled_font(ui.ctx(), 96.0);
    super::grid::fixed_row(ui, 4.0, row_h, left_w, |cells| {
        cells.cell(|ui| {
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.label(t!("menu.square_lock.ticks"));
            });
        });
        cells.cell(|ui| {
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                stepper::stepper(&mut edited)
                    .range(1u32..=999_999)
                    .step(1.0)
                    .decimals(0)
                    .width(stepper_w)
                    .show(ui);
            });
        });
    });
    if edited != ticks {
        settings.square_note_base = QuantizePreset::Absolute(edited.max(1));
        settings.square_note_lock = true;
        changed = true;
    }

    changed
}
