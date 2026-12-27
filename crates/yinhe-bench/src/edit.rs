//! 基础编辑 / 历史 / 选区核心基准（合成工程，无外部素材依赖）。
//!
//! 目标是让「改了多少音符 / 检查了多少音符 / 复制了多少数据」可量化，
//! 并覆盖小 K 与大 N 的组合，防止局部操作退化成全桶或全量工作。
//! 所有输入使用固定公式生成，可在本机与 CI 上复现。

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

use serde_json::{Map, Value, json};
use yinhe_core::{NoteEvent, ProjectMeta, TrackData, YinModel};
use yinhe_editor_core::document::Document;
use yinhe_types::{MAX_KEY, Note};

use super::{Args, TempDir, git_commit, unix_cpu_and_peak_rss};

const DEFAULT_EDIT_NOTES: u64 = 1_000_000;
const CLUSTER_NOTES: u64 = 3000;
const CHORD_NOTES: u64 = 100_000;
const CHORD_TICK: u32 = 1000;

const KEY_POOL: [u8; 1] = [60];

#[derive(Clone, Copy, Debug)]
struct PickedNote {
    id: u32,
    key: u8,
    start_tick: u32,
}

impl PickedNote {
    fn from_note(note: &Note, key: u8) -> Self {
        Self {
            id: note.id,
            key,
            start_tick: note.start_tick,
        }
    }
}

fn build_tracks(count: usize) -> Vec<Arc<TrackData>> {
    (0..count)
        .map(|i| {
            let mut track = TrackData::new((i & 0x0F) as u8, 0);
            track.name = format!("Edit Bench {i}");
            Arc::new(track)
        })
        .collect()
}

fn build_model(per_track: Vec<Vec<NoteEvent>>) -> YinModel {
    let mut model = YinModel {
        tracks: build_tracks(per_track.len()),
        meta: ProjectMeta {
            ppq: 480,
            ..ProjectMeta::default()
        },
        ..Default::default()
    };
    model.load_track_notes(per_track);
    model.rebuild();
    model
}

/// 构造带有局部选中簇 `cluster` 个音符的工程。
///
/// 其余背景音符分散在整个音高池的低 tick 区；选中簇放在背景之后，
/// 因此选框只需要扫描簇本身而不必扫整曲。返回模型与簇起始 tick。
fn build_spread_model(total: u64, tracks: usize, keys: &[u8], cluster: u64) -> (YinModel, u32) {
    let tracks = tracks.max(1);
    let keys = if keys.is_empty() { &[60u8][..] } else { keys };
    let total = total.max(1);
    let cluster = cluster.min(total);
    let background = total - cluster;
    let per_key_bg = background / keys.len() as u64;
    let bg_max_tick = per_key_bg.saturating_mul(16);
    let cluster_start = bg_max_tick
        .saturating_add(1024)
        .min(u64::from(u32::MAX - 1)) as u32;
    let mut per_track: Vec<Vec<NoteEvent>> = vec![Vec::new(); tracks];
    let mut push = |ordinal: u64, start: u32, key: u8| {
        let track = (ordinal as usize) % tracks;
        per_track[track].push(NoteEvent {
            id: 0,
            start_tick: start,
            end_tick: start.saturating_add(120),
            key,
            velocity: 50 + (ordinal % 70) as u8,
        });
    };
    for i in 0..background {
        let key = keys[(i % keys.len() as u64) as usize];
        let per_key_index = i / keys.len() as u64;
        let start = (per_key_index.saturating_mul(16)).min(u64::from(u32::MAX - 256)) as u32;
        push(i, start, key);
    }
    for i in 0..cluster {
        let key = keys[(i % keys.len() as u64) as usize];
        let round = i / keys.len() as u64;
        let start = cluster_start.saturating_add((round.saturating_mul(128)) as u32);
        push(background + i, start, key);
    }
    (build_model(per_track), cluster_start)
}

