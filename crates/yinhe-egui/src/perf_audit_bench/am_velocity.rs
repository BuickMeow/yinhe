//! AM 力度 Ghost 阶段性能基准（ignored，release 运行）。
//!
//! 直接驱动生产交互/预览/即时叠加层与 GPU 合成，按阶段输出中位数/最差值。
//! 场景覆盖：单音拖动、大选区组拖、完全重叠音符、长 gate/跨视口、多轨选区、
//! 铅笔连续划动、松手等待底图追平、撤销重做与连续滚动。
//!
//! 运行：
//! `cargo test --release -p yinhe-egui --bin yinhe-egui am_velocity_ghost_bench -- --ignored --nocapture`
//! 可选环境变量：
//! `YIN_AM_VEL_NOTES`（总音符数，默认 1_000_000）、`YIN_AM_VEL_FRAMES`（默认 12）、
//! `YIN_AM_VEL_SCENARIOS`（逗号过滤）。

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Instant;

use eframe::egui;
use yinhe_core::{NoteEvent, Selection, TrackData, YinModel};
use yinhe_types::{AutomationPanelView, NoteSource, TimelineViewBase, VelocityEdit};
use yinhe_wgpu::{ImmediateNoteOverlay, InstanceRenderer, LayerUploadStats, VelocityGhostInstance};

use super::env_usize;
use crate::broken_world_bench::gpu_device;
use crate::piano_view::automation_panel::velocity::{
    VelocityPreview, handle_velocity_interaction, handle_velocity_marker_interaction,
    preview_from_world,
};

const PANEL_W: f32 = 2400.0;
const PANEL_H: f32 = 240.0;
const COMBO_W: f32 = 80.0;
const MARKER_RADIUS: f32 = yinhe_types::VELOCITY_MARKER_RADIUS_DESKTOP;
const DEFAULT_PPU: f64 = 0.2;
const DEFAULT_START_TICK: u32 = 20_000;

fn panel_rect() -> egui::Rect {
    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(PANEL_W, PANEL_H))
}

fn grid_area_rect() -> egui::Rect {
    egui::Rect::from_min_max(egui::pos2(COMBO_W, 0.0), egui::pos2(PANEL_W, PANEL_H))
}

fn make_panel(ppu: f64, start_tick: u32) -> AutomationPanelView {
    AutomationPanelView {
        base: TimelineViewBase {
            pixels_per_tick: ppu,
            scroll_x: f64::from(start_tick) * ppu,
            scroll_y: 0.0,
            left_panel_width: COMBO_W,
            dirty: false,
            track_panel_row_height: 40.0,
            track_panel_scroll_y: 0.0,
            follow_target: None,
            follow_anim_start: 0.0,
            follow_anim_elapsed: 0.0,
        },
        show_velocity: true,
        panel_height: PANEL_H,
        value_zoom: 1.0,
        value_scroll: 0.0,
        ..Default::default()
    }
}

fn make_model(track_count: usize, per_track: Vec<Vec<NoteEvent>>) -> Arc<YinModel> {
    let mut model = YinModel {
        tracks: (0..track_count.max(1))
            .map(|i| Arc::new(TrackData::new(i as u8, i as u8)))
            .collect(),
        ..Default::default()
    };
    model.load_track_notes(per_track);
    model.rebuild();
    Arc::new(model)
}

fn ev(key: u8, start_tick: u32, gate: u32, velocity: u8) -> NoteEvent {
    NoteEvent {
        id: 0,
        start_tick,
        end_tick: start_tick.saturating_add(gate),
        key,
        velocity,
    }
}

struct Scene {
    model: Arc<YinModel>,
    panel: AutomationPanelView,
    selection: Selection,
    press_pos: egui::Pos2,
    n_notes: usize,
    v_candidates: usize,
    k_expected: usize,
    active_track: Option<u16>,
    scroll_per_frame: f64,
}

fn press_position(panel: &AutomationPanelView, note: (u32, u8, u16, u8)) -> egui::Pos2 {
    let (tick, _key, _track, velocity) = note;
    let x = f64::from(COMBO_W) + f64::from(tick) * panel.base.pixels_per_tick - panel.base.scroll_x;
    let y = panel_rect().min.y + panel.velocity_to_y(MARKER_RADIUS, f32::from(velocity));
    egui::pos2(x as f32, y)
}

