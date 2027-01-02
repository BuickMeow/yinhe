//! 专项验收用实际场景基准（ignored，release 运行）。
//!
//! 与优化机制单测不同，这里直接加载 44M Broken World 真实工程，驱动生产
//! `gpu_upload` / `ProgressiveState` / `InstanceRenderer`，输出：
//! 1. `single_track_ab_bench`：单轨优先加载、首次可见/精确、首次编辑、
//!    Undo/Redo、隐藏/恢复以及全轨对照的耗时、GPU 字节/拷贝与实际扫描音符数。
//! 2. `interaction_ab_bench`：编辑前与 Undo 后相同视口/相同滚动轨迹的严格 A/B，
//!    覆盖单音符、3000 音符、复杂显式成员选区、跨键移动、缩放、删除恢复。
//!
//! 注意：这些是 headless 生产调度测量，不等同于真实桌面前台 UI/触控板 FPS；
//! 桌面 Tracy 采集见 `docs/2026-12/desktop-tracy-collection.md`。

mod am_velocity;
mod ghost;
mod raw_rounds;

use std::collections::{HashMap, HashSet};
use std::process::Command;
use std::sync::Arc;
use std::time::Instant;

use yinhe_core::Selection;
use yinhe_core::YinModel;
use yinhe_types::{HiddenFilter, HiddenNoteEntry, HiddenNotes, KEY_COUNT, NoteSource};
use yinhe_wgpu::{InstanceRenderer, ProgressiveLayer, Uniforms};

use crate::broken_world_bench::{
    PR_KW, gpu_device, load_scene, make_pr_uniforms, track_colors, wait_gpu,
};
use crate::gpu_view::{ContentSignature, PaintPlan};
use crate::paint_budget::SharedFrameBudget;
use crate::piano_view::gpu_upload::plan::UploadAction;
use crate::piano_view::gpu_upload::{GpuUploadState, UploadOutcome, UploadSyncState, upload};
use crate::piano_view::progressive::{ContentVersion, FrameRequest, ProgressiveState};
use crate::render_context::RenderContext;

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
    let kb = String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse::<f64>()
        .unwrap_or(0.0);
    kb / 1024.0
}

fn gpu_resource_mb() -> f64 {
    yinhe_memtrace::gpu_resource_bytes().max(0) as f64 / 1_048_576.0
}

fn memory_fields() -> String {
    format!(
        "rss_mb={:.1} gpu_res_mb={:.1}",
        current_rss_mb(),
        gpu_resource_mb()
    )
}

fn log_memory(scope: &str) {
    eprintln!("[bench][mem] scope={scope} {}", memory_fields());
}

