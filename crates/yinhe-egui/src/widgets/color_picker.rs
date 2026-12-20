use eframe::egui;
use egui::ecolor::Hsva;
use egui::{Mesh, Pos2, Rect, Sense, Shape, Stroke, StrokeKind};

use crate::ui_kit::layout::SlotRow;

/// 数值控件行：交替的「单字标签 + 数值框」，标签按真实文字测宽，数值框平分剩余。
/// `add_value` 收到（组索引、数值框槽位宽），返回该控件是否改动。
fn labeled_values_row(
    ui: &mut egui::Ui,
    labels: &[&str],
    mut add_value: impl FnMut(&mut egui::Ui, usize, f32) -> bool,
) -> bool {
    let ctx = ui.ctx().clone();
    let font =
        egui::FontId::proportional(crate::scaling::scaled_font(&ctx, crate::theme::BODY_FONT));
    let label_w = labels
        .iter()
        .map(|l| {
            ui.painter()
                .layout_no_wrap((*l).to_string(), font.clone(), crate::theme::text_primary())
                .size()
                .x
        })
        .fold(0.0_f32, f32::max);
    let gap = 4.0;
    let h = super::control::h(&ctx);

    let mut row = SlotRow::new().gap(gap).height(h);
    let mut measures = Vec::with_capacity(labels.len() * 2);
    for _ in labels {
        row = row.content().fraction(1.0);
        measures.push(label_w);
        measures.push(0.0);
    }

    let mut changed = false;
    row.show(ui, &measures, |cells| {
        for (i, label) in labels.iter().enumerate() {
            let label_font = font.clone();
            cells.child_centered(i * 2, |ui| {
                ui.add(
                    egui::Label::new(egui::RichText::new(*label).font(label_font))
                        .selectable(false),
                );
            });
            let w = cells.slot_rect(i * 2 + 1).map(|r| r.width()).unwrap_or(1.0);
            changed |= cells
                .child_centered(i * 2 + 1, |ui| add_value(ui, i, w))
                .unwrap_or(false);
        }
    });
    changed
}