/// 稠密场景：视口内有 `visible` 个变化力度/gate 的音符，其余作为视口外背景，
/// 用来区分总规模 N 与可见候选/预览量 K。
fn dense_scene(
    total_notes: usize,
    visible_notes: usize,
    tracks: usize,
    target_track: u16,
    ppu: f64,
    start_tick: u32,
    select_all: bool,
) -> Scene {
    let tracks = tracks.max(1);
    let span_ticks = ((f64::from(PANEL_W) - f64::from(COMBO_W)) / ppu).round() as u32;
    let mut per_track: Vec<Vec<NoteEvent>> = vec![Vec::new(); tracks];
    let mut target = (0u32, 0u8, 0u16, 64u8);
    for i in 0..visible_notes {
        let track = (i % tracks) as u16;
        let key = 48 + (i % 16) as u8;
        let tick =
            start_tick + ((i as u64 * u64::from(span_ticks)) / visible_notes.max(1) as u64) as u32;
        let gate = 240 + ((i % 11) as u32) * 90;
        let velocity = 64 + (i % 60) as u8;
        per_track[track as usize].push(ev(key, tick, gate, velocity));
        if track == target_track && target.0 == 0 {
            target = (tick, key, track, velocity);
        }
    }
    let bg = total_notes.saturating_sub(visible_notes);
    let bg_start = start_tick.saturating_add(span_ticks).saturating_add(4_000);
    for j in 0..bg {
        let track = (j % tracks) as u16;
        let key = 48 + ((j * 5) % 16) as u8;
        let tick = bg_start + ((j as u64 * 400_000) / bg.max(1) as u64) as u32;
        per_track[track as usize].push(ev(
            key,
            tick,
            240 + ((j % 9) as u32) * 60,
            30 + (j % 90) as u8,
        ));
    }
    if target.0 == 0 {
        target = (start_tick, 48, target_track, 64);
    }
    let model = make_model(tracks, per_track);
    let panel = make_panel(ppu, start_tick);
    let mut selection = Selection::default();
    if select_all {
        selection.add_rect_track(
            start_tick,
            start_tick.saturating_add(span_ticks),
            0,
            127,
            0,
            (tracks - 1) as u16,
        );
    }
    let k_expected = if select_all {
        (0..visible_notes)
            .filter(|i| (i % tracks) as u16 == target_track)
            .count()
    } else {
        1
    };
    Scene {
        model,
        press_pos: press_position(&panel, target),
        panel,
        selection,
        n_notes: total_notes,
        v_candidates: if select_all { visible_notes } else { 0 },
        k_expected,
        active_track: Some(target_track),
        scroll_per_frame: 0.0,
    }
}

/// 大量完全重叠（同 tick/同 key/同 gate/同力度/同轨）但身份不同的音符。
fn overlap_scene(total_notes: usize, overlaps: usize, ppu: f64, start_tick: u32) -> Scene {
    let span_ticks = ((f64::from(PANEL_W) - f64::from(COMBO_W)) / ppu).round() as u32;
    let tick = start_tick + span_ticks / 4;
    let mut notes = Vec::with_capacity(overlaps);
    for _ in 0..overlaps {
        notes.push(ev(60, tick, 480, 100));
    }
    let bg = total_notes.saturating_sub(overlaps);
    let bg_start = start_tick.saturating_add(span_ticks).saturating_add(4_000);
    for j in 0..bg {
        let key = 48 + ((j * 5) % 16) as u8;
        let bg_tick = bg_start + ((j as u64 * 400_000) / bg.max(1) as u64) as u32;
        notes.push(ev(key, bg_tick, 480, 30 + (j % 90) as u8));
    }
    let model = make_model(1, vec![notes]);
    let panel = make_panel(ppu, start_tick);
    let mut selection = Selection::default();
    selection.add_rect_track(
        start_tick,
        start_tick.saturating_add(span_ticks),
        0,
        127,
        0,
        0,
    );
    Scene {
        model,
        press_pos: press_position(&panel, (tick, 60, 0, 100)),
        panel,
        selection,
        n_notes: total_notes,
        v_candidates: overlaps,
        k_expected: 1,
        active_track: Some(0),
        scroll_per_frame: 0.0,
    }
}

