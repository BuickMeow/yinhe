//! Raw 交互第一/二轮专项基准（ignored，release 运行）。

use std::sync::Arc;
use std::time::Instant;

use yinhe_core::{NoteEvent, TrackData, YinModel};
use yinhe_types::AutomationLane;
use yinhe_types::{AnchorSelection, AutomationPanelView, NoteSource, TimelineViewBase};
use yinhe_wgpu::{AutomationPrepStats, InstanceRenderer};

use crate::broken_world_bench::gpu_device;

fn p50(mut v: Vec<f64>) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    v[v.len() / 2]
}

fn percentile(mut v: Vec<f64>, q: f64) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    let idx = ((v.len() as f64 * q) as usize).min(v.len() - 1);
    v[idx]
}

#[test]
#[ignore = "Broken World MIDI 实际规模与加载耗时确认（release）"]
fn broken_world_yin_scale_bench() {
    let path = std::env::var("YIN_BENCH_MIDI").unwrap_or_else(|_| {
        "/Users/jieneng/Music/MIDIs/[LC](Original)Broken World 44,444,444 Notes =)/[LC] (Original) Broken World 44,444,444 Notes =).mid".to_string()
    });
    let t = Instant::now();
    let model = yinhe_midi::parse_path(&path).expect("解析 Broken World MIDI");
    let load_ms = t.elapsed().as_secs_f64() * 1000.0;
    let lanes: usize = model
        .tracks
        .iter()
        .map(|tr| tr.automation_lanes.len())
        .sum();
    let lane_events: usize = model
        .tracks
        .iter()
        .flat_map(|tr| tr.automation_lanes.iter())
        .map(|l| l.events.len())
        .sum();
    eprintln!(
        "[raw_rounds][scale] path={path} load_ms={load_ms:.1} notes={} tracks={} tick_length={} tempo_events={} lanes={lanes} lane_events={lane_events} max_note_len={}",
        model.note_count,
        model.tracks.len(),
        model.tick_length,
        model.conductor.tempo.events.len(),
        model.max_note_len()
    );
    assert!(model.note_count > 0);
}

