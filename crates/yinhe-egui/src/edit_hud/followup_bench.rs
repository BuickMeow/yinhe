//! 第二轮 HUD 精确任务与收起动画专项基准（ignored，release 运行）。
//!
//! 覆盖合成大选区下四类任务的启动、连续调参、视口窗口预览、应用、撤销/重做、
//! 峰值 RSS，以及 HUD 收起动画连续反向的帧耗时。
//! 运行示例：
//! `HUD_BENCH_NOTES=100000 cargo test --release -p yinhe-egui --bin yinhe-egui hud_followup_bench -- --ignored --nocapture`

use std::process::Command;
use std::sync::Arc;
use std::time::Instant;

use eframe::egui;
use yinhe_core::{NoteEvent, ProjectMeta, TrackData, YinModel};
use yinhe_editor_core::SplitMode;
use yinhe_editor_core::document::Document;
use yinhe_editor_core::edit_state::SelRectState;
use yinhe_editor_core::quantize::QuantizePreset;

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

fn stats(mut v: Vec<f64>) -> (f64, f64, f64) {
    v.sort_by(|a, b| a.total_cmp(b));
    let n = v.len().max(1);
    let med = v[(n - 1) / 2];
    let p95 = v[((n as f64 * 0.95).ceil() as usize)
        .saturating_sub(1)
        .min(n - 1)];
    let max = *v.last().unwrap_or(&0.0);
    (med, p95, max)
}

fn build_doc_and_selection(notes: u64) -> (Document, yinhe_core::Selection, SelRectState) {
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
                .saturating_mul(BENCH_NOTE_LEN)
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
    doc.edit.track_selected.clear();
    doc.edit.quantize_pianoroll = QuantizePreset::Absolute(120);
    doc.edit.allow_overlapping_notes = true;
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
    doc.edit.selected = selection.clone();
    doc.edit.sel_rect = {
        let mut r = SelRectState::default();
        r.push_rect(
            (
                0.0,
                f64::from(max_end.saturating_add(1)),
                BENCH_KEY_LO,
                BENCH_KEY_HI,
            ),
            false,
        );
        r
    };
    let mut sel_rect = SelRectState::default();
    sel_rect.push_rect(
        (
            0.0,
            f64::from(max_end.saturating_add(1)),
            BENCH_KEY_LO,
            BENCH_KEY_HI,
        ),
        false,
    );
    (doc, selection, sel_rect)
}

fn bench_window(round: usize, rounds: usize, max_end: u32) -> (u8, u8, u32, u32) {
    let span = 1200u32;
    let max_start = max_end.saturating_sub(span);
    let start = if rounds <= 1 {
        0
    } else {
        (u64::from(max_start) * round as u64 / (rounds - 1) as u64) as u32
    };
    (
        BENCH_KEY_LO,
        BENCH_KEY_HI,
        start,
        start.saturating_add(span),
    )
}

struct TaskMetrics {
    start_ms: f64,
    tune_med: f64,
    tune_p95: f64,
    tune_max: f64,
    window_med: f64,
    window_p95: f64,
    window_max: f64,
    peak_ghost_v: usize,
    apply_ms: f64,
    undo_ms: f64,
    redo_ms: f64,
    applied: bool,
    rss_mb: f64,
}