/// 长 gate：大量音符起点在视口左侧、gate 跨入视口；再加一个视口内手柄音符用于按中。
fn long_gate_scene(total_notes: usize, long_count: usize, ppu: f64, start_tick: u32) -> Scene {
    let span_ticks = ((f64::from(PANEL_W) - f64::from(COMBO_W)) / ppu).round() as u32;
    let mut notes = Vec::with_capacity(long_count + 1 + total_notes);
    for i in 0..long_count {
        let key = 48 + (i % 16) as u8;
        let offset = 1 + (i as u32 % 5_000);
        let tick = start_tick.saturating_sub(offset);
        let gate = 30_000 + ((i % 7) as u32) * 1_000;
        notes.push(ev(key, tick, gate, 64 + (i % 50) as u8));
    }
    let handle_tick = start_tick + 500;
    notes.push(ev(49, handle_tick, 480, 64));
    let bg = total_notes.saturating_sub(long_count + 1);
    let bg_start = start_tick.saturating_add(span_ticks).saturating_add(4_000);
    for j in 0..bg {
        let key = 48 + ((j * 5) % 16) as u8;
        let tick = bg_start + ((j as u64 * 400_000) / bg.max(1) as u64) as u32;
        notes.push(ev(key, tick, 480, 30 + (j % 90) as u8));
    }
    let model = make_model(1, vec![notes]);
    let panel = make_panel(ppu, start_tick);
    let mut selection = Selection::default();
    selection.add_rect_track(
        0,
        start_tick.saturating_add(span_ticks).saturating_add(1),
        0,
        127,
        0,
        0,
    );
    Scene {
        model,
        press_pos: press_position(&panel, (handle_tick, 49, 0, 64)),
        panel,
        selection,
        n_notes: total_notes,
        v_candidates: long_count + 1,
        k_expected: long_count + 1,
        active_track: Some(0),
        scroll_per_frame: 0.0,
    }
}

struct GpuBench {
    renderer: InstanceRenderer,
    device: wgpu::Device,
    queue: wgpu::Queue,
    view: wgpu::TextureView,
    size: (u32, u32),
}

impl GpuBench {
    fn new(_state: &eframe::egui_wgpu::RenderState) -> Option<Self> {
        let state = gpu_device()?;
        let device = state.device.clone();
        let queue = state.queue.clone();
        let format = state.target_format;
        let renderer = InstanceRenderer::new(device.clone(), queue.clone(), format);
        let size = (PANEL_W as u32, PANEL_H as u32);
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("am_velocity_bench_target"),
            size: wgpu::Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        Some(Self {
            renderer,
            device,
            queue,
            view,
            size,
        })
    }

    fn draw_overlay(&mut self, overlay: &ImmediateNoteOverlay) -> (f64, f64) {
        let mut enc = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("am_velocity_bench_ghost_pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.view,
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
            pass.set_viewport(0.0, 0.0, self.size.0 as f32, self.size.1 as f32, 0.0, 1.0);
            overlay.paint(&mut pass);
        }
        let submit_ms = {
            #[cfg(feature = "tracy")]
            let _span = tracy_client::span!("AMVelBench::Submit");
            let t = Instant::now();
            self.queue.submit([enc.finish()]);
            t.elapsed().as_secs_f64() * 1000.0
        };
        let gpu_ms = {
            #[cfg(feature = "tracy")]
            let _span = tracy_client::span!("AMVelBench::GpuWait");
            let t = Instant::now();
            let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
            t.elapsed().as_secs_f64() * 1000.0
        };
        (submit_ms, gpu_ms)
    }
}

fn pack_color(c: egui::Color32) -> u32 {
    let [r, g, b, a] = c.to_array();
    yinhe_wgpu::pack_rgba(
        f32::from(r) / 255.0,
        f32::from(g) / 255.0,
        f32::from(b) / 255.0,
        f32::from(a) / 255.0,
    )
}