fn build_chord_model(total: u64, key: u8, start_tick: u32) -> YinModel {
    let total = total.max(1) as usize;
    let tracks = 16usize.min(total).max(1);
    let mut per_track: Vec<Vec<NoteEvent>> = vec![Vec::new(); tracks];
    for i in 0..total {
        per_track[i % tracks].push(NoteEvent {
            id: 0,
            start_tick,
            end_tick: start_tick.saturating_add(120),
            key,
            velocity: 50 + (i % 70) as u8,
        });
    }
    build_model(per_track)
}

fn collect_cluster_by_key(
    model: &YinModel,
    keys: &[u8],
    cluster_start: u32,
) -> Vec<Vec<PickedNote>> {
    keys.iter()
        .map(|&key| {
            model.notes[key as usize]
                .range(cluster_start, u32::MAX)
                .map(|note| PickedNote::from_note(note, key))
                .collect()
        })
        .collect()
}

/// 按轮次轮流从各 key 取音符，保证小 K 也能覆盖多个音高。
fn pick_round_robin(by_key: &[Vec<PickedNote>], k: usize) -> Vec<PickedNote> {
    let mut out = Vec::with_capacity(k);
    let mut round = 0usize;
    while out.len() < k {
        let mut progressed = false;
        for notes in by_key {
            if let Some(note) = notes.get(round) {
                out.push(*note);
                progressed = true;
                if out.len() == k {
                    break;
                }
            }
        }
        if !progressed {
            break;
        }
        round += 1;
    }
    out
}

fn selection_for(chosen: &[PickedNote]) -> Result<yinhe_core::Selection, String> {
    if chosen.is_empty() {
        return Err("基准选区为空".into());
    }
    let min_start = chosen.iter().map(|n| n.start_tick).min().unwrap_or(0);
    let max_start = chosen.iter().map(|n| n.start_tick).max().unwrap_or(0);
    let min_key = chosen.iter().map(|n| n.key).min().unwrap_or(0);
    let max_key = chosen.iter().map(|n| n.key).max().unwrap_or(0);
    let mut selection = yinhe_core::Selection::default();
    selection.add_rect_track(
        min_start,
        max_start.saturating_add(1),
        min_key,
        max_key,
        0,
        u16::MAX,
    );
    selection.set_members(chosen.iter().map(|n| n.id));
    Ok(selection)
}

fn doc_from_model(model: YinModel) -> Document {
    let mut doc = Document::empty();
    doc.data.model = Arc::new(model);
    doc
}

fn commit_action(
    doc: &mut Document,
    before: yinhe_editor_core::history::EditSnapshot,
    action: yinhe_editor_core::history::UndoAction,
) {
    doc.push_undo(action, "bench edit", before);
    doc.data.bump_revision();
}

fn model_chunk_ptrs(model: &YinModel) -> HashSet<usize> {
    let mut out = HashSet::new();
    for bucket in model.notes.iter() {
        out.extend(bucket.chunk_data_ptrs());
    }
    out
}

fn chunk_diff(before: &HashSet<usize>, after: &YinModel) -> (u64, u64) {
    let after_set = model_chunk_ptrs(after);
    let replaced = before
        .iter()
        .filter(|ptr| !after_set.contains(*ptr))
        .count() as u64;
    let added = after_set
        .iter()
        .filter(|ptr| !before.contains(*ptr))
        .count() as u64;
    (replaced, added)
}

fn changed_revision_keys(
    before: &[u64; yinhe_types::KEY_COUNT],
    after: &[u64; yinhe_types::KEY_COUNT],
) -> u64 {
    before
        .iter()
        .zip(after.iter())
        .filter(|(a, b)| a != b)
        .count() as u64
}