fn env_usize(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

struct BenchDriver {
    renderer: InstanceRenderer,
    ctx: RenderContext,
    state: ProgressiveState,
    budget: SharedFrameBudget,
    viewport: (u32, u32),
    doc: yinhe_editor_core::Document,
    sync: UploadSyncState,
    tv: Vec<bool>,
    hidden: HiddenNotes,
    lod_enabled: bool,
    tv_hash: u64,
    hidden_hash: u64,
    exclude_key: (u64, u64),
    exclude_table: Vec<[u32; 2]>,
    exclude_mask: u32,
    exclude_hash: u64,
}

#[allow(dead_code)]
struct FrameSample {
    upload: UploadOutcome,
    sig_ms: f64,
    upload_ms: f64,
    prep_ms: f64,
    frame_ms: f64,
    paint_clamp_ratio: f32,
    paint_preview: bool,
    exact: bool,
    data_sig: u64,
    style_sig: u64,
    note_bytes: u64,
    copy_bytes: u64,
    note_calls: u32,
    copy_calls: u32,
}

impl BenchDriver {
    fn new(
        wgpu_state: &Arc<eframe::egui_wgpu::RenderState>,
        viewport: (u32, u32),
        model: Arc<YinModel>,
        single_track: Option<u16>,
    ) -> Self {
        Self::new_with_lod(wgpu_state, viewport, model, single_track, false)
    }

    fn new_with_lod(
        wgpu_state: &Arc<eframe::egui_wgpu::RenderState>,
        viewport: (u32, u32),
        model: Arc<YinModel>,
        single_track: Option<u16>,
        lod_enabled: bool,
    ) -> Self {
        let mut renderer = InstanceRenderer::new(
            wgpu_state.device.clone(),
            wgpu_state.queue.clone(),
            wgpu_state.target_format,
        );
        renderer.set_lod_enabled(lod_enabled);
        renderer.upload_track_colors(&track_colors(&model));
        renderer.upload_track_selected(&HashSet::new());
        renderer.ensure_layers(1);
        renderer.upload_note_layer(0, 0x5a17_0001, |_| {});
        let ctx = RenderContext::from_render_state(Arc::clone(wgpu_state), viewport.0, viewport.1);
        let mut doc = yinhe_editor_core::Document::empty();
        doc.data.model = model;
        let tv = match single_track {
            Some(t) => (0..doc.data.model.tracks.len())
                .map(|i| i as u16 == t)
                .collect::<Vec<_>>(),
            None => vec![true; doc.data.model.tracks.len()],
        };
        let hidden = HiddenNotes::default();
        let tv_hash = yinhe_wgpu::hash_bools(&tv);
        let hidden_hash = HiddenFilter::hidden_hash(&hidden);
        Self {
            renderer,
            ctx,
            state: ProgressiveState::default(),
            budget: SharedFrameBudget::default(),
            viewport,
            doc,
            sync: UploadSyncState::default(),
            tv,
            hidden,
            lod_enabled,
            tv_hash,
            hidden_hash,
            exclude_key: (u64::MAX, u64::MAX),
            exclude_table: Vec::new(),
            exclude_mask: 0,
            exclude_hash: 0,
        }
    }

    fn refresh_exclude(&mut self) {
        let key = (self.doc.data.revision, self.doc.edit.selected.state_hash());
        if self.exclude_key == key {
            return;
        }
        let set = yinhe_core::build_selection_exclude_set(
            self.doc.data.model.as_ref(),
            &self.doc.edit.selected,
        );
        let (table, mask) = yinhe_core::build_exclude_table_gpu(&set);
        self.exclude_hash = yinhe_core::exclude_table_signature(&table);
        self.exclude_table = table;
        self.exclude_mask = mask;
        self.exclude_key = key;
    }

    fn signatures(&mut self) -> (u64, u64) {
        self.refresh_exclude();
        let note_sig = yinhe_core::note_geometry_signature(
            &self.doc.data.model.note_revisions,
            Some(&self.doc.data.model.region_revisions),
        );
        let mut data = ContentSignature::new();
        data.u64(1);
        data.u64(note_sig);
        data.u64(self.tv_hash);
        data.u64(self.hidden_hash);
        data.bool(self.lod_enabled);
        let data_sig = data.finish();
        let mut style = ContentSignature::new();
        style.u64(self.doc.edit.selected.state_hash());
        style.u32(self.exclude_mask);
        style.u64(self.exclude_hash);
        style.u64(track_colors(self.doc.data.model.as_ref()).len() as u64);
        let style_sig = style.finish();
        (data_sig, style_sig)
    }

    fn frame(&mut self, uniforms: &Uniforms, diagnostics: bool) -> FrameSample {
        self.budget.begin_frame();
        let sig_started = Instant::now();
        let (data_sig, style_sig) = self.signatures();
        let sig_ms = sig_started.elapsed().as_secs_f64() * 1000.0;
        let version = ContentVersion::new(data_sig, style_sig);
        let upload_started = Instant::now();
        let before = self.renderer.gpu_upload_stats();
        let outcome = upload(GpuUploadState {
            pianoroll: &mut self.renderer,
            midi: Some(self.doc.data.model.as_ref()),
            revision: self.doc.data.revision,
            note_revisions: &self.doc.data.model.note_revisions,
            lod_enabled: self.lod_enabled,
            track_visible: &self.tv,
            track_selected: &HashSet::new(),
            hidden_notes: &self.hidden,
            tv_hash: self.tv_hash,
            hidden_hash: self.hidden_hash,
            sync: &mut self.sync,
            cancel: None,
            pending_note_deltas: Some(&mut self.doc.data.pending_gpu_note_deltas),
        });
        let upload_ms = upload_started.elapsed().as_secs_f64() * 1000.0;
        let after = self.renderer.gpu_upload_stats();
        let note_bytes = after.note_bytes - before.note_bytes;
        let copy_bytes = after.copy_bytes - before.copy_bytes;
        let note_calls = after.note_calls - before.note_calls;
        let copy_calls = after.copy_calls - before.copy_calls;
        let prep_started = Instant::now();
        self.renderer.upload_uniforms(*uniforms);
        self.renderer
            .upload_selection(&yinhe_wgpu::build_selection_uniform(
                &self.doc.edit.selected,
            ));
        self.renderer
            .upload_selection_exclude_hashed(&self.exclude_table, self.exclude_hash);
        let prep_ms = prep_started.elapsed().as_secs_f64() * 1000.0;
        let frame_started = Instant::now();
        let out = self.state.frame(FrameRequest {
            render_ctx: &mut self.ctx,
            renderer: &mut self.renderer,
            uniforms,
            version,
            doc_id: 1,
            dirty_ranges: if outcome.partial_eligible {
                Some(outcome.note_edits.as_slice())
            } else {
                None
            },
            style_dirty_ranges: None,
            requested_physical: self.viewport,
            lod_enabled: self.lod_enabled,
            selected_has_notes: false,
        });
        let frame_ms = frame_started.elapsed().as_secs_f64() * 1000.0;
        let paint_clamp_ratio = match &out.paint {
            PaintPlan::Preview(p) => p.clamp_ratio(),
            PaintPlan::Horizontal(d) => d.clamp_metrics().2,
            _ => 1.0,
        };
        let paint_preview = matches!(out.paint, PaintPlan::Preview(_) | PaintPlan::Horizontal(_));
        if diagnostics {
            let _ = self.ctx.device().poll(wgpu::PollType::Poll);
        }
        let exact = self
            .state
            .current_display_exact(version, uniforms, self.viewport);
        FrameSample {
            upload: outcome,
            sig_ms,
            upload_ms,
            prep_ms,
            frame_ms,
            paint_clamp_ratio,
            paint_preview,
            exact,
            data_sig,
            style_sig,
            note_bytes,
            copy_bytes,
            note_calls,
            copy_calls,
        }
    }

    fn settle_exact_since(
        &mut self,
        uniforms: &Uniforms,
        max_frames: usize,
        wait: bool,
        started: Instant,
    ) -> (usize, Option<f64>, f64, bool) {
        for frame in 1..=max_frames {
            let sample = self.frame(uniforms, true);
            if wait {
                wait_gpu(self.ctx.device());
            }
            if self.state.current_display_exact(
                ContentVersion::new(sample.data_sig, sample.style_sig),
                uniforms,
                self.viewport,
            ) {
                let elapsed = started.elapsed().as_secs_f64() * 1000.0;
                return (frame, Some(elapsed), elapsed, true);
            }
        }
        (
            max_frames,
            None,
            started.elapsed().as_secs_f64() * 1000.0,
            false,
        )
    }

    fn settle_exact(
        &mut self,
        uniforms: &Uniforms,
        max_frames: usize,
        wait: bool,
    ) -> (usize, f64, bool) {
        let started = Instant::now();
        let (frames, _, elapsed, ok) = self.settle_exact_since(uniforms, max_frames, wait, started);
        (frames, elapsed, ok)
    }

    /// 从操作发起前开始计时：命令执行、渲染提交、等待与首次/最终正确显示。
    fn timed_operation(
        &mut self,
        uniforms: &Uniforms,
        label: &str,
        op: impl FnOnce(&mut Self),
    ) -> OperationMetrics {
        self.state.reset_perf_window();
        let started = Instant::now();
        op(self);
        let command_ms = started.elapsed().as_secs_f64() * 1000.0;
        let (frames, first_exact_ms, converge_ms, exact) =
            self.settle_exact_since(uniforms, 600, true, started);
        let _ = label;
        OperationMetrics {
            command_ms,
            frames,
            first_exact_ms,
            converge_ms,
            exact,
        }
    }
}

/// 对齐桌面 `App::with_undo_result`：push history 后统一收尾修订号与重绘。
fn commit_bench_edit(
    doc: &mut yinhe_editor_core::Document,
    action: Option<yinhe_editor_core::history::UndoAction>,
    label: &str,
    before: yinhe_editor_core::EditSnapshot,
) -> bool {
    let Some(action) = action else {
        return false;
    };
    doc.push_undo(action, label, before);
    doc.finish_history_change();
    true
}

/// 对齐桌面 `App::apply_history_change`：Undo 后推进修订号/重绘，并确认
/// 纯音符操作仍走轻量的 notes-only 音频同步（实际音频通知在桌面 App）。
fn bench_undo(doc: &mut yinhe_editor_core::Document) -> yinhe_editor_core::history::HistoryChange {
    let effect = doc.undo_with_sync();
    if effect.changed {
        doc.finish_history_change();
        assert!(
            effect.notes_only,
            "基准 Undo 的纯音符编辑应走 notes-only 同步"
        );
    }
    effect
}

fn bench_redo(doc: &mut yinhe_editor_core::Document) -> yinhe_editor_core::history::HistoryChange {
    let effect = doc.redo_with_sync();
    if effect.changed {
        doc.finish_history_change();
        assert!(
            effect.notes_only,
            "基准 Redo 的纯音符编辑应走 notes-only 同步"
        );
    }
    effect
}

#[derive(Clone, Copy, Debug, Default)]
struct OperationMetrics {
    command_ms: f64,
    frames: usize,
    first_exact_ms: Option<f64>,
    converge_ms: f64,
    exact: bool,
}

fn scanned_notes_for_tracks(model: &YinModel, tracks: &[bool]) -> (u64, usize) {
    let mut keys_present = [false; KEY_COUNT];
    let ids: Vec<u16> = tracks
        .iter()
        .enumerate()
        .filter_map(|(i, &v)| v.then_some(i as u16))
        .collect();
    model.tracks_key_presence(&ids, &mut keys_present);
    let mut scanned = 0u64;
    let mut key_count = 0usize;
    for (key, present) in keys_present.iter().enumerate() {
        if !present {
            continue;
        }
        key_count += 1;
        scanned += model.notes[key].len() as u64;
        scanned += model.region_note_count(key as u8) as u64;
    }
    (scanned, key_count)
}

fn find_visible_note(
    model: &YinModel,
    tick_lo: u32,
    tick_hi: u32,
    track: Option<u16>,
) -> Option<(u8, yinhe_types::Note)> {
    for key in 32..96u8 {
        if let Some(note) = model.notes[key as usize]
            .range(tick_lo, tick_hi)
            .find(|n| n.start_tick >= tick_lo && track.is_none_or(|t| n.track == t))
        {
            return Some((key, *note));
        }
    }
    None
}

#[test]
#[ignore = "需要本地 Broken World 44M MIDI 与真实 GPU（release 运行，可能较长）"]
fn single_track_ab_bench() {
    #[cfg(feature = "tracy")]
    let _tracy = tracy_client::Client::start();
    let scene = load_scene();
    let Some(wgpu_state) = gpu_device() else {
        eprintln!("[ab][single] no wgpu adapter; skipped");
        return;
    };
    log_memory("single_after_parse");
    let device = wgpu_state.device.clone();
    let queue = wgpu_state.queue.clone();
    let vp = (scene.pr_w as u32, scene.pr_h as u32);
    let ppu = scene.ppu;
    let main_w = f64::from(scene.pr_w) - f64::from(PR_KW);
    let center_scroll = (scene.center_tick * ppu - main_w * 0.5).max(0.0);
    let tick_lo = (center_scroll / ppu).floor().max(0.0) as u32;
    let tick_hi = ((center_scroll + main_w) / ppu).ceil().max(0.0) as u32;
    let Some((edit_key, edit_note)) = find_visible_note(&scene.model, tick_lo, tick_hi, None)
    else {
        eprintln!("[ab][single] no visible note");
        return;
    };
    let target_track = edit_note.track;
    let single_tv: Vec<bool> = (0..scene.model.tracks.len())
        .map(|i| i as u16 == target_track)
        .collect();
    let full_tv = vec![true; scene.model.tracks.len()];
    let (single_scanned, single_keys) = scanned_notes_for_tracks(&scene.model, &single_tv);
    let (full_scanned, full_keys) = scanned_notes_for_tracks(&scene.model, &full_tv);
    eprintln!(
        "[ab][single] target_track={target_track} track_notes={} total_notes={} scanned_single={single_scanned} keys_single={single_keys} scanned_full={full_scanned} keys_full={full_keys} (build_key_notes_cull 当前按 key 扫描后过滤轨道)",
        scene
            .model
            .track_note_count
            .get(target_track as usize)
            .copied()
            .unwrap_or(0),
        scene.model.note_count
    );

    // 1) 单轨初始加载与首次精确显示。
    let mut single = BenchDriver::new(
        &wgpu_state,
        vp,
        Arc::clone(&scene.model),
        Some(target_track),
    );
    let single_u = make_pr_uniforms(
        single.doc.data.model.as_ref(),
        center_scroll,
        ppu,
        scene.pr_w,
        scene.pr_h,
    );
    let load_started = Instant::now();
    let first = single.frame(&single_u, true);
    let upload_ms = first.upload_ms;
    wait_gpu(&device);
    let gpu_wait_ms = load_started.elapsed().as_secs_f64() * 1000.0 - upload_ms;
    let (frames_to_exact, exact_ms, exact_ok) = single.settle_exact(&single_u, 600, true);
    let load_total_ms = load_started.elapsed().as_secs_f64() * 1000.0;
    eprintln!(
        "[ab][single] load_single total_ms={load_total_ms:.2} upload_ms={upload_ms:.2} gpu_wait_ms={gpu_wait_ms:.2} first_frame_ms={:.2} first_action={:?} first_exact_ok={exact_ok} exact_frames={frames_to_exact} later_settle_ms={exact_ms:.2} load_bytes={}",
        first.frame_ms,
        first.upload.action,
        first.note_bytes + first.copy_bytes,
    );
    assert!(exact_ok, "单轨首帧应最终精确显示");

    // 2) 单轨编辑 / Undo / Redo / 隐藏 / 恢复。
    let run_op = |driver: &mut BenchDriver,
                  u: &Uniforms,
                  label: &str,
                  op: Box<dyn FnOnce(&mut BenchDriver)>| {
        let upload_before = driver.renderer.gpu_upload_stats();
        let perf_before = driver.state.perf_snapshot();
        let m = driver.timed_operation(u, label, |d| op(d));
        let upload_after = driver.renderer.gpu_upload_stats();
        let perf_after = driver.state.perf_snapshot();
        eprintln!(
            "[ab][single] {label}: total_ms={:.2} command_ms={:.2} first_exact_ms={:?} exact_ok={} frames={} bytes={} copy_bytes={} calls={}->{} full_redraws={} tex_updates={} partial_frames={}",
            m.converge_ms,
            m.command_ms,
            m.first_exact_ms.map(|v| (v * 100.0).round() / 100.0),
            m.exact,
            m.frames,
            upload_after
                .note_bytes
                .saturating_sub(upload_before.note_bytes),
            upload_after
                .copy_bytes
                .saturating_sub(upload_before.copy_bytes),
            upload_before.note_calls,
            upload_after.note_calls,
            perf_after
                .full_redraws
                .saturating_sub(perf_before.full_redraws),
            perf_after
                .texture_updates
                .saturating_sub(perf_before.texture_updates),
            perf_after
                .partial_frames
                .saturating_sub(perf_before.partial_frames),
        );
    };
    let note_now = *single.doc.data.model.notes[edit_key as usize]
        .iter()
        .find(|n| n.id == edit_note.id)
        .expect("note");
    run_op(
        &mut single,
        &single_u,
        "edit",
        Box::new(move |d| {
            let before = d.doc.capture_snapshot();
            let action = d.doc.set_note_end_tick(
                edit_key,
                note_now.start_tick,
                note_now.track,
                note_now.id,
                note_now.end_tick.saturating_add(20),
            );
            commit_bench_edit(&mut d.doc, action, "bench-edit", before);
        }),
    );
    run_op(
        &mut single,
        &single_u,
        "undo",
        Box::new(|d| {
            bench_undo(&mut d.doc);
        }),
    );
    run_op(
        &mut single,
        &single_u,
        "redo",
        Box::new(|d| {
            bench_redo(&mut d.doc);
        }),
    );

    let target = *single.doc.data.model.notes[edit_key as usize]
        .iter()
        .find(|n| n.id == edit_note.id)
        .expect("note for hide");
    let hide_entry = HiddenNoteEntry::from_note(
        target.id,
        edit_key,
        target.start_tick,
        target.end_tick,
        target.track,
        target.velocity,
    );
    run_op(
        &mut single,
        &single_u,
        "hide",
        Box::new(move |d| {
            d.hidden.insert_entry(hide_entry);
            d.hidden_hash = HiddenFilter::hidden_hash(&d.hidden);
        }),
    );
    run_op(
        &mut single,
        &single_u,
        "unhide",
        Box::new(|d| {
            d.hidden.clear();
            d.hidden_hash = HiddenFilter::hidden_hash(&d.hidden);
        }),
    );

    // 3) 全轨初始加载；再只显示单轨，对比首次单轨加载与先全轨再隐藏。
    let mut full = BenchDriver::new(&wgpu_state, vp, Arc::clone(&scene.model), None);
    let full_u = make_pr_uniforms(
        full.doc.data.model.as_ref(),
        center_scroll,
        ppu,
        scene.pr_w,
        scene.pr_h,
    );
    let full_start = Instant::now();
    let first_full = full.frame(&full_u, true);
    wait_gpu(&device);
    let (full_frames, full_exact_ms, full_ok) = full.settle_exact(&full_u, 600, true);
    eprintln!(
        "[ab][single] load_full total_ms={:.2} upload_ms={:.2} exact_ok={full_ok} exact_frames={full_frames} later_settle_ms={full_exact_ms:.2} bytes={} action={:?}",
        full_start.elapsed().as_secs_f64() * 1000.0,
        first_full.upload_ms,
        first_full.note_bytes + first_full.copy_bytes,
        first_full.upload.action,
    );
    // 先全轨加载再隐藏到单轨
    full.tv = single_tv.clone();
    full.tv_hash = yinhe_wgpu::hash_bools(&full.tv);
    let t = Instant::now();
    let hide_sample = full.frame(&full_u, true);
    wait_gpu(&device);
    let (h_frames, h_exact_ms, h_ok) = full.settle_exact(&full_u, 600, true);
    eprintln!(
        "[ab][single] hide_from_full: total_ms={:.2} upload_ms={:.2} action={:?} bytes={} copy_bytes={} exact_ok={h_ok} settle_frames={h_frames} settle_ms={h_exact_ms:.2}",
        t.elapsed().as_secs_f64() * 1000.0,
        hide_sample.upload_ms,
        hide_sample.upload.action,
        hide_sample.note_bytes,
        hide_sample.copy_bytes
    );

    // 4) 全轨加载后做相同单音符编辑/Undo/Redo，对比编辑增量路径。
    full.tv = full_tv;
    full.tv_hash = yinhe_wgpu::hash_bools(&full.tv);
    let _ = full.settle_exact(&full_u, 600, true);
    let full_target = *full.doc.data.model.notes[edit_key as usize]
        .iter()
        .find(|n| n.id == edit_note.id)
        .expect("full note");
    let edit_before = full.renderer.gpu_upload_stats();
    let started = Instant::now();
    let before = full.doc.capture_snapshot();
    let action = full
        .doc
        .set_note_end_tick(
            edit_key,
            full_target.start_tick,
            full_target.track,
            full_target.id,
            full_target.end_tick.saturating_add(20),
        )
        .expect("full edit");
    commit_bench_edit(&mut full.doc, Some(action), "bench-full-edit", before);
    let command_ms = started.elapsed().as_secs_f64() * 1000.0;
    let s = full.frame(&full_u, true);
    wait_gpu(&device);
    let (ef, first_exact_ms, settle_ms, ok) = full.settle_exact_since(&full_u, 600, true, started);
    let total_ms = started.elapsed().as_secs_f64() * 1000.0;
    let edit_after = full.renderer.gpu_upload_stats();
    eprintln!(
        "[ab][single] full_edit: total_ms={total_ms:.2} command_ms={command_ms:.2} first_exact_ms={:?} upload_ms={:.2} action={:?} bytes={} copy_bytes={} settle_frames={ef} settle_ms={settle_ms:.2} exact_ok={ok} (edit_before calls={} after={})",
        first_exact_ms.map(|v| (v * 100.0).round() / 100.0),
        s.upload_ms,
        s.upload.action,
        edit_after.note_bytes - edit_before.note_bytes,
        edit_after.copy_bytes - edit_before.copy_bytes,
        edit_before.note_calls,
        edit_after.note_calls,
    );
    assert!(ok, "全轨单音符编辑应精确收敛");
    log_memory("single_end");
    let _ = queue;
}

#[derive(Default)]
struct UploadCounts {
    skip: usize,
    mark_only: usize,
    full: usize,
    dirty_keys: usize,
    incremental: usize,
    partial_eligible: usize,
    incremental_fallback: usize,
    note_bytes: u64,
    copy_bytes: u64,
    note_calls: u32,
    copy_calls: u32,
}

impl UploadCounts {
    fn record(&mut self, sample: &FrameSample) {
        match sample.upload.action {
            UploadAction::Skip => self.skip += 1,
            UploadAction::MarkOnly => self.mark_only += 1,
            UploadAction::Full => self.full += 1,
            UploadAction::DirtyKeys(_) => self.dirty_keys += 1,
            UploadAction::Incremental => self.incremental += 1,
        }
        if sample.upload.partial_eligible {
            self.partial_eligible += 1;
        }
        if sample.upload.incremental_fallback {
            self.incremental_fallback += 1;
        }
        self.note_bytes += sample.note_bytes;
        self.copy_bytes += sample.copy_bytes;
        self.note_calls += sample.note_calls;
        self.copy_calls += sample.copy_calls;
    }
}

struct ScrollMetrics {
    frames: usize,
    cpu_med_ms: f64,
    cpu_p95_ms: f64,
    cpu_max_ms: f64,
    sig_med_ms: f64,
    upload_med_ms: f64,
    prep_med_ms: f64,
    state_med_ms: f64,
    first_exact_frame: Option<usize>,
    first_exact_ms: Option<f64>,
    converged_exact: bool,
    command_ms: f64,
    input_ms: f64,
    settle_ms: f64,
    converge_ms: f64,
    full_redraws: u32,
    tex_updates: u64,
    partial_refreshes: u64,
    max_clamp: f32,
    max_preview_age_ms: f32,
    gpu_ms_sum: f64,
    uploads: UploadCounts,
    max_work_chunks: u64,
    max_work_ranges: usize,
    max_draw_entries: u32,
    workspace_peak_mb: f64,
    workspace_resident_mb: f64,
    workspace_allocations: u32,
}

#[allow(clippy::too_many_arguments)]
fn summarize_metrics(
    frames: &[f64],
    first_exact: Option<(usize, f64)>,
    converged: bool,
    command_ms: f64,
    input_ms: f64,
    settle_ms: f64,
    converge_ms: f64,
    perf_before: &crate::piano_view::progressive::ProgressivePerfSnapshot,
    perf_after: &crate::piano_view::progressive::ProgressivePerfSnapshot,
    partial_before: (u64, u64, u64, u64),
    partial_after: (u64, u64, u64, u64),
    max_clamp: f32,
    uploads: UploadCounts,
    max_work_chunks: u64,
    max_work_ranges: usize,
    max_draw_entries: u32,
    workspace_peak_mb: f64,
    workspace_resident_mb: f64,
    workspace_allocations: u32,
    sig_med_ms: f64,
    upload_med_ms: f64,
    prep_med_ms: f64,
    state_med_ms: f64,
) -> ScrollMetrics {
    let mut sorted = frames.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let med = sorted[sorted.len() / 2];
    let p95_idx = ((sorted.len().saturating_sub(1)) as f64 * 0.95).round() as usize;
    let p95 = sorted.get(p95_idx).copied().unwrap_or(0.0);
    let max = sorted.last().copied().unwrap_or(0.0);
    ScrollMetrics {
        frames: frames.len(),
        cpu_med_ms: med,
        cpu_p95_ms: p95,
        cpu_max_ms: max,
        first_exact_frame: first_exact.map(|x| x.0),
        first_exact_ms: first_exact.map(|x| x.1),
        converged_exact: converged,
        command_ms,
        input_ms,
        settle_ms,
        converge_ms,
        full_redraws: perf_after
            .full_redraws
            .saturating_sub(perf_before.full_redraws),
        tex_updates: perf_after
            .texture_updates
            .saturating_sub(perf_before.texture_updates),
        partial_refreshes: partial_after.0.saturating_sub(partial_before.0),
        max_clamp,
        max_preview_age_ms: perf_after.preview_age_ms_max.max(0.0) as f32,
        gpu_ms_sum: perf_after.gpu_total_ms_sum - perf_before.gpu_total_ms_sum,
        uploads,
        max_work_chunks,
        max_work_ranges,
        max_draw_entries,
        workspace_peak_mb,
        workspace_resident_mb,
        workspace_allocations,
        sig_med_ms,
        upload_med_ms,
        prep_med_ms,
        state_med_ms,
    }
}

impl ScrollMetrics {
    fn print(&self, case: &str, phase: &str) {
        eprintln!(
            "[ab][interaction] case={case} phase={phase} frames={} cpu_med_ms={:.3} cpu_p95_ms={:.3} cpu_max_ms={:.3} sig_med_ms={:.4} upload_med_ms={:.4} prep_med_ms={:.4} state_med_ms={:.4} first_exact_frame={:?} first_exact_ms={:?} converged={} command_ms={:.2} input_ms={:.1} settle_ms={:.1} converge_ms={:.1} full_redraws={} tex_updates={} partial_refreshes={} max_clamp={:.3} max_preview_age_ms={:.1} gpu_ms_sum={:.2} uploads=skip:{},mark:{},full:{},dirty:{},incr:{},partial:{},fallback:{} bytes={}/{} calls={}/{} max_work_chunks={} max_work_ranges={} max_draw_entries={} ws_peak_mb={:.2} ws_resident_mb={:.2} ws_alloc={}",
            self.frames,
            self.cpu_med_ms,
            self.cpu_p95_ms,
            self.cpu_max_ms,
            self.sig_med_ms,
            self.upload_med_ms,
            self.prep_med_ms,
            self.state_med_ms,
            self.first_exact_frame,
            self.first_exact_ms.map(|v| (v * 100.0).round() / 100.0),
            self.converged_exact,
            self.command_ms,
            self.input_ms,
            self.settle_ms,
            self.converge_ms,
            self.full_redraws,
            self.tex_updates,
            self.partial_refreshes,
            self.max_clamp,
            self.max_preview_age_ms,
            self.gpu_ms_sum,
            self.uploads.skip,
            self.uploads.mark_only,
            self.uploads.full,
            self.uploads.dirty_keys,
            self.uploads.incremental,
            self.uploads.partial_eligible,
            self.uploads.incremental_fallback,
            self.uploads.note_bytes,
            self.uploads.copy_bytes,
            self.uploads.note_calls,
            self.uploads.copy_calls,
            self.max_work_chunks,
            self.max_work_ranges,
            self.max_draw_entries,
            self.workspace_peak_mb,
            self.workspace_resident_mb,
            self.workspace_allocations,
        );
    }
}

/// 固定输入轨迹：10 帧横向移动回到起点（屏幕像素偏移），可选同时缩放。
///
/// `command_started` 指向触发本轨迹的编辑/Undo/Redo 命令发起时刻，因此
/// `first_exact_ms` 与 `converge_ms` 覆盖「命令执行 → 首次正确显示 → 停稳精确收敛」
/// 全链路；`command_ms` 单独记录命令自身耗时。
#[allow(clippy::too_many_arguments)]
fn run_scroll_trajectory_timed(
    driver: &mut BenchDriver,
    base_scroll: f64,
    base_ppu: f64,
    zoom: bool,
    frames: usize,
    pace_ms: u64,
    command_started: Instant,
    command_ms: f64,
) -> ScrollMetrics {
    let main_w = f64::from(driver.viewport.0 as f32) - f64::from(PR_KW);
    let center_tick = (base_scroll + main_w * 0.5) / base_ppu;
    let offsets_px = [0.0f64, 3.0, 6.0, 9.0, 6.0, 3.0, 0.0, -3.0, -6.0, -3.0];
    driver.state.reset_perf_window();
    let perf_before = driver.state.perf_snapshot();
    let partial_before = driver.state.partial_refresh_stats();
    let workspace_before = driver.renderer.cull_workspace_stats();
    let start = Instant::now();
    let mut cpu_frames = Vec::new();
    let mut sig_frames = Vec::new();
    let mut upload_frames = Vec::new();
    let mut prep_frames = Vec::new();
    let mut state_frames = Vec::new();
    let mut first_exact = None;
    let mut max_clamp = 0.0f32;
    let mut uploads = UploadCounts::default();
    let mut max_work_chunks = 0u64;
    let mut max_work_ranges = 0usize;
    let mut max_draw_entries = 0u32;
    for i in 0..frames {
        let offset = offsets_px[i % offsets_px.len()];
        let zoom_factor = if zoom {
            1.0 + 0.04 * ((i as f32 / frames.max(1) as f32) * std::f32::consts::TAU).sin()
        } else {
            1.0
        };
        let ppu = base_ppu * f64::from(zoom_factor);
        let scroll_x = (center_tick * ppu - main_w * 0.5 + offset).max(0.0);
        let last_u = make_pr_uniforms(
            driver.doc.data.model.as_ref(),
            scroll_x,
            ppu,
            driver.viewport.0 as f32,
            driver.viewport.1 as f32,
        );
        let frame_started = Instant::now();
        let sample = driver.frame(&last_u, true);
        let elapsed_ms = frame_started.elapsed().as_secs_f64() * 1000.0;
        cpu_frames.push(elapsed_ms);
        sig_frames.push(sample.sig_ms);
        upload_frames.push(sample.upload_ms);
        prep_frames.push(sample.prep_ms);
        state_frames.push(sample.frame_ms);
        max_clamp = max_clamp.max(sample.paint_clamp_ratio);
        uploads.record(&sample);
        let work = driver
            .renderer
            .progressive_visible_work(ProgressiveLayer::Raw, &last_u);
        max_work_chunks = max_work_chunks.max(work.total_chunks);
        max_work_ranges = max_work_ranges.max(work.ranges.len());
        max_draw_entries = max_draw_entries.max(driver.renderer.last_draw_entries());
        if pace_ms > 0 {
            std::thread::sleep(std::time::Duration::from_millis(pace_ms));
        }
        let _ = driver.ctx.device().poll(wgpu::PollType::Poll);
        if first_exact.is_none()
            && driver.state.current_display_exact(
                ContentVersion::new(sample.data_sig, sample.style_sig),
                &last_u,
                driver.viewport,
            )
        {
            first_exact = Some((i + 1, command_started.elapsed().as_secs_f64() * 1000.0));
        }
    }
    let input_ms = start.elapsed().as_secs_f64() * 1000.0;
    let settle_started = Instant::now();
    // 回到同一基础视口停稳收敛，保证下一阶段从相同视口出发。
    let base_u = make_pr_uniforms(
        driver.doc.data.model.as_ref(),
        base_scroll,
        base_ppu,
        driver.viewport.0 as f32,
        driver.viewport.1 as f32,
    );
    let (_, _, converged) = driver.settle_exact(&base_u, 600, true);
    let settle_ms = settle_started.elapsed().as_secs_f64() * 1000.0;
    let converge_ms = command_started.elapsed().as_secs_f64() * 1000.0;
    let perf_after = driver.state.perf_snapshot();
    let partial_after = driver.state.partial_refresh_stats();
    let workspace_after = driver.renderer.cull_workspace_stats();
    summarize_metrics(
        &cpu_frames,
        first_exact,
        converged,
        command_ms,
        input_ms,
        settle_ms,
        converge_ms,
        &perf_before,
        &perf_after,
        partial_before,
        partial_after,
        max_clamp,
        uploads,
        max_work_chunks,
        max_work_ranges,
        max_draw_entries,
        workspace_after.peak_bytes as f64 / 1_048_576.0,
        workspace_after.resident_bytes as f64 / 1_048_576.0,
        workspace_after
            .allocations
            .saturating_sub(workspace_before.allocations),
        percentile_ms(sig_frames, 0.5),
        percentile_ms(upload_frames, 0.5),
        percentile_ms(prep_frames, 0.5),
        percentile_ms(state_frames, 0.5),
    )
}

fn run_scroll_trajectory(
    driver: &mut BenchDriver,
    base_scroll: f64,
    base_ppu: f64,
    zoom: bool,
    frames: usize,
    pace_ms: u64,
) -> ScrollMetrics {
    let started = Instant::now();
    run_scroll_trajectory_timed(
        driver,
        base_scroll,
        base_ppu,
        zoom,
        frames,
        pace_ms,
        started,
        0.0,
    )
}

fn select_range_notes(
    model: &YinModel,
    keys: std::ops::RangeInclusive<u8>,
    tick_lo: u32,
    tick_hi: u32,
    limit: usize,
) -> Vec<(u8, yinhe_types::Note)> {
    let mut out = Vec::new();
    for key in keys {
        for note in model.notes[key as usize].range(tick_lo, tick_hi) {
            if note.start_tick < tick_lo || note.start_tick >= tick_hi {
                continue;
            }
            out.push((key, *note));
            if out.len() >= limit {
                return out;
            }
        }
    }
    out
}

fn selection_for_notes(notes: &[(u8, yinhe_types::Note)], include_all_rects: bool) -> Selection {
    let mut sel = Selection::default();
    let mut by_key: HashMap<u8, (u32, u32)> = HashMap::new();
    for &(key, n) in notes {
        let e = by_key.entry(key).or_insert((n.start_tick, n.end_tick));
        e.0 = e.0.min(n.start_tick);
        e.1 = e.1.max(n.end_tick.saturating_add(1));
    }
    for (key, (lo, hi)) in by_key {
        sel.add_scan_rect((lo, hi, key, key, 0, u16::MAX));
    }
    let ids = notes.iter().map(|(_, n)| n.id);
    sel.set_members(ids);
    let _ = include_all_rects;
    sel
}

fn pick_explicit_members(mut selection: Selection, notes: &[(u8, yinhe_types::Note)]) -> Selection {
    let ids = notes.iter().step_by(2).map(|(_, n)| n.id);
    selection.set_members(ids);
    selection
}

fn operation_latency(
    driver: &mut BenchDriver,
    uniforms: &Uniforms,
    label: &str,
    op: Box<dyn FnOnce(&mut BenchDriver)>,
) -> OperationMetrics {
    let metrics = driver.timed_operation(uniforms, label, |d| op(d));
    eprintln!(
        "[ab][interaction] op={label} command_ms={:.2} first_exact_ms={:?} converge_ms={:.2} frames={} exact_ok={}",
        metrics.command_ms,
        metrics.first_exact_ms.map(|v| (v * 100.0).round() / 100.0),
        metrics.converge_ms,
        metrics.frames,
        metrics.exact,
    );
    metrics
}

fn stats_ms(mut v: Vec<f64>) -> (f64, f64, f64, f64) {
    if v.is_empty() {
        return (0.0, 0.0, 0.0, 0.0);
    }
    v.sort_by(|a, b| a.total_cmp(b));
    let n = v.len();
    let p = |q: f64| {
        v[((n as f64 * q).ceil() as usize)
            .saturating_sub(1)
            .min(n - 1)]
    };
    (p(0.50), p(0.95), p(0.99), v[n - 1])
}

fn fmt_stats(v: Vec<f64>) -> String {
    let (p50, p95, p99, max) = stats_ms(v);
    format!("p50={p50:.3} p95={p95:.3} p99={p99:.3} max={max:.3}")
}

/// Raw 44M / 关闭 LOD 下面板系统与真实 PR 同帧的轻量交互场景：
/// 多处同显、分组动画、任务调参、编辑/Undo/Redo 后滚动。输出各阶段
/// Raw 帧耗时/收敛、面板 UI 帧耗时、摘要扫描次数与 RSS。
#[test]
#[ignore = "需要本地 Broken World 44M MIDI 与真实 GPU；面板系统 Raw 轻量交互场景（release）"]
fn panel_raw_bench() {
    use crate::edit_hud::{EditHudHost, HudContext};
    use crate::tool::Tool;
    use std::time::Duration;
    let scene = load_scene();
    let Some(wgpu_state) = gpu_device() else {
        eprintln!("[panel_raw] no wgpu adapter; skipped");
        return;
    };
    let device = wgpu_state.device.clone();
    let vp = (scene.pr_w as u32, scene.pr_h as u32);
    let ppu = scene.ppu;
    let pr_w = scene.pr_w;
    let pr_h = scene.pr_h;
    let main_w = f64::from(pr_w) - f64::from(PR_KW);
    let base_scroll = (scene.center_tick * ppu - main_w * 0.5).max(0.0);
    let tick_lo = (base_scroll / ppu).floor().max(0.0) as u32;
    let tick_hi = ((base_scroll + main_w) / ppu).ceil().max(0.0) as u32;
    let visible = select_range_notes(&scene.model, 32..=96, tick_lo, tick_hi, 3000);
    let Some((first_key, first_note)) = visible.first().copied() else {
        eprintln!("[panel_raw] no visible notes");
        return;
    };

    let mut driver =
        BenchDriver::new_with_lod(&wgpu_state, vp, Arc::clone(&scene.model), None, false);
    assert!(!driver.lod_enabled, "Raw 场景必须关闭 LOD");
    let base_u = make_pr_uniforms(driver.doc.data.model.as_ref(), base_scroll, ppu, pr_w, pr_h);
    let _ = driver.frame(&base_u, true);
    wait_gpu(&device);
    let (settle_frames, settle_ms, settle_ok) = driver.settle_exact(&base_u, 600, true);
    assert!(settle_ok, "初始 Raw 画面应收敛");

    // 构造可见选区（显式成员 + 扫描矩形），供统计同显/任务调参/编辑撤销使用。
    let mut sel = yinhe_core::Selection::default();
    let mut by_key: HashMap<u8, (u32, u32)> = HashMap::new();
    for &(key, n) in &visible {
        let e = by_key.entry(key).or_insert((n.start_tick, n.end_tick));
        e.0 = e.0.min(n.start_tick);
        e.1 = e.1.max(n.end_tick.saturating_add(1));
    }
    for (key, (lo, hi)) in &by_key {
        sel.add_scan_rect((*lo, *hi, *key, *key, 0, u16::MAX));
    }
    sel.set_members(visible.iter().map(|(_, n)| n.id));
    driver.doc.edit.selected = sel.clone();
    let mut sel_rect = yinhe_editor_core::edit_state::SelRectState::default();
    sel_rect.push_rect((f64::from(tick_lo), f64::from(tick_hi), 32, 96), false);
    driver.doc.edit.sel_rect = sel_rect.clone();
    let _ = first_key;
    let _ = first_note;

    // 同一套 egui 上下文、字体与主题；HUD / 侧栏真实绘制入口。
    let ctx = egui::Context::default();
    crate::fonts::install(&ctx, crate::fonts::WEIGHT_MEDIUM, "zh-CN");
    crate::theme::apply_to_ctx(&ctx);
    let mut prefs = yinhe_editor_core::audio_settings::layout::EditHudPreferences {
        groups: yinhe_editor_core::right_panel_layout::RightPanelLayout {
            columns: vec![yinhe_editor_core::right_panel_layout::PanelColumn {
                tabs: vec![yinhe_editor_core::right_panel_layout::PanelKind::Selection],
                active: 0,
                height_weight: 1.0,
                collapsed: false,
            }],
        },
        ..Default::default()
    };
    let mut host = EditHudHost::default();
    host.nav.catalog_input = crate::panel_catalog::CatalogAvailabilityInput {
        has_doc: true,
        selection_available: true,
        active_task: None,
        commands_blocked: false,
    };
    let resting = HudContext::Resting {
        project_notes: driver.doc.data.model.view_note_count(),
    };
    let mut right_layout = yinhe_editor_core::right_panel_layout::RightPanelLayout {
        columns: vec![yinhe_editor_core::right_panel_layout::PanelColumn::single(
            yinhe_editor_core::right_panel_layout::PanelKind::Selection,
        )],
    };
    let mut other_layout = yinhe_editor_core::right_panel_layout::RightPanelLayout::default();
    let mut settings = crate::audio_settings::AudioSettings::default();
    settings.layout.right_panel_layout = right_layout.clone();
    let mut browser = crate::right_panel::event_browser::EventBrowserState::default();
    let mut info = None;
    let mut right_width = 360.0f32;
    let mut right_tab = Some(crate::panel_state::RightTab::Info);
    let view = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(900.0, 650.0));
    let right_rect = egui::Rect::from_min_max(egui::pos2(900.0, 0.0), egui::pos2(1280.0, 700.0));

    let mut ui_frame =
        |frame: u64,
         driver: &mut BenchDriver,
         prefs: &mut yinhe_editor_core::audio_settings::layout::EditHudPreferences,
         host: &mut EditHudHost,
         context: &HudContext,
         right_layout: &mut yinhe_editor_core::right_panel_layout::RightPanelLayout,
         other_layout: &mut yinhe_editor_core::right_panel_layout::RightPanelLayout,
         settings: &mut crate::audio_settings::AudioSettings,
         browser: &mut crate::right_panel::event_browser::EventBrowserState,
         info: &mut Option<crate::panel_state::InfoContent>|
         -> f64 {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 720.0),
                )),
                time: Some(frame as f64 / 60.0),
                predicted_dt: 1.0 / 60.0,
                ..Default::default()
            };
            let target = crate::selection::note_fields::FieldTargetKey::from_doc(&driver.doc);
            let t0 = Instant::now();
            let mut out = ctx.run_ui(raw, |ui| {
                let _ = crate::edit_hud::show_panel_with_doc(
                    ui.ctx(),
                    view,
                    context,
                    Some(target),
                    prefs,
                    host,
                    Some(&driver.doc),
                );
                let r = crate::right_panel::show_system(
                    ui,
                    right_rect,
                    &mut right_width,
                    &mut right_tab,
                    right_layout,
                    other_layout,
                    false,
                    yinhe_editor_core::profile::Profile::Daw,
                    Some(&mut driver.doc),
                    Some(settings),
                    None,
                    browser,
                    info,
                    None,
                    Some(host),
                    Tool::Select,
                    yinhe_editor_core::audio_settings::ui_session::PanelContainer::Right,
                    None,
                    None,
                );
                std::hint::black_box(r.temp_close);
            });
            out.textures_delta.clear();
            t0.elapsed().as_secs_f64() * 1000.0
        };

    // 1) 多处同显：HUD 与右侧栏同时显示 Selection 统计，并驱动真实 Raw PR 帧。
    crate::selection::panel::reset_summary_cache_misses_for_test();
    let mut combined_ms = Vec::new();
    let mut raw_ms = Vec::new();
    let mut panel_ms = Vec::new();
    for frame in 0..30u64 {
        let t = Instant::now();
        let _ = driver.frame(&base_u, true);
        raw_ms.push(t.elapsed().as_secs_f64() * 1000.0);
        let p = ui_frame(
            frame,
            &mut driver,
            &mut prefs,
            &mut host,
            &resting,
            &mut right_layout,
            &mut other_layout,
            &mut settings,
            &mut browser,
            &mut info,
        );
        panel_ms.push(p);
        combined_ms.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    let misses = crate::selection::panel::summary_cache_misses_for_test();
    assert_eq!(misses, 1, "HUD 与侧栏同显 Selection 统计只应扫描一次");
    let (multi_data_sig, multi_style_sig) = driver.signatures();
    let multi_exact = driver.state.current_display_exact(
        ContentVersion::new(multi_data_sig, multi_style_sig),
        &base_u,
        driver.viewport,
    );
    eprintln!(
        "[panel_raw][multi_display] ui={} raw={} combined={} summary_misses={misses} raw_exact={multi_exact} rss_mb={:.1}",
        fmt_stats(panel_ms.clone()),
        fmt_stats(raw_ms.clone()),
        fmt_stats(combined_ms.clone()),
        current_rss_mb(),
    );

    // 2) 多组动画：HUD 两组连续折叠/反向，同时 Raw 每帧滚动。
    prefs.groups.columns = vec![
        yinhe_editor_core::right_panel_layout::PanelColumn {
            tabs: vec![yinhe_editor_core::right_panel_layout::PanelKind::Summary],
            active: 0,
            height_weight: 2.0,
            collapsed: false,
        },
        yinhe_editor_core::right_panel_layout::PanelColumn {
            tabs: vec![yinhe_editor_core::right_panel_layout::PanelKind::Song],
            active: 0,
            height_weight: 1.0,
            collapsed: false,
        },
    ];
    let mut anim_panel_ms = Vec::new();
    let mut anim_raw_ms = Vec::new();
    let mut anim_combined = Vec::new();
    let mut scroll_x = base_scroll;
    for frame in 0..60u64 {
        prefs.groups.columns[1].collapsed = match frame {
            0..=5 => false,
            6..=8 => true,
            9..=11 => false,
            12..=14 => true,
            _ => false,
        };
        scroll_x += 1.0;
        let u = make_pr_uniforms(driver.doc.data.model.as_ref(), scroll_x, ppu, pr_w, pr_h);
        let t = Instant::now();
        let _ = driver.frame(&u, true);
        anim_raw_ms.push(t.elapsed().as_secs_f64() * 1000.0);
        let p = ui_frame(
            100 + frame,
            &mut driver,
            &mut prefs,
            &mut host,
            &resting,
            &mut right_layout,
            &mut other_layout,
            &mut settings,
            &mut browser,
            &mut info,
        );
        anim_panel_ms.push(p);
        anim_combined.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    assert_eq!(prefs.groups.columns[0].height_weight, 2.0);
    assert_eq!(prefs.groups.columns[1].height_weight, 1.0);
    let settle_u = make_pr_uniforms(driver.doc.data.model.as_ref(), scroll_x, ppu, pr_w, pr_h);
    let (_, _, anim_settle_ok) = driver.settle_exact(&settle_u, 600, true);
    eprintln!(
        "[panel_raw][group_animation] ui={} raw={} combined={} weights=2:1 settle_ok={anim_settle_ok} rss_mb={:.1}",
        fmt_stats(anim_panel_ms),
        fmt_stats(anim_raw_ms),
        fmt_stats(anim_combined),
        current_rss_mb(),
    );

    // 3) 任务调参：真实 Selection 上启动 QuantizeTask，逐轮改强度并渲染任务面板。
    prefs.groups.columns = vec![yinhe_editor_core::right_panel_layout::PanelColumn::single(
        yinhe_editor_core::right_panel_layout::PanelKind::Selection,
    )];
    let task = crate::edit_hud::PrecisionTask::Quantize(
        crate::edit_hud::precision::QuantizeTask::start(
            &driver.doc,
            egui::ViewportId::ROOT,
            &driver.doc.edit.selected,
            sel_rect.clone(),
        )
        .expect("quantize task start"),
    );
    host.precision_task = Some(task);
    host.task_host = yinhe_editor_core::audio_settings::ui_session::PanelContainer::Hud;
    host.nav.temp_task_active = true;
    let task_context = HudContext::Precision {
        kind: crate::edit_hud::PrecisionKind::Quantize,
        target_count: visible.len(),
    };
    let mut tune_ms = Vec::new();
    let mut tune_panel_ms = Vec::new();
    let mut tune_combined = Vec::new();
    let mut peak_ghost_v = 0usize;
    let ghost_window = ((tick_lo as f64 * 0.9) as u32, (tick_hi as f64 * 1.1) as u32);
    for i in 0..20u64 {
        let t = Instant::now();
        if let Some(crate::edit_hud::PrecisionTask::Quantize(q)) = host.precision_task.as_mut() {
            q.strength = [100, 75, 50, 25][i as usize % 4];
            q.quantize_length = i % 2 == 0;
            q.preview_dirty = true;
            q.refresh();
            let ghosts = q.ghost_notes_in_window(32, 96, ghost_window.0, ghost_window.1);
            peak_ghost_v = peak_ghost_v.max(ghosts.len());
            std::hint::black_box(ghosts);
        }
        tune_ms.push(t.elapsed().as_secs_f64() * 1000.0);
        let t2 = Instant::now();
        let _ = driver.frame(&base_u, true);
        let p = ui_frame(
            200 + i,
            &mut driver,
            &mut prefs,
            &mut host,
            &task_context,
            &mut right_layout,
            &mut other_layout,
            &mut settings,
            &mut browser,
            &mut info,
        );
        tune_panel_ms.push(p);
        tune_combined.push(t2.elapsed().as_secs_f64() * 1000.0);
    }
    let task_active = host.precision_task.is_some();
    // 退出任务，不改工程；后续编辑/撤销单独验证。
    host.precision_task = None;
    host.nav.temp_task_active = false;
    assert!(task_active, "调参期间任务应保持活动");
    eprintln!(
        "[panel_raw][task_tune] selected_notes={} peak_ghost_v={peak_ghost_v} tune={} ui={} raw+ui={} rss_mb={:.1}",
        visible.len(),
        fmt_stats(tune_ms),
        fmt_stats(tune_panel_ms),
        fmt_stats(tune_combined),
        current_rss_mb(),
    );

    // 4) 编辑 / Undo / Redo 后立即滚动：同一滚动轨迹，Raw 与面板同帧。
    let mut trajectory =
        |label: &str,
         driver: &mut BenchDriver,
         prefs: &mut yinhe_editor_core::audio_settings::layout::EditHudPreferences,
         host: &mut EditHudHost,
         right_layout: &mut yinhe_editor_core::right_panel_layout::RightPanelLayout,
         other_layout: &mut yinhe_editor_core::right_panel_layout::RightPanelLayout,
         settings: &mut crate::audio_settings::AudioSettings,
         browser: &mut crate::right_panel::event_browser::EventBrowserState,
         info: &mut Option<crate::panel_state::InfoContent>,
         frame_base: u64|
         -> (bool, usize) {
            let offsets = [0.0f64, 3.0, 6.0, 9.0, 6.0, 3.0, 0.0, -3.0, -6.0, -3.0];
            let mut raw_frames = Vec::new();
            let mut ui_frames = Vec::new();
            let mut combined = Vec::new();
            let mut first_exact = None;
            let mut uploads = 0usize;
            let center_tick = (base_scroll + main_w * 0.5) / ppu;
            for i in 0..12usize {
                let offset = offsets[i % offsets.len()];
                let sx = (center_tick * ppu - main_w * 0.5 + offset).max(0.0);
                let u = make_pr_uniforms(driver.doc.data.model.as_ref(), sx, ppu, pr_w, pr_h);
                let t = Instant::now();
                let sample = driver.frame(&u, true);
                raw_frames.push(t.elapsed().as_secs_f64() * 1000.0);
                if sample.upload.action_code() != 0 {
                    uploads += 1;
                }
                if first_exact.is_none()
                    && driver.state.current_display_exact(
                        ContentVersion::new(sample.data_sig, sample.style_sig),
                        &u,
                        driver.viewport,
                    )
                {
                    first_exact = Some(i + 1);
                }
                let p = ui_frame(
                    frame_base + i as u64,
                    driver,
                    prefs,
                    host,
                    &resting,
                    right_layout,
                    other_layout,
                    settings,
                    browser,
                    info,
                );
                ui_frames.push(p);
                combined.push(t.elapsed().as_secs_f64() * 1000.0);
                let _ = driver.ctx.device().poll(wgpu::PollType::Poll);
            }
            let stop_u =
                make_pr_uniforms(driver.doc.data.model.as_ref(), base_scroll, ppu, pr_w, pr_h);
            let (sf, sm, ok) = driver.settle_exact(&stop_u, 600, true);
            eprintln!(
                "[panel_raw][{label}] raw={} ui={} combined={} first_exact_frame={:?} settle_frames={sf} settle_ok={ok} settle_ms={sm:.3} uploads={uploads} rss_mb={:.1}",
                fmt_stats(raw_frames),
                fmt_stats(ui_frames),
                fmt_stats(combined),
                first_exact,
                current_rss_mb(),
            );
            (ok, uploads)
        };
    let t = Instant::now();
    let before = driver.doc.capture_snapshot();
    let action = driver.doc.adjust_selected_velocity(7);
    let committed = commit_bench_edit(&mut driver.doc, action, "panel-raw-edit", before);
    let edit_cmd_ms = t.elapsed().as_secs_f64() * 1000.0;
    assert!(committed, "选区编辑应产生动作");
    let settle_u = make_pr_uniforms(driver.doc.data.model.as_ref(), base_scroll, ppu, pr_w, pr_h);
    let (_, _, edit_ok) = driver.settle_exact(&settle_u, 600, true);
    eprintln!(
        "[panel_raw][edit] command_ms={edit_cmd_ms:.3} settle_ok={edit_ok} selected_notes={}",
        visible.len()
    );
    let (edit_scroll_ok, edit_uploads) = trajectory(
        "edit_scroll",
        &mut driver,
        &mut prefs,
        &mut host,
        &mut right_layout,
        &mut other_layout,
        &mut settings,
        &mut browser,
        &mut info,
        300,
    );
    let u = Instant::now();
    let undo_effect = bench_undo(&mut driver.doc);
    let undo_cmd_ms = u.elapsed().as_secs_f64() * 1000.0;
    assert!(undo_effect.changed, "Undo 应生效");
    eprintln!("[panel_raw][undo] command_ms={undo_cmd_ms:.3}");
    let (undo_scroll_ok, undo_uploads) = trajectory(
        "undo_scroll",
        &mut driver,
        &mut prefs,
        &mut host,
        &mut right_layout,
        &mut other_layout,
        &mut settings,
        &mut browser,
        &mut info,
        400,
    );
    let r = Instant::now();
    let redo_effect = bench_redo(&mut driver.doc);
    let redo_cmd_ms = r.elapsed().as_secs_f64() * 1000.0;
    assert!(redo_effect.changed, "Redo 应生效");
    eprintln!("[panel_raw][redo] command_ms={redo_cmd_ms:.3}");
    let (redo_scroll_ok, redo_uploads) = trajectory(
        "redo_scroll",
        &mut driver,
        &mut prefs,
        &mut host,
        &mut right_layout,
        &mut other_layout,
        &mut settings,
        &mut browser,
        &mut info,
        500,
    );
    assert!(
        edit_scroll_ok && undo_scroll_ok && redo_scroll_ok,
        "编辑/Undo/Redo 后滚动应全部收敛"
    );
    let _ = (edit_uploads, undo_uploads, redo_uploads);
    let _ = Duration::from_millis(0);
    eprintln!(
        "[panel_raw][done] initial_settle_frames={settle_frames} initial_settle_ms={settle_ms:.2} rss_mb={:.1}",
        current_rss_mb()
    );
}

#[test]
#[ignore = "需要本地 Broken World 44M MIDI 与真实 GPU（release 运行，可能较长）"]
fn interaction_ab_bench() {
    #[cfg(feature = "tracy")]
    let _tracy = tracy_client::Client::start();
    let scene = load_scene();
    let Some(wgpu_state) = gpu_device() else {
        eprintln!("[ab][interaction] no wgpu adapter; skipped");
        return;
    };
    log_memory("interaction_after_parse");
    let device = wgpu_state.device.clone();
    let vp = (scene.pr_w as u32, scene.pr_h as u32);
    let ppu = scene.ppu;
    let main_w = f64::from(scene.pr_w) - f64::from(PR_KW);
    let base_scroll = (scene.center_tick * ppu - main_w * 0.5).max(0.0);
    let tick_lo = (base_scroll / ppu).floor().max(0.0) as u32;
    let tick_hi = ((base_scroll + main_w) / ppu).ceil().max(0.0) as u32;
    let visible = select_range_notes(&scene.model, 32..=96, tick_lo, tick_hi, 3000);
    let Some((base_key, base_note)) = visible.first().copied() else {
        eprintln!("[ab][interaction] no visible notes");
        return;
    };
    eprintln!(
        "[ab][interaction] visible_candidates={} base_note_key={base_key} tick_lo={tick_lo} tick_hi={tick_hi}",
        visible.len()
    );
    let mut driver = BenchDriver::new(&wgpu_state, vp, Arc::clone(&scene.model), None);
    let base_u = make_pr_uniforms(
        driver.doc.data.model.as_ref(),
        base_scroll,
        ppu,
        scene.pr_w,
        scene.pr_h,
    );
    let first = driver.frame(&base_u, true);
    wait_gpu(&device);
    let (_, _, ok) = driver.settle_exact(&base_u, 600, true);
    assert!(ok, "初始全轨应精确显示");
    let _ = first;
    let traj_frames = env_usize("YIN_AB_FRAMES", 12);
    let pace_ms = env_u64("YIN_AB_PACE_MS", 16);

    // ── 单音符 gate 编辑 + 严格 A/B ──
    let note = *driver.doc.data.model.notes[base_key as usize]
        .iter()
        .find(|n| n.id == base_note.id)
        .unwrap();
    let mut single_sel = selection_for_notes(&[(base_key, note)], false);
    single_sel.set_members([note.id]);
    driver.doc.edit.selected = single_sel;
    let run_case = |driver: &mut BenchDriver, case: &str, op: Box<dyn FnOnce(&mut BenchDriver)>| {
        let baseline = run_scroll_trajectory(driver, base_scroll, ppu, false, traj_frames, pace_ms);
        baseline.print(case, "before_edit_scroll");
        let edit_metrics = operation_latency(driver, &base_u, &format!("{case}_edit_settle"), op);
        assert!(edit_metrics.exact, "{case}: 编辑后应精确收敛");
        let undo_started = Instant::now();
        bench_undo(&mut driver.doc);
        let undo_command_ms = undo_started.elapsed().as_secs_f64() * 1000.0;
        let immediate = run_scroll_trajectory_timed(
            driver,
            base_scroll,
            ppu,
            false,
            traj_frames,
            pace_ms,
            undo_started,
            undo_command_ms,
        );
        immediate.print(case, "undo_immediate_scroll");
        let _ = driver.settle_exact(&base_u, 600, true);
        let settled = run_scroll_trajectory(driver, base_scroll, ppu, false, traj_frames, pace_ms);
        settled.print(case, "undo_settled_scroll");
        driver.doc.edit.selected.clear();
        let cleared = run_scroll_trajectory(driver, base_scroll, ppu, false, traj_frames, pace_ms);
        cleared.print(case, "undo_clear_selection_scroll");
        let redo_started = Instant::now();
        bench_redo(&mut driver.doc);
        let redo_command_ms = redo_started.elapsed().as_secs_f64() * 1000.0;
        let redo = run_scroll_trajectory_timed(
            driver,
            base_scroll,
            ppu,
            false,
            traj_frames,
            pace_ms,
            redo_started,
            redo_command_ms,
        );
        redo.print(case, "redo_immediate_scroll");
        let repeat_started = Instant::now();
        for _ in 0..2 {
            bench_undo(&mut driver.doc);
            bench_redo(&mut driver.doc);
        }
        let repeat_command_ms = repeat_started.elapsed().as_secs_f64() * 1000.0;
        let repeat = run_scroll_trajectory_timed(
            driver,
            base_scroll,
            ppu,
            false,
            traj_frames,
            pace_ms,
            repeat_started,
            repeat_command_ms,
        );
        repeat.print(case, "repeated_undo_redo_scroll");
        let final_undo = operation_latency(
            driver,
            &base_u,
            &format!("{case}_final_undo_settle"),
            Box::new(|d| {
                bench_undo(&mut d.doc);
            }),
        );
        assert!(final_undo.exact, "{case}: 最终 Undo 后应精确收敛");
        driver.doc.edit.selected.clear();
    };
    let note = *driver.doc.data.model.notes[base_key as usize]
        .iter()
        .find(|n| n.id == base_note.id)
        .unwrap();
    run_case(
        &mut driver,
        "single_note",
        Box::new(move |d| {
            let before = d.doc.capture_snapshot();
            let action = d.doc.set_note_end_tick(
                base_key,
                note.start_tick,
                note.track,
                note.id,
                note.end_tick.saturating_add(20),
            );
            commit_bench_edit(&mut d.doc, action, "ab-single", before);
        }),
    );

    // ── 3000 音符选区编辑 ──
    let selected_3000: Vec<(u8, yinhe_types::Note)> = visible
        .iter()
        .filter_map(|(key, n)| {
            let current = driver.doc.data.model.notes[*key as usize]
                .iter()
                .find(|x| x.id == n.id)
                .copied()?;
            Some((*key, current))
        })
        .collect();
    driver.doc.edit.selected = selection_for_notes(&selected_3000, true);
    eprintln!(
        "[ab][interaction] selected_3000_count={}",
        selected_3000.len()
    );
    let explicit_notes = selected_3000.clone();
    run_case(
        &mut driver,
        "notes_3000",
        Box::new(move |d| {
            let before = d.doc.capture_snapshot();
            let action = d.doc.adjust_selected_velocity(10);
            commit_bench_edit(&mut d.doc, action, "ab-3000", before);
        }),
    );

    // ── 复杂显式成员选区（矩形覆盖 3000，成员只选一半）─
    let current_sel_notes: Vec<(u8, yinhe_types::Note)> = explicit_notes
        .iter()
        .filter_map(|(key, n)| {
            let current = driver.doc.data.model.notes[*key as usize]
                .iter()
                .find(|x| x.id == n.id)
                .copied()?;
            Some((*key, current))
        })
        .collect();
    let mut complex_sel = selection_for_notes(&current_sel_notes, true);
    complex_sel = pick_explicit_members(complex_sel, &current_sel_notes);
    driver.doc.edit.selected = complex_sel;
    run_case(
        &mut driver,
        "explicit_members",
        Box::new(move |d| {
            let before = d.doc.capture_snapshot();
            let action = d.doc.adjust_selected_velocity(-10);
            commit_bench_edit(&mut d.doc, action, "ab-explicit", before);
        }),
    );

    // ── 跨键移动 ──
    let move_note = *driver.doc.data.model.notes[base_key as usize]
        .iter()
        .find(|n| n.id == base_note.id)
        .unwrap();
    let mut move_sel = selection_for_notes(&[(base_key, move_note)], true);
    move_sel.set_members([move_note.id]);
    driver.doc.edit.selected = move_sel;
    driver.doc.edit.allow_overlapping_notes = true;
    run_case(
        &mut driver,
        "cross_key_move",
        Box::new(move |d| {
            let before = d.doc.capture_snapshot();
            let action = d.doc.move_selected_notes(0, 1);
            commit_bench_edit(&mut d.doc, action, "ab-move", before);
        }),
    );
    driver.doc.edit.allow_overlapping_notes = false;

    // ── 缩放轨迹：编辑后 Undo 立即缩放、Redo 立即缩放 ──
    driver.doc.edit.selected.clear();
    let zoom_baseline =
        run_scroll_trajectory(&mut driver, base_scroll, ppu, true, traj_frames, pace_ms);
    zoom_baseline.print("zoom", "before_edit_zoom_scroll");
    let zoom_note = *driver.doc.data.model.notes[base_key as usize]
        .iter()
        .find(|n| n.id == base_note.id)
        .unwrap();
    let zoom_edit = operation_latency(
        &mut driver,
        &base_u,
        "zoom_edit_settle",
        Box::new(move |d| {
            let before = d.doc.capture_snapshot();
            let action = d.doc.set_note_end_tick(
                base_key,
                zoom_note.start_tick,
                zoom_note.track,
                zoom_note.id,
                zoom_note.end_tick.saturating_add(20),
            );
            commit_bench_edit(&mut d.doc, action, "ab-zoom-edit", before);
        }),
    );
    assert!(zoom_edit.exact, "zoom: 编辑后应精确收敛");
    let undo_started = Instant::now();
    bench_undo(&mut driver.doc);
    let undo_command_ms = undo_started.elapsed().as_secs_f64() * 1000.0;
    let zoom_after = run_scroll_trajectory_timed(
        &mut driver,
        base_scroll,
        ppu,
        true,
        traj_frames,
        pace_ms,
        undo_started,
        undo_command_ms,
    );
    zoom_after.print("zoom", "undo_immediate_zoom_scroll");
    let redo_started = Instant::now();
    bench_redo(&mut driver.doc);
    let redo_command_ms = redo_started.elapsed().as_secs_f64() * 1000.0;
    let zoom_redo = run_scroll_trajectory_timed(
        &mut driver,
        base_scroll,
        ppu,
        true,
        traj_frames,
        pace_ms,
        redo_started,
        redo_command_ms,
    );
    zoom_redo.print("zoom", "redo_immediate_zoom_scroll");
    let zoom_restore = operation_latency(
        &mut driver,
        &base_u,
        "zoom_restore_undo_settle",
        Box::new(|d| {
            bench_undo(&mut d.doc);
        }),
    );
    assert!(zoom_restore.exact, "zoom: 恢复 Undo 后应精确收敛");

    // ── 删除/恢复 ──
    let del_note = *driver.doc.data.model.notes[base_key as usize]
        .iter()
        .find(|n| n.id == base_note.id)
        .unwrap();
    let mut del_sel = selection_for_notes(&[(base_key, del_note)], true);
    del_sel.set_members([del_note.id]);
    driver.doc.edit.selected = del_sel;
    run_case(
        &mut driver,
        "delete_restore",
        Box::new(move |d| {
            let before = d.doc.capture_snapshot();
            let action = d.doc.delete_selected();
            commit_bench_edit(&mut d.doc, action, "ab-delete", before);
        }),
    );

    // ── 连续 Undo/Redo 期间逐帧绘制 + 视口持续变化 ──
    driver.doc.edit.selected.clear();
    let cont_note = *driver.doc.data.model.notes[base_key as usize]
        .iter()
        .find(|n| n.id == base_note.id)
        .unwrap();
    let before = driver.doc.capture_snapshot();
    let action = driver.doc.set_note_end_tick(
        base_key,
        cont_note.start_tick,
        cont_note.track,
        cont_note.id,
        cont_note.end_tick.saturating_add(30),
    );
    commit_bench_edit(&mut driver.doc, action, "ab-continuous", before);
    let _ = driver.settle_exact(&base_u, 600, true);
    driver.state.reset_perf_window();
    let perf_before = driver.state.perf_snapshot();
    let partial_before = driver.state.partial_refresh_stats();
    let command_total_start = Instant::now();
    let mut command_ms = Vec::new();
    let mut command_total_ms = 0.0;
    let mut frame_wall_ms = Vec::new();
    let mut frame_draw_wait_ms = Vec::new();
    let mut exact_in_flight = 0usize;
    let mut non_exact_in_flight = 0usize;
    let mut last_command_started = command_total_start;
    let cont_frames = env_usize("YIN_AB_CONT_FRAMES", 24);
    for i in 0..cont_frames {
        let cmd_start = Instant::now();
        last_command_started = cmd_start;
        if i % 2 == 0 {
            bench_undo(&mut driver.doc);
        } else {
            bench_redo(&mut driver.doc);
        }
        let cmd_ms = cmd_start.elapsed().as_secs_f64() * 1000.0;
        command_ms.push(cmd_ms);
        command_total_ms += cmd_ms;
        let zoom_factor = 1.0 + 0.03 * ((i as f32 * 0.7).sin());
        let scroll = (base_scroll + ((i as f64 % 5.0) - 2.0) * 80.0 + i as f64 * 2.0).max(0.0);
        let u = make_pr_uniforms(
            driver.doc.data.model.as_ref(),
            scroll,
            ppu * f64::from(zoom_factor),
            scene.pr_w,
            scene.pr_h,
        );
        let f_start = Instant::now();
        let sample = driver.frame(&u, true);
        wait_gpu(&device);
        frame_draw_wait_ms.push(f_start.elapsed().as_secs_f64() * 1000.0);
        frame_wall_ms.push(cmd_start.elapsed().as_secs_f64() * 1000.0);
        if driver.state.current_display_exact(
            ContentVersion::new(sample.data_sig, sample.style_sig),
            &u,
            driver.viewport,
        ) {
            exact_in_flight += 1;
        } else {
            non_exact_in_flight += 1;
        }
    }
    let command_total_wall = command_total_start.elapsed().as_secs_f64() * 1000.0;
    let settle_started = Instant::now();
    let (settle_frames, _, settle_ok) = driver.settle_exact(&base_u, 600, true);
    let settle_ms = settle_started.elapsed().as_secs_f64() * 1000.0;
    let last_command_converge_ms = last_command_started.elapsed().as_secs_f64() * 1000.0;
    let perf_after = driver.state.perf_snapshot();
    let partial_after = driver.state.partial_refresh_stats();
    let pct = |doc: &[f64], q: f64| percentile_ms(doc.to_vec(), q);
    let max_of = |doc: &[f64]| doc.iter().copied().fold(0.0, f64::max);
    eprintln!(
        "[ab][interaction] case=continuous_undo_redo frames={cont_frames} command_med_ms={:.2} command_max_ms={:.2} command_total_ms={command_total_ms:.2} wall_ms={command_total_wall:.2} frame_med_ms={:.2} frame_p95_ms={:.2} frame_p99_ms={:.2} frame_max_ms={:.2} draw_wait_p95_ms={:.2} draw_wait_max_ms={:.2} exact_frames={exact_in_flight} non_exact_frames={non_exact_in_flight} last_command_to_converge_ms={:.2} settle_frames={settle_frames} settle_ms={settle_ms:.2} settle_ok={settle_ok} full_redraws={} tex_updates={} partial_refreshes={} task_cancellations={} progressive_starts={}",
        pct(&command_ms, 0.5),
        max_of(&command_ms),
        pct(&frame_wall_ms, 0.5),
        pct(&frame_wall_ms, 0.95),
        pct(&frame_wall_ms, 0.99),
        max_of(&frame_wall_ms),
        pct(&frame_draw_wait_ms, 0.95),
        max_of(&frame_draw_wait_ms),
        last_command_converge_ms,
        perf_after
            .full_redraws
            .saturating_sub(perf_before.full_redraws),
        perf_after
            .texture_updates
            .saturating_sub(perf_before.texture_updates),
        partial_after.0.saturating_sub(partial_before.0),
        perf_after
            .task_cancellations
            .saturating_sub(perf_before.task_cancellations),
        perf_after
            .progressive_starts
            .saturating_sub(perf_before.progressive_starts),
    );
    assert!(settle_ok, "连续 Undo/Redo 后最终必须收敛到当前内容");

    // 命令级端到端：每条 Undo/Redo 从命令发起计时，直到首次正确显示与收敛。
    let static_commands = env_usize("YIN_AB_STATIC_COMMANDS", 12);
    let mut first_exact_ms = Vec::with_capacity(static_commands);
    let mut converge_ms = Vec::with_capacity(static_commands);
    for i in 0..static_commands {
        let label = format!(
            "continuous_undo_redo_static_{}_{}",
            if i % 2 == 0 { "undo" } else { "redo" },
            i + 1
        );
        let metrics = operation_latency(
            &mut driver,
            &base_u,
            &label,
            Box::new(move |d| {
                if i % 2 == 0 {
                    bench_undo(&mut d.doc);
                } else {
                    bench_redo(&mut d.doc);
                }
            }),
        );
        assert!(metrics.exact, "{label}: 应精确收敛");
        first_exact_ms.push(metrics.first_exact_ms.unwrap_or(metrics.converge_ms));
        converge_ms.push(metrics.converge_ms);
    }
    eprintln!(
        "[ab][interaction] case=continuous_undo_redo_static commands={static_commands} first_exact_med_ms={:.2} first_exact_p95_ms={:.2} first_exact_max_ms={:.2} converge_med_ms={:.2} converge_p95_ms={:.2} converge_p99_ms={:.2} converge_max_ms={:.2}",
        pct(&first_exact_ms, 0.5),
        pct(&first_exact_ms, 0.95),
        max_of(&first_exact_ms),
        pct(&converge_ms, 0.5),
        pct(&converge_ms, 0.95),
        pct(&converge_ms, 0.99),
        max_of(&converge_ms),
    );
    log_memory("interaction_end");
}

/// 单轨下 A 原始 / B 移动 64 音后立即 Undo / C 移动与 Undo 均收敛后，
/// 执行完全相同的连续缩放平移轨迹；同时重复第二阶段确认是否持续变慢。
/// 只复用现有 BenchDriver 与轨迹工具，不新建测试框架。
#[test]
#[ignore = "需要本地 Broken World 44M MIDI 与真实 GPU（release 运行，可能较长）"]
fn undo_single_track_pair_bench() {
    #[cfg(feature = "tracy")]
    let _tracy = tracy_client::Client::start();
    let scene = load_scene();
    let Some(wgpu_state) = gpu_device() else {
        eprintln!("[ab][undo_pair] no wgpu adapter; skipped");
        return;
    };
    let device = wgpu_state.device.clone();
    let vp = (scene.pr_w as u32, scene.pr_h as u32);
    let ppu = scene.ppu;
    let main_w = f64::from(scene.pr_w) - f64::from(PR_KW);
    let base_scroll = (scene.center_tick * ppu - main_w * 0.5).max(0.0);
    let tick_lo = (base_scroll / ppu).floor().max(0.0) as u32;
    let tick_hi = ((base_scroll + main_w) / ppu).ceil().max(0.0) as u32;
    let Some((_, anchor_note)) = find_visible_note(&scene.model, tick_lo, tick_hi, None) else {
        eprintln!("[ab][undo_pair] no visible note");
        return;
    };
    let target_track = anchor_note.track;
    let notes = select_track_notes_for_move(&scene.model, target_track, tick_lo, tick_hi, 64);
    assert!(!notes.is_empty(), "单轨可见区应有可移动音符");
    let move_key = notes[0].0;
    let lod_enabled = std::env::var("YIN_PAIR_LOD").is_ok();
    let mut driver = BenchDriver::new_with_lod(
        &wgpu_state,
        vp,
        Arc::clone(&scene.model),
        Some(target_track),
        lod_enabled,
    );
    let base_u = make_pr_uniforms(
        driver.doc.data.model.as_ref(),
        base_scroll,
        ppu,
        scene.pr_w,
        scene.pr_h,
    );
    let first = driver.frame(&base_u, true);
    wait_gpu(&device);
    let (_, _, load_ok) = driver.settle_exact(&base_u, 600, true);
    assert!(load_ok, "单轨初始画面应精确显示");
    eprintln!(
        "[ab][undo_pair] load action={:?} upload_ms={:.2} bytes={} copy={} target_track={target_track} move_notes={} move_key={move_key}",
        first.upload.action,
        first.upload_ms,
        first.note_bytes + first.copy_bytes,
        first.copy_bytes,
        notes.len(),
    );
    assert!(
        notes.len() >= 32,
        "单轨可见区应能找到成组移动音符，实际 {}",
        notes.len()
    );

    driver.doc.edit.selected = selection_for_notes(&notes, true);
    driver.doc.edit.allow_overlapping_notes = true;
    let _ = driver.settle_exact(&base_u, 600, true);
    let traj_frames = env_usize("YIN_AB_FRAMES", 24).max(16);
    let pace_ms = env_u64("YIN_AB_PACE_MS", 16);

    let state = |driver: &mut BenchDriver, label: &str| {
        let (data_sig, style_sig) = driver.signatures();
        let exact = driver.state.current_display_exact(
            ContentVersion::new(data_sig, style_sig),
            &base_u,
            driver.viewport,
        );
        let perf = driver.state.perf_snapshot();
        let up = driver.renderer.gpu_upload_stats();
        let ws = driver.renderer.cull_workspace_stats();
        let uploaded = driver.sync.uploaded_tracks.iter().filter(|&&v| v).count();
        eprintln!(
            "[ab][undo_pair] state={label} doc_rev={} pending_deltas={} sync_done_rev={} uploaded_tracks={uploaded} exact={exact} upload_bytes={}/{} copy={} calls={}/{} ws_alloc={} ws_res_mb={:.2} ws_peak_mb={:.2} full_redraws={} tex_updates={} partial={} starts={} cancel={}",
            driver.doc.data.revision,
            driver.doc.data.pending_gpu_note_deltas.len(),
            driver.sync.done_revision,
            up.note_bytes,
            up.summary_bytes,
            up.copy_bytes,
            up.note_calls,
            up.summary_calls,
            ws.allocations,
            ws.resident_bytes as f64 / 1_048_576.0,
            ws.peak_bytes as f64 / 1_048_576.0,
            perf.full_redraws,
            perf.texture_updates,
            perf.partial_frames,
            perf.progressive_starts,
            perf.task_cancellations,
        );
    };

    let run_phase = |driver: &mut BenchDriver, label: &str| {
        let m = run_scroll_trajectory(driver, base_scroll, ppu, true, traj_frames, pace_ms);
        m.print("undo_pair", label);
        m
    };
    let run_pan = |driver: &mut BenchDriver, label: &str| {
        let m = run_scroll_trajectory(driver, base_scroll, ppu, false, traj_frames, pace_ms);
        m.print("undo_pair", &format!("{label}_pan"));
        m
    };
    let move_selected = |driver: &mut BenchDriver| -> bool {
        let before = driver.doc.capture_snapshot();
        let action = driver.doc.move_selected_notes(20, 0);
        commit_bench_edit(&mut driver.doc, action, "undo-pair-move", before)
    };
    // 与桌面 `App::apply_history_change` 共用 Document 收尾；音频通知在桌面
    // App 触发，headless GPU 基准断言 notes-only 分类并记录文档侧工作量。
    let undo_desktop = |driver: &mut BenchDriver| {
        bench_undo(&mut driver.doc);
    };

    // A：原始状态基线。
    state(&mut driver, "A_before");
    let _ = run_phase(&mut driver, "A_baseline");
    let _ = run_pan(&mut driver, "A_baseline");
    let _ = run_phase(&mut driver, "A_warm_repeat");
    state(&mut driver, "A_after");

    // B：移动后在 GPU 尚未消费增量前立即 Undo（两条日志在 plan 合并为零净变化）。
    let b_moved = move_selected(&mut driver);
    assert!(b_moved, "B 组移动应成功");
    undo_desktop(&mut driver);
    eprintln!(
        "[ab][undo_pair] B_pre gap pending_deltas={} note_revisions_changed={}",
        driver.doc.data.pending_gpu_note_deltas.len(),
        driver.doc.data.model.note_revisions[move_key as usize] != 0,
    );
    let b = run_phase(&mut driver, "B_immediate_undo");
    let _ = run_pan(&mut driver, "B_immediate_undo");
    state(&mut driver, "B_after");
    let b_after = run_phase(&mut driver, "B_after_settle");
    let _ = run_pan(&mut driver, "B_after_settle");
    state(&mut driver, "B_after_settle");

    // C：移动收敛后 Undo，再等撤销收敛，执行相同轨迹。
    assert!(move_selected(&mut driver), "C 组移动应成功");
    let move_started = Instant::now();
    let move_sample = driver.frame(&base_u, true);
    wait_gpu(&device);
    let (move_settle_frames, _, _, move_settle_ok) =
        driver.settle_exact_since(&base_u, 600, true, move_started);
    let move_settle_ms = move_started.elapsed().as_secs_f64() * 1000.0;
    assert!(move_settle_ok, "C 组移动应收敛到精确画面");
    eprintln!(
        "[ab][undo_pair] C_move action={:?} upload_ms={:.2} bytes={} copy={} partial={} settle_frames={move_settle_frames} settle_ms={move_settle_ms:.2} pending_after={}",
        move_sample.upload.action,
        move_sample.upload_ms,
        move_sample.note_bytes + move_sample.copy_bytes,
        move_sample.copy_bytes,
        move_sample.upload.partial_eligible,
        driver.doc.data.pending_gpu_note_deltas.len(),
    );
    undo_desktop(&mut driver);
    let undo_started = Instant::now();
    let undo_sample = driver.frame(&base_u, true);
    wait_gpu(&device);
    let (undo_settle_frames, undo_settle_ms, undo_settle_ok) =
        driver.settle_exact(&base_u, 600, true);
    assert!(undo_settle_ok, "C 组撤销应收敛到精确画面");
    eprintln!(
        "[ab][undo_pair] C_undo action={:?} upload_ms={:.2} bytes={} copy={} partial={} total_ms={:.2} settle_frames={undo_settle_frames} settle_ms={undo_settle_ms:.2} pending_after={}",
        undo_sample.upload.action,
        undo_sample.upload_ms,
        undo_sample.note_bytes + undo_sample.copy_bytes,
        undo_sample.copy_bytes,
        undo_sample.upload.partial_eligible,
        undo_started.elapsed().as_secs_f64() * 1000.0,
        driver.doc.data.pending_gpu_note_deltas.len(),
    );
    let c = run_phase(&mut driver, "C_settled_undo");
    let _ = run_pan(&mut driver, "C_settled_undo");
    state(&mut driver, "C_after");
    let c_after = run_phase(&mut driver, "C_after_settle");
    let _ = run_pan(&mut driver, "C_after_settle");
    state(&mut driver, "C_after_settle");

    // D：模拟 Ghost 拖动期间隐藏源音符、释放帧解除隐藏并提交移动，再 Undo。
    let hidden_entries: Vec<HiddenNoteEntry> = notes
        .iter()
        .filter_map(|(key, n)| {
            let current = driver.doc.data.model.notes[*key as usize]
                .iter()
                .find(|x| x.id == n.id)
                .copied()?;
            Some(HiddenNoteEntry::from_note(
                current.id,
                *key,
                current.start_tick,
                current.end_tick,
                current.track,
                current.velocity,
            ))
        })
        .collect();
    for entry in &hidden_entries {
        driver.hidden.insert_entry(*entry);
    }
    driver.hidden_hash = HiddenFilter::hidden_hash(&driver.hidden);
    let drag_hide_started = Instant::now();
    let drag_hide_sample = driver.frame(&base_u, true);
    wait_gpu(&device);
    let (drag_hide_frames, _, drag_hide_ok) = driver.settle_exact(&base_u, 600, true);
    eprintln!(
        "[ab][undo_pair] D_drag_hide action={:?} upload_ms={:.2} bytes={} copy={} total_ms={:.2} settle_frames={drag_hide_frames} ok={drag_hide_ok} hidden={}",
        drag_hide_sample.upload.action,
        drag_hide_sample.upload_ms,
        drag_hide_sample.note_bytes + drag_hide_sample.copy_bytes,
        drag_hide_sample.copy_bytes,
        drag_hide_started.elapsed().as_secs_f64() * 1000.0,
        driver.hidden.len(),
    );
    assert!(move_selected(&mut driver), "D 组释放帧移动应成功");
    driver.hidden.clear();
    driver.hidden_hash = HiddenFilter::hidden_hash(&driver.hidden);
    let release_started = Instant::now();
    let release_sample = driver.frame(&base_u, true);
    wait_gpu(&device);
    let (release_settle_frames, _, _, release_settle_ok) =
        driver.settle_exact_since(&base_u, 600, true, release_started);
    let release_settle_ms = release_started.elapsed().as_secs_f64() * 1000.0;
    eprintln!(
        "[ab][undo_pair] D_release action={:?} upload_ms={:.2} bytes={} copy={} partial={} total_ms={:.2} settle_frames={release_settle_frames} settle_ms={release_settle_ms:.2} ok={release_settle_ok} hidden={}",
        release_sample.upload.action,
        release_sample.upload_ms,
        release_sample.note_bytes + release_sample.copy_bytes,
        release_sample.copy_bytes,
        release_sample.upload.partial_eligible,
        release_started.elapsed().as_secs_f64() * 1000.0,
        driver.hidden.len(),
    );
    assert!(release_settle_ok, "D 组释放应精确收敛");
    undo_desktop(&mut driver);
    let d_undo_started = Instant::now();
    let d_undo_sample = driver.frame(&base_u, true);
    wait_gpu(&device);
    let (d_undo_settle_frames, d_undo_settle_ms, d_undo_settle_ok) =
        driver.settle_exact(&base_u, 600, true);
    eprintln!(
        "[ab][undo_pair] D_undo action={:?} upload_ms={:.2} bytes={} copy={} partial={} total_ms={:.2} settle_frames={d_undo_settle_frames} settle_ms={d_undo_settle_ms:.2} ok={d_undo_settle_ok}",
        d_undo_sample.upload.action,
        d_undo_sample.upload_ms,
        d_undo_sample.note_bytes + d_undo_sample.copy_bytes,
        d_undo_sample.copy_bytes,
        d_undo_sample.upload.partial_eligible,
        d_undo_started.elapsed().as_secs_f64() * 1000.0,
    );
    assert!(d_undo_settle_ok, "D 组撤销应精确收敛");
    let d = run_phase(&mut driver, "D_after_drag_undo");
    let _ = run_pan(&mut driver, "D_after_drag_undo");
    let _ = run_phase(&mut driver, "A_final_repeat");
    let _ = run_pan(&mut driver, "A_final_repeat");
    state(&mut driver, "D_after");
    let _ = (b, b_after, c, c_after, d);
    log_memory("undo_pair_end");
}

/// 收集单轨可见区内的一组待移动音符：优先取可见音符最多的音高桶，
/// 让整键重建成本在基准里可观测；不足 limit 时退回其他桶补齐。
fn select_track_notes_for_move(
    model: &YinModel,
    track: u16,
    tick_lo: u32,
    tick_hi: u32,
    limit: usize,
) -> Vec<(u8, yinhe_types::Note)> {
    let center = (f64::from(tick_lo) + f64::from(tick_hi)) * 0.5;
    let span = (f64::from(tick_hi) - f64::from(tick_lo)).max(1.0);
    for scale in [1.0f64, 2.0, 4.0, 8.0] {
        let lo = (center - span * 0.5 * scale).max(0.0) as u32;
        let hi = (center + span * 0.5 * scale).max(f64::from(lo) + 1.0) as u32;
        let mut densest: Option<(u8, usize)> = None;
        for key in 32..=96u8 {
            let count = model.notes[key as usize]
                .range(lo, hi)
                .filter(|note| note.track == track && note.start_tick >= lo && note.start_tick < hi)
                .count();
            if densest.is_none_or(|(_, best)| count > best) {
                densest = Some((key, count));
            }
        }
        let Some((key, count)) = densest else {
            continue;
        };
        if count < limit {
            continue;
        }
        let mut out = Vec::with_capacity(limit);
        for note in model.notes[key as usize].range(lo, hi) {
            if note.track != track || note.start_tick < lo || note.start_tick >= hi {
                continue;
            }
            out.push((key, *note));
            if out.len() >= limit {
                break;
            }
        }
        if out.len() >= limit {
            eprintln!(
                "[ab][undo_pair] chosen_key={key} key_visible_track_notes={count} range={lo}..{hi}"
            );
            return out;
        }
    }
    Vec::new()
}

fn percentile_ms(mut samples: Vec<f64>, q: f64) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    samples.sort_by(|a, b| a.total_cmp(b));
    let idx = ((samples.len() - 1) as f64 * q).round() as usize;
    samples[idx.min(samples.len() - 1)]
}

fn percentile_of(samples: &[f64], q: f64) -> f64 {
    percentile_ms(samples.to_vec(), q)
}

fn max_of(samples: &[f64]) -> f64 {
    samples.iter().copied().fold(0.0, f64::max)
}