fn prepare_and_draw(
    gpu: &mut GpuBench,
    panel: &AutomationPanelView,
    preview: &VelocityPreview,
    grid_rect: egui::Rect,
) -> (f64, Option<LayerUploadStats>, f64, f64) {
    let color = pack_color(preview.color);
    let ring_color = pack_color(crate::theme::contrast_fg());
    let gw = grid_rect.width() as u32;
    let gh = grid_rect.height() as u32;
    #[cfg(feature = "tracy")]
    let _span = tracy_client::span!("AMVelBench::PrepareOverlay");
    let t = Instant::now();
    let overlay = gpu.renderer.prepare_immediate_velocity_overlay(
        panel,
        gw,
        gh,
        1.0,
        MARKER_RADIUS,
        (gw, gh),
        (0, 0),
        |out| {
            out.reserve(preview.markers.len());
            for m in &preview.markers {
                let center = m.center - grid_rect.min;
                let (has_line, line_to) = match m.line_to {
                    Some(end) => (true, end - grid_rect.min),
                    None => (false, center),
                };
                out.push(VelocityGhostInstance {
                    center: [center.x, center.y],
                    line_to: [line_to.x, line_to.y],
                    radius: m.radius,
                    color,
                    ring_color,
                    flags: (if has_line {
                        VelocityGhostInstance::FLAG_LINE
                    } else {
                        0
                    }) | (if m.selected {
                        VelocityGhostInstance::FLAG_SELECTED
                    } else {
                        0
                    }),
                });
            }
        },
    );
    let prepare_ms = t.elapsed().as_secs_f64() * 1000.0;
    #[cfg(feature = "tracy")]
    drop(_span);
    let stats = gpu.renderer.immediate_velocity_upload_stats();
    let Some(overlay) = overlay else {
        return (prepare_ms, stats, 0.0, 0.0);
    };
    let (submit_ms, gpu_ms) = gpu.draw_overlay(&overlay);
    (prepare_ms, stats, submit_ms, gpu_ms)
}

fn pointer_press(pos: egui::Pos2) -> Vec<egui::Event> {
    vec![
        egui::Event::PointerMoved(pos),
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::default(),
        },
    ]
}

fn pointer_release(pos: egui::Pos2) -> Vec<egui::Event> {
    vec![
        egui::Event::PointerMoved(pos),
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::default(),
        },
    ]
}

#[allow(clippy::too_many_arguments)]
fn marker_events(
    ctx: &egui::Context,
    events: Vec<egui::Event>,
    panel: &mut AutomationPanelView,
    src: &dyn NoteSource,
    track_visible: &[bool],
    active_track: Option<u16>,
    selected: &mut Selection,
) -> (f64, Vec<(VelocityEdit, u32)>, Option<VelocityPreview>) {
    let grid_area = grid_area_rect();
    let panel_rect = panel_rect();
    let pr_sel = yinhe_editor_core::edit_state::SelRectState::default();
    let empty_tracks: HashSet<u16> = HashSet::new();
    let no_markers: Vec<yinhe_wgpu::VelocityBarInstance> = Vec::new();
    let empty_locked: Vec<bool> = Vec::new();
    let raw = egui::RawInput {
        events,
        ..Default::default()
    };
    let mut measured = 0.0;
    let mut edits = Vec::new();
    let mut preview = None;
    let mut output = ctx.run_ui(raw, |ui| {
        #[cfg(feature = "tracy")]
        let _span = tracy_client::span!("AMVelBench::Interaction");
        let t = Instant::now();
        let (e, p, _, _, _, _) = handle_velocity_marker_interaction(
            ui,
            grid_area,
            panel_rect,
            panel,
            &no_markers,
            Some(src),
            track_visible,
            &empty_locked,
            active_track,
            crate::tool::Tool::Select,
            selected,
            &[[0.8, 0.8, 0.8, 1.0]],
            0,
            &pr_sel,
            &empty_tracks,
            0,
            0,
        );
        measured = t.elapsed().as_secs_f64() * 1000.0;
        edits = e;
        preview = p;
    });
    output.textures_delta.clear();
    (measured, edits, preview)
}

