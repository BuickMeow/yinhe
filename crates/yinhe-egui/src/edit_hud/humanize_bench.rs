//! HUD 类人化任务专项基准（ignored，release 运行）。
//!
//! 直接覆盖 HumanizeTask 启动、连续调参、重随机、原始对比/窗口 ghost、
//! 试听请求构造、应用与取消，输出各选区规模的延迟、工作量与 RSS。
//! 运行示例：
//! `HUD_BENCH_NOTES=100000 cargo test --release -p yinhe-egui --bin yinhe-egui hud_humanize_bench -- --ignored --nocapture`

use std::process::Command;
use std::sync::Arc;
use std::time::Instant;

use yinhe_core::{NoteEvent, ProjectMeta, TrackData, YinModel};
use yinhe_editor_core::document::Document;
use yinhe_editor_core::edit_state::SelRectState;

use super::*;

const BENCH_TRACKS: usize = 16;
const BENCH_KEY_LO: u8 = 48;
const BENCH_KEY_HI: u8 = 71;
const BENCH_NOTE_LEN: u32 = 120;

fn env_u64(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

fn current_rss_mb() -> f64 {
    let Ok(output) = Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
    else {
        return 0.0;
    };
    String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse::<f64>()
        .map(|kb| kb / 1024.0)
        .unwrap_or(0.0)
}

fn time_ms<T>(f: impl FnOnce() -> T) -> (T, f64) {
    let start = Instant::now();
    let value = f();
    (value, start.elapsed().as_secs_f64() * 1000.0)
}

fn latency_stats(mut samples: Vec<f64>) -> (f64, f64, f64) {
    samples.sort_by(|a, b| a.total_cmp(b));
    let n = samples.len().max(1);
    let median = samples[(n - 1) / 2];
    let p95 = samples[((n as f64 * 0.95).ceil() as usize)
        .saturating_sub(1)
        .min(n - 1)];
    let max = *samples.last().unwrap_or(&0.0);
    (median, p95, max)
}

fn build_doc_and_selection(notes: u64) -> (Document, yinhe_core::Selection) {
    let tracks = BENCH_TRACKS;
    let per_track = notes / tracks as u64;
    let remainder = notes % tracks as u64;
    let keys = usize::from(BENCH_KEY_HI - BENCH_KEY_LO + 1);
    let mut per_track_notes: Vec<Vec<NoteEvent>> = Vec::with_capacity(tracks);
    for track in 0..tracks {
        let count = per_track + u64::from((track as u64) < remainder);
        let mut list = Vec::with_capacity(count as usize);
        let track_offset = ((track as u32) * 3) % 48;
        for j in 0..count {
            let key = BENCH_KEY_LO + (j as usize % keys) as u8;
            let round = j / keys as u64;
            let start = (round as u32)
                .saturating_mul(120)
                .saturating_add(track_offset);
            list.push(NoteEvent {
                id: 0,
                start_tick: start,
                end_tick: start.saturating_add(BENCH_NOTE_LEN),
                key,
                velocity: 40 + (j % 80) as u8,
            });
        }
        per_track_notes.push(list);
    }
    let model = YinModel {
        tracks: (0..tracks)
            .map(|i| Arc::new(TrackData::new((i & 0x0F) as u8, 0)))
            .collect(),
        meta: ProjectMeta {
            ppq: 480,
            ..ProjectMeta::default()
        },
        ..Default::default()
    };
    let mut model = model;
    model.load_track_notes(per_track_notes);
    model.rebuild();

    let mut doc = Document::empty();
    doc.data.model = Arc::new(model);
    doc.edit.track_visible = vec![true; tracks];
    doc.edit.track_pianoroll_visible = vec![true; tracks];
    doc.edit.track_locked = vec![false; tracks];
    doc.edit.track_selected = [0u16].into_iter().collect();
    doc.mark_saved();

    let mut ids = Vec::with_capacity(notes as usize);
    let mut max_end = 0u32;
    for key in BENCH_KEY_LO..=BENCH_KEY_HI {
        for note in doc.data.model.notes[key as usize].range(0, u32::MAX) {
            ids.push(note.id);
            max_end = max_end.max(note.end_tick);
        }
    }
    let mut selection = yinhe_core::Selection::default();
    selection.add_rect_track(
        0,
        max_end.saturating_add(1),
        BENCH_KEY_LO,
        BENCH_KEY_HI,
        0,
        (tracks - 1) as u16,
    );
    selection.set_members(ids);
    (doc, selection)
}

fn bench_view(scroll_x: f64, pixels_per_tick: f64) -> yinhe_types::PianoRollView {
    yinhe_types::PianoRollView {
        base: yinhe_types::TimelineViewBase {
            pixels_per_tick,
            scroll_x,
            scroll_y: 560.0,
            left_panel_width: 0.0,
            dirty: false,
            track_panel_row_height: 40.0,
            track_panel_scroll_y: 0.0,
            follow_target: None,
            follow_anim_start: 0.0,
            follow_anim_elapsed: 0.0,
        },
        key_height: 10.0,
        viewport_h: 600.0,
        main_size: 1200.0,
        orientation: yinhe_types::Orientation::Horizontal,
        layout: yinhe_types::PitchLayout::default(),
        scope_ticks: None,
        scope_viewport_w: 0.0,
        square_lock_ticks: None,
    }
}

#[test]
#[ignore = "HUD 类人化专项 release 基准，按 HUD_BENCH_NOTES 运行"]
fn hud_humanize_bench() {
    let notes = env_u64("HUD_BENCH_NOTES", 100_000);
    let rounds = env_u64("HUD_BENCH_ROUNDS", 7).max(1) as usize;
    let (mut doc, selection) = build_doc_and_selection(notes);
    let rss_setup = current_rss_mb();

    // 1) 任务启动（冻结目标快照、隐藏表与初次预览）。
    let (mut task, start_ms) = time_ms(|| {
        HumanizeTask::start(
            &doc,
            egui::ViewportId::ROOT,
            selection,
            SelRectState::default(),
        )
        .expect("bench task")
    });
    let targets = task.target_count();
    let has_changes = task.has_changes;
    let start_probes = task.probe_counts();
    task.reset_probe_counts();
    let rss_start = current_rss_mb();

    let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1200.0, 600.0));
    let max_end = task
        .originals
        .iter()
        .map(|(n, _)| n.end_tick)
        .max()
        .unwrap_or(0) as f64;
    let mid_view = bench_view(max_end * 0.2 * 0.5, 0.2);

    // 2) 连续拖动参数：每帧改一个值并刷新预览（纯刷新 + 含视口 ghost 的整帧）。
    let mut refresh_samples = Vec::with_capacity(rounds);
    let mut frame_samples = Vec::with_capacity(rounds);
    let mut frame_ghost_v = 0usize;
    for i in 0..rounds {
        task.velocity = (1 + ((i * 7) % 60)) as u8;
        let (_, refresh_ms) = time_ms(|| task.refresh_preview());
        refresh_samples.push(refresh_ms);
        let (_, frame_ms) = time_ms(|| {
            task.velocity = (1 + ((i * 7 + 1) % 60)) as u8;
            task.refresh_preview();
            let overlay = crate::piano_view::TaskPreviewOverlay::humanize(&task);
            let ghosts = overlay.visible_ghosts(&mid_view, rect);
            frame_ghost_v = ghosts.len();
            std::hint::black_box(ghosts);
        });
        frame_samples.push(frame_ms);
    }
    let (refresh_med, refresh_p95, refresh_max) = latency_stats(refresh_samples);
    let (frame_med, frame_p95, frame_max) = latency_stats(frame_samples);
    let drag_probes = task.probe_counts();
    task.reset_probe_counts();
    let drag_med = frame_med;
    let drag_p95 = frame_p95;
    let drag_max = frame_max;
    let rss_drag = current_rss_mb();

    // 3) 显式重新随机。
    let mut reroll_samples = Vec::with_capacity(rounds);
    for _ in 0..rounds {
        task.reroll_seed();
        let (_, ms) = time_ms(|| task.refresh_preview());
        reroll_samples.push(ms);
    }
    let (reroll_med, reroll_p95, reroll_max) = latency_stats(reroll_samples);

    // 4) 原始对比状态切换 + 视口窗口 ghost 查询（滚动/缩放等价路径）。
    let (_, compare_toggle_ms) = time_ms(|| {
        task.original_compare = true;
        let shown = task.shows_preview();
        std::hint::black_box(shown);
        task.original_compare = false;
        std::hint::black_box(task.shows_preview());
    });
    let overlay = crate::piano_view::TaskPreviewOverlay::humanize(&task);
    let mut window_samples = Vec::with_capacity(rounds);
    let mut window_v = 0usize;
    let mut window_v_max = 0usize;
    for i in 0..rounds {
        let fraction = if rounds <= 1 {
            0.0
        } else {
            i as f64 / (rounds - 1) as f64
        };
        let view = bench_view(max_end * 0.2 * fraction, 0.2);
        let (ghosts, ms) = time_ms(|| overlay.visible_ghosts(&view, rect));
        window_v = ghosts.len();
        window_v_max = window_v_max.max(window_v);
        window_samples.push(ms);
    }
    let (window_med, window_p95, window_max) = latency_stats(window_samples);
    let window_probes = task.probe_counts();
    task.reset_probe_counts();

    // 5) 试听请求构造：视口窗口（生产路径）与无窗口全量 fallback 对照。
    let _ = overlay.visible_ghosts(&mid_view, rect);
    task.reset_probe_counts();
    let (preview_reqs, audition_preview_ms) = time_ms(|| task.audition_requests(false));
    let (original_reqs, audition_original_ms) = time_ms(|| task.audition_requests(true));
    let audition_preview_count = preview_reqs.len();
    let audition_original_count = original_reqs.len();
    let audition_probes = task.probe_counts();
    drop(preview_reqs);
    drop(original_reqs);
    task.clear_visible_window();
    task.reset_probe_counts();
    let (full_preview_reqs, audition_full_preview_ms) = time_ms(|| task.audition_requests(false));
    let (full_original_reqs, audition_full_original_ms) = time_ms(|| task.audition_requests(true));
    let audition_full_preview_count = full_preview_reqs.len();
    let audition_full_original_count = full_original_reqs.len();
    drop(full_preview_reqs);
    drop(full_original_reqs);

    // 6) 应用一次（捕获快照、锁定选区执行、入历史与终态刷新）。
    let (applied, apply_ms) = time_ms(|| {
        let before = doc.capture_snapshot();
        let action =
            doc.with_selection_override(task.selection().clone(), task.sel_rect().clone(), |doc| {
                doc.humanize_selected_with_seed(task.params(), task.seed)
            });
        if let Some(action) = action {
            doc.push_undo(action, "hud-humanize-bench", before);
            doc.finish_history_change();
            true
        } else {
            false
        }
    });
    let rss_apply = current_rss_mb();

    // 7) 取消/释放任务状态。
    let (_, drop_ms) = time_ms(|| drop(task));
    let rss_after_drop = current_rss_mb();

    eprintln!(
        "[hud_humanize_bench] notes={notes} rounds={rounds} targets={targets} has_changes={has_changes} applied={applied} \
start_ms={start_ms:.3} refresh_med_ms={refresh_med:.3} refresh_p95_ms={refresh_p95:.3} refresh_max_ms={refresh_max:.3} \
drag_med_ms={drag_med:.3} drag_p95_ms={drag_p95:.3} drag_max_ms={drag_max:.3} frame_ghost_v={frame_ghost_v} \
reroll_med_ms={reroll_med:.3} reroll_p95_ms={reroll_p95:.3} reroll_max_ms={reroll_max:.3} \
compare_toggle_ms={compare_toggle_ms:.4} window_med_ms={window_med:.3} window_p95_ms={window_p95:.3} window_max_ms={window_max:.3} window_v={window_v} window_v_max={window_v_max} \
audition_preview_ms={audition_preview_ms:.3} audition_preview_events={audition_preview_count} audition_original_ms={audition_original_ms:.3} audition_original_events={audition_original_count} audition_probes={audition_probes:?} \
audition_full_preview_ms={audition_full_preview_ms:.3} audition_full_preview_events={audition_full_preview_count} audition_full_original_ms={audition_full_original_ms:.3} audition_full_original_events={audition_full_original_count} \
apply_ms={apply_ms:.3} drop_ms={drop_ms:.3} start_probes={start_probes:?} drag_probes={drag_probes:?} window_probes={window_probes:?} rss_setup_mb={rss_setup:.1} rss_start_mb={rss_start:.1} rss_drag_mb={rss_drag:.1} rss_apply_mb={rss_apply:.1} rss_drop_mb={rss_after_drop:.1}",
    );
}