fn workload_invariants(case: &str, workload: &BTreeMap<String, u64>) -> bool {
    let cow = workload.get("cow_chunks").copied().unwrap_or(0);
    let added = workload.get("added_chunks").copied().unwrap_or(0);
    let affected = workload.get("affected_keys").copied().unwrap_or(0);
    let rescan = workload.get("stats_rescan_notes").copied().unwrap_or(0);
    match case {
        "undo_single" | "redo_single" => rescan == 0 && cow <= 1 && added <= 1,
        "undo_100" | "redo_100" | "undo_3000" | "redo_3000" => {
            rescan == 0 && cow <= affected && added <= affected
        }
        "undo_single_hotkey" => rescan == 0 && cow <= 2 && added <= 3,
        "redo_single_hotkey" => rescan == 0 && cow <= 2 && added <= 2,
        "undo_same_tick_chord" | "redo_same_tick_chord" => rescan == 0 && cow <= 3 && added <= 4,
        "move_single_commit" | "undo_move_single" | "redo_move_single" => rescan == 0 && cow <= 1,
        _ => true,
    }
}

fn push_case(
    out: &mut Vec<Value>,
    case: &str,
    scenario: &str,
    samples_ms: &[f64],
    workload: &BTreeMap<String, u64>,
    correctness: bool,
) {
    let mut sorted = samples_ms.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let n = sorted.len();
    let median = if n == 0 {
        0.0
    } else if n % 2 == 1 {
        sorted[n / 2]
    } else {
        (sorted[n / 2 - 1] + sorted[n / 2]) * 0.5
    };
    let p95_idx = if n == 0 {
        0
    } else {
        ((n as f64 * 0.95).ceil() as usize)
            .saturating_sub(1)
            .min(n - 1)
    };
    let workload_value: Map<String, Value> = workload
        .iter()
        .map(|(key, value)| (key.clone(), json!(value)))
        .collect();
    out.push(json!({
        "case": case,
        "scenario": scenario,
        "samples_ms": samples_ms,
        "median_ms": median,
        "min_ms": sorted.first().copied().unwrap_or(0.0),
        "max_ms": sorted.last().copied().unwrap_or(0.0),
        "p95_ms": sorted.get(p95_idx).copied().unwrap_or(0.0),
        "correctness": correctness,
        "workload_ok": workload_invariants(case, workload),
        "workload": workload_value,
    }));
}

struct WorkloadAccum {
    max_cow: u64,
    max_added: u64,
    max_changed_keys: u64,
    max_stats_rescan: u64,
}

impl WorkloadAccum {
    fn new() -> Self {
        Self {
            max_cow: 0,
            max_added: 0,
            max_changed_keys: 0,
            max_stats_rescan: 0,
        }
    }

    fn record(&mut self, cow: u64, added: u64, changed_keys: u64, stats_rescan: u64) {
        self.max_cow = self.max_cow.max(cow);
        self.max_added = self.max_added.max(added);
        self.max_changed_keys = self.max_changed_keys.max(changed_keys);
        self.max_stats_rescan = self.max_stats_rescan.max(stats_rescan);
    }
}

fn workload_base(notes_total: u64, k: usize, affected_keys: u64) -> BTreeMap<String, u64> {
    BTreeMap::from([
        ("notes_total".to_string(), notes_total),
        ("k".to_string(), k as u64),
        ("affected_keys".to_string(), affected_keys),
    ])
}