/// 自定义颜色编辑按钮：点击弹出调色板窗口。
///
/// 完全自定义布局（egui 自带 `color_picker_hsva_2d` 的数值区与色板
/// 是一个整体，无法在中间插入 HSV 数值行；egui_extras 也无调色板）：
/// ```text
/// [R][G][B][A]     ← RGBA 数值行（0-255，含 alpha）
/// [H][S][V]        ← HSV 数值行（H 0-360°、S/V 0-100%）
/// [SV 色板]        ← 饱和度/明度平面（点击/拖动取色）
/// [色相条]         ← 横向渐变（点击/拖动取色）
/// ```
pub(crate) fn color_edit_button(
    ui: &mut egui::Ui,
    color: &mut egui::Color32,
    size: egui::Vec2,
    accessible_name: &str,
) -> egui::Response {
    let popup_id = ui.auto_id_with("color_picker_popup");

    let borderless = crate::widgets::control::is_borderless(ui.ctx());
    // 纯色块自绘：尺寸严格等于 `size`（在窄槽里取可用宽度的最小值），
    // 不走 egui Button 的 atom frame padding，避免色块在窄窗/缩放下撑破父级槽位。
    let w = size.x.min(ui.available_width()).max(1.0);
    let h = size.y;
    let (rect, btn) = ui.allocate_exact_size(egui::vec2(w, h), egui::Sense::click());
    let mut btn = btn.on_hover_cursor(egui::CursorIcon::PointingHand);
    btn.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, true, accessible_name.to_owned())
    });
    if ui.is_rect_visible(rect) {
        let radius = if borderless { 8.0 } else { 3.0 };
        ui.painter().rect_filled(rect, radius, *color);
        if !borderless {
            ui.painter().rect_stroke(
                rect,
                radius,
                Stroke::new(1.0, crate::theme::line_fg()),
                egui::StrokeKind::Inside,
            );
        }
        if btn.has_focus() {
            crate::widgets::a11y::paint_focus_ring(ui, rect, radius);
        }
    }

    let picker_w = PANEL_W
        .max(labeled_values_min_width(&btn.ctx, &["R", "G", "B", "A"]))
        .max(labeled_values_min_width(&btn.ctx, &["H", "S", "V"]));
    let picker_w = crate::widgets::popup::clamp_width(&btn.ctx, picker_w);
    egui::Popup::from_toggle_button_response(&btn)
        .id(popup_id)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .width(picker_w)
        .show(|ui| {
            crate::widgets::popup::fit_width(ui, picker_w);
            let mut hsva = Hsva::from(*color);
            let mut changed = false;

            egui::ScrollArea::vertical()
                .id_salt(popup_id.with("scroll"))
                .max_height(crate::widgets::popup::max_scroll_height(ui.ctx()))
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    // ── RGBA 数值行（0-255，含 alpha）──
                    let mut rgba = hsva.to_srgba_unmultiplied();
                    let rgba_changed = labeled_values_row(ui, &["R", "G", "B", "A"], |ui, i, w| {
                        ui.add(
                            crate::widgets::numeric_input::decimal_drag_value(&mut rgba[i])
                                .range(0..=255)
                                .width(w),
                        )
                        .changed()
                    });
                    changed |= rgba_changed;
                    if rgba_changed {
                        hsva = Hsva::from_srgba_unmultiplied(rgba);
                    }

                    // ── HSV 数值行（H 0-360°、S/V 0-100%）──
                    changed |= labeled_values_row(ui, &["H", "S", "V"], |ui, i, w| match i {
                        0 => {
                            let mut h = hsva.h * 360.0;
                            let c = ui
                                .add(
                                    crate::widgets::numeric_input::decimal_drag_value(&mut h)
                                        .range(0.0..=360.0)
                                        .suffix("°")
                                        .width(w),
                                )
                                .changed();
                            hsva.h = h / 360.0;
                            c
                        }
                        1 => {
                            let mut s = hsva.s * 100.0;
                            let c = ui
                                .add(
                                    crate::widgets::numeric_input::decimal_drag_value(&mut s)
                                        .range(0.0..=100.0)
                                        .suffix("%")
                                        .width(w),
                                )
                                .changed();
                            hsva.s = s / 100.0;
                            c
                        }
                        _ => {
                            let mut v = hsva.v * 100.0;
                            let c = ui
                                .add(
                                    crate::widgets::numeric_input::decimal_drag_value(&mut v)
                                        .range(0.0..=100.0)
                                        .suffix("%")
                                        .width(w),
                                )
                                .changed();
                            hsva.v = v / 100.0;
                            c
                        }
                    });

                    // ── SV 色板 ──
                    changed |= sv_panel(ui, &mut hsva);

                    // ── 色相条 ──
                    changed |= hue_bar(ui, &mut hsva);

                    if changed {
                        *color = egui::Color32::from(hsva);
                        btn.mark_changed();
                    }
                });
        });

    btn
}

/// 数值行最小内容宽：每个标签列 + 每个数值框的最小可用宽 + 列间距。
fn labeled_values_min_width(ctx: &egui::Context, labels: &[&str]) -> f32 {
    let font =
        egui::FontId::proportional(crate::scaling::scaled_font(ctx, crate::theme::BODY_FONT));
    let label_w = labels
        .iter()
        .map(|label| {
            ctx.fonts_mut(|f| {
                f.layout_no_wrap(
                    (*label).to_string(),
                    font.clone(),
                    crate::theme::text_primary(),
                )
                .size()
                .x
            })
        })
        .fold(0.0_f32, f32::max);
    let pad_x = crate::scaling::scaled_font(ctx, 6.0).round();
    let field_min = ctx.global_style().spacing.interact_size.x + 2.0 * pad_x;
    let gap = 4.0;
    let n = labels.len() as f32;
    n * (label_w + field_min) + (2.0 * n - 1.0) * gap
}

const PANEL_W: f32 = 240.0;
const PANEL_H: f32 = 150.0;
const BAR_H: f32 = 16.0;