fn measure_task(
    label: &str,
    notes: u64,
    rounds: usize,
    make: impl FnOnce(&Document, &yinhe_core::Selection, &SelRectState) -> Option<PrecisionTask>,
    tune: impl Fn(&mut PrecisionTask, usize, &Document),
) -> TaskMetrics {
    let (mut doc, selection, sel_rect) = build_doc_and_selection(notes);
    let max_end = doc.data.model.tick_length.max(1).min(u64::from(u32::MAX)) as u32;
    let max_window_end = if label == "riff" {
        max_end.saturating_mul(2)
    } else {
        max_end
    };
    let (mut task, start_ms) = time_ms(|| {
        #[cfg(feature = "tracy")]
        let _span = tracy_client::span!("HUD::TaskStart");
        make(&doc, &selection, &sel_rect).expect("task start")
    });
    let mut tune_samples = Vec::with_capacity(rounds);
    let mut window_samples = Vec::with_capacity(rounds);
    let mut peak_ghost_v = 0usize;
    for i in 0..rounds {
        let (_, ms) = time_ms(|| {
            #[cfg(feature = "tracy")]
            let _span = tracy_client::span!("HUD::TaskTune");
            tune(&mut task, i, &doc);
        });
        tune_samples.push(ms);
        let (klo, khi, tlo, thi) = bench_window(i, rounds, max_window_end);
        let (ghosts, ms) = time_ms(|| {
            #[cfg(feature = "tracy")]
            let _span = tracy_client::span!("HUD::TaskWindowGhost");
            task.ghost_notes_in_window(klo, khi, tlo, thi, Some(&doc.data.model))
        });
        peak_ghost_v = peak_ghost_v.max(ghosts.len());
        std::hint::black_box(ghosts);
        window_samples.push(ms);
    }
    let (tune_med, tune_p95, tune_max) = stats(tune_samples);
    let (window_med, window_p95, window_max) = stats(window_samples);
    let rss_mb = current_rss_mb();

    let (applied, apply_ms) = time_ms(|| {
        #[cfg(feature = "tracy")]
        let _span = tracy_client::span!("HUD::TaskApply");
        let before = doc.capture_snapshot();
        let action = doc.with_selection_override(
            task.base().selection.clone(),
            task.base().sel_rect.clone(),
            |doc| task.apply_with_current_selection(doc),
        );
        if let Some(action) = action {
            doc.push_undo(action, label, before);
            doc.finish_history_change();
            true
        } else {
            false
        }
    });
    let (_, undo_ms) = time_ms(|| {
        #[cfg(feature = "tracy")]
        let _span = tracy_client::span!("HUD::TaskUndo");
        if applied {
            std::hint::black_box(doc.undo());
            doc.finish_history_change();
        }
    });
    let (_, redo_ms) = time_ms(|| {
        #[cfg(feature = "tracy")]
        let _span = tracy_client::span!("HUD::TaskRedo");
        if applied {
            std::hint::black_box(doc.redo());
            doc.finish_history_change();
        }
    });
    let rss_mb = rss_mb.max(current_rss_mb());
    eprintln!(
        "[hud_followup_bench][{label}] start_ms={start_ms:.2} tune_med_ms={tune_med:.2} tune_p95_ms={tune_p95:.2} tune_max_ms={tune_max:.2} window_med_ms={window_med:.2} window_p95_ms={window_p95:.2} window_max_ms={window_max:.2} peak_ghost_v={peak_ghost_v} applied={applied} apply_ms={apply_ms:.2} undo_ms={undo_ms:.2} redo_ms={redo_ms:.2} rss_mb={rss_mb:.1}"
    );
    TaskMetrics {
        start_ms,
        tune_med,
        tune_p95,
        tune_max,
        window_med,
        window_p95,
        window_max,
        peak_ghost_v,
        apply_ms,
        undo_ms,
        redo_ms,
        applied,
        rss_mb,
    }
}