#[test]
#[ignore = "AM Raw 力度底图滚动/缩放 prepare 基准（release）"]
fn am_raw_velocity_scroll_bench() {
    let total = std::env::var("YIN_AM_RAW_NOTES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1_000_000usize);
    let visible_target = std::env::var("YIN_AM_RAW_VISIBLE")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(50_000usize);
    let dense_spans = std::env::var("YIN_AM_RAW_SPANS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(4u64);
    let frames = 90usize;
    let scroll_px_per_frame = 40.0f64;
    let ppu = 0.2f64;
    let start_tick = 20_000u32;
    let panel_w = 2400usize;
    let panel_h = 240usize;
    let content_w = panel_w as f64 - 80.0;
    let span_ticks = (content_w / ppu).round() as u32;
    let dense_notes = visible_target.saturating_mul(dense_spans as usize);
    let mut events = Vec::with_capacity(total.max(dense_notes));
    for i in 0..dense_notes {
        let tick = start_tick
            + ((i as u64 * u64::from(span_ticks) * dense_spans) / dense_notes.max(1) as u64) as u32;
        events.push(NoteEvent {
            id: 0,
            start_tick: tick,
            end_tick: tick + 120 + (i % 7) as u32 * 60,
            key: 48 + (i % 16) as u8,
            velocity: 64 + (i % 60) as u8,
        });
    }
    let bg = total.saturating_sub(dense_notes);
    let bg_start = start_tick + span_ticks * dense_spans as u32 + 4000;
    for j in 0..bg {
        let tick = bg_start + ((j as u64 * 400_000) / bg.max(1) as u64) as u32;
        events.push(NoteEvent {
            id: 0,
            start_tick: tick,
            end_tick: tick + 240,
            key: 48 + ((j * 5) % 16) as u8,
            velocity: 30 + (j % 90) as u8,
        });
    }
    let mut model = YinModel {
        tracks: vec![Arc::new(TrackData::new(0, 0))],
        ..Default::default()
    };
    model.load_track_notes(vec![events]);
    model.rebuild();
    let model = Arc::new(model);
    let Some(state) = gpu_device() else {
        eprintln!("[raw_rounds][am_raw] no adapter; skipped");
        return;
    };
    let mut renderer = InstanceRenderer::new(
        state.device.clone(),
        state.queue.clone(),
        state.target_format,
    );
    let base_view = |ppu: f64, scroll_x: f64| AutomationPanelView {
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
        panel_height: panel_h as f32,
        value_zoom: 1.0,
        ..Default::default()
    };
    let visible = [true];
    let key = 17u64;
    let mut stats = AutomationPrepStats::default();
    let mut run_frame = |renderer: &mut InstanceRenderer,
                         view: &AutomationPanelView,
                         selection: Option<&yinhe_core::Selection>,
                         stats: &mut AutomationPrepStats|
     -> (bool, f64, u64) {
        let t = Instant::now();
        let rebuilt = yinhe_wgpu::prepare_automation_with_stats(
            renderer,
            0,
            panel_w as u32,
            panel_h as u32,
            view,
            &[],
            Some(model.as_ref()),
            &visible,
            &std::collections::HashSet::new(),
            &[[0.8, 0.4, 0.2, 1.0]],
            1.0,
            3.0,
            false,
            yinhe_wgpu::ANCHOR_SCALE_DESKTOP,
            127.0,
            None,
            1,
            key,
            AnchorSelection::None,
            selection,
            &[],
            0,
            stats,
        );
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        let bytes = renderer
            .velocity_layer_upload_stats(0)
            .map_or(0, |s| s.write_bytes);
        (rebuilt, ms, bytes)
    };
    let p95 = |mut v: Vec<f64>| -> f64 {
        if v.is_empty() {
            return 0.0;
        }
        v.sort_by(|a, b| a.total_cmp(b));
        v[((v.len() as f64 * 0.95) as usize).min(v.len() - 1)]
    };
    let max_of = |v: &[f64]| v.iter().copied().fold(0.0, f64::max);

    let mut selection = yinhe_core::Selection::default();
    selection.add_rect_track(
        start_tick,
        start_tick + span_ticks * dense_spans as u32,
        0,
        yinhe_types::MAX_KEY,
        0,
        0,
    );

    type AmRunFrame<'a> = dyn FnMut(
            &mut InstanceRenderer,
            &AutomationPanelView,
            Option<&yinhe_core::Selection>,
            &mut AutomationPrepStats,
        ) -> (bool, f64, u64)
        + 'a;
    let run_scroll = |label: &str,
                      renderer: &mut InstanceRenderer,
                      run_frame: &mut AmRunFrame<'_>,
                      stats: &mut AutomationPrepStats,
                      selection: Option<&yinhe_core::Selection>| {
        let mut view = base_view(ppu, f64::from(start_tick) * ppu);
        // 首帧（含首次构建）。
        let (first_rebuilt, first_ms, _) = run_frame(renderer, &view, selection, stats);
        let mut ms = Vec::new();
        let mut rebuilt_ms = Vec::new();
        let mut rebuilds = 0usize;
        let mut upload_bytes = 0u64;
        for _ in 0..frames {
            view.base.scroll_x += scroll_px_per_frame;
            let (rebuilt, frame_ms, bytes) = run_frame(renderer, &view, selection, stats);
            ms.push(frame_ms);
            upload_bytes += bytes;
            if rebuilt {
                rebuilds += 1;
                rebuilt_ms.push(frame_ms);
            }
        }
        eprintln!(
            "[raw_rounds][am_raw] mode={label} total={total} dense_notes={dense_notes} spans={dense_spans} ppu={ppu} frames={frames} scroll_px={:.0} first_rebuilt={first_rebuilt} first_ms={first_ms:.3} med_ms={:.3} p95_ms={:.3} max_ms={:.3} rebuilds={rebuilds} rebuild_med_ms={:.3} rebuild_max_ms={:.3} upload_bytes={upload_bytes} instances={}",
            scroll_px_per_frame * frames as f64,
            p50(ms.clone()),
            p95(ms.clone()),
            max_of(&ms),
            p50(rebuilt_ms.clone()),
            max_of(&rebuilt_ms),
            stats.instances,
        );
    };

    run_scroll("scroll", &mut renderer, &mut run_frame, &mut stats, None);
    run_scroll(
        "scroll_selected",
        &mut renderer,
        &mut run_frame,
        &mut stats,
        Some(&selection),
    );

    // 缩放：连续 24 帧交替放大/缩小（每帧改变 ppu，滚动位置锚定同一 tick）。
    let mut zoom_view = base_view(ppu, f64::from(start_tick) * ppu);
    let _ = run_frame(&mut renderer, &zoom_view, None, &mut stats);
    let mut zoom_ms = Vec::new();
    let mut zoom_rebuilt_ms = Vec::new();
    let mut zoom_rebuilds = 0usize;
    for i in 0..24usize {
        let factor = if i % 2 == 0 { 1.03f64 } else { 0.94f64 };
        zoom_view.base.pixels_per_tick = (zoom_view.base.pixels_per_tick * factor).clamp(0.01, 8.0);
        zoom_view.base.scroll_x = f64::from(start_tick) * zoom_view.base.pixels_per_tick;
        let (rebuilt, ms, _) = run_frame(&mut renderer, &zoom_view, None, &mut stats);
        zoom_ms.push(ms);
        if rebuilt {
            zoom_rebuilds += 1;
            zoom_rebuilt_ms.push(ms);
        }
    }
    eprintln!(
        "[raw_rounds][am_raw] mode=zoom frames=24 med_ms={:.3} p95_ms={:.3} max_ms={:.3} rebuilds={zoom_rebuilds} rebuild_med_ms={:.3} rebuild_max_ms={:.3} instances={}",
        p50(zoom_ms.clone()),
        p95(zoom_ms.clone()),
        max_of(&zoom_ms),
        p50(zoom_rebuilt_ms.clone()),
        max_of(&zoom_rebuilt_ms),
        stats.instances,
    );
}

#[test]
#[ignore = "Broken World 44M：PR / PR+力度AM / 多力度AM / 非力度AM 同轨迹对照（release）"]
fn pr_am_coexist_bench() {
    let scene = crate::broken_world_bench::load_scene();
    let Some(wgpu_state) = crate::broken_world_bench::gpu_device() else {
        eprintln!("[raw_rounds][pr_am] no adapter; skipped");
        return;
    };
    let ppu = std::env::var("YIN_BENCH_PPU")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0.15f64);
    let frames = 16usize;
    let pr_w = scene.pr_w;
    let pr_h = scene.pr_h;
    let main_w = f64::from(pr_w) - f64::from(crate::broken_world_bench::PR_KW);
    let start_scroll = (scene.center_tick * ppu - main_w * 0.5).max(0.0);
    let visible = vec![true; scene.model.tracks.len()];
    let track_colors = crate::broken_world_bench::track_colors(&scene.model);
    let note_sig = yinhe_core::note_geometry_signature(
        &scene.model.note_revisions,
        Some(&scene.model.region_revisions),
    );
    let vel_key = yinhe_wgpu::velocity_data_key(1, note_sig, yinhe_wgpu::hash_bools(&visible));
    let panel_w = 1200usize;
    let panel_h = 160usize;
    // 非力度 AM：取真实工程事件最多的自动化 lane；无则合成 10 万事件。
    let cc_lane = {
        let best = scene
            .model
            .tracks
            .iter()
            .flat_map(|t| t.automation_lanes.iter())
            .max_by_key(|l| l.events.len())
            .cloned();
        best.unwrap_or_else(|| yinhe_types::AutomationLane {
            target: yinhe_types::AutomationTarget::CC { controller: 7 },
            track: 0,
            events: (0..100_000u32)
                .map(|i| yinhe_types::AutomationEvent {
                    id: i + 1,
                    tick: i * 8,
                    value: 0.5,
                    shape: yinhe_types::SegmentShape::Step,
                })
                .collect(),
        })
    };
    eprintln!(
        "[raw_rounds][pr_am] setup ppu={ppu} center={:.0} frames={frames} cc_lane_events={} cc_target={:?}",
        scene.center_tick,
        cc_lane.events.len(),
        cc_lane.target
    );

    for mode in ["pr_only", "pr_vel1", "pr_vel2", "pr_cc"] {
        let mut driver = super::BenchDriver::new_with_lod(
            &wgpu_state,
            (pr_w as u32, pr_h as u32),
            Arc::clone(&scene.model),
            None,
            false,
        );
        let load_start = Instant::now();
        let uniforms0 = crate::broken_world_bench::make_pr_uniforms(
            &scene.model,
            start_scroll,
            ppu,
            pr_w,
            pr_h,
        );
        let first = driver.frame(&uniforms0, true);
        crate::broken_world_bench::wait_gpu(&wgpu_state.device);
        let (_, _, load_ok) = driver.settle_exact(&uniforms0, 600, true);
        let load_ms = load_start.elapsed().as_secs_f64() * 1000.0;
        let load_bytes = first.note_bytes + first.copy_bytes;
        let load_upload_ms = first.upload_ms;
        assert!(load_ok, "PR 初始画面应收敛");

        let mut am_panels: Vec<(
            InstanceRenderer,
            AutomationPanelView,
            usize,
            Option<Vec<AutomationLane>>,
        )> = Vec::new();
        let am_count = match mode {
            "pr_vel1" => 1,
            "pr_vel2" => 2,
            "pr_cc" => 1,
            _ => 0,
        };
        for k in 0..am_count {
            let renderer = InstanceRenderer::new(
                wgpu_state.device.clone(),
                wgpu_state.queue.clone(),
                wgpu_state.target_format,
            );
            let is_velocity = mode != "pr_cc";
            let view = AutomationPanelView {
                base: TimelineViewBase {
                    pixels_per_tick: ppu,
                    scroll_x: start_scroll,
                    scroll_y: 0.0,
                    left_panel_width: crate::broken_world_bench::PR_KW,
                    dirty: false,
                    track_panel_row_height: 40.0,
                    track_panel_scroll_y: 0.0,
                    follow_target: None,
                    follow_anim_start: 0.0,
                    follow_anim_elapsed: 0.0,
                },
                panel_height: panel_h as f32,
                show_velocity: is_velocity,
                selected_target: if is_velocity {
                    yinhe_types::AutomationTarget::CC { controller: 7 }
                } else {
                    cc_lane.target.clone()
                },
                value_zoom: 1.0,
                ..Default::default()
            };
            let _ = k;
            am_panels.push((
                renderer,
                view,
                if is_velocity { 127 } else { 1 },
                if is_velocity {
                    None
                } else {
                    Some(vec![cc_lane.clone()])
                },
            ));
        }
        let mut prep_stats = AutomationPrepStats::default();
        let mut per_frame = Vec::new();
        let mut am_upload_total = 0u64;
        let mut pr_frame_ms = Vec::new();
        let mut pr_upload_ms = Vec::new();
        let mut am_ms = Vec::new();
        let mut last_exact = false;
        let mut scroll_x = start_scroll;
        let state_before = driver.state.perf_snapshot();
        let upload_before = driver.renderer.gpu_upload_stats();
        for _ in 0..frames {
            scroll_x += 0.6;
            let uniforms = crate::broken_world_bench::make_pr_uniforms(
                &scene.model,
                scroll_x,
                ppu,
                pr_w,
                pr_h,
            );
            let t = Instant::now();
            let sample = driver.frame(&uniforms, false);
            let pr_ms = t.elapsed().as_secs_f64() * 1000.0;
            let mut am_total = 0.0f64;
            for (renderer, view, max_val, lanes) in am_panels.iter_mut() {
                view.base.scroll_x = scroll_x;
                let lanes_ref: Vec<&AutomationLane> = match lanes {
                    Some(v) => v.iter().collect(),
                    None => Vec::new(),
                };
                let t = Instant::now();
                let _ = yinhe_wgpu::prepare_automation_with_stats_and_wake(
                    renderer,
                    0,
                    panel_w as u32,
                    panel_h as u32,
                    view,
                    &lanes_ref,
                    Some(scene.model.as_ref()),
                    &visible,
                    &std::collections::HashSet::new(),
                    &track_colors,
                    1.0,
                    3.0,
                    false,
                    yinhe_wgpu::ANCHOR_SCALE_DESKTOP,
                    *max_val as f32,
                    None,
                    1,
                    vel_key,
                    AnchorSelection::None,
                    None,
                    &[],
                    0,
                    &mut prep_stats,
                    None,
                );
                am_total += t.elapsed().as_secs_f64() * 1000.0;
                if let Some(st) = renderer.velocity_layer_upload_stats(0) {
                    am_upload_total += st.write_bytes;
                }
            }
            let total_ms = t.elapsed().as_secs_f64() * 1000.0;
            pr_frame_ms.push(pr_ms);
            pr_upload_ms.push(sample.upload_ms);
            am_ms.push(am_total);
            per_frame.push(total_ms);
            last_exact = driver.state.current_display_exact(
                crate::piano_view::progressive::ContentVersion::new(
                    sample.data_sig,
                    sample.style_sig,
                ),
                &uniforms,
                driver.viewport,
            );
        }
        // 停止滚动后收敛到精确。
        let settle_started = Instant::now();
        let stop_uniforms =
            crate::broken_world_bench::make_pr_uniforms(&scene.model, scroll_x, ppu, pr_w, pr_h);
        let (settle_frames, settle_ms, settle_ok) = driver.settle_exact(&stop_uniforms, 600, true);
        let settle_wall = settle_started.elapsed().as_secs_f64() * 1000.0;
        let upload_after = driver.renderer.gpu_upload_stats();
        let tex_delta = driver
            .state
            .perf_snapshot()
            .texture_updates
            .saturating_sub(state_before.texture_updates);
        let _ = upload_before;
        eprintln!(
            "[raw_rounds][pr_am] mode={mode} am_panels={am_count} load_ms={load_ms:.2} load_upload_ms={load_upload_ms:.2} load_bytes={load_bytes} frames={frames} pr_frame_med_ms={:.3} pr_frame_max_ms={:.3} pr_upload_med_ms={:.3} am_med_ms={:.3} am_max_ms={:.3} total_med_ms={:.3} total_max_ms={:.3} last_exact={last_exact} settle_frames={settle_frames} settle_ms={settle_ms:.3} settle_wall_ms={settle_wall:.3} settle_ok={settle_ok} tex_updates={tex_delta} am_upload_bytes={am_upload_total} pr_note_bytes={} vel_instances={}",
            p50(pr_frame_ms.clone()),
            pr_frame_ms.iter().copied().fold(0.0, f64::max),
            p50(pr_upload_ms.clone()),
            p50(am_ms.clone()),
            am_ms.iter().copied().fold(0.0, f64::max),
            p50(per_frame.clone()),
            per_frame.iter().copied().fold(0.0, f64::max),
            upload_after.note_bytes - upload_before.note_bytes,
            prep_stats.instances,
        );
        // 报告每面板当前 GPU 实例数（力度层在 layer0，多面板各自独立）。
        let vel_counts: Vec<usize> = am_panels
            .iter()
            .map(|(r, v, _, _)| {
                if v.show_velocity {
                    r.velocity_markers().len()
                } else {
                    r.curve_layer_instance_count(0)
                }
            })
            .collect();
        eprintln!("[raw_rounds][pr_am] mode={mode} am_layer_instances={vel_counts:?}");
        let _ = &mut prep_stats;
        let _ = &mut driver.doc;
    }
}

