use super::types::PanelOverlayData;
use crate::render_context::RenderContext;
use eframe::egui;
use rust_i18n::t;
use yinhe_types::{AutomationLane, AutomationPanelView, AutomationTarget};
use yinhe_wgpu::{AutomationGhost, InstanceRenderer, prepare_automation};

use super::value::format_display_value;

use yinhe_theme::AutomationTargetLabel;

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_panel_content(
    ui: &mut egui::Ui,
    renderer: &mut InstanceRenderer,
    render_ctx: &mut RenderContext,
    incremental: &mut crate::ring_canvas::CanvasIncremental,
    panel: &mut AutomationPanelView,
    grid_rect: egui::Rect,
    gpw: u32,
    gph: u32,
    render_lanes: &[&AutomationLane],
    tempo_lane: &AutomationLane,
    midi: Option<&dyn yinhe_types::NoteSource>,
    track_visible: &[bool],
    track_selected: &std::collections::HashSet<u16>,
    track_colors: &[[f32; 4]],
    min_border_width: f32,
    show_anchors: bool,
    max_val_f: f32,
    panel_ghost: Option<AutomationGhost>,
    revision: u64,
    panel_index: usize,
    combo_width: f32,
    selection: Option<&yinhe_core::Selection>,
    exclude_table: &[[u32; 2]],
    exclude_mask: u32,
    paint_budget: &mut crate::paint_budget::SharedFrameBudget,
) {
    if let yinhe_wgpu::GpuTimingPoll::Ready(timing) = renderer.poll_gpu_timing() {
        paint_budget.add_gpu_observation(crate::paint_budget::CanvasKind::Am, timing.total_ms);
    }
    let gw = grid_rect.width() as u32;
    let gh = grid_rect.height() as u32;
    render_ctx.ensure_size(gpw, gph);
    let lanes: Vec<&AutomationLane> = if panel.selected_target == AutomationTarget::Tempo {
        vec![tempo_lane]
    } else {
        render_lanes
            .iter()
            .filter(|l| l.target == panel.selected_target)
            .copied()
            .collect()
    };
    let transient = panel_ghost.is_some();
    let gpu_dirty = prepare_automation(
        renderer,
        0,
        gw,
        gh,
        panel,
        &lanes,
        midi,
        track_visible,
        track_selected,
        track_colors,
        min_border_width,
        // 桌面圆点基础半径 3 逻辑 pt（选中 3.75pt，shader/预览/命中共用常量）。
        yinhe_types::VELOCITY_MARKER_RADIUS_DESKTOP,
        show_anchors,
        yinhe_wgpu::ANCHOR_SCALE_DESKTOP,
        max_val_f,
        panel_ghost,
        revision,
        panel.anchor_selection(),
        selection,
        exclude_table,
        exclude_mask,
    );
    let _ = gpu_dirty;
    panel.dirty = false;
    let painter = ui.painter();
    let theme = renderer.theme();
    let content_rect = egui::Rect::from_min_max(
        egui::pos2(grid_rect.min.x + combo_width, grid_rect.min.y),
        grid_rect.max,
    );
    painter.rect_filled(content_rect, 0.0, crate::theme::canvas_bg());
    if !panel.show_velocity {
        let target = &panel.selected_target;
        // 中心参考线画在归一化的默认值处（Tempo 与无中心线的参数不画）。
        if target.has_center_line() {
            let center_val = target.default_value();
            let y_center = panel.value_to_y(center_val, max_val_f);
            painter.rect_filled(
                egui::Rect::from_min_size(
                    egui::pos2(content_rect.min.x, content_rect.min.y + y_center - 0.5),
                    egui::vec2(content_rect.width(), 1.0),
                ),
                0.0,
                crate::theme::rgba_to_color32(theme.center_line),
            );
        }
    }
    if let Some(midi) = midi
        && let Some(tpb) = midi.ticks_per_beat()
    {
        let (def_num, def_den) = midi.time_sig_default();
        let sig_events = midi.time_sig_events();
        let grid_draw_rect = egui::Rect::from_min_max(
            egui::pos2(grid_rect.min.x + combo_width, grid_rect.min.y),
            grid_rect.max,
        );
        crate::widgets::grid_lines::paint_grid_lines(
            painter,
            grid_draw_rect,
            &panel.base,
            tpb,
            def_num,
            def_den,
            sig_events,
            &crate::widgets::grid_lines::GridColors::from_theme(),
            yinhe_types::Orientation::Horizontal,
        );
    }
    let viewport = render_ctx.actual_size();
    let mut painted_ring = false;
    if let Some(uniforms) = renderer.current_uniforms() {
        let mut csig = crate::piano_view::progressive::ContentSignature::new();
        csig.u64(revision);
        csig.uniforms_content(&uniforms);
        csig.u64(track_colors.len() as u64);
        for color in track_colors {
            for &c in color {
                csig.f32(c);
            }
        }
        csig.u64(yinhe_wgpu::hash_bools(track_visible));
        csig.u64(selection.map(|s| s.state_hash()).unwrap_or(0));
        csig.u64(panel.anchor_selection().state_hash());
        use std::hash::{Hash, Hasher};
        let mut target_hasher = std::collections::hash_map::DefaultHasher::new();
        panel.selected_target.hash(&mut target_hasher);
        csig.u64(target_hasher.finish());
        csig.bool(panel.show_velocity);
        csig.u32(max_val_f.to_bits());
        csig.bool(show_anchors);
        csig.u32(exclude_mask);
        csig.u64(exclude_table.len() as u64);
        for pair in exclude_table {
            csig.u32(pair[0]);
            csig.u32(pair[1]);
        }
        let mut ts: Vec<u16> = track_selected.iter().copied().collect();
        ts.sort_unstable();
        csig.u64(ts.len() as u64);
        for t in ts {
            csig.u32(u32::from(t));
        }
        let content_sig = csig.finish();
        if let Some(display) = incremental.try_incremental(
            renderer,
            render_ctx,
            &uniforms,
            viewport,
            content_sig,
            transient,
            paint_budget.has_headroom(),
        ) {
            display.paint(render_ctx, painter, grid_rect);
            painted_ring = true;
        }
        if !painted_ring {
            render_ctx.paint(
                renderer,
                gpw,
                gph,
                &format!("auto_panel_{}", panel_index),
                painter,
                grid_rect,
                true,
            );
            incremental.seed_after_full_render(
                render_ctx,
                &uniforms,
                viewport,
                content_sig,
                transient,
            );
            painted_ring = true;
        }
        if incremental.needs_repaint() {
            ui.ctx().request_repaint();
        }
    }
    if !painted_ring {
        render_ctx.paint(
            renderer,
            gpw,
            gph,
            &format!("auto_panel_{}", panel_index),
            painter,
            grid_rect,
            true,
        );
    }
}
pub(crate) fn draw_panel_overlay(
    ui: &mut egui::Ui,
    panel: &AutomationPanelView,
    panel_rect: egui::Rect,
    grid_area: egui::Rect,
    max_val_f: f32,
    panel_idx: usize,
    overlay: &PanelOverlayData,
) {
    if let Some(preview) = &overlay.velocity_preview {
        let painter = ui.painter();
        for m in &preview.markers {
            if let Some(end) = m.line_to {
                painter.line_segment(
                    [m.center, end],
                    egui::Stroke::new(1.5, preview.color.gamma_multiply(0.7)),
                );
            }
            painter.circle_filled(m.center, m.radius, preview.color.gamma_multiply(0.9));
            painter.circle_stroke(m.center, m.radius, egui::Stroke::new(1.0, preview.color));
            if m.selected {
                painter.circle_stroke(
                    m.center,
                    m.radius + 1.0,
                    egui::Stroke::new(1.5, crate::theme::contrast_fg()),
                );
            }
        }
    }
    if overlay.marquee_rect.is_none() {
        let x_offset = f64::from(grid_area.min.x) - panel.base.scroll_x;
        let ppu = panel.base.pixels_per_tick;
        let move_offset_id = ui.scope_id().with("auto_move_offset").with(panel_idx);
        let (d_tick, d_value) = ui
            .ctx()
            .data(|d| d.get_temp::<(i64, f32)>(move_offset_id))
            .unwrap_or((0, 0.0));
        let painter = ui.painter();
        for sel_rect in &panel.anchor_sel_rects {
            let ts = (sel_rect.tick_start.min(sel_rect.tick_end) + d_tick as f64).max(0.0);
            let te = (sel_rect.tick_start.max(sel_rect.tick_end) + d_tick as f64).max(0.0);
            let x1 = (x_offset + ts * ppu) as f32;
            let x2 = (x_offset + te * ppu) as f32;
            let (y1, y2) = match sel_rect.value_range {
                None => (grid_area.min.y, grid_area.max.y),
                Some((vmin, vmax)) => {
                    let v1 = (vmin + d_value).clamp(0.0, max_val_f);
                    let v2 = (vmax + d_value).clamp(0.0, max_val_f);
                    let ya = panel_rect.min.y + panel.value_to_y(v2, max_val_f);
                    let yb = panel_rect.min.y + panel.value_to_y(v1, max_val_f);
                    (ya.min(yb), ya.max(yb))
                }
            };
            let rect = egui::Rect::from_min_max(egui::pos2(x1, y1), egui::pos2(x2, y2))
                .intersect(grid_area);
            painter.rect_filled(
                rect,
                0.0,
                crate::theme::contrast_fg().gamma_multiply(crate::theme::marquee_fill_alpha()),
            );
            painter.rect_stroke(
                rect,
                0.0,
                egui::Stroke::new(
                    1.0,
                    crate::theme::contrast_fg()
                        .gamma_multiply(crate::theme::marquee_stroke_alpha()),
                ),
                egui::StrokeKind::Inside,
            );
        }
    }
    if let Some(rect) = overlay.marquee_rect {
        let painter = ui.painter();
        painter.rect_filled(
            rect,
            0.0,
            crate::theme::contrast_fg().gamma_multiply(crate::theme::marquee_fill_alpha()),
        );
        painter.rect_stroke(
            rect,
            0.0,
            egui::Stroke::new(
                1.0,
                crate::theme::contrast_fg().gamma_multiply(crate::theme::marquee_stroke_alpha()),
            ),
            egui::StrokeKind::Inside,
        );
    }
}
pub(crate) fn draw_value_labels(
    ui: &mut egui::Ui,
    panel: &AutomationPanelView,
    panel_rect: egui::Rect,
    combo_width: f32,
    max_val_f: f32,
) {
    let name = if panel.show_velocity {
        t!("automation.velocity").to_string()
    } else {
        panel.selected_target.display_name()
    };
    let label_color = crate::theme::measure_label();
    let font_id = egui::FontId::proportional(crate::scaling::scaled_font(
        ui.ctx(),
        crate::theme::SMALL_LABEL_FONT,
    ));
    let pad_x = 4.0;
    let label_max = max_val_f;
    let h = panel_rect.height();
    let (top_val, mid_val, bot_val) = (
        panel.y_to_value(0.0, label_max),
        panel.y_to_value(h * 0.5, label_max),
        panel.y_to_value(h, label_max),
    );
    // 显示值换算唯一入口：velocity/Tempo 取整，其余（含 CC）走 display 换算。
    let fmt = |v: f32| -> String {
        if panel.show_velocity || panel.selected_target == AutomationTarget::Tempo {
            format!("{}", v.round() as i32)
        } else {
            format_display_value(&panel.selected_target, v)
        }
    };
    let (top_val, mid_val, bot_val) = (fmt(top_val), fmt(mid_val), fmt(bot_val));
    let text_x = panel_rect.min.x + combo_width + pad_x;
    let top_y = panel_rect.min.y + 4.0;
    let mid_y = panel_rect.center().y;
    let bot_y = panel_rect.max.y - 4.0;
    let painter = ui.painter();
    painter.text(
        egui::pos2(text_x, top_y),
        egui::Align2::LEFT_TOP,
        top_val,
        font_id.clone(),
        label_color,
    );
    painter.text(
        egui::pos2(text_x, mid_y),
        egui::Align2::LEFT_CENTER,
        mid_val,
        font_id.clone(),
        label_color,
    );
    painter.text(
        egui::pos2(text_x, bot_y),
        egui::Align2::LEFT_BOTTOM,
        bot_val,
        font_id.clone(),
        label_color,
    );
    let name_x = panel_rect.min.x + combo_width + 40.0;
    painter.text(
        egui::pos2(name_x, bot_y),
        egui::Align2::LEFT_BOTTOM,
        &name,
        font_id.clone(),
        label_color,
    );
}
