use eframe::egui;
use rust_i18n::t;

#[allow(clippy::single_component_path_imports)]
use yinhe_types;

use crate::theme;
use crate::view_interaction;
use crate::widgets::scrollbar;

/// 绘制钢琴卷帘的滚动条（时间轴 + 音高轴）。
///
/// 纵向瀑布流与横向共用同一函数，内部按 `view.is_vertical()` 分支：
///
/// - 纵向：时间滚动条竖在右侧（绑 `scroll_y` / `ppt`），音高滚动条横在底部（绑 `scroll_x` / `key_height`）
/// - 横向：时间横条（绑 `scroll_x` / `ppt`）+ 音高竖条（绑 `scroll_y` / `key_height`）
///
/// 处理 `tick_sb_drag` / `key_sb_drag` 的 zoom 逻辑以及 `pointer_over_popup` 检查。
#[allow(clippy::too_many_arguments)]
pub(crate) fn show_scrollbars(
    ui: &mut egui::Ui,
    view: &mut yinhe_types::PianoRollView,
    rect: egui::Rect,
    content_rect: egui::Rect,
    content_bottom: f32,
    content_y: f32,
    w: u32,
    h: u32,
    total_ticks: f64,
    density_preview: Option<&scrollbar::DensityPreview<'_>>,
    play_tick: Option<f64>,
    pr_orientation: yinhe_types::Orientation,
    auto_buttons: Option<(&mut bool, &mut Vec<yinhe_types::AutomationPanelView>)>,
) {
    let _ = h;
    let sb_y = rect.min.y + rect.height() - scrollbar::SCROLLBAR_H;
    let content_right_x = rect.max.x - scrollbar::SCROLLBAR_W;
    let content_h = (content_bottom - content_y).max(0.0);
    let kb_w = view.keyboard_width();

    // 右下角角落：横纵滚动条交叠区（SCROLLBAR_W × SCROLLBAR_H）——缩放抓手。
    // 拖动同时缩放横竖两轴（对齐 FL Studio 的角部缩放）。
    let corner_rect = egui::Rect::from_min_max(
        egui::pos2(content_right_x, sb_y),
        egui::pos2(rect.max.x, rect.max.y),
    );
    // 主轴/副轴视口长度（双击 fit 用）。
    let (main_size, cross_size) = if view.is_vertical() {
        (content_rect.height(), content_rect.width())
    } else {
        (content_rect.width(), content_rect.height())
    };
    {
        let warp_id = ui.scope_id().with("pr_corner_warp");
        let resp = ui.interact(
            corner_rect,
            ui.scope_id().with("pr_corner_zoom"),
            egui::Sense::click_and_drag(),
        );
        let press_on = ui
            .input(|i| i.pointer.press_origin())
            .is_some_and(|p| corner_rect.contains(p));
        let active = press_on && resp.dragged();
        let base = theme::island_bg();
        let fill = if active {
            theme::pressed_color(base)
        } else if resp.hovered() {
            theme::hover_color(base)
        } else {
            base
        };
        ui.painter().rect_filled(corner_rect, 0.0, fill);
        if active {
            // 拖动夹角缩放时隐藏系统指针（同各滚动条）。
            ui.ctx().set_cursor_icon(egui::CursorIcon::None);
        } else if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeNwSe);
        }
        if active {
            let d =
                scrollbar::drag_delta_with_edge_warp(ui, warp_id, &resp, scrollbar::WarpAxis::Both);
            let k = 0.005;
            let anchor_x = content_rect.center().x - content_rect.min.x;
            let anchor_y = content_rect.center().y - content_rect.min.y;
            view.zoom_around_x(anchor_x, 1.0 + d.x * k);
            view.zoom_around_y(anchor_y, 1.0 + d.y * k, content_rect.height());
            ui.ctx().request_repaint();
        } else if scrollbar::double_clicked_in(ui, corner_rect) {
            // 双击夹角：横竖一起 fit。
            view.fit_time(main_size, total_ticks);
            view.fit_pitch(cross_size);
            ui.ctx().request_repaint();
        }
        if crate::view_interaction::pointer_hits(ui, corner_rect) {
            crate::widgets::hint::set(ui.ctx(), t!("hint.pr.corner_zoom"));
        }
        scrollbar::finish_edge_warp(ui, warp_id);
    }

    if view.is_vertical() {
        // 补齐两处夹角背景（与横向同样的 chrome 底色）：
        // - 标尺列下方：键盘条与底部滚动条所在的左边带
        // - 右侧滚动条列下方：键盘条所在的右边带
        let left_strip = egui::Rect::from_min_max(
            egui::pos2(rect.min.x, content_bottom),
            egui::pos2(content_rect.min.x, rect.max.y),
        );
        ui.painter()
            .rect_filled(left_strip, 0.0, theme::island_bg());
        let right_strip = egui::Rect::from_min_max(
            egui::pos2(content_right_x, content_bottom),
            egui::pos2(rect.max.x, sb_y),
        );
        ui.painter()
            .rect_filled(right_strip, 0.0, theme::island_bg());
    }

    if view.is_vertical() {
        // ── 纵向瀑布流：时间滚动条竖在右侧（绑 scroll_y / ppt），音高滚动条横在底部（绑 scroll_x / key_height）──
        // 时间竖条
        let tick_sb_rect = egui::Rect::from_min_max(
            egui::pos2(content_right_x, content_y),
            egui::pos2(rect.max.x, content_bottom),
        );
        let main_len = content_rect.height();
        let tick_sb_drag = ui
            .push_id("piano_scrollbar", |ui| {
                scrollbar::show(
                    ui,
                    tick_sb_rect,
                    main_len,
                    &mut view.base.scroll_y,
                    &mut view.base.pixels_per_tick,
                    total_ticks,
                    density_preview,
                    play_tick,
                    &mut view.base.dirty,
                    pr_orientation,
                )
            })
            .inner;
        if crate::view_interaction::pointer_hits(ui, tick_sb_rect) {
            crate::widgets::hint::set(ui.ctx(), t!("hint.pr.vscroll"));
        }
        if tick_sb_drag != 0.0 {
            let factor = 1.0 - tick_sb_drag * 0.005;
            let anchor_y = tick_sb_rect.center().y - content_rect.min.y;
            view.zoom_around_y(anchor_y, factor, main_len);
            ui.ctx().request_repaint();
        }
        if scrollbar::double_clicked_in(ui, tick_sb_rect) {
            view.fit_time(main_len, total_ticks);
            ui.ctx().request_repaint();
        }

        // 音高横条
        let key_sb_rect = egui::Rect::from_min_max(
            egui::pos2(content_rect.min.x, sb_y),
            egui::pos2(content_right_x, rect.max.y),
        );
        let cross_len = content_rect.width();
        let cross_units = view.layout.total_units().max(1.0);
        let cell_min = cross_len / cross_units;
        let cell_max = cross_len / 12.0;
        let key_sb_drag = ui
            .push_id("piano_vscroll", |ui| {
                scrollbar::show_vertical(
                    ui,
                    key_sb_rect,
                    cross_len,
                    &mut view.base.scroll_x,
                    &mut view.key_height,
                    cross_units,
                    cell_min,
                    cell_max,
                    None,
                    &mut view.base.dirty,
                    pr_orientation,
                )
            })
            .inner;
        if crate::view_interaction::pointer_hits(ui, key_sb_rect) {
            crate::widgets::hint::set(ui.ctx(), t!("hint.pr.hscroll"));
        }
        if key_sb_drag != 0.0 {
            let factor = 1.0 - key_sb_drag * 0.005;
            let anchor_x = key_sb_rect.center().x - content_rect.min.x;
            view.zoom_around_x(anchor_x, factor);
            ui.ctx().request_repaint();
        }
        if scrollbar::double_clicked_in(ui, key_sb_rect) {
            view.fit_pitch(cross_len);
            ui.ctx().request_repaint();
        }

        // 滚动条滚轮缩放：时间条上滚 = 时间缩放（沿 Y）；音高条上滚 = 音高缩放（沿 X）
        if let Some(pos) = ui.input(|i| i.pointer.hover_pos())
            && !view_interaction::pointer_over_popup(ui.ctx())
        {
            let scroll_y = ui.input(|i| i.smooth_scroll_delta.y);
            if scroll_y.abs() > 0.5 {
                let factor = if scroll_y > 0.0 { 1.0 / 1.1 } else { 1.1 };
                if tick_sb_rect.contains(pos) {
                    let anchor_y = tick_sb_rect.center().y - content_rect.min.y;
                    view.zoom_around_y(anchor_y, factor, main_len);
                    ui.ctx().request_repaint();
                } else if key_sb_rect.contains(pos) {
                    let anchor_x = key_sb_rect.center().x - content_rect.min.x;
                    view.zoom_around_x(anchor_x, factor);
                    ui.ctx().request_repaint();
                }
            }
        }
    } else {
        // ── 横向（现状）：时间横条（绑 scroll_x / ppt）+ 音高竖条（绑 scroll_y / key_height）──
        let sb_rect = egui::Rect::from_min_max(
            egui::pos2(rect.min.x + kb_w, sb_y),
            egui::pos2(content_right_x, sb_y + scrollbar::SCROLLBAR_H),
        );
        let sb_drag_dy = ui
            .push_id("piano_scrollbar", |ui| {
                scrollbar::show(
                    ui,
                    sb_rect,
                    w as f32 - kb_w,
                    &mut view.base.scroll_x,
                    &mut view.base.pixels_per_tick,
                    total_ticks,
                    density_preview,
                    play_tick,
                    &mut view.base.dirty,
                    pr_orientation,
                )
            })
            .inner;
        if crate::view_interaction::pointer_hits(ui, sb_rect) {
            crate::widgets::hint::set(ui.ctx(), t!("hint.pr.hscroll"));
        }
        if sb_drag_dy != 0.0 {
            let factor = 1.0 - sb_drag_dy * 0.005;
            let anchor_x = sb_rect.center().x - content_rect.min.x;
            view.zoom_around_x(anchor_x, factor);
            ui.ctx().request_repaint();
        }
        if scrollbar::double_clicked_in(ui, sb_rect) {
            view.fit_time(content_rect.width(), total_ticks);
            ui.ctx().request_repaint();
        }

        // 音高竖条
        let vsb_rect = egui::Rect::from_min_max(
            egui::pos2(content_right_x, content_y),
            egui::pos2(rect.max.x, content_y + content_h),
        );
        let cross_units = view.layout.total_units().max(1.0);
        let cell_min = content_rect.height() / cross_units;
        let cell_max = content_rect.height() / 12.0;
        let vsb_drag_dx = ui
            .push_id("piano_vscroll", |ui| {
                scrollbar::show_vertical(
                    ui,
                    vsb_rect,
                    content_rect.height(),
                    &mut view.base.scroll_y,
                    &mut view.key_height,
                    cross_units,
                    cell_min,
                    cell_max,
                    None,
                    &mut view.base.dirty,
                    pr_orientation,
                )
            })
            .inner;
        if crate::view_interaction::pointer_hits(ui, vsb_rect) {
            crate::widgets::hint::set(ui.ctx(), t!("hint.pr.vscroll"));
        }
        if vsb_drag_dx != 0.0 {
            let factor = 1.0 - vsb_drag_dx * 0.005;
            let anchor_y = vsb_rect.center().y - content_rect.min.y;
            view.zoom_around_y(anchor_y, factor, content_rect.height());
            ui.ctx().request_repaint();
        }
        if scrollbar::double_clicked_in(ui, vsb_rect) {
            view.fit_pitch(content_rect.height());
            ui.ctx().request_repaint();
        }

        // 钢琴/滚动条交界处：键盘列宽 × 滚动条高的空白矩形，放两个自动化宽按钮。
        if let Some((show_panels, panels)) = auto_buttons {
            let auto_rect = egui::Rect::from_min_max(
                egui::pos2(rect.min.x, sb_y),
                egui::pos2(rect.min.x + kb_w, rect.max.y),
            );
            crate::chrome::tool_bar::show_auto_buttons(ui, auto_rect, show_panels, panels);
        }

        // 滚动条滚轮缩放：水平滚动条滚轮 = x 轴缩放；垂直滚动条滚轮 = y 轴缩放
        if let Some(pos) = ui.input(|i| i.pointer.hover_pos())
            && !view_interaction::pointer_over_popup(ui.ctx())
        {
            let scroll_y = ui.input(|i| i.smooth_scroll_delta.y);
            if scroll_y.abs() > 0.5 {
                let factor = if scroll_y > 0.0 { 1.0 / 1.1 } else { 1.1 };
                if vsb_rect.contains(pos) {
                    let anchor_y = vsb_rect.center().y - content_rect.min.y;
                    view.zoom_around_y(anchor_y, factor, content_rect.height());
                    ui.ctx().request_repaint();
                } else if sb_rect.contains(pos) {
                    let anchor_x = sb_rect.center().x - content_rect.min.x;
                    view.zoom_around_x(anchor_x, factor);
                    ui.ctx().request_repaint();
                }
            }
        }
    }
}