#[allow(clippy::too_many_arguments)]
fn ar_uniforms(
    model: &YinModel,
    view: &yinhe_types::ArrangementView,
    w: f32,
    h: f32,
) -> yinhe_wgpu::Uniforms {
    let (tick_origin, rel_scroll) =
        yinhe_types::split_time_scroll(view.base.scroll_x, view.base.pixels_per_tick);
    yinhe_wgpu::Uniforms {
        width: w,
        height: h,
        scroll_x: rel_scroll,
        scroll_y: view.base.scroll_y as f32,
        pixels_per_tick: view.base.pixels_per_tick as f32,
        tick_origin,
        keyboard_width: 200.0,
        mode: 2,
        lane_height: view.lane_height(),
        track_count: model.tracks.len().min(yinhe_wgpu::MAX_TRACKS) as u32,
        key_count: model.display_key_count() as u32,
        ..Default::default()
    }
}

#[test]
#[ignore = "Broken World 44M：AR 局部视口 → 全曲缩放构建/上传基准（release）"]
fn ar_full_song_zoom_bench() {
    use crate::arrange::scheduler::{ArrFrameRequest, ArrPrepAccum, ArrPrepSample, ArrScheduler};
    use crate::gpu_view::ContentSignature;
    use crate::paint_budget::SharedFrameBudget;
    use crate::render_context::{RenderContext, UiWake};
    use std::collections::HashSet;
    use yinhe_types::{ArrangementView, HiddenFilter, HiddenNoteEntry, HiddenNotes, NoteSource};

    let scene = crate::broken_world_bench::load_scene();
    let Some(wgpu_state) = crate::broken_world_bench::gpu_device() else {
        eprintln!("[raw_rounds][ar_full] no adapter; skipped");
        return;
    };
    let model = Arc::clone(&scene.model);
    let w = scene.pr_w;
    let h = scene.ar_h;
    let vp = (w as u32, h as u32);
    let lh = 24.0f32;
    let left = 200.0f32;
    let visible = vec![true; model.tracks.len()];
    let tv_hash = yinhe_wgpu::hash_bools(&visible);
    let colors = crate::broken_world_bench::track_colors(&model);
    let mut view = ArrangementView::with_base(TimelineViewBase {
        pixels_per_tick: scene.ppu,
        scroll_x: (scene.center_tick * scene.ppu - (f64::from(w) - f64::from(left)) * 0.5).max(0.0),
        scroll_y: ((29.0 - 3.0) * lh as f64).max(0.0),
        left_panel_width: left,
        dirty: false,
        track_panel_row_height: lh,
        track_panel_scroll_y: 0.0,
        follow_target: None,
        follow_anim_start: 0.0,
        follow_anim_elapsed: 0.0,
    });

    let mut renderer = InstanceRenderer::new(
        wgpu_state.device.clone(),
        wgpu_state.queue.clone(),
        wgpu_state.target_format,
    );
    renderer.upload_track_colors(&colors);
    renderer.upload_track_mask(&visible);
    renderer.upload_track_selected(&HashSet::new());
    renderer.ensure_layers(2);
    let offsets: Vec<f32> = (0..model.tracks.len()).map(|i| i as f32 * lh).collect();
    renderer.upload_track_offsets(&offsets);
    renderer.upload_uniform_row_heights(model.tracks.len(), lh);
    let mut ctx = RenderContext::from_render_state(Arc::clone(&wgpu_state), vp.0, vp.1);
    let mut scheduler = ArrScheduler::default();
    let mut budget = SharedFrameBudget::default();

    // 局部视口内跨 16 个键各取一个音符加入隐藏集合。
    let hidden_one = {
        let (lo, hi) = view.visible_tick_range(w);
        let mut h = HiddenNotes::default();
        let mut picked = 0usize;
        for key in (36..=96u8).step_by(4) {
            if let Some(n) = model
                .key_notes_all_in_range(key, lo.max(0.0) as u32, hi.max(0.0) as u32)
                .next()
            {
                h.insert_entry(HiddenNoteEntry::from_note(
                    n.id,
                    key,
                    n.start_tick,
                    n.end_tick,
                    n.track,
                    n.velocity,
                ));
                picked += 1;
            }
            if picked >= 16 {
                break;
            }
        }
        h
    };

    let run_phase = |label: &str,
                     view: &ArrangementView,
                     hidden: &HiddenNotes,
                     frames_max: usize,
                     scheduler: &mut ArrScheduler,
                     renderer: &mut InstanceRenderer,
                     ctx: &mut RenderContext,
                     budget: &mut SharedFrameBudget| {
        let before = scheduler.perf_snapshot();
        let before_key = renderer.note_layer_cache_key(0);
        let mut ui_ms = Vec::new();
        let mut last_accum = ArrPrepAccum::default();
        let mut frames = 0usize;
        let mut done_frame = None;
        let mut deadline = Instant::now();
        for frame in 0..frames_max {
            deadline += std::time::Duration::from_millis(16);
            let now = Instant::now();
            if now < deadline {
                std::thread::sleep(deadline - now);
            }
            let track_range = view.visible_track_range(h, model.tracks.len());
            let notesig = crate::arrange::note_build::arr_window_note_signature(&model, view, w);
            let request = crate::arrange::note_build::plan_arr_note_build_request(
                Arc::clone(&model),
                view,
                w,
                true,
                track_range,
                track_range,
                &visible,
                hidden,
                tv_hash,
                1,
                notesig,
            );
            let uniforms = ar_uniforms(&model, view, w, h);
            renderer.upload_uniforms(uniforms);
            let data_sig = yinhe_wgpu::layer_cache_key(&[
                1,
                tv_hash,
                hidden.hidden_hash(),
                view.lane_height().to_bits() as u64,
            ]);
            let mut csig = ContentSignature::new();
            csig.u64(data_sig);
            csig.uniforms_content(&uniforms);
            csig.u64(colors.len() as u64);
            let content_sig = csig.finish();
            budget.begin_frame();
            let t = Instant::now();
            let out = scheduler.frame(ArrFrameRequest {
                render_ctx: ctx,
                renderer,
                uniforms: &uniforms,
                content_sig,
                data_sig,
                force_redraw: false,
                prep: ArrPrepSample::default(),
                requested_physical: vp,
                paint_budget: budget,
                note_request: Some(request),
                wake: UiWake::default(),
            });
            let ms = t.elapsed().as_secs_f64() * 1000.0;
            ui_ms.push(ms);
            crate::broken_world_bench::wait_gpu(&wgpu_state.device);
            last_accum = scheduler.perf_snapshot().prep;
            let snap = scheduler.perf_snapshot();
            frames = frame + 1;
            let key_now = renderer.note_layer_cache_key(0);
            if key_now != before_key
                && snap.note_uploads > before.note_uploads
                && !matches!(out.paint, crate::gpu_view::PaintPlan::Blank)
            {
                done_frame = Some(frame);
                break;
            }
        }
        let snap = scheduler.perf_snapshot();
        let stats = renderer.note_layer_upload_stats(0);
        let instances = renderer.note_layer_instances(0).map_or(0, |v| v.len());
        let upload_instances = snap.note_uploads.saturating_sub(before.note_uploads);
        eprintln!(
            "[raw_rounds][ar_full] phase={label} ppu={:.6} scroll_x={:.1} frames={frames} done_frame={done_frame:?} ui_med_ms={:.3} ui_max_ms={:.3} worker_build_max_ms={:.3} upload_max_ms={:.3} uploads={upload_instances} layer_instances={instances} candidates={} emitted={} summary_ms={:.3} raw_ms={:.3} write_bytes={} draws={} submitted={} completed={}",
            view.base.pixels_per_tick,
            view.base.scroll_x,
            p50(ui_ms.clone()),
            ui_ms.iter().copied().fold(0.0, f64::max),
            snap.note_worker_build_ms_max,
            snap.note_upload_ms_max,
            last_accum.note_candidates,
            last_accum.note_emitted,
            last_accum.note_summary_ms_sum,
            last_accum.note_raw_ms_sum,
            stats.map_or(0, |s| s.write_bytes),
            snap.draws.saturating_sub(before.draws),
            snap.note_jobs_submitted
                .saturating_sub(before.note_jobs_submitted),
            snap.note_worker_builds_completed
                .saturating_sub(before.note_worker_builds_completed),
        );
    };

    eprintln!(
        "[raw_rounds][ar_full] hidden_for_raw={}",
        hidden_one.hidden_count()
    );
    // 1) 普通局部视口。
    run_phase(
        "local",
        &view,
        &HiddenNotes::default(),
        80,
        &mut scheduler,
        &mut renderer,
        &mut ctx,
        &mut budget,
    );

    // 2) 全曲缩放（ppu 适配整曲；仍用摘要，若表观实例多则见 emitted）。
    let ppu_full = ((f64::from(w) - f64::from(left)) / (model.tick_length as f64).max(1.0))
        .min(scene.ppu * 0.8);
    view.base.pixels_per_tick = ppu_full.max(0.00001);
    view.base.scroll_x = 0.0;
    run_phase(
        "full_summary",
        &view,
        &HiddenNotes::default(),
        120,
        &mut scheduler,
        &mut renderer,
        &mut ctx,
        &mut budget,
    );

    // 3) 有隐藏音符时 AR 不能继续用摘要：完整走生产调度器（先尝试 UI 局部
    // 修补；未覆盖时提交后台 worker）。
    eprintln!(
        "[raw_rounds][ar_full] full_raw_hidden_before {}",
        super::memory_fields()
    );
    run_phase(
        "full_raw_hidden",
        &view,
        &hidden_one,
        160,
        &mut scheduler,
        &mut renderer,
        &mut ctx,
        &mut budget,
    );
    eprintln!(
        "[raw_rounds][ar_full] full_raw_hidden_after {}",
        super::memory_fields()
    );
    // 对照：相同隐藏集合直接整层 Raw 构建的 CPU 成本（worker 路径规模参考）。
    let (win_lo, win_hi) = yinhe_wgpu::plan_arr_window(&view, w);
    let track_range = view.visible_track_range(h, model.tracks.len());
    let mut raw_out = Vec::new();
    let t = Instant::now();
    let build_stats = yinhe_wgpu::build_arr_notes_culled_in_window_timed(
        &mut raw_out,
        model.as_ref(),
        &view,
        win_lo,
        win_hi,
        track_range,
        &visible,
        &hidden_one,
    );
    let raw_build_ms = t.elapsed().as_secs_f64() * 1000.0;
    eprintln!(
        "[raw_rounds][ar_full] full_raw_hidden_direct build_ms={raw_build_ms:.2} emitted={} candidates={} raw_ms={:.3} bytes={}",
        raw_out.len(),
        build_stats.raw_candidates,
        build_stats.raw_ms,
        raw_out.len() as u64 * std::mem::size_of::<yinhe_wgpu::NoteInstance>() as u64,
    );
}