#[test]
#[ignore = "第二轮 HUD 精确任务与动画专项 release 基准，按 HUD_BENCH_NOTES 运行"]
fn hud_followup_bench() {
    #[cfg(feature = "tracy")]
    let _tracy = tracy_client::Client::start();
    #[cfg(feature = "tracy")]
    std::thread::sleep(std::time::Duration::from_millis(500));
    let notes = env_u64("HUD_BENCH_NOTES", 100_000);
    let rounds = env_u64("HUD_BENCH_ROUNDS", 7).max(1) as usize;
    let rss_setup = current_rss_mb();
    eprintln!(
        "[hud_followup_bench] notes={notes} tracks={BENCH_TRACKS} rounds={rounds} rss_setup_mb={rss_setup:.1}"
    );

    let riff = measure_task(
        "riff",
        notes,
        rounds,
        |doc, selection, sel_rect| {
            RiffTask::start(doc, egui::ViewportId::ROOT, selection, sel_rect.clone())
                .map(PrecisionTask::Riff)
        },
        |task, i, _doc| {
            if let PrecisionTask::Riff(t) = task {
                let period = t.period_ticks();
                t.extent_ticks = period * (1 + (i % 3) as i64);
                t.extent_keys = if i % 2 == 0 { 0 } else { 4 };
                t.preview_dirty = true;
                t.refresh(_doc);
            }
        },
    );

    let warp = measure_task(
        "warp",
        notes,
        rounds,
        |doc, selection, sel_rect| {
            WarpTask::start(doc, egui::ViewportId::ROOT, selection, sel_rect.clone())
                .map(PrecisionTask::Warp)
        },
        |task, i, _doc| {
            if let PrecisionTask::Warp(t) = task {
                t.bend = if i % 2 == 0 { 8.0 } else { -8.0 };
                t.preview_dirty = true;
                t.refresh();
            }
        },
    );

    let quantize = measure_task(
        "quantize",
        notes,
        rounds,
        |doc, selection, sel_rect| {
            QuantizeTask::start(doc, egui::ViewportId::ROOT, selection, sel_rect.clone())
                .map(PrecisionTask::Quantize)
        },
        |task, i, _doc| {
            if let PrecisionTask::Quantize(t) = task {
                t.quantize_length = i % 2 == 0;
                t.strength = [100, 50, 25, 75][i % 4];
                t.preview_dirty = true;
                t.refresh();
            }
        },
    );

    let split = measure_task(
        "split",
        notes,
        rounds,
        |doc, selection, sel_rect| {
            SplitTask::start(doc, egui::ViewportId::ROOT, selection, sel_rect.clone())
                .map(PrecisionTask::Split)
        },
        |task, i, _doc| {
            if let PrecisionTask::Split(t) = task {
                t.mode = if i % 2 == 0 {
                    SplitMode::Grid
                } else {
                    SplitMode::Equal
                };
                t.interval = 120;
                t.parts = 2;
                t.duty_percent = if i % 3 == 0 { 100 } else { 50 };
                t.preview_dirty = true;
                t.refresh();
            }
        },
    );

    // HUD 收起动画连续反向：60 帧内多次切换目标，记录每帧计算耗时与最终收敛。
    let ctx = egui::Context::default();
    let id = egui::Id::unique("hud_followup_bench_collapse");
    let mut anim_samples = Vec::new();
    let mut mid_values = Vec::new();
    let start = Instant::now();
    {
        #[cfg(feature = "tracy")]
        let _anim_span = tracy_client::span!("HUD::CollapseAnimation");
        for frame in 0..60 {
            let target = match frame {
                0..=5 => 1.0,
                6..=8 => 0.0,
                9..=11 => 1.0,
                12..=14 => 0.0,
                _ => 0.0,
            };
            let mut ms = 0.0f64;
            let raw = egui::RawInput {
                time: Some(frame as f64 / 60.0),
                predicted_dt: 1.0 / 60.0,
                ..Default::default()
            };
            let mut out = ctx.run_ui(raw, |_ui| {
                let t0 = Instant::now();
                let v = crate::ui_kit::animation::animate_f32(
                    &ctx,
                    id,
                    target,
                    crate::ui_kit::animation::duration::PANEL,
                    frame > 0,
                );
                if (6..=14).contains(&frame) {
                    mid_values.push((frame, v));
                }
                ms = t0.elapsed().as_secs_f64() * 1000.0;
            });
            out.textures_delta.clear();
            anim_samples.push(ms);
            ctx.request_repaint();
        }
    }
    let total_anim_ms = start.elapsed().as_secs_f64() * 1000.0;
    let (anim_med, anim_p95, anim_max) = stats(anim_samples);
    let reversed_mid = mid_values
        .iter()
        .filter(|(_, v)| *v > 0.0 && *v < 1.0)
        .count();

    eprintln!(
        "[hud_followup_bench][summary] notes={notes} rounds={rounds} \
riff=(start={:.2},tune_med={:.2},tune_p95={:.2},tune_max={:.2},win_med={:.2},win_p95={:.2},win_max={:.2},ghost_v={},apply={:.2},undo={:.2},redo={:.2},rss={:.1}) \
warp=(start={:.2},tune_med={:.2},tune_p95={:.2},tune_max={:.2},win_med={:.2},win_p95={:.2},win_max={:.2},ghost_v={},apply={:.2},undo={:.2},redo={:.2},rss={:.1}) \
quantize=(start={:.2},tune_med={:.2},tune_p95={:.2},tune_max={:.2},win_med={:.2},win_p95={:.2},win_max={:.2},ghost_v={},apply={:.2},undo={:.2},redo={:.2},rss={:.1}) \
split=(start={:.2},tune_med={:.2},tune_p95={:.2},tune_max={:.2},win_med={:.2},win_p95={:.2},win_max={:.2},ghost_v={},apply={:.2},undo={:.2},redo={:.2},rss={:.1}) \
anim_frames=60 anim_med_ms={anim_med:.3} anim_p95_ms={anim_p95:.3} anim_max_ms={anim_max:.3} anim_total_ms={total_anim_ms:.2} anim_reversed_mid_frames={reversed_mid} rss_end_mb={:.1}",
        riff.start_ms,
        riff.tune_med,
        riff.tune_p95,
        riff.tune_max,
        riff.window_med,
        riff.window_p95,
        riff.window_max,
        riff.peak_ghost_v,
        riff.apply_ms,
        riff.undo_ms,
        riff.redo_ms,
        riff.rss_mb,
        warp.start_ms,
        warp.tune_med,
        warp.tune_p95,
        warp.tune_max,
        warp.window_med,
        warp.window_p95,
        warp.window_max,
        warp.peak_ghost_v,
        warp.apply_ms,
        warp.undo_ms,
        warp.redo_ms,
        warp.rss_mb,
        quantize.start_ms,
        quantize.tune_med,
        quantize.tune_p95,
        quantize.tune_max,
        quantize.window_med,
        quantize.window_p95,
        quantize.window_max,
        quantize.peak_ghost_v,
        quantize.apply_ms,
        quantize.undo_ms,
        quantize.redo_ms,
        quantize.rss_mb,
        split.start_ms,
        split.tune_med,
        split.tune_p95,
        split.tune_max,
        split.window_med,
        split.window_p95,
        split.window_max,
        split.peak_ghost_v,
        split.apply_ms,
        split.undo_ms,
        split.redo_ms,
        split.rss_mb,
        current_rss_mb(),
    );
    #[cfg(feature = "tracy")]
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(riff.applied && warp.applied && quantize.applied && split.applied);
    assert!(reversed_mid > 0, "快速反向应出现中间帧");
    assert!(anim_max < 100.0, "单帧动画计算不应出现秒级停顿");
}