/// 饱和度/明度平面：横向 S 0→1，纵向 V 1→0（当前色相的渐变网格）。
fn sv_panel(ui: &mut egui::Ui, hsva: &mut Hsva) -> bool {
    let (rect, resp) =
        ui.allocate_exact_size(egui::vec2(PANEL_W, PANEL_H), Sense::click_and_drag());
    if ui.is_rect_visible(rect) {
        ui.painter().add(Shape::mesh(sv_mesh(rect, hsva.h)));
        ui.painter().rect_stroke(
            rect,
            0.0,
            Stroke::new(1.0, crate::theme::line_fg()),
            StrokeKind::Inside,
        );
        // 当前点标记（白圈黑边，明暗底都可见）
        let pos = Pos2::new(
            rect.min.x + hsva.s * rect.width(),
            rect.min.y + (1.0 - hsva.v) * rect.height(),
        );
        ui.painter().circle_filled(pos, 5.0, egui::Color32::WHITE);
        ui.painter()
            .circle_stroke(pos, 5.0, Stroke::new(1.0, egui::Color32::from_gray(30)));
    }
    let mut changed = false;
    if (resp.dragged() || resp.clicked())
        && let Some(p) = resp.interact_pointer_pos()
    {
        let s = ((p.x - rect.min.x) / rect.width()).clamp(0.0, 1.0);
        let v = 1.0 - ((p.y - rect.min.y) / rect.height()).clamp(0.0, 1.0);
        if (hsva.s - s).abs() > 0.001 || (hsva.v - v).abs() > 0.001 {
            hsva.s = s;
            hsva.v = v;
            changed = true;
        }
    }
    changed
}

/// 横向色相条：左 0° → 右 360°（S=1, V=1 的纯色渐变）。
fn hue_bar(ui: &mut egui::Ui, hsva: &mut Hsva) -> bool {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(PANEL_W, BAR_H), Sense::click_and_drag());
    if ui.is_rect_visible(rect) {
        ui.painter().add(Shape::mesh(hue_mesh(rect)));
        ui.painter().rect_stroke(
            rect,
            0.0,
            Stroke::new(1.0, crate::theme::line_fg()),
            StrokeKind::Inside,
        );
        let x = rect.min.x + hsva.h * rect.width();
        let pos = Pos2::new(x, rect.center().y);
        ui.painter().circle_filled(pos, 5.0, egui::Color32::WHITE);
        ui.painter()
            .circle_stroke(pos, 5.0, Stroke::new(1.0, egui::Color32::from_gray(30)));
    }
    let mut changed = false;
    if (resp.dragged() || resp.clicked())
        && let Some(p) = resp.interact_pointer_pos()
    {
        let h = ((p.x - rect.min.x) / rect.width()).clamp(0.0, 1.0);
        if (hsva.h - h).abs() > 0.001 {
            hsva.h = h;
            changed = true;
        }
    }
    changed
}

/// SV 渐变网格：32×24 段，顶点色 = HSV(h, s, v)。
fn sv_mesh(rect: Rect, h: f32) -> Mesh {
    const COLS: usize = 32;
    const ROWS: usize = 24;
    let mut mesh = Mesh::default();
    for iy in 0..=ROWS {
        let v = 1.0 - iy as f32 / ROWS as f32;
        let y = rect.min.y + iy as f32 / ROWS as f32 * rect.height();
        for ix in 0..=COLS {
            let s = ix as f32 / COLS as f32;
            let x = rect.min.x + ix as f32 / COLS as f32 * rect.width();
            mesh.colored_vertex(
                Pos2::new(x, y),
                egui::Color32::from(Hsva::new(h, s, v, 1.0)),
            );
        }
    }
    for iy in 0..ROWS {
        for ix in 0..COLS {
            let i0 = (iy * (COLS + 1) + ix) as u32;
            mesh.add_triangle(i0, i0 + 1, (i0 + COLS as u32) + 1);
            mesh.add_triangle(i0 + 1, (i0 + COLS as u32) + 2, (i0 + COLS as u32) + 1);
        }
    }
    mesh
}

/// 色相条渐变：64 段，顶点色 = HSV(h, 1, 1)。
fn hue_mesh(rect: Rect) -> Mesh {
    const SEGS: usize = 64;
    let mut mesh = Mesh::default();
    for i in 0..=SEGS {
        let h = i as f32 / SEGS as f32;
        let x = rect.min.x + i as f32 / SEGS as f32 * rect.width();
        let c = egui::Color32::from(Hsva::new(h, 1.0, 1.0, 1.0));
        mesh.colored_vertex(Pos2::new(x, rect.min.y), c);
        mesh.colored_vertex(Pos2::new(x, rect.max.y), c);
    }
    for i in 0..SEGS {
        let i0 = (i * 2) as u32;
        mesh.add_triangle(i0, i0 + 1, i0 + 2);
        mesh.add_triangle(i0 + 1, i0 + 3, i0 + 2);
    }
    mesh
}