#[test]
#[ignore = "PR 首次全量上传阶段分解基准（release）"]
fn pr_full_upload_breakdown_bench() {
    let scene = crate::broken_world_bench::load_scene();
    let Some(wgpu_state) = crate::broken_world_bench::gpu_device() else {
        eprintln!("[raw_rounds][pr_full] no adapter; skipped");
        return;
    };
    let model = Arc::clone(&scene.model);
    let visible = vec![true; model.tracks.len()];
    let hidden = yinhe_types::HiddenNotes::default();
    let mut renderer = InstanceRenderer::new(
        wgpu_state.device.clone(),
        wgpu_state.queue.clone(),
        wgpu_state.target_format,
    );
    renderer.upload_track_colors(&crate::broken_world_bench::track_colors(&model));
    renderer.set_lod_enabled(false);
    let mut stats = crate::piano_view::gpu_upload::StreamingLoadStats::default();
    let t = Instant::now();
    let ok = crate::piano_view::gpu_upload::upload_all_with_summaries(
        &mut renderer,
        model.as_ref(),
        &hidden,
        &visible,
        &model.note_revisions,
        false,
        None,
        Some(&mut stats),
    );
    let total_ms = t.elapsed().as_secs_f64() * 1000.0;
    let up = renderer.gpu_upload_stats();
    eprintln!(
        "[raw_rounds][pr_full] ok={ok} total_ms={total_ms:.2} recv_wait_ms={:.2} upload_ms={:.2} flush_ms={:.2} flushes={} flush_bytes={} keys={} temp_peak_bytes={} temp_built_bytes={} note_bytes={} note_calls={}",
        stats.recv_wait_ms,
        stats.upload_ms,
        stats.flush_ms,
        stats.flushes,
        stats.flush_bytes,
        stats.keys_uploaded,
        stats.temp_peak_bytes,
        stats.temp_built_bytes,
        up.note_bytes,
        up.note_calls,
    );
}

#[test]
#[ignore = "Broken World 44M：无选区/小选区/全选后连续滚动对照（release）"]
fn select_all_scroll_bench() {
    let scene = crate::broken_world_bench::load_scene();
    let Some(wgpu_state) = crate::broken_world_bench::gpu_device() else {
        eprintln!("[raw_rounds][sel_all] no adapter; skipped");
        return;
    };
    let ppu = scene.ppu;
    let pr_w = scene.pr_w;
    let pr_h = scene.pr_h;
    let main_w = f64::from(pr_w) - f64::from(crate::broken_world_bench::PR_KW);
    let start_scroll = (scene.center_tick * ppu - main_w * 0.5).max(0.0);
    let frames = 16usize;
    let visible_rect_ticks = (main_w / ppu) as u32;
    let start_tick = (start_scroll / ppu) as u32;
    for mode in ["none", "small", "full"] {
        let mut driver = super::BenchDriver::new_with_lod(
            &wgpu_state,
            (pr_w as u32, pr_h as u32),
            Arc::clone(&scene.model),
            None,
            false,
        );
        let uniforms0 = crate::broken_world_bench::make_pr_uniforms(
            &scene.model,
            start_scroll,
            ppu,
            pr_w,
            pr_h,
        );
        let _ = driver.frame(&uniforms0, true);
        crate::broken_world_bench::wait_gpu(&wgpu_state.device);
        let (_, _, ok) = driver.settle_exact(&uniforms0, 600, true);
        assert!(ok);
        let select_ms = match mode {
            "small" => {
                let t = Instant::now();
                // 选当前视口中心附近一个小音符范围（同步 sel_rect 供选框提示）。
                let t0 = f64::from(start_tick + 2000);
                let t1 = f64::from(start_tick + 2400);
                driver
                    .doc
                    .set_pr_selection_rect(t0, t1, 0, yinhe_types::MAX_KEY, 0, u16::MAX);
                t.elapsed().as_secs_f64() * 1000.0
            }
            "full" => {
                let t = Instant::now();
                let _ = driver.doc.select_all_pr_all_tracks();
                t.elapsed().as_secs_f64() * 1000.0
            }
            _ => 0.0,
        };
        // 选区变化后首帧（含排除表重建/上传/渐进）单独计时。
        let first_start = Instant::now();
        let _ = driver.frame(&uniforms0, false);
        crate::broken_world_bench::wait_gpu(&wgpu_state.device);
        let select_first_frame_ms = first_start.elapsed().as_secs_f64() * 1000.0;
        let mut scroll_x = start_scroll;
        let mut frame_ms = Vec::new();
        let mut hint_ms = Vec::new();
        let mut last_exact = false;
        let before_perf = driver.state.perf_snapshot();
        for _ in 0..frames {
            scroll_x += 0.6;
            let uniforms = crate::broken_world_bench::make_pr_uniforms(
                &scene.model,
                scroll_x,
                ppu,
                pr_w,
                pr_h,
            );
            let t = Instant::now();
            let sample = driver.frame(&uniforms, false);
            frame_ms.push(t.elapsed().as_secs_f64() * 1000.0);
            let ht = Instant::now();
            let hint = yinhe_editor_core::sel_hint::compute_sel_hint(&driver.doc);
            hint_ms.push(ht.elapsed().as_secs_f64() * 1000.0);
            last_exact = driver.state.current_display_exact(
                crate::piano_view::progressive::ContentVersion::new(
                    sample.data_sig,
                    sample.style_sig,
                ),
                &uniforms,
                driver.viewport,
            );
            std::hint::black_box(hint);
        }
        let stop_u =
            crate::broken_world_bench::make_pr_uniforms(&scene.model, scroll_x, ppu, pr_w, pr_h);
        let (settle_frames, settle_ms, settle_ok) = driver.settle_exact(&stop_u, 600, true);
        let after_perf = driver.state.perf_snapshot();
        eprintln!(
            "[raw_rounds][sel_all] mode={mode} select_ms={select_ms:.3} select_first_frame_ms={select_first_frame_ms:.3} scroll_med_ms={:.3} scroll_max_ms={:.3} hint_med_ms={:.3} hint_max_ms={:.3} tex_updates={} last_exact={last_exact} settle_frames={settle_frames} settle_ms={settle_ms:.3} settle_ok={settle_ok} visible_rect_ticks={visible_rect_ticks}",
            p50(frame_ms.clone()),
            frame_ms.iter().copied().fold(0.0, f64::max),
            p50(hint_ms.clone()),
            hint_ms.iter().copied().fold(0.0, f64::max),
            after_perf
                .texture_updates
                .saturating_sub(before_perf.texture_updates),
        );
    }
}

