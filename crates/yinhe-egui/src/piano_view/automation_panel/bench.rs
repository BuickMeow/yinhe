//! 第一轮 AM 重复 CPU 工作专项基准（ignored，release 运行）。

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Instant;

use eframe::egui;
use yinhe_core::{NoteEvent, Selection, TrackData, YinModel};
use yinhe_types::{
    AnchorSelRect, AutomationEvent, AutomationLane, AutomationPanelView, AutomationTarget,
    SegmentShape, TimelineViewBase,
};

use super::interaction;
use super::types::AutomationEditCtx;
use super::velocity;
use super::{dispatch, value, widgets};
use crate::panel_state::{InfoContent, RightTab};
use crate::tool::Tool;
use yinhe_editor_core::quantize::QuantizePreset;

fn p50(mut v: Vec<f64>) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    v[v.len() / 2]
}

fn panel_rect() -> egui::Rect {
    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(800.0, 80.0))
}

fn edit_ctx(tool: Tool) -> AutomationEditCtx<'static> {
    AutomationEditCtx {
        active_tool: tool,
        active_track: Some(0),
        can_edit_tempo: true,
        quantize: QuantizePreset::Fraction(1, 16),
        ppq: 480,
        bar_line_data: None,
    }
}

fn lane_events(count: usize, spacing: u32, shape: SegmentShape) -> Vec<AutomationEvent> {
    (0..count)
        .map(|i| AutomationEvent {
            id: i as u32 + 1,
            tick: (i as u32).saturating_mul(spacing),
            value: 0.2 + ((i % 20) as f32) * 0.03,
            shape,
        })
        .collect()
}