#[allow(clippy::too_many_arguments)]
fn run_delete_history_cases(
    out: &mut Vec<Value>,
    scenario: &str,
    undo_case: &str,
    redo_case: &str,
    base: &YinModel,
    chosen: &[PickedNote],
    rounds: usize,
) -> Result<(), String> {
    if chosen.is_empty() {
        return Err(format!("{scenario}: 没有可删除的音符"));
    }
    let original_count = base.note_count as u64;
    let expected_after = original_count
        .checked_sub(chosen.len() as u64)
        .ok_or_else(|| format!("{scenario}: 删除数超过总音符数"))?;
    let mut doc = doc_from_model(base.clone());
    doc.edit.selected = selection_for(chosen)?;
    let before = doc.capture_snapshot();
    let action = doc
        .delete_selected()
        .ok_or_else(|| format!("{scenario}: delete_selected 未产生 action"))?;
    commit_action(&mut doc, before, action);
    if doc.data.model.note_count as u64 != expected_after {
        return Err(format!("{scenario}: 删除后音符数异常"));
    }

    // 预热一对 undo/redo，不计入样本。
    if !doc.undo() || !doc.redo() {
        return Err(format!("{scenario}: 预热 undo/redo 未改变状态"));
    }

    let mut undo_samples = Vec::with_capacity(rounds);
    let mut redo_samples = Vec::with_capacity(rounds);
    let mut undo_work = WorkloadAccum::new();
    let mut redo_work = WorkloadAccum::new();
    let mut undo_ok = true;
    let mut redo_ok = true;
    let affected_keys = chosen.iter().map(|n| n.key).collect::<HashSet<_>>().len() as u64;

    for _ in 0..rounds {
        {
            let shared = doc.data.model.clone();
            let before_ptrs = model_chunk_ptrs(&shared);
            let before_revs = shared.note_revisions;
            let started = Instant::now();
            let changed = doc.undo();
            let ms = started.elapsed().as_secs_f64() * 1000.0;
            let (replaced, added) = chunk_diff(&before_ptrs, &doc.data.model);
            let changed_keys = changed_revision_keys(&before_revs, &doc.data.model.note_revisions);
            let stats_rescan = doc.data.model.stats_rescan_notes;
            undo_samples.push(ms);
            undo_work.record(replaced, added, changed_keys, stats_rescan);
            undo_ok &= changed && doc.data.model.note_count as u64 == original_count;
        }
        {
            let shared = doc.data.model.clone();
            let before_ptrs = model_chunk_ptrs(&shared);
            let before_revs = shared.note_revisions;
            let started = Instant::now();
            let changed = doc.redo();
            let ms = started.elapsed().as_secs_f64() * 1000.0;
            let (replaced, added) = chunk_diff(&before_ptrs, &doc.data.model);
            let changed_keys = changed_revision_keys(&before_revs, &doc.data.model.note_revisions);
            let stats_rescan = doc.data.model.stats_rescan_notes;
            redo_samples.push(ms);
            redo_work.record(replaced, added, changed_keys, stats_rescan);
            redo_ok &= changed && doc.data.model.note_count as u64 == expected_after;
        }
    }

    let mut undo_metrics = workload_base(original_count, chosen.len(), affected_keys);
    undo_metrics.insert("cow_chunks".into(), undo_work.max_cow);
    undo_metrics.insert("added_chunks".into(), undo_work.max_added);
    undo_metrics.insert("changed_keys".into(), undo_work.max_changed_keys);
    undo_metrics.insert("stats_rescan_notes".into(), undo_work.max_stats_rescan);
    push_case(
        out,
        undo_case,
        scenario,
        &undo_samples,
        &undo_metrics,
        undo_ok,
    );

    let mut redo_metrics = workload_base(original_count, chosen.len(), affected_keys);
    redo_metrics.insert("cow_chunks".into(), redo_work.max_cow);
    redo_metrics.insert("added_chunks".into(), redo_work.max_added);
    redo_metrics.insert("changed_keys".into(), redo_work.max_changed_keys);
    redo_metrics.insert("stats_rescan_notes".into(), redo_work.max_stats_rescan);
    push_case(
        out,
        redo_case,
        scenario,
        &redo_samples,
        &redo_metrics,
        redo_ok,
    );
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn run_move_cases(
    out: &mut Vec<Value>,
    scenario: &str,
    base: &YinModel,
    chosen: &PickedNote,
    rounds: usize,
) -> Result<(), String> {
    let note_count = base.note_count as u64;
    let chosen_slice = [*chosen];

    // 提交：每轮用独立文档，避免上一轮模型布局影响样本。
    let mut commit_samples = Vec::with_capacity(rounds);
    let mut commit_work = WorkloadAccum::new();
    let mut commit_ok = true;
    for _ in 0..rounds {
        let mut doc = doc_from_model(base.clone());
        doc.edit.selected = selection_for(&chosen_slice)?;
        let before = doc.capture_snapshot();
        let before_ptrs = model_chunk_ptrs(&doc.data.model);
        let before_revs = doc.data.model.note_revisions;
        let started = Instant::now();
        let action = doc
            .move_selected_notes(10, 0)
            .ok_or_else(|| format!("{scenario}: move_selected_notes 未产生 action"))?;
        commit_action(&mut doc, before, action);
        let ms = started.elapsed().as_secs_f64() * 1000.0;
        let (replaced, added) = chunk_diff(&before_ptrs, &doc.data.model);
        let changed_keys = changed_revision_keys(&before_revs, &doc.data.model.note_revisions);
        let stats_rescan = doc.data.model.stats_rescan_notes;
        commit_samples.push(ms);
        commit_work.record(replaced, added, changed_keys, stats_rescan);
        commit_ok &= doc.data.model.note_count as u64 == note_count;
    }
    let mut commit_metrics = workload_base(note_count, 1, 1);
    commit_metrics.insert("cow_chunks".into(), commit_work.max_cow);
    commit_metrics.insert("added_chunks".into(), commit_work.max_added);
    commit_metrics.insert("changed_keys".into(), commit_work.max_changed_keys);
    commit_metrics.insert("stats_rescan_notes".into(), commit_work.max_stats_rescan);
    push_case(
        out,
        "move_single_commit",
        scenario,
        &commit_samples,
        &commit_metrics,
        commit_ok,
    );

    // 操作式 undo/redo：MoveNotes 走 apply_note_shift。
    let mut doc = doc_from_model(base.clone());
    doc.edit.selected = selection_for(&chosen_slice)?;
    let before = doc.capture_snapshot();
    let action = doc
        .move_selected_notes(10, 0)
        .ok_or_else(|| format!("{scenario}: move_selected_notes 未产生 action"))?;
    commit_action(&mut doc, before, action);
    if !doc.undo() || !doc.redo() {
        return Err(format!("{scenario}: move 预热 undo/redo 失败"));
    }
    let mut undo_samples = Vec::with_capacity(rounds);
    let mut redo_samples = Vec::with_capacity(rounds);
    let mut undo_work = WorkloadAccum::new();
    let mut redo_work = WorkloadAccum::new();
    let mut undo_ok = true;
    let mut redo_ok = true;
    for _ in 0..rounds {
        {
            let shared = doc.data.model.clone();
            let before_ptrs = model_chunk_ptrs(&shared);
            let before_revs = shared.note_revisions;
            let started = Instant::now();
            let changed = doc.undo();
            let ms = started.elapsed().as_secs_f64() * 1000.0;
            let (replaced, added) = chunk_diff(&before_ptrs, &doc.data.model);
            let changed_keys = changed_revision_keys(&before_revs, &doc.data.model.note_revisions);
            let stats_rescan = doc.data.model.stats_rescan_notes;
            undo_samples.push(ms);
            undo_work.record(replaced, added, changed_keys, stats_rescan);
            undo_ok &= changed && doc.data.model.note_count as u64 == note_count;
        }
        {
            let shared = doc.data.model.clone();
            let before_ptrs = model_chunk_ptrs(&shared);
            let before_revs = shared.note_revisions;
            let started = Instant::now();
            let changed = doc.redo();
            let ms = started.elapsed().as_secs_f64() * 1000.0;
            let (replaced, added) = chunk_diff(&before_ptrs, &doc.data.model);
            let changed_keys = changed_revision_keys(&before_revs, &doc.data.model.note_revisions);
            let stats_rescan = doc.data.model.stats_rescan_notes;
            redo_samples.push(ms);
            redo_work.record(replaced, added, changed_keys, stats_rescan);
            redo_ok &= changed && doc.data.model.note_count as u64 == note_count;
        }
    }
    let mut undo_metrics = workload_base(note_count, 1, 1);
    undo_metrics.insert("cow_chunks".into(), undo_work.max_cow);
    undo_metrics.insert("added_chunks".into(), undo_work.max_added);
    undo_metrics.insert("changed_keys".into(), undo_work.max_changed_keys);
    undo_metrics.insert("stats_rescan_notes".into(), undo_work.max_stats_rescan);
    push_case(
        out,
        "undo_move_single",
        scenario,
        &undo_samples,
        &undo_metrics,
        undo_ok,
    );
    let mut redo_metrics = workload_base(note_count, 1, 1);
    redo_metrics.insert("cow_chunks".into(), redo_work.max_cow);
    redo_metrics.insert("added_chunks".into(), redo_work.max_added);
    redo_metrics.insert("changed_keys".into(), redo_work.max_changed_keys);
    redo_metrics.insert("stats_rescan_notes".into(), redo_work.max_stats_rescan);
    push_case(
        out,
        "redo_move_single",
        scenario,
        &redo_samples,
        &redo_metrics,
        redo_ok,
    );
    Ok(())
}

fn run_selection_case(
    out: &mut Vec<Value>,
    scenario: &str,
    model: &YinModel,
    rounds: usize,
) -> Result<(), String> {
    let notes_total = model.note_count as u64;
    let mut samples = Vec::with_capacity(rounds);
    let mut correctness = true;
    for _ in 0..rounds {
        let mut selection = yinhe_core::Selection::default();
        selection.add_rect(0, u32::MAX, 0, MAX_KEY);
        let started = Instant::now();
        selection.materialize_pending(model);
        let ms = started.elapsed().as_secs_f64() * 1000.0;
        samples.push(ms);
        correctness &= selection.has_explicit_members();
    }
    // 只做一次成员计数校验（不计时），避免把物化列表的时间混入样本。
    let mut verify = yinhe_core::Selection::default();
    verify.add_rect(0, u32::MAX, 0, MAX_KEY);
    verify.materialize_pending(model);
    let selected = yinhe_editor_core::batch_ops::collect_selected(model, &verify).len() as u64;
    correctness &= selected == notes_total;
    let mut workload = workload_base(notes_total, selected as usize, MAX_KEY as u64 + 1);
    workload.insert("selected_notes".into(), selected);
    push_case(
        out,
        "selection_materialize",
        scenario,
        &samples,
        &workload,
        correctness,
    );
    Ok(())
}

fn run_midi_cases(out: &mut Vec<Value>, model: &YinModel, rounds: usize) -> Result<(), String> {
    let notes = model.view_note_count();
    let dir = TempDir::new("quick-midi")?;
    let path = dir.path().join("quick.mid");
    let opts = yinhe_midi::MidiExportOptions::default();
    let mut export_samples = Vec::with_capacity(rounds);
    let mut export_ok = true;
    for _ in 0..rounds {
        let started = Instant::now();
        yinhe_midi::write_to_file_with_progress(model, &path, &opts, |_| {})
            .map_err(|e| format!("quick midi 导出失败: {e}"))?;
        export_samples.push(started.elapsed().as_secs_f64() * 1000.0);
        export_ok &= std::fs::metadata(&path)
            .map(|m| m.len() > 0)
            .unwrap_or(false);
    }
    let bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    let workload = BTreeMap::from([
        ("notes_total".to_string(), notes),
        ("output_bytes".to_string(), bytes),
    ]);
    push_case(
        out,
        "midi_export_1m",
        "synthetic 1m-note project -> midi",
        &export_samples,
        &workload,
        export_ok,
    );

    let mut parse_samples = Vec::with_capacity(rounds);
    let mut parse_ok = true;
    for _ in 0..rounds {
        let started = Instant::now();
        let parsed =
            yinhe_midi::parse_path(&path).map_err(|e| format!("quick midi 解析失败: {e}"))?;
        parse_samples.push(started.elapsed().as_secs_f64() * 1000.0);
        parse_ok &= parsed.view_note_count() == notes;
    }
    push_case(
        out,
        "midi_parse_1m",
        "synthetic 1m-note midi -> model",
        &parse_samples,
        &workload,
        parse_ok,
    );
    Ok(())
}

fn machine_info() -> Value {
    let cpu = sysinfo::System::new()
        .ok()
        .and_then(|mut sys| {
            sys.refresh_cpu_all();
            sys.cpus().first().map(|c| c.brand().to_string())
        })
        .unwrap_or_default();
    let host = sysinfo::System::host_name().unwrap_or_default();
    let build = std::process::Command::new("git")
        .args(["rev-list", "--count", "HEAD"])
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    json!({
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "cpu": cpu,
        "host": host,
        "build": build,
        "commit": git_commit(),
    })
}

fn print_cases(cases: &[Value]) {
    eprintln!(
        "{:<26} {:>10} {:>10} {:>9} {:>8} {:>8} {:>8} {:>6}",
        "case", "median_ms", "max_ms", "p95_ms", "cow_chk", "add_chk", "rescan", "ok"
    );
    for case in cases {
        let name = case.get("case").and_then(Value::as_str).unwrap_or("?");
        let median = case.get("median_ms").and_then(Value::as_f64).unwrap_or(0.0);
        let max = case.get("max_ms").and_then(Value::as_f64).unwrap_or(0.0);
        let p95 = case.get("p95_ms").and_then(Value::as_f64).unwrap_or(0.0);
        let cow = case
            .pointer("/workload/cow_chunks")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let added = case
            .pointer("/workload/added_chunks")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let rescan = case
            .pointer("/workload/stats_rescan_notes")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let ok = case
            .get("correctness")
            .and_then(Value::as_bool)
            .unwrap_or(false)
            && case
                .get("workload_ok")
                .and_then(Value::as_bool)
                .unwrap_or(false);
        eprintln!(
            "{name:<26} {median:>10.3} {max:>10.3} {p95:>9.3} {cow:>8} {added:>8} {rescan:>8} {ok:>6}"
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn run_cases(
    command: &str,
    notes: u64,
    tracks: usize,
    rounds: usize,
    include_midi: bool,
) -> Result<Value, String> {
    let setup_start = Instant::now();
    let keys: Vec<u8> = (21..=108).collect();
    let cluster = CLUSTER_NOTES.min(notes);
    let (spread_model, cluster_start) = build_spread_model(notes, tracks, &keys, cluster);
    let by_key = collect_cluster_by_key(&spread_model, &keys, cluster_start);
    let chosen_1 = pick_round_robin(&by_key, 1);
    let chosen_100 = pick_round_robin(&by_key, 100.min(cluster as usize));
    let chosen_3000 = pick_round_robin(&by_key, CLUSTER_NOTES.min(cluster) as usize);
    let (hot_model, _) = build_spread_model(notes, tracks, &KEY_POOL, 0);
    let hot_bucket_len = hot_model.notes[KEY_POOL[0] as usize].len();
    let hot_note = hot_model.notes[KEY_POOL[0] as usize]
        .get(hot_bucket_len.saturating_mul(3) / 4)
        .map(|n| PickedNote::from_note(n, KEY_POOL[0]))
        .ok_or_else(|| "hot model 未生成目标音符".to_string())?;
    let chord_model = build_chord_model(CHORD_NOTES, 60, CHORD_TICK);
    let chord_bucket = &chord_model.notes[60];
    let mut chord_chosen: Vec<PickedNote> = Vec::with_capacity(100);
    for idx in 0..50 {
        if let Some(n) = chord_bucket.get(idx) {
            chord_chosen.push(PickedNote::from_note(n, 60));
        }
    }
    for idx in 65_536..65_586 {
        if let Some(n) = chord_bucket.get(idx) {
            chord_chosen.push(PickedNote::from_note(n, 60));
        }
    }
    if chord_chosen.len() != 100 {
        return Err("同 tick 重音样本不足 100 个".into());
    }
    eprintln!(
        "[{command}] setup models notes={notes} tracks={tracks} in {:.1}ms",
        setup_start.elapsed().as_secs_f64() * 1000.0
    );

    let mut cases = Vec::new();
    let scenario_1 = format!("{notes} notes / K=1 / 88 keys");
    let scenario_100 = format!("{notes} notes / K=100 / 88 keys");
    let scenario_3000 = format!("{notes} notes / K={} / 88 keys", chosen_3000.len());
    run_delete_history_cases(
        &mut cases,
        &scenario_1,
        "undo_single",
        "redo_single",
        &spread_model,
        &chosen_1,
        rounds,
    )?;
    run_delete_history_cases(
        &mut cases,
        &scenario_100,
        "undo_100",
        "redo_100",
        &spread_model,
        &chosen_100,
        rounds,
    )?;
    run_delete_history_cases(
        &mut cases,
        &scenario_3000,
        "undo_3000",
        "redo_3000",
        &spread_model,
        &chosen_3000,
        rounds,
    )?;
    run_delete_history_cases(
        &mut cases,
        &format!("{notes} notes / K=1 / 1 hot key / multi-chunk"),
        "undo_single_hotkey",
        "redo_single_hotkey",
        &hot_model,
        &[hot_note],
        rounds,
    )?;
    run_delete_history_cases(
        &mut cases,
        "100000 same-tick notes / K=100 / same key",
        "undo_same_tick_chord",
        "redo_same_tick_chord",
        &chord_model,
        &chord_chosen,
        rounds,
    )?;
    run_move_cases(&mut cases, &scenario_1, &spread_model, &chosen_1[0], rounds)?;
    run_selection_case(
        &mut cases,
        &format!("{notes} notes / full selection materialize"),
        &spread_model,
        rounds,
    )?;
    if include_midi {
        run_midi_cases(&mut cases, &spread_model, rounds)?;
    }

    let mut all_ok = true;
    for case in &cases {
        all_ok &= case
            .get("correctness")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        all_ok &= case
            .get("workload_ok")
            .and_then(Value::as_bool)
            .unwrap_or(false);
    }
    print_cases(&cases);

    Ok(json!({
        "schema": 1,
        "command": command,
        "commit": git_commit(),
        "started_unix": std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0),
        "rounds": rounds,
        "notes": notes,
        "tracks": tracks,
        "machine": machine_info(),
        "cases": cases,
        "workload_ok": all_ok,
        "ok": all_ok,
        "cpu_ms": unix_cpu_and_peak_rss().0 * 1000.0,
    }))
}

pub(crate) fn cmd_edit(args: &Args) -> Result<Value, String> {
    let notes = args.u64("notes", DEFAULT_EDIT_NOTES)?;
    let tracks = args.u64("tracks", 16)?.max(1) as usize;
    let rounds = args.u64("rounds", 5)?.max(1) as usize;
    run_cases("edit", notes, tracks, rounds, false)
}

pub(crate) fn quick_value(args: &Args) -> Result<Value, String> {
    let notes = args.u64("notes", DEFAULT_EDIT_NOTES)?;
    let tracks = args.u64("tracks", 16)?.max(1) as usize;
    let rounds = args.u64("rounds", 5)?.max(1) as usize;
    run_cases("quick", notes, tracks, rounds, true)
}

pub(crate) fn cmd_quick(args: &Args) -> Result<Value, String> {
    let value = quick_value(args)?;
    if !args.flag("no-history") {
        super::perf_io::append_history(&value)?;
    }
    Ok(value)
}