#[test]
#[ignore = "Broken World 44M：编辑前 / 编辑 / Undo / Redo 后连续滚动对照（release）"]
fn edit_undo_scroll_bench() {
    use std::collections::HashMap;
    let scene = crate::broken_world_bench::load_scene();
    let Some(wgpu_state) = crate::broken_world_bench::gpu_device() else {
        eprintln!("[raw_rounds][edit_undo] no adapter; skipped");
        return;
    };
    let ppu = scene.ppu;
    let pr_w = scene.pr_w;
    let pr_h = scene.pr_h;
    let main_w = f64::from(pr_w) - f64::from(crate::broken_world_bench::PR_KW);
    let base_scroll = (scene.center_tick * ppu - main_w * 0.5).max(0.0);
    let tick_lo = (base_scroll / ppu).floor().max(0.0) as u32;
    let tick_hi = ((base_scroll + main_w) / ppu).ceil().max(0.0) as u32;
    let mut notes: Vec<(u8, yinhe_types::Note)> = Vec::new();
    for key in 48..=72u8 {
        for n in scene.model.notes[key as usize]
            .range(tick_lo, tick_hi)
            .take(20)
        {
            notes.push((key, *n));
            if notes.len() >= 200 {
                break;
            }
        }
        if notes.len() >= 200 {
            break;
        }
    }
    assert!(!notes.is_empty(), "视口内应有可编辑音符");

    let mut driver = super::BenchDriver::new_with_lod(
        &wgpu_state,
        (pr_w as u32, pr_h as u32),
        Arc::clone(&scene.model),
        None,
        false,
    );
    let uniforms0 =
        crate::broken_world_bench::make_pr_uniforms(&scene.model, base_scroll, ppu, pr_w, pr_h);
    let _ = driver.frame(&uniforms0, true);
    crate::broken_world_bench::wait_gpu(&wgpu_state.device);
    let (_, _, ok) = driver.settle_exact(&uniforms0, 600, true);
    assert!(ok, "初始画面应收敛");

    // 小选区（200 音符，显式成员 + 扫描矩形）。
    let mut sel = yinhe_core::Selection::default();
    let mut by_key: HashMap<u8, (u32, u32)> = HashMap::new();
    for &(key, n) in &notes {
        let e = by_key.entry(key).or_insert((n.start_tick, n.end_tick));
        e.0 = e.0.min(n.start_tick);
        e.1 = e.1.max(n.end_tick.saturating_add(1));
    }
    for (key, (lo, hi)) in &by_key {
        sel.add_scan_rect((*lo, *hi, *key, *key, 0, u16::MAX));
    }
    sel.set_members(notes.iter().map(|(_, n)| n.id));
    driver.doc.edit.selected = sel.clone();

    let frames = 30usize;
    let step_px = 2.0f64;
    let run_scroll = |label: &str, driver: &mut super::BenchDriver| {
        let mut scroll_x = base_scroll;
        let mut frame_ms = Vec::new();
        let mut actions: HashMap<u32, usize> = HashMap::new();
        let mut fallback_frames = 0usize;
        let mut exact_frames = 0usize;
        let mut note_bytes = 0u64;
        let mut copy_bytes = 0u64;
        let mut last = None;
        if let Some(n) = driver.doc.data.model.notes[notes[0].0 as usize]
            .iter()
            .find(|x| x.id == notes[0].1.id)
        {
            last = Some(*n);
        }
        let _ = last;
        for _ in 0..frames {
            scroll_x += step_px;
            let uniforms = crate::broken_world_bench::make_pr_uniforms(
                &scene.model,
                scroll_x,
                ppu,
                pr_w,
                pr_h,
            );
            let t = Instant::now();
            let sample = driver.frame(&uniforms, false);
            frame_ms.push(t.elapsed().as_secs_f64() * 1000.0);
            *actions.entry(sample.upload.action_code()).or_default() += 1;
            if sample.upload.incremental_fallback {
                fallback_frames += 1;
            }
            if sample.exact {
                exact_frames += 1;
            }
            note_bytes += sample.note_bytes;
            copy_bytes += sample.copy_bytes;
        }
        let stop_u =
            crate::broken_world_bench::make_pr_uniforms(&scene.model, scroll_x, ppu, pr_w, pr_h);
        let (settle_frames, settle_ms, settle_ok) = driver.settle_exact(&stop_u, 600, true);
        let mut sorted = frame_ms.clone();
        sorted.sort_by(|a, b| a.total_cmp(b));
        let p95 = sorted[((sorted.len() as f64 * 0.95) as usize).min(sorted.len() - 1)];
        eprintln!(
            "[raw_rounds][edit_undo] case={label} frames={frames} frame_med_ms={:.3} frame_p95_ms={:.3} frame_max_ms={:.3} exact_frames={exact_frames} actions={actions:?} fallback_frames={fallback_frames} note_bytes={note_bytes} copy_bytes={copy_bytes} settle_frames={settle_frames} settle_ms={settle_ms:.3} settle_ok={settle_ok}",
            p50(frame_ms.clone()),
            p95,
            sorted.last().copied().unwrap_or(0.0),
        );
    };

    run_scroll("before_edit", &mut driver);

    // 选中 200 音符统一改力度（一次编辑，一次撤销）。
    let before = driver.doc.capture_snapshot();
    let action = driver.doc.adjust_selected_velocity(12);
    let edit_t = Instant::now();
    let committed = super::commit_bench_edit(&mut driver.doc, action, "raw-edit-undo", before);
    let edit_cmd_ms = edit_t.elapsed().as_secs_f64() * 1000.0;
    assert!(committed, "应产生一次编辑动作");
    let edit_u = crate::broken_world_bench::make_pr_uniforms(
        &scene.model,
        base_scroll + step_px * frames as f64,
        ppu,
        pr_w,
        pr_h,
    );
    let (edit_settle_frames, edit_settle_ms, edit_ok) = driver.settle_exact(&edit_u, 600, true);
    eprintln!(
        "[raw_rounds][edit_undo] case=edit command_ms={edit_cmd_ms:.3} settle_frames={edit_settle_frames} settle_ms={edit_settle_ms:.3} settle_ok={edit_ok}"
    );
    assert!(edit_ok, "编辑后应收敛");

    let undo_t = Instant::now();
    let _ = super::bench_undo(&mut driver.doc);
    let undo_cmd_ms = undo_t.elapsed().as_secs_f64() * 1000.0;
    eprintln!("[raw_rounds][edit_undo] case=undo command_ms={undo_cmd_ms:.3}");
    run_scroll("undo_immediate_scroll", &mut driver);

    let redo_t = Instant::now();
    let _ = super::bench_redo(&mut driver.doc);
    let redo_cmd_ms = redo_t.elapsed().as_secs_f64() * 1000.0;
    eprintln!("[raw_rounds][edit_undo] case=redo command_ms={redo_cmd_ms:.3}");
    run_scroll("redo_immediate_scroll", &mut driver);

    // 大规模选区编辑（最多 15000 音符，跨多键）与 Undo/Redo：确认仍走增量上传，
    // 不因编辑规模回退全量上传。
    let mut large_notes: Vec<(u8, yinhe_types::Note)> = Vec::new();
    {
        let model = &driver.doc.data.model;
        for key in 36..=96u8 {
            if large_notes.len() >= 15_000 {
                break;
            }
            for n in model.notes[key as usize].range(tick_lo, tick_hi).take(300) {
                large_notes.push((key, *n));
                if large_notes.len() >= 15_000 {
                    break;
                }
            }
        }
    }
    let mut large_sel = yinhe_core::Selection::default();
    let mut large_by_key: HashMap<u8, (u32, u32)> = HashMap::new();
    for &(key, n) in &large_notes {
        let e = large_by_key
            .entry(key)
            .or_insert((n.start_tick, n.end_tick));
        e.0 = e.0.min(n.start_tick);
        e.1 = e.1.max(n.end_tick.saturating_add(1));
    }
    for (key, (lo, hi)) in &large_by_key {
        large_sel.add_scan_rect((*lo, *hi, *key, *key, 0, u16::MAX));
    }
    large_sel.set_members(large_notes.iter().map(|(_, n)| n.id));
    driver.doc.edit.selected = large_sel;
    let before = driver.doc.capture_snapshot();
    let t = Instant::now();
    let action = driver.doc.adjust_selected_velocity(-7);
    let committed = super::commit_bench_edit(&mut driver.doc, action, "raw-large-edit", before);
    let command_ms = t.elapsed().as_secs_f64() * 1000.0;
    assert!(committed, "大选区编辑应产生动作");
    let u = crate::broken_world_bench::make_pr_uniforms(&scene.model, base_scroll, ppu, pr_w, pr_h);
    let ft = Instant::now();
    let sample = driver.frame(&u, false);
    let frame_ms = ft.elapsed().as_secs_f64() * 1000.0;
    crate::broken_world_bench::wait_gpu(&wgpu_state.device);
    let (sf, sm, ok) = driver.settle_exact(&u, 600, true);
    eprintln!(
        "[raw_rounds][edit_undo] case=large_edit notes={} command_ms={command_ms:.3} frame_ms={frame_ms:.3} action={} fallback={} note_bytes={} copy_bytes={} settle_frames={sf} settle_ms={sm:.3} settle_ok={ok}",
        large_notes.len(),
        sample.upload.action_code(),
        sample.upload.incremental_fallback,
        sample.note_bytes,
        sample.copy_bytes,
    );
    let ut = Instant::now();
    let _ = super::bench_undo(&mut driver.doc);
    let undo_ms = ut.elapsed().as_secs_f64() * 1000.0;
    let sample = driver.frame(&u, false);
    crate::broken_world_bench::wait_gpu(&wgpu_state.device);
    let (sf, sm, ok) = driver.settle_exact(&u, 600, true);
    eprintln!(
        "[raw_rounds][edit_undo] case=large_edit_undo command_ms={undo_ms:.3} action={} fallback={} note_bytes={} copy_bytes={} settle_frames={sf} settle_ms={sm:.3} settle_ok={ok}",
        sample.upload.action_code(),
        sample.upload.incremental_fallback,
        sample.note_bytes,
        sample.copy_bytes,
    );
    let rt = Instant::now();
    let _ = super::bench_redo(&mut driver.doc);
    let redo_ms = rt.elapsed().as_secs_f64() * 1000.0;
    let sample = driver.frame(&u, false);
    crate::broken_world_bench::wait_gpu(&wgpu_state.device);
    let (sf, sm, ok) = driver.settle_exact(&u, 600, true);
    eprintln!(
        "[raw_rounds][edit_undo] case=large_edit_redo command_ms={redo_ms:.3} action={} fallback={} note_bytes={} copy_bytes={} settle_frames={sf} settle_ms={sm:.3} settle_ok={ok}",
        sample.upload.action_code(),
        sample.upload.incremental_fallback,
        sample.note_bytes,
        sample.copy_bytes,
    );
}