#[test]
#[ignore = "AM 非力度面板重复工作基准（release）"]
fn am_combo_and_tempo_bench() {
    let count = std::env::var("YIN_AM_BENCH_EVENTS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1_000_000usize);
    let events = lane_events(count, 1000, SegmentShape::Step);
    let cc_lane = AutomationLane {
        target: AutomationTarget::CC { controller: 7 },
        track: 0,
        events: events.clone(),
    };
    let tempo_lane = AutomationLane {
        target: AutomationTarget::Tempo,
        track: 0,
        events: events.clone(),
    };
    let combo_rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(80.0, 80.0));

    let measure_combo = |selected: bool| -> f64 {
        let ctx = egui::Context::default();
        let mut panel = AutomationPanelView {
            show_velocity: false,
            selected_target: AutomationTarget::CC { controller: 7 },
            ..Default::default()
        };
        if selected {
            panel.anchor_sel_rects = vec![AnchorSelRect {
                tick_start: 0.0,
                tick_end: f64::from(u32::MAX),
                value_range: None,
                include_tick_end: true,
            }];
        }
        let mut samples = Vec::new();
        for _ in 0..5 {
            let raw = egui::RawInput::default();
            let t = Instant::now();
            let mut out = ctx.run_ui(raw, |ui| {
                let _ = widgets::show_target_combo(
                    ui,
                    &mut panel,
                    combo_rect,
                    panel_rect(),
                    false,
                    Some(0),
                    Some(&cc_lane),
                );
            });
            out.textures_delta.clear();
            samples.push(t.elapsed().as_secs_f64() * 1000.0);
        }
        p50(samples)
    };
    let combo_closed_ms = measure_combo(false);
    let combo_selected_ms = measure_combo(true);

    let mut tempo_panel = AutomationPanelView {
        show_velocity: false,
        selected_target: AutomationTarget::Tempo,
        ..Default::default()
    };
    let ctx = egui::Context::default();
    let mut dispatch_samples = Vec::new();
    for _ in 0..5 {
        let raw = egui::RawInput::default();
        let t = Instant::now();
        let max_val = value::panel_max_val(&tempo_panel, &tempo_lane);
        let mut out = ctx.run_ui(raw, |ui| {
            let mut info: Option<InfoContent> = None;
            let mut right_tab: Option<RightTab> = None;
            let pr_sel = yinhe_editor_core::edit_state::SelRectState::default();
            let tracks = HashSet::new();
            let mut selected = Selection::default();
            let mut cursor = None;
            let _ = dispatch::dispatch_edit_interaction(
                ui,
                panel_rect(),
                panel_rect(),
                &mut tempo_panel,
                max_val,
                &[],
                &tempo_lane,
                None,
                &[true],
                Some(&edit_ctx(Tool::Select)),
                0,
                &[[0.8, 0.8, 0.8, 1.0]],
                &mut info,
                &mut right_tab,
                &pr_sel,
                &tracks,
                &[],
                &mut selected,
                &[],
                0,
                0,
                &mut cursor,
            );
        });
        out.textures_delta.clear();
        dispatch_samples.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    let t = Instant::now();
    for _ in 0..5 {
        std::hint::black_box(value::panel_max_val(&tempo_panel, &tempo_lane));
    }
    let max_val_ms = t.elapsed().as_secs_f64() * 1000.0 / 5.0;

    eprintln!(
        "[am_bench][combo_tempo] events={count} combo_closed_ms={combo_closed_ms:.3} combo_selected_ms={combo_selected_ms:.3} tempo_dispatch_ms={:.3} panel_max_val_ms={max_val_ms:.3}",
        p50(dispatch_samples)
    );
}

#[test]
#[ignore = "AM 锚点/控制点命中基准（release）"]
fn am_hit_test_bench() {
    let count = std::env::var("YIN_AM_BENCH_EVENTS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1_000_000usize);
    let ppu = 0.05f64;
    let anchor_tick = (count / 2) as u32 * 10;
    let scroll_x = f64::from(anchor_tick) * ppu - 400.0;
    let view = AutomationPanelView {
        base: TimelineViewBase {
            pixels_per_tick: ppu,
            scroll_x,
            scroll_y: 0.0,
            left_panel_width: 0.0,
            dirty: false,
            track_panel_row_height: 40.0,
            track_panel_scroll_y: 0.0,
            follow_target: None,
            follow_anim_start: 0.0,
            follow_anim_elapsed: 0.0,
        },
        show_velocity: false,
        panel_height: 80.0,
        selected_target: AutomationTarget::CC { controller: 7 },
        value_zoom: 1.0,
        ..Default::default()
    };
    let panel_rect = panel_rect();
    let grid_area = panel_rect;
    let run_hover = |lane: &AutomationLane, pos: egui::Pos2| -> f64 {
        let ctx = egui::Context::default();
        let mut samples = Vec::new();
        for _ in 0..5 {
            let mut raw = egui::RawInput::default();
            raw.events.push(egui::Event::PointerMoved(pos));
            let t = Instant::now();
            let mut out = ctx.run_ui(raw, |ui| {
                let mut info: Option<InfoContent> = None;
                let mut right_tab: Option<RightTab> = None;
                let _ = interaction::handle_automation_interaction(
                    ui,
                    grid_area,
                    panel_rect,
                    &view,
                    std::slice::from_ref(lane),
                    None,
                    1.0,
                    0,
                    None,
                    &edit_ctx(Tool::Select),
                    ui.scope_id().with(0),
                    &[[0.8, 0.8, 0.8, 1.0]],
                    &mut info,
                    &mut right_tab,
                    false,
                );
            });
            out.textures_delta.clear();
            samples.push(t.elapsed().as_secs_f64() * 1000.0);
        }
        p50(samples)
    };
    let step_lane = AutomationLane {
        target: AutomationTarget::CC { controller: 7 },
        track: 0,
        events: lane_events(count, 10, SegmentShape::Step),
    };
    let anchor_pos = egui::pos2(
        400.0,
        view.value_to_y(0.2 + ((count / 2) % 20) as f32 * 0.03, 1.0),
    );
    let anchor_ms = run_hover(&step_lane, anchor_pos);

    let curve = SegmentShape::Curve {
        x1: 0.25,
        y1: 0.5,
        x2: -0.25,
        y2: 0.5,
    };
    let curve_lane = AutomationLane {
        target: AutomationTarget::CC { controller: 7 },
        track: 0,
        events: lane_events(count, 10, curve),
    };
    let ctrl_pos = egui::pos2(400.0, view.value_to_y(0.95, 1.0));
    let ctrl_ms = run_hover(&curve_lane, ctrl_pos);
    let t = Instant::now();
    for _ in 0..5 {
        std::hint::black_box(interaction::hit_control_point_on_lane(
            &curve_lane,
            ctrl_pos,
            ppu,
            scroll_x,
            grid_area,
            panel_rect,
            &view,
            1.0,
        ));
    }
    let ctrl_direct_ms = t.elapsed().as_secs_f64() * 1000.0 / 5.0;
    eprintln!(
        "[am_bench][hit] events={count} anchor_hover_ms={anchor_ms:.3} ctrl_hover_ms={ctrl_ms:.3} ctrl_direct_ms={ctrl_direct_ms:.3}"
    );
}

#[test]
#[ignore = "AM 铅笔 VelocityStroke 基准（release）"]
fn am_pencil_stroke_bench() {
    let note_count = std::env::var("YIN_AM_PENCIL_NOTES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(8_000usize);
    let visible_ticks = 3_600u32;
    let mut events = Vec::with_capacity(note_count);
    for i in 0..note_count {
        events.push(NoteEvent {
            id: 0,
            start_tick: 20_000 + (i as u32 * visible_ticks / note_count as u32),
            end_tick: 20_000 + (i as u32 * visible_ticks / note_count as u32) + 240,
            key: 48 + (i % 16) as u8,
            velocity: 64,
        });
    }
    let mut model = YinModel {
        tracks: vec![Arc::new(TrackData::new(0, 0))],
        ..Default::default()
    };
    model.load_track_notes(vec![events]);
    model.rebuild();
    let ppu = 0.2f64;
    let scroll_x = 20_000.0 * ppu;
    let panel = AutomationPanelView {
        base: TimelineViewBase {
            pixels_per_tick: ppu,
            scroll_x,
            scroll_y: 0.0,
            left_panel_width: 80.0,
            dirty: false,
            track_panel_row_height: 40.0,
            track_panel_scroll_y: 0.0,
            follow_target: None,
            follow_anim_start: 0.0,
            follow_anim_elapsed: 0.0,
        },
        show_velocity: true,
        panel_height: 80.0,
        value_zoom: 1.0,
        ..Default::default()
    };
    let ctx = egui::Context::default();
    let grid = egui::Rect::from_min_max(egui::pos2(80.0, 0.0), egui::pos2(800.0, 80.0));
    let pr_sel = yinhe_editor_core::edit_state::SelRectState::default();
    let tracks = HashSet::new();
    let selected = Selection::default();
    let frames = 12usize;
    let step_x = (grid.width() - 20.0) / frames as f32;
    let mut samples = Vec::new();
    let mut k = 0usize;
    for step in 0..=frames {
        let pos = if step == 0 {
            egui::pos2(grid.min.x + 10.0, 50.0)
        } else {
            egui::pos2(
                grid.min.x + 10.0 + step_x * step as f32,
                35.0 + ((step % 6) as f32) * 8.0,
            )
        };
        let mut raw = egui::RawInput::default();
        raw.events.push(egui::Event::PointerMoved(pos));
        if step == 0 {
            raw.events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::default(),
            });
        }
        let t = Instant::now();
        let mut out = ctx.run_ui(raw, |ui| {
            let (_, preview, _, _) = velocity::handle_velocity_interaction(
                ui,
                grid,
                panel_rect(),
                &panel,
                &model,
                &[true],
                0,
                [0.8, 0.8, 0.8, 1.0],
                0,
                &pr_sel,
                &tracks,
                &selected,
            );
            if let Some(p) = preview {
                k = p.markers.len();
            }
        });
        out.textures_delta.clear();
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        if step > 0 {
            samples.push(ms);
        }
    }
    eprintln!(
        "[am_bench][pencil] notes={note_count} touched={k} frames={frames} move_med_ms={:.3} move_max_ms={:.3}",
        p50(samples.clone()),
        samples.iter().copied().fold(0.0, f64::max)
    );
}