#[derive(Default)]
struct RunResult {
    ui_ms: Vec<f64>,
    prepare_ms: Vec<f64>,
    submit_ms: Vec<f64>,
    gpu_ms: Vec<f64>,
    total_ms: Vec<f64>,
    press_ms: f64,
    release_ms: f64,
    k_preview: usize,
    upload: LayerUploadStats,
    edits: Vec<(VelocityEdit, u32)>,
    world: Option<Vec<crate::piano_view::automation_panel::velocity::VelocityWorldMarker>>,
}

fn run_marker_scene(gpu: &mut GpuBench, scene: &Scene, frames: usize) -> RunResult {
    let mut panel = scene.panel.clone();
    let mut selected = scene.selection.clone();
    let ctx = egui::Context::default();
    let track_visible = vec![true; scene.model.tracks.len()];
    let grid_rect = panel_rect();
    let mut result = RunResult::default();
    let (press_ms, _, _) = marker_events(
        &ctx,
        pointer_press(scene.press_pos),
        &mut panel,
        scene.model.as_ref(),
        &track_visible,
        scene.active_track,
        &mut selected,
    );
    result.press_ms = press_ms;
    let mut last_pos = scene.press_pos;
    for step in 0..frames {
        if scene.scroll_per_frame != 0.0 {
            panel.base.scroll_x = (panel.base.scroll_x + scene.scroll_per_frame).max(0.0);
        }
        let pos = egui::pos2(
            scene.press_pos.x,
            scene.press_pos.y + 12.0 + ((step % 5) as f32) * 3.0,
        );
        last_pos = pos;
        let (ui_ms, _, preview) = marker_events(
            &ctx,
            vec![egui::Event::PointerMoved(pos)],
            &mut panel,
            scene.model.as_ref(),
            &track_visible,
            scene.active_track,
            &mut selected,
        );
        result.ui_ms.push(ui_ms);
        if let Some(preview) = preview {
            result.k_preview = preview.markers.len();
            let (prep, stats, submit, gpu_ms) = prepare_and_draw(gpu, &panel, &preview, grid_rect);
            result.prepare_ms.push(prep);
            result.submit_ms.push(submit);
            result.gpu_ms.push(gpu_ms);
            result.total_ms.push(ui_ms + prep + submit + gpu_ms);
            if let Some(st) = stats {
                result.upload = st;
            }
        }
    }
    let (release_ms, edits, preview) = marker_events(
        &ctx,
        pointer_release(last_pos),
        &mut panel,
        scene.model.as_ref(),
        &track_visible,
        scene.active_track,
        &mut selected,
    );
    result.release_ms = release_ms;
    result.edits = edits;
    result.world = preview.map(|p| p.world);
    result
}