#[test]
#[ignore = "Broken World 44M：PR + 1/2/3/4 个力度 AM 的 GPU 绘制竞争与内容更新对照（release）"]
fn gpu_contention_bench() {
    use std::collections::HashSet;

    let scene = crate::broken_world_bench::load_scene();
    let Some(wgpu_state) = crate::broken_world_bench::gpu_device() else {
        eprintln!("[raw_rounds][contention] no adapter; skipped");
        return;
    };
    let ppu = 0.15f64;
    let pr_w = scene.pr_w;
    let pr_h = scene.pr_h;
    let main_w = f64::from(pr_w) - f64::from(crate::broken_world_bench::PR_KW);
    let start_scroll = (scene.center_tick * ppu - main_w * 0.5).max(0.0);
    let panel_w = 1200usize;
    let panel_h = 160usize;
    let visible = vec![true; scene.model.tracks.len()];
    let track_colors = crate::broken_world_bench::track_colors(&scene.model);
    let note_sig = yinhe_core::note_geometry_signature(
        &scene.model.note_revisions,
        Some(&scene.model.region_revisions),
    );
    let vel_key = yinhe_wgpu::velocity_data_key(1, note_sig, yinhe_wgpu::hash_bools(&visible));
    let am_view = |scroll_x: f64| AutomationPanelView {
        base: TimelineViewBase {
            pixels_per_tick: ppu,
            scroll_x,
            scroll_y: 0.0,
            left_panel_width: crate::broken_world_bench::PR_KW,
            dirty: false,
            track_panel_row_height: 40.0,
            track_panel_scroll_y: 0.0,
            follow_target: None,
            follow_anim_start: 0.0,
            follow_anim_elapsed: 0.0,
        },
        panel_height: panel_h as f32,
        show_velocity: true,
        selected_target: yinhe_types::AutomationTarget::CC { controller: 7 },
        value_zoom: 1.0,
        ..Default::default()
    };
    let am_target = wgpu_state.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("am_contention_target"),
        size: wgpu::Extent3d {
            width: panel_w as u32,
            height: panel_h as u32,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu_state.target_format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let am_target_view = am_target.create_view(&Default::default());

    for mode in [
        "pr_only",
        "pr_am1_nodraw",
        "pr_am1_draw",
        "pr_am2_draw",
        "pr_am3_draw",
        "pr_am4_draw",
    ] {
        let am_count = match mode {
            "pr_only" => 0usize,
            "pr_am1_nodraw" | "pr_am1_draw" => 1,
            "pr_am2_draw" => 2,
            "pr_am3_draw" => 3,
            _ => 4,
        };
        let am_draw = mode.ends_with("_draw");
        let mut driver = super::BenchDriver::new_with_lod(
            &wgpu_state,
            (pr_w as u32, pr_h as u32),
            Arc::clone(&scene.model),
            None,
            false,
        );
        let uniforms0 = crate::broken_world_bench::make_pr_uniforms(
            &scene.model,
            start_scroll,
            ppu,
            pr_w,
            pr_h,
        );
        let load_started = Instant::now();
        let _ = driver.frame(&uniforms0, true);
        crate::broken_world_bench::wait_gpu(&wgpu_state.device);
        let (_, _, ok) = driver.settle_exact(&uniforms0, 600, true);
        let load_wall = load_started.elapsed().as_secs_f64() * 1000.0;
        assert!(ok, "PR 初始画面应收敛");

        let mut am_renderers: Vec<InstanceRenderer> = Vec::new();
        let mut am_stats = AutomationPrepStats::default();
        let am_first_started = Instant::now();
        for _ in 0..am_count {
            let mut renderer = InstanceRenderer::new(
                wgpu_state.device.clone(),
                wgpu_state.queue.clone(),
                wgpu_state.target_format,
            );
            let view = am_view(start_scroll);
            let lanes: Vec<&AutomationLane> = Vec::new();
            let _ = yinhe_wgpu::prepare_automation_with_stats_and_wake(
                &mut renderer,
                0,
                panel_w as u32,
                panel_h as u32,
                &view,
                &lanes,
                Some(scene.model.as_ref()),
                &visible,
                &HashSet::new(),
                &track_colors,
                1.0,
                3.0,
                false,
                yinhe_wgpu::ANCHOR_SCALE_DESKTOP,
                127.0,
                None,
                1,
                vel_key,
                AnchorSelection::None,
                None,
                &[],
                0,
                &mut am_stats,
                None,
            );
            if am_draw {
                let mut enc = wgpu_state
                    .device
                    .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
                renderer.draw(&mut enc, &am_target_view, panel_w as u32, panel_h as u32);
                wgpu_state.queue.submit([enc.finish()]);
            }
            am_renderers.push(renderer);
        }
        crate::broken_world_bench::wait_gpu(&wgpu_state.device);
        let am_first_ms = am_first_started.elapsed().as_secs_f64() * 1000.0;

        let frames = 24usize;
        let step_px = 28.0f64;
        let mut cpu_ms = Vec::new();
        let mut gpu_ms = Vec::new();
        let mut pr_ms = Vec::new();
        let mut am_prep_ms = Vec::new();
        let mut am_encode_ms = Vec::new();
        let mut exact_frames = 0usize;
        let mut pr_uploads = 0u64;
        let mut am_rebuilds = 0usize;
        let mut am_draws = 0usize;
        let mut am_upload_total = 0u64;
        let mut scroll_x = start_scroll;
        let state_before = driver.state.perf_snapshot();
        for _ in 0..frames {
            scroll_x += step_px;
            let uniforms = crate::broken_world_bench::make_pr_uniforms(
                &scene.model,
                scroll_x,
                ppu,
                pr_w,
                pr_h,
            );
            let frame_started = Instant::now();
            let pt = Instant::now();
            let sample = driver.frame(&uniforms, false);
            pr_ms.push(pt.elapsed().as_secs_f64() * 1000.0);
            if sample.exact {
                exact_frames += 1;
            }
            pr_uploads += sample.note_bytes + sample.copy_bytes;
            let mut prep_total = 0.0f64;
            let mut encode_total = 0.0f64;
            for renderer in am_renderers.iter_mut() {
                let view = am_view(scroll_x);
                let lanes: Vec<&AutomationLane> = Vec::new();
                let pt = Instant::now();
                let rebuilt = yinhe_wgpu::prepare_automation_with_stats_and_wake(
                    renderer,
                    0,
                    panel_w as u32,
                    panel_h as u32,
                    &view,
                    &lanes,
                    Some(scene.model.as_ref()),
                    &visible,
                    &HashSet::new(),
                    &track_colors,
                    1.0,
                    3.0,
                    false,
                    yinhe_wgpu::ANCHOR_SCALE_DESKTOP,
                    127.0,
                    None,
                    1,
                    vel_key,
                    AnchorSelection::None,
                    None,
                    &[],
                    0,
                    &mut am_stats,
                    None,
                );
                prep_total += pt.elapsed().as_secs_f64() * 1000.0;
                if rebuilt {
                    am_rebuilds += 1;
                }
                if let Some(st) = renderer.velocity_layer_upload_stats(0) {
                    am_upload_total += st.write_bytes;
                }
                // 面板视口每帧随 PR 滚动变化，等价于生产 panel.dirty=true；
                // 仅在内容确有变化时绘制，未变化面板不重绘（见下方 idle 阶段）。
                if am_draw {
                    let et = Instant::now();
                    let mut enc = wgpu_state
                        .device
                        .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
                    renderer.draw(&mut enc, &am_target_view, panel_w as u32, panel_h as u32);
                    wgpu_state.queue.submit([enc.finish()]);
                    encode_total += et.elapsed().as_secs_f64() * 1000.0;
                    am_draws += 1;
                }
            }
            am_prep_ms.push(prep_total);
            if am_draw {
                am_encode_ms.push(encode_total);
            }
            cpu_ms.push(frame_started.elapsed().as_secs_f64() * 1000.0);
            let gt = Instant::now();
            crate::broken_world_bench::wait_gpu(&wgpu_state.device);
            gpu_ms.push(gt.elapsed().as_secs_f64() * 1000.0);
        }
        let stop_u =
            crate::broken_world_bench::make_pr_uniforms(&scene.model, scroll_x, ppu, pr_w, pr_h);
        let settle_started = Instant::now();
        let (settle_frames, settle_ms, settle_ok) = driver.settle_exact(&stop_u, 600, true);
        let settle_wall = settle_started.elapsed().as_secs_f64() * 1000.0;

        // 静止阶段：视口/内容未变化，AM 面板 prepare 命中缓存不得重绘或重传。
        let idle_frames = 8usize;
        let mut idle_am_rebuilds = 0usize;
        let mut idle_am_draws = 0usize;
        let mut idle_gpu_wait_ms = Vec::new();
        let mut idle_cpu_ms = Vec::new();
        let idle_state_before = driver.state.perf_snapshot();
        for _ in 0..idle_frames {
            let t = Instant::now();
            let _ = driver.frame(&stop_u, false);
            for renderer in am_renderers.iter_mut() {
                let view = am_view(scroll_x);
                let lanes: Vec<&AutomationLane> = Vec::new();
                let rebuilt = yinhe_wgpu::prepare_automation_with_stats_and_wake(
                    renderer,
                    0,
                    panel_w as u32,
                    panel_h as u32,
                    &view,
                    &lanes,
                    Some(scene.model.as_ref()),
                    &visible,
                    &HashSet::new(),
                    &track_colors,
                    1.0,
                    3.0,
                    false,
                    yinhe_wgpu::ANCHOR_SCALE_DESKTOP,
                    127.0,
                    None,
                    1,
                    vel_key,
                    AnchorSelection::None,
                    None,
                    &[],
                    0,
                    &mut am_stats,
                    None,
                );
                if rebuilt {
                    idle_am_rebuilds += 1;
                }
                // 生产 RenderContext::paint: content_changed = panel.dirty || gpu_dirty。
                // 静止时两者均为 false → 不调用 draw。
                if rebuilt {
                    idle_am_draws += 1;
                }
            }
            idle_cpu_ms.push(t.elapsed().as_secs_f64() * 1000.0);
            let gt = Instant::now();
            crate::broken_world_bench::wait_gpu(&wgpu_state.device);
            idle_gpu_wait_ms.push(gt.elapsed().as_secs_f64() * 1000.0);
        }
        let idle_perf = driver.state.perf_snapshot();
        let state_after = driver.state.perf_snapshot();
        let max_of = |v: &[f64]| v.iter().copied().fold(0.0, f64::max);
        let am_instances = am_renderers
            .first()
            .map_or(0, |r| r.velocity_markers().len());
        let am_bytes_total = am_instances as u64
            * std::mem::size_of::<yinhe_wgpu::VelocityBarInstance>() as u64
            * am_renderers.len() as u64;
        eprintln!(
            "[raw_rounds][contention] mode={mode} am_panels={am_count} am_draw={am_draw} load_wall_ms={load_wall:.2} am_first_ms={am_first_ms:.3} frames={frames} cpu_med_ms={:.3} cpu_p95_ms={:.3} cpu_p99_ms={:.3} cpu_max_ms={:.3} pr_med_ms={:.3} am_prep_med_ms={:.3} am_prep_max_ms={:.3} am_encode_med_ms={:.3} am_encode_max_ms={:.3} gpu_wait_med_ms={:.3} gpu_wait_p95_ms={:.3} gpu_wait_p99_ms={:.3} gpu_wait_max_ms={:.3} exact_frames={exact_frames} settles={settle_frames} settle_ms={settle_ms:.3} settle_wall_ms={settle_wall:.3} settle_ok={settle_ok} tex_updates={} pr_upload_bytes={pr_uploads} am_instances={am_instances} am_layer_bytes={am_bytes_total} am_rebuilds={am_rebuilds} am_draws={am_draws} am_upload_bytes={am_upload_total} idle_frames={idle_frames} idle_cpu_med_ms={:.3} idle_gpu_wait_max_ms={:.3} idle_am_rebuilds={idle_am_rebuilds} idle_am_draws={idle_am_draws} idle_tex_updates={}",
            p50(cpu_ms.clone()),
            percentile(cpu_ms.clone(), 0.95),
            percentile(cpu_ms.clone(), 0.99),
            max_of(&cpu_ms),
            p50(pr_ms.clone()),
            p50(am_prep_ms.clone()),
            max_of(&am_prep_ms),
            p50(am_encode_ms.clone()),
            max_of(&am_encode_ms),
            p50(gpu_ms.clone()),
            percentile(gpu_ms.clone(), 0.95),
            percentile(gpu_ms.clone(), 0.99),
            max_of(&gpu_ms),
            state_after
                .texture_updates
                .saturating_sub(state_before.texture_updates),
            p50(idle_cpu_ms),
            max_of(&idle_gpu_wait_ms),
            idle_perf
                .texture_updates
                .saturating_sub(idle_state_before.texture_updates),
        );
    }
}

#[test]
#[ignore = "Broken World 44M：AM Raw 连续跨屏/反向/快速缩放/双面板跨屏边界基准（release）"]
fn am_raw_boundary_bench() {
    let scene = crate::broken_world_bench::load_scene();
    let Some(wgpu_state) = crate::broken_world_bench::gpu_device() else {
        eprintln!("[raw_rounds][am_boundary] no adapter; skipped");
        return;
    };
    let model = Arc::clone(&scene.model);
    let ppu = 0.15f64;
    let panel_w = 1200usize;
    let panel_h = 160usize;
    let content_w = panel_w as f64 - f64::from(crate::broken_world_bench::PR_KW);
    let start_scroll = (scene.center_tick * ppu - content_w * 0.5).max(0.0);
    let visible = vec![true; model.tracks.len()];
    let track_colors = crate::broken_world_bench::track_colors(&model);
    let note_sig =
        yinhe_core::note_geometry_signature(&model.note_revisions, Some(&model.region_revisions));
    let vel_key = yinhe_wgpu::velocity_data_key(1, note_sig, yinhe_wgpu::hash_bools(&visible));
    let make_view = |ppu: f64, scroll_x: f64| AutomationPanelView {
        base: TimelineViewBase {
            pixels_per_tick: ppu,
            scroll_x,
            scroll_y: 0.0,
            left_panel_width: crate::broken_world_bench::PR_KW,
            dirty: false,
            track_panel_row_height: 40.0,
            track_panel_scroll_y: 0.0,
            follow_target: None,
            follow_anim_start: 0.0,
            follow_anim_elapsed: 0.0,
        },
        panel_height: panel_h as f32,
        show_velocity: true,
        selected_target: yinhe_types::AutomationTarget::CC { controller: 7 },
        value_zoom: 1.0,
        ..Default::default()
    };
    let new_renderer = || {
        InstanceRenderer::new(
            wgpu_state.device.clone(),
            wgpu_state.queue.clone(),
            wgpu_state.target_format,
        )
    };
    let mut stats = AutomationPrepStats::default();
    let run_prepared = |renderer: &mut InstanceRenderer,
                        view: &AutomationPanelView,
                        stats: &mut AutomationPrepStats|
     -> (bool, f64, u64, bool) {
        let t = Instant::now();
        let rebuilt = yinhe_wgpu::prepare_automation_with_stats_and_wake(
            renderer,
            0,
            panel_w as u32,
            panel_h as u32,
            view,
            &[],
            Some(model.as_ref()),
            &visible,
            &std::collections::HashSet::new(),
            &track_colors,
            1.0,
            3.0,
            false,
            yinhe_wgpu::ANCHOR_SCALE_DESKTOP,
            127.0,
            None,
            1,
            vel_key,
            AnchorSelection::None,
            None,
            &[],
            0,
            stats,
            None,
        );
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        let bytes = renderer
            .velocity_layer_upload_stats(0)
            .map_or(0, |s| s.write_bytes);
        let (lo, hi) = view.base.visible_tick_range(panel_w as f32);
        let lo_u = lo.max(0.0).floor().min(f64::from(u32::MAX)) as u32;
        let hi_u = (hi.max(0.0).ceil().min(f64::from(u32::MAX)) as u32).max(lo_u.saturating_add(1));
        let current = renderer.velocity_layer_is_current(
            vel_key,
            &std::collections::HashSet::new(),
            (lo_u, hi_u),
        );
        (rebuilt, ms, bytes, current)
    };

    let mut run_phase = |label: &str,
                         panels: usize,
                         frames: usize,
                         frame_view: &mut dyn FnMut(usize) -> AutomationPanelView,
                         renderers: &mut Vec<InstanceRenderer>| {
        let mut ms_all = Vec::new();
        let mut rebuild_ms = Vec::new();
        let mut rebuilds = 0usize;
        let mut dual_rebuild_frames = 0usize;
        let mut first_ms = 0.0f64;
        let mut upload_bytes = 0u64;
        let mut not_current_frames = 0usize;
        let mut max_instances = 0usize;
        for frame in 0..frames {
            let view = frame_view(frame);
            let t = Instant::now();
            let mut rebuilt_n = 0usize;
            let mut bytes = 0u64;
            for (i, renderer) in renderers.iter_mut().enumerate() {
                let (rebuilt, _, b, current) = run_prepared(renderer, &view, &mut stats);
                if !current {
                    not_current_frames += 1;
                }
                if rebuilt {
                    rebuilt_n += 1;
                }
                if i == 0 {
                    bytes += b;
                }
            }
            let ms = t.elapsed().as_secs_f64() * 1000.0;
            if frame == 0 {
                first_ms = ms;
            }
            ms_all.push(ms);
            upload_bytes += bytes;
            if rebuilt_n > 0 {
                rebuilds += rebuilt_n;
                rebuild_ms.push(ms);
            }
            if rebuilt_n == panels && panels > 1 {
                dual_rebuild_frames += 1;
            }
            max_instances = renderers[0].velocity_markers().len();
        }
        eprintln!(
            "[raw_rounds][am_boundary] phase={label} panels={panels} frames={frames} ppu={:.4} first_ms={first_ms:.3} p50_ms={:.3} p95_ms={:.3} p99_ms={:.3} max_ms={:.3} rebuild_count={rebuilds} rebuild_med_ms={:.3} rebuild_max_ms={:.3} dual_rebuild_frames={dual_rebuild_frames} bytes={upload_bytes} instances={max_instances} not_current_frames={not_current_frames}",
            frame_view(0).base.pixels_per_tick,
            p50(ms_all.clone()),
            percentile(ms_all.clone(), 0.95),
            percentile(ms_all.clone(), 0.99),
            ms_all.iter().copied().fold(0.0, f64::max),
            p50(rebuild_ms.clone()),
            rebuild_ms.iter().copied().fold(0.0, f64::max),
        );
    };

    let span_px = content_w;
    // 1) 单面板正向连续滚动跨 4+ 个屏幕。
    let renderer = new_renderer();
    let start = start_scroll;
    let forward_step = span_px * 4.0 / 120.0; // 120 帧约跨 4 屏
    run_phase(
        "forward_single",
        1,
        120,
        &mut |frame| make_view(ppu, start + forward_step * frame as f64),
        &mut vec![renderer],
    );
    // 2) 单面板反向滚动跨回 4 屏。
    let renderer = new_renderer();
    let far = start + forward_step * 120.0;
    run_phase(
        "reverse_single",
        1,
        120,
        &mut |frame| make_view(ppu, far - forward_step * frame as f64),
        &mut vec![renderer],
    );
    // 3a) 单面板快速缩小：以画面中心为锚点，0.30→0.128 共 60 帧连续缩小，
    // 可见跨度扩大到约 2.3 倍并多次超出已建窗口。
    let center_tick = (start + content_w * 0.5) / ppu;
    let zoom_out_factor = (0.128f64 / 0.30f64).powf(1.0 / 59.0);
    let renderer = new_renderer();
    run_phase(
        "fast_zoom_out_single",
        1,
        60,
        &mut |frame| {
            let z = 0.30 * zoom_out_factor.powi(frame as i32);
            let sx = (center_tick * z - content_w * 0.5).max(0.0);
            make_view(z, sx)
        },
        &mut vec![renderer],
    );
    // 3b) 单面板快速缩放：每帧在 0.14~0.35 之间交替；若旧窗口仍覆盖新视口则
    // 只换 uniforms 复用实例（不重建）。
    let anchor_scroll = start;
    let renderer = new_renderer();
    run_phase(
        "fast_zoom_alternating_single",
        1,
        40,
        &mut |frame| {
            let z = if frame % 2 == 0 { 0.14 } else { 0.35 };
            // 以画面中心 tick 为锚点缩放
            let sx = (center_tick * z - content_w * 0.5).max(0.0);
            let _ = anchor_scroll;
            make_view(z, sx)
        },
        &mut vec![renderer],
    );
    // 4) 双力度面板同帧跨屏正向 4 屏。
    let r1 = new_renderer();
    let r2 = new_renderer();
    run_phase(
        "dual_forward",
        2,
        120,
        &mut |frame| make_view(ppu, start + forward_step * frame as f64),
        &mut vec![r1, r2],
    );
}

#[test]
#[ignore = "Broken World 44M：AR 强制 Raw（无摘要）局部与全曲构建/上传基准（release）"]
fn ar_forced_raw_bench() {
    use std::collections::HashSet;
    use yinhe_types::{ArrangementView, HiddenNotes};
    let scene = crate::broken_world_bench::load_scene();
    let Some(wgpu_state) = crate::broken_world_bench::gpu_device() else {
        eprintln!("[raw_rounds][ar_raw] no adapter; skipped");
        return;
    };
    let model = Arc::clone(&scene.model);
    let w = scene.pr_w;
    let h = scene.ar_h;
    let lh = 24.0f32;
    let left = 200.0f32;
    let visible = vec![true; model.tracks.len()];
    let colors = crate::broken_world_bench::track_colors(&model);
    let keys: Vec<u8> = (0..=255u8).collect();
    let hidden = HiddenNotes::default();
    let ppu_full = ((f64::from(w) - f64::from(left)) / (model.tick_length as f64).max(1.0))
        .min(scene.ppu * 0.8)
        .max(0.00001);
    for (label, ppu, scroll_x) in [
        (
            "local",
            scene.ppu,
            (scene.center_tick * scene.ppu - (f64::from(w) - f64::from(left)) * 0.5).max(0.0),
        ),
        ("full", ppu_full, 0.0),
    ] {
        let view = ArrangementView::with_base(TimelineViewBase {
            pixels_per_tick: ppu,
            scroll_x,
            scroll_y: ((29.0 - 3.0) * lh as f64).max(0.0),
            left_panel_width: left,
            dirty: false,
            track_panel_row_height: lh,
            track_panel_scroll_y: 0.0,
            follow_target: None,
            follow_anim_start: 0.0,
            follow_anim_elapsed: 0.0,
        });
        let (win_lo, win_hi) = yinhe_wgpu::plan_arr_window(&view, w);
        let track_range = view.visible_track_range(h, model.tracks.len());
        let merge_gap = (1.0 / ppu as f32).ceil() as u32;
        let t = Instant::now();
        let rows = yinhe_wgpu::build_arr_notes_culled_in_window_for_keys(
            &keys,
            &*model,
            win_lo,
            win_hi,
            track_range,
            &visible,
            &hidden,
            None,
            merge_gap,
        );
        let build_ms = t.elapsed().as_secs_f64() * 1000.0;
        let mut notes = Vec::new();
        for (_, mut row) in rows {
            notes.append(&mut row);
        }
        let instances = notes.len();
        let bytes = instances as u64 * std::mem::size_of::<yinhe_wgpu::NoteInstance>() as u64;
        let mut renderer = InstanceRenderer::new(
            wgpu_state.device.clone(),
            wgpu_state.queue.clone(),
            wgpu_state.target_format,
        );
        renderer.upload_track_colors(&colors);
        renderer.upload_track_mask(&visible);
        renderer.upload_track_selected(&HashSet::new());
        let ut = Instant::now();
        let ok = renderer.upload_owned_notes(0, 0xABCD_0000 + label.len() as u64, notes);
        let upload_ms = ut.elapsed().as_secs_f64() * 1000.0;
        let wt = Instant::now();
        crate::broken_world_bench::wait_gpu(&wgpu_state.device);
        let gpu_wait_ms = wt.elapsed().as_secs_f64() * 1000.0;
        let write_bytes = renderer
            .note_layer_upload_stats(0)
            .map_or(0, |s| s.write_bytes);
        eprintln!(
            "[raw_rounds][ar_raw] phase={label} ppu={ppu:.6} win=({win_lo:.0},{win_hi:.0}) merge_gap={merge_gap} build_ms={build_ms:.2} instances={instances} bytes={bytes} upload_ok={ok} upload_ms={upload_ms:.3} gpu_wait_ms={gpu_wait_ms:.3} write_bytes={write_bytes}",
        );
    }
}