#[test]
#[ignore = "面板系统首页搜索/共享摘要/多组动画 release 基准"]
fn panel_system_bench() {
    #[cfg(feature = "tracy")]
    let _tracy = tracy_client::Client::start();
    let notes = env_u64("HUD_BENCH_NOTES", 50_000);
    let (doc, _selection, _sel_rect) = build_doc_and_selection(notes);
    let ctx = egui::Context::default();
    crate::fonts::install(&ctx, crate::fonts::WEIGHT_MEDIUM, "zh-CN");
    crate::theme::apply_to_ctx(&ctx);

    // 同一统计侧栏/HUD 共显：共享摘要缓存只扫一次。
    crate::selection::panel::reset_summary_cache_misses_for_test();
    let mut summary_samples = Vec::new();
    for _ in 0..200 {
        let t0 = Instant::now();
        let a = crate::selection::panel::summarize_selected_cached(&ctx, &doc);
        let b = crate::selection::panel::summarize_selected_cached(&ctx, &doc);
        std::hint::black_box((a.count, b.count));
        summary_samples.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    let misses = crate::selection::panel::summary_cache_misses_for_test();
    assert_eq!(misses, 1, "同一版本/选区摘要只应扫描一次");
    let (summary_med, summary_p95, summary_max) = stats(summary_samples);

    // HUD 首页搜索：60 帧渲染（选中音符后量化结果可用）。
    let mut prefs = yinhe_editor_core::audio_settings::layout::EditHudPreferences::default();
    let mut host = crate::edit_hud::EditHudHost::default();
    host.nav.overlay = crate::edit_hud::nav::HudOverlay::Home;
    host.nav.home_query = "量化".into();
    host.nav.catalog_input = crate::panel_catalog::CatalogAvailabilityInput {
        has_doc: true,
        selection_available: true,
        task_active: false,
        commands_blocked: false,
    };
    let context = crate::edit_hud::resolve_context(&ctx, &doc, crate::tool::Tool::Select);
    let target = crate::selection::note_fields::FieldTargetKey::from_doc(&doc);
    let view = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(800.0, 500.0));
    let mut search_samples = Vec::new();
    for frame in 0..60 {
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 500.0),
            )),
            time: Some(frame as f64 / 60.0),
            predicted_dt: 1.0 / 60.0,
            ..Default::default()
        };
        let mut ms = 0.0;
        let mut out = ctx.run_ui(raw, |ui| {
            let t0 = Instant::now();
            #[cfg(feature = "tracy")]
            let _span = tracy_client::Span::new("Panel::HomeQuery");
            let r = crate::edit_hud::show_panel_with_doc(
                ui.ctx(),
                view,
                &context,
                Some(target),
                &mut prefs,
                &mut host,
                Some(&doc),
            );
            std::hint::black_box(r.rect);
            ms = t0.elapsed().as_secs_f64() * 1000.0;
        });
        out.textures_delta.clear();
        search_samples.push(ms);
        ctx.request_repaint();
    }
    let (search_med, search_p95, search_max) = stats(search_samples);

    // 多组折叠/反向动画 60 帧，权重不变。
    let mut prefs = yinhe_editor_core::audio_settings::layout::EditHudPreferences {
        groups: yinhe_editor_core::right_panel_layout::RightPanelLayout {
            columns: vec![
                yinhe_editor_core::right_panel_layout::PanelColumn {
                    tabs: vec![yinhe_editor_core::right_panel_layout::PanelKind::Smart],
                    active: 0,
                    height_weight: 2.0,
                    collapsed: false,
                },
                yinhe_editor_core::right_panel_layout::PanelColumn {
                    tabs: vec![
                        yinhe_editor_core::right_panel_layout::PanelKind::Notes,
                        yinhe_editor_core::right_panel_layout::PanelKind::Mirinae,
                    ],
                    active: 0,
                    height_weight: 1.0,
                    collapsed: false,
                },
            ],
        },
        ..Default::default()
    };
    let mut host = crate::edit_hud::EditHudHost::default();
    let resting = crate::edit_hud::HudContext::Resting { project_notes: 7 };
    let mut anim_samples = Vec::new();
    for frame in 0..60 {
        let col = (6..=8).contains(&frame) || frame >= 15;
        prefs.groups.columns[1].collapsed = col;
        if frame == 9 {
            prefs.groups.columns[1].collapsed = false;
        }
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(600.0, 420.0),
            )),
            time: Some(frame as f64 / 60.0),
            predicted_dt: 1.0 / 60.0,
            ..Default::default()
        };
        let mut ms = 0.0;
        let mut out = ctx.run_ui(raw, |ui| {
            let t0 = Instant::now();
            #[cfg(feature = "tracy")]
            let _span = tracy_client::Span::new("Panel::GroupAnimation");
            let r = crate::edit_hud::show_panel_with_doc(
                ui.ctx(),
                view,
                &resting,
                None,
                &mut prefs,
                &mut host,
                None,
            );
            std::hint::black_box(r.rect);
            ms = t0.elapsed().as_secs_f64() * 1000.0;
        });
        out.textures_delta.clear();
        anim_samples.push(ms);
        ctx.request_repaint();
    }
    assert_eq!(prefs.groups.columns[0].height_weight, 2.0);
    assert_eq!(prefs.groups.columns[1].height_weight, 1.0);
    let (anim_med, anim_p95, anim_max) = stats(anim_samples);
    eprintln!(
        "[panel_system_bench] notes={notes} summary_misses={misses} summary_med_ms={summary_med:.3} summary_p95_ms={summary_p95:.3} summary_max_ms={summary_max:.3} search_med_ms={search_med:.3} search_p95_ms={search_p95:.3} search_max_ms={search_max:.3} group_anim_med_ms={anim_med:.3} group_anim_p95_ms={anim_p95:.3} group_anim_max_ms={anim_max:.3} rss_mb={:.1}",
        current_rss_mb()
    );
    #[cfg(feature = "tracy")]
    std::thread::sleep(std::time::Duration::from_millis(300));
}