fn run_pencil_scene(gpu: &mut GpuBench, scene: &Scene, frames: usize) -> RunResult {
    let panel = scene.panel.clone();
    let ctx = egui::Context::default();
    let track_visible = vec![true; scene.model.tracks.len()];
    let grid_area = grid_area_rect();
    let panel_rect = panel_rect();
    let grid_rect = panel_rect;
    let pr_sel = yinhe_editor_core::edit_state::SelRectState::default();
    let empty_tracks: HashSet<u16> = HashSet::new();
    let selected = Selection::default();
    let mut result = RunResult::default();
    let run = |events: Vec<egui::Event>| -> (f64, Option<VelocityPreview>) {
        let raw = egui::RawInput {
            events,
            ..Default::default()
        };
        let mut measured = 0.0;
        let mut preview = None;
        let mut output = ctx.run_ui(raw, |ui| {
            #[cfg(feature = "tracy")]
            let _span = tracy_client::span!("AMVelBench::PencilInteraction");
            let t = Instant::now();
            let (_, p, _, _) = handle_velocity_interaction(
                ui,
                grid_area,
                panel_rect,
                &panel,
                scene.model.as_ref(),
                &track_visible,
                0,
                [0.8, 0.8, 0.8, 1.0],
                0,
                &pr_sel,
                &empty_tracks,
                &selected,
            );
            measured = t.elapsed().as_secs_f64() * 1000.0;
            preview = p;
        });
        output.textures_delta.clear();
        (measured, preview)
    };
    let x0 = grid_area.min.x + 10.0;
    let y0 = panel_rect.min.y + 60.0;
    let (press_ms, preview) = run(pointer_press(egui::pos2(x0, y0)));
    result.press_ms = press_ms;
    let mut last_pos = egui::pos2(x0, y0);
    let step_x = (grid_area.width() - 20.0) / frames.max(1) as f32;
    let mut all_previews = Vec::new();
    if let Some(p) = preview {
        all_previews.push(p);
    }
    for step in 1..=frames {
        let pos = egui::pos2(
            x0 + step_x * step as f32,
            panel_rect.min.y + 40.0 + ((step % 6) as f32) * 12.0,
        );
        last_pos = pos;
        let (ui_ms, preview) = run(vec![egui::Event::PointerMoved(pos)]);
        result.ui_ms.push(ui_ms);
        if let Some(preview) = preview {
            result.k_preview = preview.markers.len();
            let (prep, stats, submit, gpu_ms) = prepare_and_draw(gpu, &panel, &preview, grid_rect);
            result.prepare_ms.push(prep);
            result.submit_ms.push(submit);
            result.gpu_ms.push(gpu_ms);
            result.total_ms.push(ui_ms + prep + submit + gpu_ms);
            if let Some(st) = stats {
                result.upload = st;
            }
        }
    }
    let (release_ms, _preview) = run(pointer_release(last_pos));
    result.release_ms = release_ms;
    result
}

fn run_release_handoff(
    gpu: &mut GpuBench,
    scene: &Scene,
    frames: usize,
    retained_frames: usize,
) -> (RunResult, Vec<f64>, Vec<f64>, Option<f64>) {
    let mut drag = run_marker_scene(gpu, scene, frames);
    let mut projection_ms = Vec::new();
    let mut retained_total_ms = Vec::new();
    if let Some(world) = &drag.world {
        let panel = scene.panel.clone();
        let grid_rect = panel_rect();
        let color = crate::theme::rgba_to_color32((0.8, 0.8, 0.8, 1.0));
        for _ in 0..retained_frames {
            #[cfg(feature = "tracy")]
            let _span = tracy_client::span!("AMVelBench::RetainedProject");
            let t = Instant::now();
            let preview = preview_from_world(&panel, grid_rect, color, world);
            let proj_ms = t.elapsed().as_secs_f64() * 1000.0;
            let (prep, _stats, submit, gpu_ms) = prepare_and_draw(gpu, &panel, &preview, grid_rect);
            projection_ms.push(proj_ms);
            retained_total_ms.push(proj_ms + prep + submit + gpu_ms);
        }
    }
    let summary_ms = {
        let ppu = scene.panel.base.pixels_per_tick as f32;
        let w = PANEL_W;
        let (lo, hi) = scene.panel.base.visible_tick_range(w);
        let lo = lo.max(0.0).floor().min(f64::from(u32::MAX)) as u32;
        let hi = (hi.max(0.0).ceil().min(f64::from(u32::MAX)) as u32).max(lo + 1);
        yinhe_wgpu::VelocitySummary::view_window(ppu, lo, hi).map(|window| {
            let visible = vec![true; scene.model.tracks.len()];
            let t = Instant::now();
            let summary =
                yinhe_wgpu::VelocitySummary::build_window(scene.model.as_ref(), &visible, window);
            let ms = t.elapsed().as_secs_f64() * 1000.0;
            std::hint::black_box(summary);
            ms
        })
    };
    // Avoid warning about release preview world.
    drag.world = None;
    (drag, projection_ms, retained_total_ms, summary_ms)
}

