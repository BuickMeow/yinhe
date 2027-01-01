use super::types::PanelOverlayData;
use super::velocity::VelocityPreview;
use crate::render_context::RenderContext;
use eframe::egui;
use rust_i18n::t;
use std::sync::Arc;
use yinhe_types::{AutomationLane, AutomationPanelView, AutomationTarget};
use yinhe_wgpu::{AutomationGhost, InstanceRenderer, prepare_automation_with_stats_and_wake};

use yinhe_theme::AutomationTargetLabel;

/// 力度提交松手后的预览交接：底图异步摘要追平前继续按世界坐标绘制提交目标，
/// 避免松手当帧之后先闪回旧力度再跳到新力度；底图当前即清除。
#[derive(Clone)]
struct RetainedVelocityPreview {
    target: AutomationTarget,
    color: egui::Color32,
    world: Arc<[super::velocity::VelocityWorldMarker]>,
}

impl Default for RetainedVelocityPreview {
    fn default() -> Self {
        Self {
            target: AutomationTarget::Tempo,
            color: egui::Color32::TRANSPARENT,
            world: Arc::from([]),
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_panel_content(
    ui: &mut egui::Ui,
    renderer: &mut InstanceRenderer,
    render_ctx: &mut RenderContext,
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
    doc_id: u64,
    velocity_data_key: u64,
    panel_index: usize,
    combo_width: f32,
    selection: Option<&yinhe_core::Selection>,
    exclude_table: &[[u32; 2]],
    exclude_mask: u32,
    paint_budget: &mut crate::paint_budget::SharedFrameBudget,
    velocity_preview: Option<&VelocityPreview>,
    velocity_commit: bool,
) {
    let poll = renderer.poll_gpu_timing();
    paint_budget.record_timing_poll(crate::paint_budget::CanvasKind::Am, poll);
    let gw = grid_rect.width() as u32;
    let gh = grid_rect.height() as u32;
    render_ctx.ensure_size(gpw, gph);
    let document_changed = render_ctx.sync_document(doc_id);
    let retained_id = ui
        .scope_id()
        .with(("yinhe_am_velocity_retained", panel_index));
    if document_changed {
        // 旧文档的力度层/提交预览不是新文档的安全替代，立即清空等待新内容；
        // 同文档编辑仍保留旧力度层作为显式过期预览。
        ui.ctx()
            .data_mut(|d| d.remove_temp::<RetainedVelocityPreview>(retained_id));
        if panel.show_velocity {
            renderer.clear_velocity_summary();
            renderer.upload_velocity_layer(0, 0, |_| {});
        }
    }
    let lanes: Vec<&AutomationLane> = if panel.selected_target == AutomationTarget::Tempo {
        vec![tempo_lane]
    } else {
        render_lanes
            .iter()
            .filter(|l| l.target == panel.selected_target)
            .copied()
            .collect()
    };
    let mut am_stats = yinhe_wgpu::AutomationPrepStats::default();
    let am_prep_started = std::time::Instant::now();
    let wake = crate::render_context::UiWake::from_ctx(ui.ctx()).automation_wake();
    let gpu_dirty = prepare_automation_with_stats_and_wake(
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
        velocity_data_key,
        panel.anchor_selection(),
        selection,
        exclude_table,
        exclude_mask,
        &mut am_stats,
        wake,
    );
    #[cfg(feature = "tracy")]
    {
        tracy_client::plot!(
            "AM PR prep ms",
            am_prep_started.elapsed().as_secs_f64() * 1000.0
        );
        tracy_client::plot!("AM PR input ms", am_stats.input_ms);
        tracy_client::plot!("AM PR input events", am_stats.input_events as f64);
        tracy_client::plot!("AM PR build ms", am_stats.build_ms);
        tracy_client::plot!("AM PR upload ms", am_stats.upload_ms);
        tracy_client::plot!("AM PR lanes", am_stats.lanes as f64);
        tracy_client::plot!("AM PR visible events", am_stats.events as f64);
        tracy_client::plot!("AM PR instances", am_stats.instances as f64);
        tracy_client::plot!("AM PR layers rebuilt", am_stats.layers_rebuilt as f64);
        tracy_client::plot!("AM PR upload bytes", am_stats.upload_bytes as f64);
        tracy_client::plot!("AM PR worker build ms", am_stats.worker_build_ms);
        tracy_client::plot!("AM PR sync build", f64::from(am_stats.sync_build));
        tracy_client::plot!(
            "AM PR prefetch accepted",
            f64::from(am_stats.prefetch_accepted)
        );
    }
    #[cfg(not(feature = "tracy"))]
    let _ = (&am_stats, am_prep_started);
    let content_changed = panel.dirty || gpu_dirty;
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
        crate::widgets::grid_lines::paint_grid_lines(
            painter,
            content_rect,
            &panel.base,
            tpb,
            def_num,
            def_den,
            sig_events,
            &crate::widgets::grid_lines::GridColors::from_theme(),
            yinhe_types::Orientation::Horizontal,
        );
    }
    // 力度拖动 Ghost：与底图同一套面板 uniforms/视口原点，通过即时叠加
    // 专属管线合成到最终画面，不写底图，也不占用自动化曲线 Ghost 层。
    // 提交松手后若新摘要仍在后台构建（当前底图几何不是新数据键），继续用
    // 世界坐标重建同一份预览，避免松手瞬间旧力度闪现/整层清空；底图追平立即撤掉。
    let (vis_lo, vis_hi) = panel.base.visible_tick_range(gw as f32);
    let vis_lo_u = vis_lo.max(0.0).floor().min(f64::from(u32::MAX)) as u32;
    let vis_hi_u =
        (vis_hi.max(0.0).ceil().min(f64::from(u32::MAX)) as u32).max(vis_lo_u.saturating_add(1));
    let base_current = panel.show_velocity
        && renderer.velocity_layer_is_current(
            velocity_data_key,
            track_selected,
            (vis_lo_u, vis_hi_u),
        );
    if !panel.show_velocity {
        ui.ctx()
            .data_mut(|d| d.remove_temp::<RetainedVelocityPreview>(retained_id));
    } else if velocity_commit
        && let Some(preview) = velocity_preview
        && !preview.world.is_empty()
    {
        ui.ctx().data_mut(|d| {
            d.insert_temp(
                retained_id,
                RetainedVelocityPreview {
                    target: panel.selected_target.clone(),
                    color: preview.color,
                    world: Arc::from(preview.world.as_slice()),
                },
            )
        });
    } else if velocity_preview.is_none() && base_current {
        ui.ctx()
            .data_mut(|d| d.remove_temp::<RetainedVelocityPreview>(retained_id));
    }
    let mut retained_preview = None;
    if panel.show_velocity && velocity_preview.is_none() && !base_current {
        let retained = ui
            .ctx()
            .data(|d| d.get_temp::<RetainedVelocityPreview>(retained_id));
        if let Some(retained) = retained {
            if retained.target == panel.selected_target {
                retained_preview = Some(super::velocity::preview_from_world(
                    panel,
                    grid_rect,
                    retained.color,
                    &retained.world,
                ));
            } else {
                ui.ctx()
                    .data_mut(|d| d.remove_temp::<RetainedVelocityPreview>(retained_id));
            }
        }
    }
    let effective_preview = velocity_preview.or(retained_preview.as_ref());
    let velocity_overlay = effective_preview.and_then(|preview| {
        let ppp = ui.ctx().pixels_per_point();
        let (origin_px, viewport_px) = crate::immediate_overlay::callback_viewport(grid_rect, ppp);
        let pack = |c: egui::Color32| -> u32 {
            let [r, g, b, a] = c.to_array();
            yinhe_wgpu::pack_rgba(
                f32::from(r) / 255.0,
                f32::from(g) / 255.0,
                f32::from(b) / 255.0,
                f32::from(a) / 255.0,
            )
        };
        let color = pack(preview.color);
        let ring_color = pack(crate::theme::contrast_fg());
        renderer.prepare_immediate_velocity_overlay(
            panel,
            gw,
            gh,
            min_border_width,
            yinhe_types::VELOCITY_MARKER_RADIUS_DESKTOP,
            viewport_px,
            origin_px,
            |out| {
                out.reserve(preview.markers.len());
                for m in &preview.markers {
                    let center = m.center - grid_rect.min;
                    let (has_line, line_to) = match m.line_to {
                        Some(end) => (true, end - grid_rect.min),
                        None => (false, center),
                    };
                    out.push(yinhe_wgpu::VelocityGhostInstance {
                        center: [center.x, center.y],
                        line_to: [line_to.x, line_to.y],
                        radius: m.radius,
                        color,
                        ring_color,
                        flags: (if has_line {
                            yinhe_wgpu::VelocityGhostInstance::FLAG_LINE
                        } else {
                            0
                        }) | (if m.selected {
                            yinhe_wgpu::VelocityGhostInstance::FLAG_SELECTED
                        } else {
                            0
                        }),
                    });
                }
            },
        )
    });
    render_ctx.paint(
        renderer,
        gpw,
        gph,
        &format!("auto_panel_{}", panel_index),
        painter,
        grid_rect,
        content_changed,
    );
    if let Some(overlay) = &velocity_overlay {
        crate::immediate_overlay::paint(painter, grid_rect, overlay);
    }
}
fn paint_overlay_rect(painter: &egui::Painter, rect: egui::Rect) {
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

pub(crate) fn draw_panel_overlay(
    ui: &mut egui::Ui,
    panel: &AutomationPanelView,
    panel_rect: egui::Rect,
    grid_area: egui::Rect,
    max_val_f: f32,
    panel_idx: usize,
    overlay: &PanelOverlayData,
) {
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
            paint_overlay_rect(painter, rect);
        }
    }
    if let Some(rect) = overlay.marquee_rect {
        paint_overlay_rect(ui.painter(), rect);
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
            panel.selected_target.format_display_value(v)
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

#[cfg(test)]
mod tests {
    use super::super::velocity::{VelocityMarkerPreview, VelocityPreview, VelocityWorldMarker};
    use super::*;
    use std::collections::HashSet;
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    use yinhe_core::{NoteEvent, TrackData, YinModel};
    use yinhe_wgpu::{VelocitySnapshot, VelocitySummary, VelocityViewWindow};

    const GRID_W: u32 = 240;
    const GRID_H: u32 = 100;
    const PANEL_X: f32 = 20.0;
    const PANEL_Y: f32 = 20.0;

    fn grid_rect() -> egui::Rect {
        egui::Rect::from_min_size(
            egui::pos2(PANEL_X, PANEL_Y),
            egui::vec2(GRID_W as f32, GRID_H as f32),
        )
    }

    fn velocity_panel(ppu: f64) -> AutomationPanelView {
        let mut panel = AutomationPanelView::default();
        panel.base.pixels_per_tick = ppu;
        panel.base.scroll_x = 0.0;
        panel.base.left_panel_width = 0.0;
        panel.panel_height = GRID_H as f32;
        panel
    }

    fn velocity_model() -> YinModel {
        let mut model = YinModel {
            tracks: vec![Arc::new(TrackData::new(0, 0))],
            ..Default::default()
        };
        model.load_track_notes(vec![vec![
            NoteEvent {
                id: 0,
                start_tick: 100,
                end_tick: 400,
                key: 60,
                velocity: 100,
            },
            NoteEvent {
                id: 0,
                start_tick: 500,
                end_tick: 900,
                key: 64,
                velocity: 40,
            },
        ]]);
        model.rebuild();
        model
    }

    fn velocity_key(doc_id: u64, model: &YinModel, visible: &[bool]) -> u64 {
        let sig = yinhe_core::note_geometry_signature(
            &model.note_revisions,
            Some(&model.region_revisions),
        );
        yinhe_wgpu::velocity_data_key(doc_id, sig, yinhe_wgpu::hash_bools(visible))
    }

    fn summary_window_for(panel: &AutomationPanelView) -> VelocityViewWindow {
        let ppu = panel.base.pixels_per_tick as f32;
        let (lo, hi) = panel.base.visible_tick_range(GRID_W as f32);
        let lo = lo.max(0.0).floor().min(f64::from(u32::MAX)) as u32;
        let hi = (hi.max(0.0).ceil().min(f64::from(u32::MAX)) as u32).max(lo.saturating_add(1));
        VelocitySummary::view_window(ppu, lo, hi).expect("默认缩放在力度摘要档")
    }

    fn wait_summary(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        format: wgpu::TextureFormat,
        model: &Arc<YinModel>,
        visible: &[bool],
        key: u64,
        window: VelocityViewWindow,
    ) -> Arc<VelocitySnapshot> {
        let mut renderer = InstanceRenderer::new(device.clone(), queue.clone(), format);
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            renderer.poll_velocity_summary(Some(model), visible, key, window);
            if let Some(snapshot) = renderer.velocity_snapshot()
                && snapshot.matches_request(key, window)
            {
                return snapshot;
            }
            assert!(Instant::now() < deadline, "等待力度摘要超时");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn marker_y(panel: &AutomationPanelView, velocity: u8) -> f32 {
        panel.velocity_to_y(
            yinhe_types::VELOCITY_MARKER_RADIUS_DESKTOP,
            f32::from(velocity),
        )
    }

    struct VelocityPanelApp {
        renderer: InstanceRenderer,
        render_ctx: RenderContext,
        panel: AutomationPanelView,
        model: Arc<YinModel>,
        key: u64,
        revision: u64,
        doc_id: u64,
        device: wgpu::Device,
        queue: wgpu::Queue,
        format: wgpu::TextureFormat,
        tempo_lane: AutomationLane,
        track_colors: Vec<[f32; 4]>,
        track_visible: Vec<bool>,
        track_selected: HashSet<u16>,
        budget: crate::paint_budget::SharedFrameBudget,
        preview: Option<(egui::Pos2, egui::Color32)>,
        preview_world: Vec<VelocityWorldMarker>,
        velocity_commit: bool,
        grid: egui::Rect,
    }

    impl eframe::App for VelocityPanelApp {
        fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
            let ppp = ui.ctx().pixels_per_point();
            let gpw = (self.grid.width() * ppp) as u32;
            let gph = (self.grid.height() * ppp) as u32;
            let preview = self.preview.map(|(center, color)| {
                let radius = yinhe_types::velocity_marker_radius(
                    yinhe_types::VELOCITY_MARKER_RADIUS_DESKTOP,
                    false,
                );
                VelocityPreview {
                    markers: vec![VelocityMarkerPreview {
                        center,
                        radius,
                        line_to: None,
                        selected: false,
                    }],
                    world: self.preview_world.clone(),
                    color,
                }
            });
            render_panel_content(
                ui,
                &mut self.renderer,
                &mut self.render_ctx,
                &mut self.panel,
                self.grid,
                gpw,
                gph,
                &[],
                &self.tempo_lane,
                Some(&*self.model),
                &self.track_visible,
                &self.track_selected,
                &self.track_colors,
                1.0,
                false,
                127.0,
                None,
                self.revision,
                self.doc_id,
                self.key,
                0,
                0.0,
                None,
                &[],
                0,
                &mut self.budget,
                preview.as_ref(),
                self.velocity_commit,
            );
            draw_panel_overlay(
                ui,
                &self.panel,
                self.grid,
                self.grid,
                127.0,
                0,
                &PanelOverlayData { marquee_rect: None },
            );
        }
    }

    fn has_color_near(
        image: &image::RgbaImage,
        center: (u32, u32),
        radius: i32,
        pred: impl Fn([u8; 4]) -> bool,
    ) -> bool {
        let w = image.width() as i32;
        let h = image.height() as i32;
        for dy in -radius..=radius {
            for dx in -radius..=radius {
                let x = (center.0 as i32 + dx).clamp(0, w - 1) as u32;
                let y = (center.1 as i32 + dy).clamp(0, h - 1) as u32;
                if pred(image.get_pixel(x, y).0) {
                    return true;
                }
            }
        }
        false
    }

    fn red_marker(p: [u8; 4]) -> bool {
        p[0] > 80 && p[0] > p[1].saturating_add(25) && p[0] > p[2].saturating_add(25)
    }

    fn green_preview(p: [u8; 4]) -> bool {
        p[1] > 90 && p[1] > p[0].saturating_add(25) && p[1] > p[2].saturating_add(25)
    }

    /// #24 生产合成回归：GPU 底图 + egui 拖动预览经真实 egui-wgpu 合成后，
    /// 静止、拖动、取消松手与提交新力度都必须让基础力度条与预览同时正确可见。
    #[test]
    fn velocity_base_and_immediate_preview_composite_in_real_panel() {
        let ppp = 1.0f32;
        let screen = egui::vec2(320.0, 160.0);
        let grid = grid_rect();
        let panel = velocity_panel(0.1);
        let model = Arc::new(velocity_model());
        let visible = vec![true];
        let doc_id = 17u64;
        let key = velocity_key(doc_id, &model, &visible);
        let window = summary_window_for(&panel);
        let model_init = Arc::clone(&model);
        let visible_init = visible.clone();
        let panel_init = panel.clone();
        let mk = move |cc: &mut eframe::CreationContext<'_>| {
            let wgpu_state = cc
                .wgpu_render_state
                .clone()
                .expect("kittest wgpu render state");
            let device = wgpu_state.device.clone();
            let queue = wgpu_state.queue.clone();
            let format = wgpu_state.target_format;
            let snapshot = wait_summary(
                &device,
                &queue,
                format,
                &model_init,
                &visible_init,
                key,
                window,
            );
            let mut renderer = InstanceRenderer::new(device.clone(), queue.clone(), format);
            renderer.set_velocity_summary_shared(Some(snapshot));
            let render_ctx = RenderContext::from_render_state(
                Arc::new(wgpu_state),
                (grid.width() * ppp) as u32,
                (grid.height() * ppp) as u32,
            );
            VelocityPanelApp {
                renderer,
                render_ctx,
                panel: panel_init.clone(),
                model: Arc::clone(&model_init),
                key,
                revision: 3,
                doc_id,
                device,
                queue,
                format,
                tempo_lane: AutomationLane {
                    target: AutomationTarget::Tempo,
                    track: 0,
                    events: Vec::new(),
                },
                track_colors: vec![[0.95, 0.12, 0.08, 1.0]],
                track_visible: visible_init,
                track_selected: HashSet::new(),
                budget: crate::paint_budget::SharedFrameBudget::default(),
                preview: None,
                preview_world: Vec::new(),
                velocity_commit: false,
                grid,
            }
        };
        let mut harness = egui_kittest::Harness::builder()
            .wgpu()
            .with_size(screen)
            .with_pixels_per_point(ppp)
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .build_eframe(mk);
        for _ in 0..4 {
            harness.step();
        }
        let still = harness.render().expect("渲染静止力度面板失败");
        let y_100 = PANEL_Y + marker_y(&panel, 100);
        let y_40 = PANEL_Y + marker_y(&panel, 40);
        let note1 = (PANEL_X + (100.0 * 0.1) as f32, y_100);
        let note2 = (PANEL_X + (500.0 * 0.1) as f32, y_40);
        let note1_px = (note1.0.round() as u32, note1.1.round() as u32);
        let note2_px = (note2.0.round() as u32, note2.1.round() as u32);
        let preview_center = egui::pos2(PANEL_X + 140.0, PANEL_Y + 60.0);
        let preview_px = (preview_center.x as u32, preview_center.y as u32);
        assert!(
            has_color_near(&still, note1_px, 4, red_marker),
            "静止时第一颗力度条应显示在 {note1_px:?}"
        );
        assert!(
            has_color_near(&still, note2_px, 4, red_marker),
            "静止时第二颗力度条应显示在 {note2_px:?}"
        );
        assert!(
            !has_color_near(&still, preview_px, 5, green_preview),
            "无拖动预览时不应出现绿色预览"
        );
        assert_eq!(
            harness.state().renderer.velocity_markers().len(),
            4,
            "两颗力度条应各有圆点与 gate 线段实例"
        );

        // 拖动预览出现：仅叠加即时 WGPU 预览，GPU 底图必须保持原样且旁观条仍可见。
        let preview_color = egui::Color32::from_rgb(40, 220, 80);
        harness.state_mut().preview = Some((preview_center, preview_color));
        harness.step();
        let dragged = harness.render().expect("渲染拖动预览失败");
        assert!(
            has_color_near(&dragged, note2_px, 4, red_marker),
            "拖动预览时旁观力度条底图必须仍可见"
        );
        assert!(
            has_color_near(&dragged, preview_px, 4, green_preview),
            "拖动预览应出现在 {preview_px:?}"
        );
        assert_eq!(
            harness.state().renderer.velocity_markers().len(),
            4,
            "单纯预览位移不应重建/清空基础力度层"
        );
        // 预览圆点及其抗锯齿范围之外，最终合成像素必须与静止完全一致。
        let preview_box = 8i32;
        let mut diff_outside = 0usize;
        for y in (PANEL_Y as u32)..(PANEL_Y as u32 + GRID_H) {
            for x in (PANEL_X as u32)..(PANEL_X as u32 + GRID_W) {
                let in_preview = (x as i32 - preview_px.0 as i32).abs() <= preview_box
                    && (y as i32 - preview_px.1 as i32).abs() <= preview_box;
                if !in_preview && dragged.get_pixel(x, y) != still.get_pixel(x, y) {
                    diff_outside += 1;
                }
            }
        }
        assert_eq!(diff_outside, 0, "拖动预览不得改动底图或让旁观力度条缺失");

        // 取消拖动（松手但未提交）：预览消失，底图与静止一致。
        harness.state_mut().preview = None;
        harness.step();
        let cancelled = harness.render().expect("渲染取消拖动失败");
        assert!(
            has_color_near(&cancelled, note2_px, 4, red_marker),
            "取消拖动后底图力度条必须保留"
        );
        assert!(
            !has_color_near(&cancelled, preview_px, 5, green_preview),
            "取消拖动后预览必须消失"
        );
        for y in (PANEL_Y as u32)..(PANEL_Y as u32 + GRID_H) {
            for x in (PANEL_X as u32)..(PANEL_X as u32 + GRID_W) {
                assert_eq!(
                    cancelled.get_pixel(x, y),
                    still.get_pixel(x, y),
                    "取消拖动后 ({x},{y}) 应与静止画面一致"
                );
            }
        }

        // 提交力度编辑：新数据键尚未有对应摘要时，旧摘要必须拒收并清空底图，
        // 不得继续用旧力度假装覆盖；新摘要到达后在新位置恢复。
        let updated = {
            let mut m = (*model).clone();
            let target = *m.notes[60].range(100, 101).next().expect("第一颗音符");
            m.update_note_at(60, target.start_tick, target.track, target.id, |n| {
                n.velocity = 20;
            })
            .expect("修改力度");
            Arc::new(m)
        };
        let key_new = velocity_key(doc_id, &updated, &visible);
        assert_ne!(key_new, key, "力度编辑必须改变力度数据键");
        {
            let app = harness.state_mut();
            app.model = Arc::clone(&updated);
            app.key = key_new;
            app.revision += 1;
        }
        // 新数据键对应的异步摘要尚未到达：不得上传空层覆盖有效画面，
        // 旁观力度条必须连续可见；旧摘要仍只是过期预览，几何身份不会
        // 被标成新数据，新摘要到达后再逐像素收敛。
        harness.step();
        let pending = harness.render().expect("渲染等待新摘要失败");
        assert!(
            has_color_near(&pending, note2_px, 5, red_marker),
            "新摘要到达前不得清空整层导致旁观音符消失"
        );
        assert!(
            !harness.state().renderer.velocity_markers().is_empty(),
            "异步等待新摘要时不得上传空实例层覆盖有效纹理"
        );

        let new_window = summary_window_for(&panel);
        {
            let app = harness.state_mut();
            let snapshot = wait_summary(
                &app.device,
                &app.queue,
                app.format,
                &updated,
                &visible,
                key_new,
                new_window,
            );
            app.renderer.set_velocity_summary_shared(Some(snapshot));
        }
        harness.step();
        harness.step();
        let restored = harness.render().expect("渲染新摘要失败");
        let y_20 = PANEL_Y + marker_y(&panel, 20);
        let new_note1 = (PANEL_X + (100.0 * 0.1) as f32, y_20);
        let new_note1_px = (new_note1.0.round() as u32, new_note1.1.round() as u32);
        assert!(
            has_color_near(&restored, new_note1_px, 4, red_marker),
            "新摘要到达后第一颗力度条应显示在新力度位置 {new_note1_px:?}"
        );
        assert!(
            has_color_near(&restored, note2_px, 4, red_marker),
            "未编辑的第二颗力度条应保持可见"
        );
        assert!(
            !has_color_near(&restored, note1_px, 3, red_marker),
            "旧力度位置不应残留力度圆点"
        );
    }

    /// #24 Raw 路径生产合成：高倍率（不走摘要）时 GPU 底图与 egui 预览同时可见。
    #[test]
    fn velocity_raw_panel_paints_base_and_keeps_base_during_preview() {
        let screen = egui::vec2(320.0, 160.0);
        let grid = grid_rect();
        let panel = velocity_panel(0.2);
        let model = Arc::new(velocity_model());
        let visible = vec![true];
        let key = velocity_key(17, &model, &visible);
        let model_init = Arc::clone(&model);
        let visible_init = visible.clone();
        let panel_init = panel.clone();
        let mut harness = egui_kittest::Harness::builder()
            .wgpu()
            .with_size(screen)
            .with_pixels_per_point(1.0)
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .build_eframe(move |cc| {
                let wgpu_state = cc
                    .wgpu_render_state
                    .clone()
                    .expect("kittest wgpu render state");
                let device = wgpu_state.device.clone();
                let queue = wgpu_state.queue.clone();
                let format = wgpu_state.target_format;
                let renderer = InstanceRenderer::new(device.clone(), queue.clone(), format);
                let render_ctx =
                    RenderContext::from_render_state(Arc::new(wgpu_state), GRID_W, GRID_H);
                VelocityPanelApp {
                    renderer,
                    render_ctx,
                    panel: panel_init,
                    model: model_init,
                    key,
                    revision: 4,
                    doc_id: 17,
                    device,
                    queue,
                    format,
                    tempo_lane: AutomationLane {
                        target: AutomationTarget::Tempo,
                        track: 0,
                        events: Vec::new(),
                    },
                    track_colors: vec![[0.95, 0.12, 0.08, 1.0]],
                    track_visible: visible_init,
                    track_selected: HashSet::new(),
                    budget: crate::paint_budget::SharedFrameBudget::default(),
                    preview: None,
                    preview_world: Vec::new(),
                    velocity_commit: false,
                    grid,
                }
            });
        for _ in 0..4 {
            harness.step();
        }
        let still = harness.render().expect("渲染 Raw 力度面板失败");
        let y_40 = PANEL_Y + marker_y(&panel, 40);
        let note2_px = (
            (PANEL_X + (500.0 * 0.2) as f32).round() as u32,
            y_40.round() as u32,
        );
        assert!(
            has_color_near(&still, note2_px, 4, red_marker),
            "Raw 路径静止时应显示第二颗力度条 {note2_px:?}"
        );
        assert_eq!(harness.state().renderer.velocity_markers().len(), 4);

        let preview_center = egui::pos2(PANEL_X + 180.0, PANEL_Y + 50.0);
        let preview_px = (preview_center.x as u32, preview_center.y as u32);
        harness.state_mut().preview = Some((preview_center, egui::Color32::from_rgb(40, 220, 80)));
        harness.step();
        let dragged = harness.render().expect("渲染 Raw 拖动预览失败");
        assert!(
            has_color_near(&dragged, note2_px, 4, red_marker),
            "Raw 路径拖动时旁观力度条仍须可见"
        );
        assert!(
            has_color_near(&dragged, preview_px, 4, green_preview),
            "Raw 路径拖动预览应显示"
        );
        assert_eq!(harness.state().renderer.velocity_markers().len(), 4);
    }

    /// 即时力度 Ghost：非零 viewport 原点、不同 DPI、独立 scissor 下，
    /// 圆点/gate 线/选中外环位置与颜色正确，scissor 外的另一枚预览不得泄漏。
    #[test]
    fn velocity_preview_immediate_overlay_respects_origin_dpi_and_scissor() {
        use crate::test_support::{headless_render_state, read_rgba};

        let Some(wgpu_state) = headless_render_state() else {
            return;
        };
        let device = wgpu_state.device.clone();
        let queue = wgpu_state.queue.clone();
        let format = wgpu_state.target_format;
        let target_size = (640u32, 480u32);
        let origin_px = (100u32, 90u32);
        let panel = velocity_panel(0.1);
        let mut renderer = InstanceRenderer::new(device.clone(), queue.clone(), format);
        let preview_color = egui::Color32::from_rgb(40, 220, 80);
        let ring_color = egui::Color32::from_rgb(250, 250, 250);
        let pack = |c: egui::Color32| {
            let [r, g, b, a] = c.to_array();
            yinhe_wgpu::pack_rgba(
                f32::from(r) / 255.0,
                f32::from(g) / 255.0,
                f32::from(b) / 255.0,
                f32::from(a) / 255.0,
            )
        };
        let green = |p: [u8; 4]| {
            p[1] > 100 && p[1] > p[0].saturating_add(30) && p[1] > p[2].saturating_add(30)
        };
        let line_green = |p: [u8; 4]| {
            p[1] > 50 && p[1] > p[0].saturating_add(20) && p[1] > p[2].saturating_add(20)
        };
        let near_white = |p: [u8; 4]| p[0] > 180 && p[1] > 180 && p[2] > 180;

        for ppp in [1.0f32, 1.25, 2.0] {
            let viewport = (
                (GRID_W as f32 * ppp).round() as u32,
                (GRID_H as f32 * ppp).round() as u32,
            );
            let overlay = renderer
                .prepare_immediate_velocity_overlay(
                    &panel,
                    GRID_W,
                    GRID_H,
                    0.0,
                    yinhe_types::VELOCITY_MARKER_RADIUS_DESKTOP,
                    viewport,
                    origin_px,
                    |out| {
                        out.push(yinhe_wgpu::VelocityGhostInstance {
                            center: [120.0, 50.0],
                            line_to: [180.0, 50.0],
                            radius: 3.0,
                            color: pack(preview_color),
                            ring_color: pack(ring_color),
                            flags: yinhe_wgpu::VelocityGhostInstance::FLAG_LINE
                                | yinhe_wgpu::VelocityGhostInstance::FLAG_SELECTED,
                        });
                        // 位于独立 scissor 之外的预览，应被裁掉。
                        out.push(yinhe_wgpu::VelocityGhostInstance {
                            center: [20.0, 50.0],
                            line_to: [20.0, 50.0],
                            radius: 3.0,
                            color: pack(preview_color),
                            ring_color: pack(ring_color),
                            flags: 0,
                        });
                    },
                )
                .expect("即时力度预览应生成叠加层");
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("velocity_ghost_target"),
                size: wgpu::Extent3d {
                    width: target_size.0,
                    height: target_size.1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let view = texture.create_view(&Default::default());
            let scissor_x = origin_px.0 + (30.0 * ppp).round() as u32;
            let scissor_y = origin_px.1 + 5;
            let scissor_w = viewport.0.saturating_sub((30.0 * ppp) as u32 + 4);
            let scissor_h = viewport.1.saturating_sub(10);
            let mut enc = device.create_command_encoder(&Default::default());
            {
                let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("velocity_ghost_pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        resolve_target: None,
                        depth_slice: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_viewport(
                    origin_px.0 as f32,
                    origin_px.1 as f32,
                    viewport.0 as f32,
                    viewport.1 as f32,
                    0.0,
                    1.0,
                );
                pass.set_scissor_rect(scissor_x, scissor_y, scissor_w, scissor_h);
                overlay.paint(&mut pass);
            }
            queue.submit([enc.finish()]);
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
            let pixels = read_rgba(&device, &queue, &texture, target_size.0, target_size.1);
            let px = |lx: f32, ly: f32| -> [u8; 4] {
                let x = (origin_px.0 as f32 + lx * ppp).round() as u32;
                let y = (origin_px.1 as f32 + ly * ppp).round() as u32;
                pixels[(y * target_size.0 + x) as usize]
            };
            assert!(
                green(px(120.0, 50.0)),
                "ppp={ppp} 圆点应位于换算后的非零原点位置，实际 {:?}",
                px(120.0, 50.0)
            );
            assert!(
                line_green(px(150.0, 50.0)),
                "ppp={ppp} gate 横线应连续到圆点右侧，实际 {:?}",
                px(150.0, 50.0)
            );
            assert!(
                near_white(px(120.0, 46.0)),
                "ppp={ppp} 选中外环应显示对比色，实际 {:?}",
                px(120.0, 46.0)
            );
            assert_eq!(
                px(20.0, 50.0),
                [0, 0, 0, 255],
                "ppp={ppp} scissor 之外的预览不得泄漏"
            );
            assert_eq!(
                px(80.0, 10.0),
                [0, 0, 0, 255],
                "ppp={ppp} 未绘制区域应保持背景"
            );
        }
    }

    /// AM 自动化曲线编辑结束：拖动 Ghost 层被撤销的同一帧，新 revision 的基础
    /// 曲线必须与先前显示连续衔接、无空帧，最终像素与全新底图重绘一致。
    #[test]
    fn automation_curve_edit_end_replaces_ghost_without_empty_frame() {
        use yinhe_core::{TrackData, YinModel};
        use yinhe_types::{AutomationEvent, AutomationLane, AutomationTarget, SegmentShape};
        use yinhe_wgpu::AutomationGhost;

        let Some(wgpu_state) = crate::test_support::headless_render_state() else {
            return;
        };
        let device = wgpu_state.device.clone();
        let queue = wgpu_state.queue.clone();
        let format = wgpu_state.target_format;
        let (w, h) = (240u32, 100u32);
        let model = Arc::new(YinModel {
            tracks: vec![Arc::new(TrackData::new(0, 0))],
            ..Default::default()
        });
        let panel = AutomationPanelView {
            base: yinhe_types::TimelineViewBase {
                pixels_per_tick: 0.8,
                scroll_x: 0.0,
                scroll_y: 0.0,
                left_panel_width: 0.0,
                dirty: true,
                track_panel_row_height: 40.0,
                track_panel_scroll_y: 0.0,
                follow_target: None,
                follow_anim_start: 0.0,
                follow_anim_elapsed: 0.0,
            },
            panel_height: h as f32,
            selected_target: AutomationTarget::CC { controller: 7 },
            show_velocity: false,
            dirty: true,
            value_zoom: 1.0,
            value_scroll: 0.0,
            ..Default::default()
        };
        let lane_old = AutomationLane {
            target: AutomationTarget::CC { controller: 7 },
            track: 0,
            events: vec![
                AutomationEvent {
                    id: 1,
                    tick: 20,
                    value: 0.2,
                    shape: SegmentShape::Step,
                },
                AutomationEvent {
                    id: 2,
                    tick: 200,
                    value: 0.8,
                    shape: SegmentShape::Step,
                },
            ],
        };
        let lane_new = AutomationLane {
            target: AutomationTarget::CC { controller: 7 },
            track: 0,
            events: vec![
                AutomationEvent {
                    id: 1,
                    tick: 20,
                    value: 0.2,
                    shape: SegmentShape::Step,
                },
                AutomationEvent {
                    id: 2,
                    tick: 80,
                    value: 0.9,
                    shape: SegmentShape::Step,
                },
            ],
        };
        let colors = [[0.8f32, 0.3, 0.2, 1.0]];
        let visible = [true];
        let selected_tracks = HashSet::new();
        let prepare_draw = |renderer: &mut InstanceRenderer,
                            ctx: &mut RenderContext,
                            lane: &AutomationLane,
                            revision: u64,
                            ghost: Option<AutomationGhost>|
         -> bool {
            let mut stats = yinhe_wgpu::AutomationPrepStats::default();
            let dirty = prepare_automation_with_stats_and_wake(
                renderer,
                0,
                w,
                h,
                &panel,
                &[lane],
                Some(&*model),
                &visible,
                &selected_tracks,
                &colors,
                1.0,
                yinhe_types::VELOCITY_MARKER_RADIUS_DESKTOP,
                false,
                yinhe_wgpu::ANCHOR_SCALE_DESKTOP,
                127.0,
                ghost,
                revision,
                0,
                yinhe_types::AnchorSelection::None,
                None,
                &[],
                0,
                &mut stats,
                None,
            );
            let mut enc = device.create_command_encoder(&Default::default());
            renderer.draw(&mut enc, ctx.preview_view(), w, h);
            queue.submit([enc.finish()]);
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
            dirty
        };
        let mut renderer = InstanceRenderer::new(device.clone(), queue.clone(), format);
        let mut ctx = RenderContext::from_render_state(Arc::clone(&wgpu_state), w, h);
        let _ = prepare_draw(&mut renderer, &mut ctx, &lane_old, 1, None);
        let base_old = crate::test_support::read_rgba(&device, &queue, ctx.front_texture(), w, h);
        assert!(base_old.iter().any(|p| p[3] > 32), "初始曲线应有像素");

        let ghost = AutomationGhost::move_anchor(
            &lane_old,
            200,
            80,
            0.9,
            colors[0][..3].try_into().unwrap(),
        );
        assert!(prepare_draw(
            &mut renderer,
            &mut ctx,
            &lane_old,
            1,
            Some(ghost.clone())
        ));
        let drag_px = crate::test_support::read_rgba(&device, &queue, ctx.front_texture(), w, h);
        assert!(drag_px.iter().any(|p| p[3] > 32), "拖动预览不得空白");

        // 松手帧仍保留 Ghost（防止旧曲线闪现），下一帧撤销 Ghost 并切换到新曲线。
        assert!(prepare_draw(
            &mut renderer,
            &mut ctx,
            &lane_old,
            1,
            Some(ghost)
        ));
        let release_px = crate::test_support::read_rgba(&device, &queue, ctx.front_texture(), w, h);
        assert!(release_px.iter().any(|p| p[3] > 32));

        let dirty = prepare_draw(&mut renderer, &mut ctx, &lane_new, 2, None);
        assert!(dirty, "编辑结束新 revision 必须重建并重画底图");
        let final_px = crate::test_support::read_rgba(&device, &queue, ctx.front_texture(), w, h);
        assert!(final_px.iter().any(|p| p[3] > 32), "撤销 Ghost 后不得空帧");
        assert_ne!(final_px, base_old, "新曲线必须取代旧曲线");

        let mut ref_renderer = InstanceRenderer::new(device.clone(), queue.clone(), format);
        let mut ref_ctx = RenderContext::from_render_state(Arc::clone(&wgpu_state), w, h);
        let _ = prepare_draw(&mut ref_renderer, &mut ref_ctx, &lane_new, 2, None);
        let ref_px = crate::test_support::read_rgba(&device, &queue, ref_ctx.front_texture(), w, h);
        assert_eq!(final_px, ref_px, "编辑结束后的曲线应与完整重绘逐像素一致");
    }

    /// 力度编辑松手后、异步摘要尚未追平期间：提交当帧的预览按世界坐标保留
    /// 并随当前视口投影，避免先闪回旧力度；新摘要到达后立即撤掉预览并显示新底图。
    #[test]
    fn velocity_release_preview_handoff_waits_for_summary_without_snapback() {
        let ppp = 1.0f32;
        let screen = egui::vec2(320.0, 160.0);
        let grid = grid_rect();
        let panel = velocity_panel(0.1);
        let model = Arc::new(velocity_model());
        let visible = vec![true];
        let doc_id = 17u64;
        let key = velocity_key(doc_id, &model, &visible);
        let window = summary_window_for(&panel);
        let model_init = Arc::clone(&model);
        let visible_init = visible.clone();
        let panel_init = panel.clone();
        let mk = move |cc: &mut eframe::CreationContext<'_>| {
            let wgpu_state = cc
                .wgpu_render_state
                .clone()
                .expect("kittest wgpu render state");
            let device = wgpu_state.device.clone();
            let queue = wgpu_state.queue.clone();
            let format = wgpu_state.target_format;
            let snapshot = wait_summary(
                &device,
                &queue,
                format,
                &model_init,
                &visible_init,
                key,
                window,
            );
            let mut renderer = InstanceRenderer::new(device.clone(), queue.clone(), format);
            renderer.set_velocity_summary_shared(Some(snapshot));
            let render_ctx = RenderContext::from_render_state(
                Arc::new(wgpu_state),
                (grid.width() * ppp) as u32,
                (grid.height() * ppp) as u32,
            );
            VelocityPanelApp {
                renderer,
                render_ctx,
                panel: panel_init.clone(),
                model: Arc::clone(&model_init),
                key,
                revision: 3,
                doc_id,
                device,
                queue,
                format,
                tempo_lane: AutomationLane {
                    target: AutomationTarget::Tempo,
                    track: 0,
                    events: Vec::new(),
                },
                track_colors: vec![[0.95, 0.12, 0.08, 1.0]],
                track_visible: visible_init,
                track_selected: HashSet::new(),
                budget: crate::paint_budget::SharedFrameBudget::default(),
                preview: None,
                preview_world: Vec::new(),
                velocity_commit: false,
                grid,
            }
        };
        let mut harness = egui_kittest::Harness::builder()
            .wgpu()
            .with_size(screen)
            .with_pixels_per_point(ppp)
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .build_eframe(mk);
        for _ in 0..4 {
            harness.step();
        }
        let _ = harness.render().expect("初始渲染失败");

        // 松手提交帧：预览显示新力度（20），底图仍是旧摘要。
        let new_center = egui::pos2(PANEL_X + 10.0, PANEL_Y + marker_y(&panel, 20));
        let green = egui::Color32::from_rgb(40, 220, 80);
        {
            let app = harness.state_mut();
            app.preview = Some((new_center, green));
            app.preview_world = vec![VelocityWorldMarker {
                start_tick: 100,
                length: 300,
                velocity: 20,
                selected: true,
            }];
            app.velocity_commit = true;
        }
        harness.step();
        let _ = harness.render().expect("松手帧渲染失败");

        // 下一帧模型已更新、预览输入撤销、新摘要尚未到达：保留世界坐标预览。
        let updated = {
            let mut m = (*model).clone();
            let target = *m.notes[60].range(100, 101).next().expect("第一颗音符");
            m.update_note_at(60, target.start_tick, target.track, target.id, |n| {
                n.velocity = 20;
            })
            .expect("修改力度");
            Arc::new(m)
        };
        let key_new = velocity_key(doc_id, &updated, &visible);
        {
            let app = harness.state_mut();
            app.model = Arc::clone(&updated);
            app.key = key_new;
            app.revision += 1;
            app.preview = None;
            app.preview_world.clear();
            app.velocity_commit = false;
        }
        harness.step();
        let pending = harness.render().expect("等待新摘要渲染失败");
        assert!(
            has_color_near(
                &pending,
                (new_center.x as u32, new_center.y as u32),
                6,
                green_preview
            ),
            "摘要未到达前应保留松手预览，不能闪回旧力度"
        );
        assert!(
            has_color_near(
                &pending,
                (PANEL_X as u32 + 50, (PANEL_Y + marker_y(&panel, 40)) as u32),
                5,
                red_marker,
            ),
            "旁观力度条必须保持可见"
        );

        // 新摘要到达：预览撤掉，新底图接管。
        {
            let app = harness.state_mut();
            let snapshot = wait_summary(
                &app.device,
                &app.queue,
                app.format,
                &updated,
                &visible,
                key_new,
                summary_window_for(&panel),
            );
            app.renderer.set_velocity_summary_shared(Some(snapshot));
        }
        harness.step();
        harness.step();
        let restored = harness.render().expect("新摘要渲染失败");
        assert!(
            !has_color_near(
                &restored,
                (new_center.x as u32, new_center.y as u32),
                6,
                green_preview
            ),
            "新底图追平后必须撤掉保留预览"
        );
        let new_y = (PANEL_Y + marker_y(&panel, 20)).round() as u32;
        assert!(
            has_color_near(&restored, (new_center.x as u32, new_y), 5, red_marker),
            "新底图应显示新力度位置"
        );
        let old_y = (PANEL_Y + marker_y(&panel, 100)).round() as u32;
        assert!(
            !has_color_near(&restored, (new_center.x as u32, old_y), 3, red_marker),
            "新底图到达后旧力度位置不得残留"
        );
    }
    fn red_in_rect(image: &image::RgbaImage, rect: egui::Rect) -> usize {
        let x0 = rect.min.x.round().max(0.0) as u32;
        let y0 = rect.min.y.round().max(0.0) as u32;
        let x1 = rect.max.x.round().min(image.width() as f32) as u32;
        let y1 = rect.max.y.round().min(image.height() as f32) as u32;
        let mut count = 0;
        for y in y0..y1 {
            for x in x0..x1 {
                if red_marker(image.get_pixel(x, y).0) {
                    count += 1;
                }
            }
        }
        count
    }

    struct MultiAmPanelApp {
        renderer0: InstanceRenderer,
        render_ctx0: RenderContext,
        panel0: AutomationPanelView,
        renderer1: InstanceRenderer,
        render_ctx1: RenderContext,
        panel1: AutomationPanelView,
        lane: AutomationLane,
        tempo_lane: AutomationLane,
        model: Arc<YinModel>,
        visible: Vec<bool>,
        track_colors: Vec<[f32; 4]>,
        selection: yinhe_core::Selection,
        budget: crate::paint_budget::SharedFrameBudget,
        revision0: u64,
        doc_id: u64,
        ghost0: Option<AutomationGhost>,
        velocity_key: u64,
        grid0: egui::Rect,
        grid1: egui::Rect,
    }

    impl eframe::App for MultiAmPanelApp {
        fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
            let ppp = ui.ctx().pixels_per_point();
            self.budget.begin_frame();
            let track_selected = HashSet::new();
            let exclude: [[u32; 2]; 0] = [];
            let layer: &AutomationLane = &self.lane;
            let tempo = &self.tempo_lane;
            render_panel_content(
                ui,
                &mut self.renderer0,
                &mut self.render_ctx0,
                &mut self.panel0,
                self.grid0,
                (self.grid0.width() * ppp) as u32,
                (self.grid0.height() * ppp) as u32,
                &[layer],
                tempo,
                Some(self.model.as_ref()),
                &self.visible,
                &track_selected,
                &self.track_colors,
                1.0,
                false,
                127.0,
                self.ghost0.clone(),
                self.revision0,
                self.doc_id,
                0,
                0,
                0.0,
                Some(&self.selection),
                &exclude,
                0,
                &mut self.budget,
                None,
                false,
            );
            render_panel_content(
                ui,
                &mut self.renderer1,
                &mut self.render_ctx1,
                &mut self.panel1,
                self.grid1,
                (self.grid1.width() * ppp) as u32,
                (self.grid1.height() * ppp) as u32,
                &[],
                tempo,
                Some(self.model.as_ref()),
                &self.visible,
                &track_selected,
                &self.track_colors,
                1.0,
                false,
                127.0,
                None,
                self.revision0,
                self.doc_id,
                self.velocity_key,
                1,
                0.0,
                Some(&self.selection),
                &exclude,
                0,
                &mut self.budget,
                None,
                false,
            );
        }
    }

    /// 多个 AM 面板共享帧预算与预览资源但纹理/层互相独立：一个面板曲线编辑
    /// 结束或改变尺寸、另一个面板力度摘要等待新结果时，彼此像素连续且最终
    /// 合成画面保持在各自面板区域内。
    #[test]
    fn multi_am_panels_keep_independent_continuity_and_pixels() {
        use yinhe_types::{AutomationEvent, SegmentShape};
        let screen = egui::vec2(320.0, 280.0);
        let top_grid = egui::Rect::from_min_size(egui::pos2(20.0, 10.0), egui::vec2(240.0, 100.0));
        let bottom_grid =
            egui::Rect::from_min_size(egui::pos2(20.0, 150.0), egui::vec2(240.0, 100.0));
        let panel_curve = {
            let mut p = AutomationPanelView::default();
            p.base.pixels_per_tick = 0.1;
            p.base.scroll_x = 0.0;
            p.base.left_panel_width = 0.0;
            p.panel_height = 100.0;
            p.selected_target = AutomationTarget::CC { controller: 7 };
            p.show_velocity = false;
            p
        };
        let panel_vel = velocity_panel(0.1);
        let panel_vel_for_build = panel_vel.clone();
        let model = Arc::new(velocity_model());
        let visible = vec![true];
        let doc_id = 17u64;
        let key = velocity_key(doc_id, &model, &visible);
        let window = summary_window_for(&panel_vel);
        let lane_old = AutomationLane {
            target: AutomationTarget::CC { controller: 7 },
            track: 0,
            events: vec![
                AutomationEvent {
                    id: 1,
                    tick: 20,
                    value: 0.2,
                    shape: SegmentShape::Step,
                },
                AutomationEvent {
                    id: 2,
                    tick: 200,
                    value: 0.8,
                    shape: SegmentShape::Step,
                },
            ],
        };
        let lane_new = AutomationLane {
            target: AutomationTarget::CC { controller: 7 },
            track: 0,
            events: vec![
                AutomationEvent {
                    id: 1,
                    tick: 20,
                    value: 0.9,
                    shape: SegmentShape::Step,
                },
                AutomationEvent {
                    id: 2,
                    tick: 200,
                    value: 0.1,
                    shape: SegmentShape::Step,
                },
            ],
        };
        let tempo_lane = AutomationLane {
            target: AutomationTarget::Tempo,
            track: 0,
            events: Vec::new(),
        };
        let colors = vec![[0.95f32, 0.12, 0.08, 1.0]];
        let color0 = colors[0];
        let colors_for_build = colors.clone();
        let model_init = Arc::clone(&model);
        let visible_init = visible.clone();
        let lane_old_init = lane_old.clone();
        let mk = move |cc: &mut eframe::CreationContext<'_>| {
            let wgpu_state = cc
                .wgpu_render_state
                .clone()
                .expect("kittest wgpu render state");
            let device = wgpu_state.device.clone();
            let queue = wgpu_state.queue.clone();
            let format = wgpu_state.target_format;
            let snapshot = wait_summary(
                &device,
                &queue,
                format,
                &model_init,
                &visible_init,
                key,
                window,
            );
            let mut renderer1 = InstanceRenderer::new(device.clone(), queue.clone(), format);
            renderer1.set_velocity_summary_shared(Some(snapshot));
            let renderer0 = InstanceRenderer::new(device.clone(), queue.clone(), format);
            let render_ctx0 =
                RenderContext::from_render_state(Arc::new(wgpu_state), GRID_W, GRID_H);
            let render_ctx1 = RenderContext::from_render_state(
                Arc::clone(render_ctx0.wgpu_state()),
                GRID_W,
                GRID_H,
            );
            MultiAmPanelApp {
                renderer0,
                render_ctx0,
                panel0: panel_curve.clone(),
                renderer1,
                render_ctx1,
                panel1: panel_vel_for_build.clone(),
                lane: lane_old_init,
                tempo_lane,
                model: Arc::clone(&model_init),
                visible: visible_init,
                track_colors: colors_for_build,
                selection: yinhe_core::Selection::default(),
                budget: crate::paint_budget::SharedFrameBudget::default(),
                revision0: 3,
                doc_id,
                ghost0: None,
                velocity_key: key,
                grid0: top_grid,
                grid1: bottom_grid,
            }
        };
        let mut harness = egui_kittest::Harness::builder()
            .wgpu()
            .with_size(screen)
            .with_pixels_per_point(1.0)
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .build_eframe(mk);
        for _ in 0..4 {
            harness.step();
        }
        let initial = harness.render().expect("多面板初始渲染失败");
        assert!(
            red_in_rect(&initial, top_grid) > 0,
            "曲线面板初始应有曲线像素"
        );
        let note1 = (
            (bottom_grid.min.x + (100.0 * 0.1) as f32).round() as u32,
            (bottom_grid.min.y + marker_y(&panel_vel, 100)).round() as u32,
        );
        let note2 = (
            (bottom_grid.min.x + (500.0 * 0.1) as f32).round() as u32,
            (bottom_grid.min.y + marker_y(&panel_vel, 40)).round() as u32,
        );
        assert!(
            has_color_near(&initial, note1, 4, red_marker),
            "力度面板初始应有第一颗力度条"
        );
        assert!(
            has_color_near(&initial, note2, 4, red_marker),
            "力度面板初始应有旁观第二颗力度条"
        );
        let initial_bottom_pixels: Vec<[u8; 4]> = (bottom_grid.min.y as u32
            ..bottom_grid.max.y as u32)
            .flat_map(|y| (bottom_grid.min.x as u32..bottom_grid.max.x as u32).map(move |x| (x, y)))
            .map(|(x, y)| initial.get_pixel(x, y).0)
            .collect();
        let old_ctx0_id = harness.state().render_ctx0.preview_texture_id();
        let old_ctx1_id = harness.state().render_ctx1.preview_texture_id();

        // 面板 0：曲线编辑松手后撤销 Ghost 并切到新曲线；面板 1 保持静止。
        {
            let app = harness.state_mut();
            app.ghost0 = Some(AutomationGhost::move_anchor(
                &app.lane,
                200,
                80,
                0.9,
                color0[..3].try_into().unwrap(),
            ));
        }
        harness.step();
        let _ = harness.render().expect("曲线拖动渲染失败");
        {
            let app = harness.state_mut();
            app.lane = lane_new.clone();
            app.ghost0 = None;
            app.revision0 += 1;
        }
        harness.step();
        let curve_done = harness.render().expect("曲线结束渲染失败");
        assert!(
            red_in_rect(&curve_done, top_grid) > 0,
            "曲线编辑结束不得空帧"
        );
        assert_ne!(
            red_in_rect(&curve_done, top_grid),
            red_in_rect(&initial, top_grid),
            "新曲线应实际改写面板 0 像素"
        );
        assert!(
            has_color_near(&curve_done, note2, 4, red_marker),
            "面板 0 更新不得清空面板 1 旁观力度条"
        );
        let curve_bottom_pixels: Vec<[u8; 4]> = (bottom_grid.min.y as u32
            ..bottom_grid.max.y as u32)
            .flat_map(|y| (bottom_grid.min.x as u32..bottom_grid.max.x as u32).map(move |x| (x, y)))
            .map(|(x, y)| curve_done.get_pixel(x, y).0)
            .collect();
        assert_eq!(
            curve_bottom_pixels, initial_bottom_pixels,
            "面板 0 曲线编辑结束不得改写面板 1 的最终合成像素"
        );

        // 面板 1：力度数据键切换但新摘要未到达，旧层保留为预览；面板 0 尺寸
        // 切换同时发生，各自独立目标与 retired 预览不得互相覆盖。
        harness.state_mut().velocity_key = key ^ 0x55AA;
        harness.state_mut().grid0 =
            egui::Rect::from_min_size(top_grid.min, egui::vec2(240.0, 80.0));
        harness.state_mut().panel0.panel_height = 80.0;
        harness.step();
        let combined = harness.render().expect("多面板连续性渲染失败");
        let app = harness.state();
        assert_ne!(
            app.render_ctx0.preview_texture_id(),
            old_ctx0_id,
            "面板 0 尺寸变化应重建自己的目标"
        );
        assert_eq!(
            app.render_ctx1.preview_texture_id(),
            old_ctx1_id,
            "面板 0 尺寸变化不得改动面板 1 目标"
        );
        assert!(
            red_in_rect(&combined, app.grid0) > 0,
            "面板 0 新高度仍应显示曲线"
        );
        assert!(
            has_color_near(&combined, note2, 4, red_marker),
            "面板 1 摘要等待期不得清空旁观力度条"
        );
        assert!(
            !app.renderer1.velocity_markers().is_empty(),
            "面板 1 等待摘要不得上传空实例层"
        );
        assert!(
            app.renderer0.curve_layer_instance_count(0) > 0,
            "面板 0 曲线层保持独立非空"
        );
    }
    /// 切换文档时旧文档力度层与提交预览不是新文档的安全替代：首帧即
    /// 阻断旧纹理并清空旧力度，等待新文档摘要后显示新力度条。
    #[test]
    fn velocity_panel_document_switch_clears_old_doc_preview() {
        let screen = egui::vec2(320.0, 160.0);
        let grid = grid_rect();
        let panel = velocity_panel(0.1);
        let model = Arc::new(velocity_model());
        let visible = vec![true];
        let key = velocity_key(17, &model, &visible);
        let window = summary_window_for(&panel);
        let model_init = Arc::clone(&model);
        let visible_init = visible.clone();
        let panel_init = panel.clone();
        let mut harness = egui_kittest::Harness::builder()
            .wgpu()
            .with_size(screen)
            .with_pixels_per_point(1.0)
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .build_eframe(move |cc| {
                let wgpu_state = cc
                    .wgpu_render_state
                    .clone()
                    .expect("kittest wgpu render state");
                let device = wgpu_state.device.clone();
                let queue = wgpu_state.queue.clone();
                let format = wgpu_state.target_format;
                let snapshot = wait_summary(
                    &device,
                    &queue,
                    format,
                    &model_init,
                    &visible_init,
                    key,
                    window,
                );
                let mut renderer = InstanceRenderer::new(device.clone(), queue.clone(), format);
                renderer.set_velocity_summary_shared(Some(snapshot));
                let render_ctx =
                    RenderContext::from_render_state(Arc::new(wgpu_state), GRID_W, GRID_H);
                VelocityPanelApp {
                    renderer,
                    render_ctx,
                    panel: panel_init,
                    model: model_init,
                    key,
                    revision: 3,
                    doc_id: 17,
                    device,
                    queue,
                    format,
                    tempo_lane: AutomationLane {
                        target: AutomationTarget::Tempo,
                        track: 0,
                        events: Vec::new(),
                    },
                    track_colors: vec![[0.95, 0.12, 0.08, 1.0]],
                    track_visible: visible_init,
                    track_selected: HashSet::new(),
                    budget: crate::paint_budget::SharedFrameBudget::default(),
                    preview: None,
                    preview_world: Vec::new(),
                    velocity_commit: false,
                    grid,
                }
            });
        for _ in 0..4 {
            harness.step();
        }
        let initial = harness.render().expect("旧文档力度面板渲染失败");
        let note1 = (
            (PANEL_X + 100.0 * 0.1).round() as u32,
            (PANEL_Y + marker_y(&panel, 100)).round() as u32,
        );
        let note2 = (
            (PANEL_X + 500.0 * 0.1).round() as u32,
            (PANEL_Y + marker_y(&panel, 40)).round() as u32,
        );
        assert!(has_color_near(&initial, note1, 4, red_marker));
        assert!(has_color_near(&initial, note2, 4, red_marker));
        assert_eq!(harness.state().renderer.velocity_markers().len(), 4);

        let mut model_new = YinModel {
            tracks: vec![Arc::new(TrackData::new(0, 0))],
            ..Default::default()
        };
        model_new.load_track_notes(vec![vec![NoteEvent {
            id: 0,
            start_tick: 1200,
            end_tick: 1500,
            key: 60,
            velocity: 80,
        }]]);
        model_new.rebuild();
        let model_new = Arc::new(model_new);
        let key_new = velocity_key(18, &model_new, &visible);
        {
            let app = harness.state_mut();
            app.doc_id = 18;
            app.model = Arc::clone(&model_new);
            app.key = key_new;
            app.revision += 1;
        }
        harness.step();
        let switched = harness.render().expect("切文档首帧渲染失败");
        assert!(
            red_in_rect(&switched, grid) == 0,
            "切文档后旧文档力度条不得残留到新文档首帧"
        );
        assert!(
            harness.state().renderer.velocity_markers().is_empty(),
            "切文档必须清空旧文档力度实例"
        );
        assert!(
            harness.state().render_ctx.has_displayable_frame(),
            "新文档空底图提交后不应停在无画面状态"
        );

        {
            let app = harness.state_mut();
            let snapshot = wait_summary(
                &app.device,
                &app.queue,
                app.format,
                &model_new,
                &visible,
                key_new,
                summary_window_for(&app.panel),
            );
            app.renderer.set_velocity_summary_shared(Some(snapshot));
        }
        harness.step();
        harness.step();
        let shown = harness.render().expect("新文档力度摘要渲染失败");
        let new_note = (
            (PANEL_X + 1200.0 * 0.1).round() as u32,
            (PANEL_Y + marker_y(&panel, 80)).round() as u32,
        );
        assert!(
            has_color_near(&shown, new_note, 5, red_marker),
            "新文档摘要到达后应显示新力度条 {new_note:?}"
        );
        assert!(
            !has_color_near(&shown, note1, 3, red_marker),
            "旧文档力度条不得在新文档画面中残留"
        );
        assert!(
            !has_color_near(&shown, note2, 3, red_marker),
            "旧文档旁观力度条不得残留"
        );
    }
    /// 真实面板级集成：经过 `show_panels` 完整入口（目标列、事件分发、选框绘制、
    /// 两个 AM 面板与共享 Selection）模拟空白拖动框选。验证 PR 排除表、AR 查询
    /// 与两个 AM 面板的选中层都只认同一批显式成员；可选导出真实 UI 渲染截图。
    #[test]
    fn velocity_marquee_show_panels_two_am_screenshots_and_shared_selection() {
        use yinhe_types::{AutomationEvent, HiddenFilter, SegmentShape};
        let screen = egui::vec2(520.0, 230.0);
        let combo_w = 60.0f32;
        let panel_h = 100.0f32;
        let first_top = super::super::SPLIT_H;
        let second_top = first_top + panel_h + super::super::SPLIT_H;
        let mut panel_template = AutomationPanelView {
            panel_height: panel_h,
            show_velocity: true,
            selected_target: AutomationTarget::CC { controller: 7 },
            dirty: true,
            ..Default::default()
        };
        panel_template.base.pixels_per_tick = 1.0;
        panel_template.base.scroll_x = 0.0;
        panel_template.base.left_panel_width = combo_w;
        let mut model = YinModel {
            tracks: vec![Arc::new(TrackData::new(0, 0))],
            ..Default::default()
        };
        model.load_track_notes(vec![vec![
            NoteEvent {
                id: 0,
                start_tick: 100,
                end_tick: 150,
                key: 60,
                velocity: 30,
            },
            NoteEvent {
                id: 0,
                start_tick: 100,
                end_tick: 150,
                key: 60,
                velocity: 100,
            },
            NoteEvent {
                id: 0,
                start_tick: 100,
                end_tick: 150,
                key: 70,
                velocity: 40,
            },
            NoteEvent {
                id: 0,
                start_tick: 320,
                end_tick: 380,
                key: 64,
                velocity: 30,
            },
        ]]);
        model.rebuild();
        let id_a = model.notes[60].range(100, 101).next().unwrap().id;
        let id_c = model.notes[70].range(100, 101).next().unwrap().id;
        let id_b = model.notes[60]
            .range(100, 101)
            .find(|n| n.velocity == 100)
            .unwrap()
            .id;
        let model = Arc::new(model);
        let visible = vec![true];
        let key = velocity_key(9, &model, &visible);
        let panel_for_mapping = panel_template.clone();

        struct ShowPanelsShotApp {
            panels: Vec<AutomationPanelView>,
            renderers: Vec<(InstanceRenderer, RenderContext)>,
            wgpu_state: Arc<eframe::egui_wgpu::RenderState>,
            selected: yinhe_core::Selection,
            model: Arc<YinModel>,
            key: u64,
            visible: Vec<bool>,
            locked: Vec<bool>,
            track_colors: Vec<[f32; 4]>,
            budget: crate::paint_budget::SharedFrameBudget,
        }
        impl eframe::App for ShowPanelsShotApp {
            fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
                let _ = ui;
                let exclude_set =
                    yinhe_core::build_selection_exclude_set(self.model.as_ref(), &self.selected);
                let (exclude_table, exclude_mask) =
                    yinhe_core::build_exclude_table_gpu(&exclude_set);
                let tempo_lane = AutomationLane {
                    target: AutomationTarget::Tempo,
                    track: 0,
                    events: vec![AutomationEvent {
                        id: 1,
                        tick: 0,
                        value: 120.0,
                        shape: SegmentShape::Step,
                    }],
                };
                let mut show_panels_on = true;
                let mut panels_state = super::super::PanelsState {
                    panels: &mut self.panels,
                    renderers: &mut self.renderers,
                    wgpu_state: &self.wgpu_state,
                    show_panels: &mut show_panels_on,
                };
                let data = super::super::PanelsData {
                    automation_lanes: &[],
                    render_lanes: &[],
                    tempo_lane: &tempo_lane,
                    midi: Some(self.model.as_ref()),
                    track_visible: &self.visible,
                    track_locked: &self.locked,
                    track_colors: &self.track_colors,
                    write_channel: Some(0),
                };
                let layout = super::super::PanelsLayout {
                    combo_width: 60.0,
                    content_left: 0.0,
                    content_rect_right: 520.0,
                    content_top_y: 0.0,
                    panels_visible_h: 204.0,
                };
                let cfg = super::super::PanelsCfg {
                    pianoroll_scroll_x: 0.0,
                    pianoroll_ppt: 1.0,
                    min_border_width: 1.0,
                    revision: 1,
                    doc_id: 9,
                    velocity_data_key: self.key,
                    exclude_table: &exclude_table,
                    exclude_mask,
                    bar_line_data: None,
                    sel_hint: None,
                    editing_is_conductor: false,
                };
                let edit_ctx = super::super::AutomationEditCtx {
                    active_tool: crate::tool::Tool::Select,
                    active_track: Some(0),
                    can_edit_tempo: false,
                    quantize: yinhe_editor_core::quantize::QuantizePreset::Fraction(1, 16),
                    ppq: 480,
                    bar_line_data: None,
                };
                let mut info: Option<crate::panel_state::InfoContent> = None;
                let mut right_tab: Option<crate::panel_state::RightTab> = None;
                let mut cursor_tick = None;
                let mut panels_edit = super::super::PanelsEdit {
                    selected: &mut self.selected,
                    info_content: &mut info,
                    right_tab: &mut right_tab,
                    cursor_tick: &mut cursor_tick,
                };
                let pr_sel = yinhe_editor_core::edit_state::SelRectState::default();
                let pr_tracks = HashSet::new();
                let _ = super::super::show_panels(
                    ui,
                    &mut panels_state,
                    &data,
                    layout,
                    cfg,
                    &mut panels_edit,
                    Some(&edit_ctx),
                    &pr_sel,
                    &pr_tracks,
                    &mut self.budget,
                );
            }
        }

        let model_init = Arc::clone(&model);
        let visible_init = visible.clone();
        let panel_init = panel_template.clone();
        let mut harness = egui_kittest::Harness::builder()
            .wgpu()
            .with_size(screen)
            .with_pixels_per_point(1.0)
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .build_eframe(move |cc| {
                let wgpu_state =
                    Arc::new(cc.wgpu_render_state.clone().expect("kittest wgpu state"));
                ShowPanelsShotApp {
                    panels: vec![panel_init.clone(), panel_init],
                    renderers: Vec::new(),
                    wgpu_state,
                    selected: yinhe_core::Selection::default(),
                    model: model_init,
                    key,
                    visible: visible_init.clone(),
                    locked: vec![false],
                    track_colors: vec![[0.86, 0.24, 0.22, 1.0]],
                    budget: crate::paint_budget::SharedFrameBudget::default(),
                }
            });
        for _ in 0..6 {
            harness.step();
        }
        let before = harness.render().expect("show_panels 初始渲染失败");
        let shot_dir = std::env::var_os("YINHE_AM_SHOT_DIR").map(std::path::PathBuf::from);
        let save = |img: &image::RgbaImage, name: &str| {
            if let Some(dir) = &shot_dir {
                std::fs::create_dir_all(dir).expect("创建截图目录");
                img.save(dir.join(name)).expect("保存截图");
            }
        };
        save(&before, "velocity-marquee-before.png");

        let x_of = |tick: f32| combo_w + tick;
        // 真实力度层把 gate 横线拆成 reserved=2 的 line_only 实例：每个面板的
        // A/C 圆点后都必须存在水平横线像素，防止再次退化成零长度。
        let has_gate_line = |img: &image::RgbaImage, top: f32, velocity: f32| -> bool {
            let y = top
                + panel_for_mapping
                    .velocity_to_y(yinhe_types::VELOCITY_MARKER_RADIUS_DESKTOP, velocity);
            let y0 = (y.floor() as u32).saturating_sub(1);
            let y1 = (y.ceil() as u32) + 1;
            (y0..=y1).any(|py| {
                (166u32..=206).any(|px| {
                    let p = img.get_pixel(px, py).0;
                    p[0] > 80 && p[0] > p[1].saturating_add(20)
                })
            })
        };
        for top in [first_top, second_top] {
            assert!(
                has_gate_line(&before, top, 30.0),
                "top={top}: 力度 30 的 gate 横线应显示在圆点与终点之间"
            );
            assert!(
                has_gate_line(&before, top, 40.0),
                "top={top}: 力度 40 的 gate 横线应显示在圆点与终点之间"
            );
        }
        let y_of = |velocity: f32| {
            first_top
                + panel_for_mapping
                    .velocity_to_y(yinhe_types::VELOCITY_MARKER_RADIUS_DESKTOP, velocity)
        };
        let start = egui::pos2(x_of(75.0), y_of(50.0));
        let end = egui::pos2(x_of(145.0), y_of(20.0));
        harness.event(egui::Event::PointerMoved(start));
        harness.step();
        harness.event(egui::Event::PointerButton {
            pos: start,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::default(),
        });
        harness.step();
        assert!(
            !harness.state().selected.has_explicit_members(),
            "按下帧不得物化选区"
        );
        harness.event(egui::Event::PointerMoved(end));
        harness.step();
        let dragging = harness.render().expect("框选拖动渲染失败");
        save(&dragging, "velocity-marquee-dragging.png");
        let changed_drag = before
            .pixels()
            .zip(dragging.pixels())
            .filter(|(a, b)| a != b)
            .count();
        assert!(
            changed_drag > 50,
            "拖动中应画出实时选框，差异像素 {changed_drag}"
        );
        assert!(
            !harness.state().selected.has_explicit_members(),
            "拖动中不得物化成员"
        );
        harness.event(egui::Event::PointerMoved(end));
        harness.event(egui::Event::PointerButton {
            pos: end,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::default(),
        });
        harness.step();
        // 释放帧写入 Selection；后续帧刷新排除表并重绘两个面板的选中层。
        for _ in 0..3 {
            harness.step();
        }
        let selected = &harness.state().selected;
        assert_eq!(selected.explicit_member_count(), Some(2));
        assert!(selected.members_contains(id_a));
        assert!(selected.members_contains(id_c));
        assert!(
            !selected.members_contains(id_b),
            "同位置不同力度 B 不得入选"
        );
        let exclude = yinhe_core::build_selection_exclude_set(model.as_ref(), selected);
        assert!(
            exclude.contains(&yinhe_core::exclude_key(0, 60, 100)),
            "PR 排除表应精确排除 A/B 同位置中的非成员 B"
        );
        // AR 取同一份 Selection 移动：只移动 A/C，不碰 B。
        let midi_src: &dyn yinhe_types::NoteSource = model.as_ref();
        let mut arr_view = yinhe_types::ArrangementView::default();
        arr_view.base.pixels_per_tick = 1.0;
        let (ghosts, hidden) = crate::arrange::view_ui::types::build_ghosts_for_move_selected(
            &arr_view,
            600.0,
            50,
            0,
            false,
            selected,
            Some(midi_src),
            &[true; 4],
            4,
        );
        assert_eq!(ghosts.len(), 2, "AR 只移动共享选区成员");
        assert_eq!(hidden.hidden_count(), 2);
        let after = harness.render().expect("框选后渲染失败");
        save(&after, "velocity-marquee-selected.png");
        let pixel_diff_near = |img_a: &image::RgbaImage,
                               img_b: &image::RgbaImage,
                               cx: f32,
                               cy: f32,
                               radius: i32|
         -> usize {
            let mut count = 0;
            for dy in -radius..=radius {
                for dx in -radius..=radius {
                    let x = (cx.round() as i32 + dx).clamp(0, img_a.width() as i32 - 1) as u32;
                    let y = (cy.round() as i32 + dy).clamp(0, img_a.height() as i32 - 1) as u32;
                    if img_a.get_pixel(x, y) != img_b.get_pixel(x, y) {
                        count += 1;
                    }
                }
            }
            count
        };
        for top in [first_top, second_top] {
            let marker = |vel: f32| {
                (
                    x_of(100.0),
                    top + panel_for_mapping
                        .velocity_to_y(yinhe_types::VELOCITY_MARKER_RADIUS_DESKTOP, vel),
                )
            };
            let (ax, ay) = marker(30.0);
            let (cx, cy) = marker(40.0);
            let (bx, by) = marker(100.0);
            assert!(
                pixel_diff_near(&before, &after, ax, ay, 7) > 0,
                "top={top}: 选中 A 的圆点在两个 AM 面板都必须高亮"
            );
            assert!(
                pixel_diff_near(&before, &after, cx, cy, 7) > 0,
                "top={top}: 选中 C 的圆点在两个 AM 面板都必须高亮"
            );
            assert_eq!(
                pixel_diff_near(&before, &after, bx, by, 6),
                0,
                "top={top}: 非成员 B 的圆点不得被误高亮"
            );
        }
        assert!(
            !harness.state().renderers.is_empty()
                && harness.state().renderers[0].0.velocity_markers().len() >= 4,
            "show_panels 真实渲染器应保留力度层"
        );
    }
}