fn run_undo_redo(
    gpu: &mut GpuBench,
    scene: &Scene,
    frames: usize,
) -> (RunResult, f64, f64, f64, usize) {
    let mut run = run_marker_scene(gpu, scene, frames);
    let mut doc = yinhe_editor_core::Document::empty();
    doc.data.model = Arc::clone(&scene.model);
    doc.edit.selected = scene.selection.clone();
    let edits = std::mem::take(&mut run.edits);
    let edit_count = edits.len();
    let t = Instant::now();
    let before = doc.capture_snapshot();
    let action = doc.set_notes_velocity_by_id(&edits);
    if let Some(action) = action {
        doc.push_undo(action, "am-velocity-bench", before);
        doc.finish_history_change();
    }
    let commit_ms = t.elapsed().as_secs_f64() * 1000.0;
    let t = Instant::now();
    let _ = doc.undo_with_sync();
    doc.finish_history_change();
    let undo_ms = t.elapsed().as_secs_f64() * 1000.0;
    let t = Instant::now();
    let _ = doc.redo_with_sync();
    doc.finish_history_change();
    let redo_ms = t.elapsed().as_secs_f64() * 1000.0;
    (run, commit_ms, undo_ms, redo_ms, edit_count)
}

fn median(samples: &[f64]) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    let mut s = samples.to_vec();
    s.sort_by(|a, b| a.total_cmp(b));
    s[s.len() / 2]
}

fn p95(samples: &[f64]) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    let mut s = samples.to_vec();
    s.sort_by(|a, b| a.total_cmp(b));
    s[((s.len() as f64 * 0.95).ceil() as usize)
        .saturating_sub(1)
        .min(s.len() - 1)]
}

fn max(samples: &[f64]) -> f64 {
    samples.iter().copied().fold(0.0, f64::max)
}

fn print_scene(scenario: &str, scene: &Scene, run: &RunResult, frames: usize) {
    eprintln!(
        "[am_vel_bench] scenario={scenario} n_notes={} v_candidates={} k_expected={} k_preview={} frames={} press_ms={:.3} release_ms={:.3} ui_med_ms={:.3} ui_p95_ms={:.3} ui_max_ms={:.3} overlay_med_ms={:.3} overlay_p95_ms={:.3} overlay_max_ms={:.3} submit_med_ms={:.3} gpu_med_ms={:.3} gpu_max_ms={:.3} total_med_ms={:.3} total_p95_ms={:.3} total_max_ms={:.3} upload_instances={} upload_prepared_bytes={} upload_write_bytes={} upload_write_calls={}",
        scene.n_notes,
        scene.v_candidates,
        scene.k_expected,
        run.k_preview,
        frames,
        run.press_ms,
        run.release_ms,
        median(&run.ui_ms),
        p95(&run.ui_ms),
        max(&run.ui_ms),
        median(&run.prepare_ms),
        p95(&run.prepare_ms),
        max(&run.prepare_ms),
        median(&run.submit_ms),
        median(&run.gpu_ms),
        max(&run.gpu_ms),
        median(&run.total_ms),
        p95(&run.total_ms),
        max(&run.total_ms),
        run.upload.instances,
        run.upload.prepared_bytes,
        run.upload.write_bytes,
        run.upload.write_calls,
    );
}

#[test]
#[ignore = "AM 力度 Ghost 专项性能基准（release 运行，需 WGPU）"]
fn am_velocity_ghost_bench() {
    #[cfg(feature = "tracy")]
    let _tracy = tracy_client::Client::start();
    #[cfg(feature = "tracy")]
    if let Ok(ms) = std::env::var("YIN_AM_VEL_TRACY_WAIT_MS") {
        if let Ok(ms) = ms.parse::<u64>() {
            std::thread::sleep(std::time::Duration::from_millis(ms));
        }
    }
    let state = gpu_device();
    let Some(state) = state else {
        eprintln!("[am_vel_bench] no wgpu adapter; skipped");
        return;
    };
    let Some(mut gpu) = GpuBench::new(&state) else {
        eprintln!("[am_vel_bench] no wgpu adapter; skipped");
        return;
    };
    let total_notes = env_usize("YIN_AM_VEL_NOTES", 1_000_000);
    let frames = env_usize("YIN_AM_VEL_FRAMES", 12).max(2);
    let filter = std::env::var("YIN_AM_VEL_SCENARIOS").unwrap_or_default();
    let want = |name: &str| filter.is_empty() || filter.split(',').any(|s| s == name);
    eprintln!(
        "[am_vel_bench] start total_notes={total_notes} frames={frames} adapter={:?} ppu={DEFAULT_PPU} panel={}x{} combo={COMBO_W}",
        state.adapter.get_info().name,
        PANEL_W,
        PANEL_H
    );

    if want("single_drag") {
        let scene = dense_scene(
            total_notes,
            2_000,
            1,
            0,
            DEFAULT_PPU,
            DEFAULT_START_TICK,
            false,
        );
        let run = run_marker_scene(&mut gpu, &scene, frames);
        print_scene("single_drag", &scene, &run, frames);
    }
    if want("group_drag") || want("release_handoff") || want("undo_redo_scroll") {
        let group = dense_scene(
            total_notes,
            50_000,
            1,
            0,
            DEFAULT_PPU,
            DEFAULT_START_TICK,
            true,
        );
        if want("group_drag") {
            let run = run_marker_scene(&mut gpu, &group, frames);
            print_scene("group_drag", &group, &run, frames);
        }
        if want("release_handoff") {
            let release = dense_scene(total_notes, 20_000, 1, 0, 0.05, 100_000, true);
            let (run, projection, retained, summary) =
                run_release_handoff(&mut gpu, &release, frames, frames);
            print_scene("release_handoff", &release, &run, frames);
            eprintln!(
                "[am_vel_bench][extra] scenario=release_handoff retained_frames={} projection_med_ms={:.3} projection_p95_ms={:.3} retained_total_med_ms={:.3} retained_total_max_ms={:.3} summary_build_ms={}",
                projection.len(),
                median(&projection),
                p95(&projection),
                median(&retained),
                max(&retained),
                summary
                    .map(|v| format!("{v:.3}"))
                    .unwrap_or_else(|| "raw".to_string())
            );
        }
        if want("undo_redo_scroll") {
            let undo_scene = dense_scene(
                total_notes,
                20_000,
                1,
                0,
                DEFAULT_PPU,
                DEFAULT_START_TICK,
                true,
            );
            let (run, commit, undo, redo, edit_count) =
                run_undo_redo(&mut gpu, &undo_scene, frames);
            print_scene("undo_redo_scroll", &undo_scene, &run, frames);
            let mut scroll_scene = dense_scene(
                total_notes,
                20_000,
                1,
                0,
                DEFAULT_PPU,
                DEFAULT_START_TICK,
                true,
            );
            scroll_scene.scroll_per_frame = 24.0;
            let scroll_run = run_marker_scene(&mut gpu, &scroll_scene, frames);
            eprintln!(
                "[am_vel_bench][extra] scenario=undo_redo_scroll commit_ms={commit:.3} undo_ms={undo:.3} redo_ms={redo:.3} edits={} scroll_ui_med_ms={:.3} scroll_total_med_ms={:.3}",
                edit_count,
                median(&scroll_run.ui_ms),
                median(&scroll_run.total_ms),
            );
        }
    }
    if want("overlap_drag") {
        let scene = overlap_scene(total_notes, 10_000, DEFAULT_PPU, DEFAULT_START_TICK);
        let run = run_marker_scene(&mut gpu, &scene, frames);
        print_scene("overlap_drag", &scene, &run, frames);
    }
    if want("long_gate_drag") {
        let scene = long_gate_scene(total_notes, 5_000, DEFAULT_PPU, DEFAULT_START_TICK);
        let run = run_marker_scene(&mut gpu, &scene, frames);
        print_scene("long_gate_drag", &scene, &run, frames);
    }
    if want("multi_track_drag") {
        let scene = dense_scene(
            total_notes,
            40_000,
            8,
            3,
            DEFAULT_PPU,
            DEFAULT_START_TICK,
            true,
        );
        let run = run_marker_scene(&mut gpu, &scene, frames);
        print_scene("multi_track_drag", &scene, &run, frames);
    }
    if want("pencil_stroke") {
        let scene = dense_scene(
            total_notes,
            8_000,
            1,
            0,
            DEFAULT_PPU,
            DEFAULT_START_TICK,
            false,
        );
        let run = run_pencil_scene(&mut gpu, &scene, frames);
        print_scene("pencil_stroke", &scene, &run, frames);
    }
}
