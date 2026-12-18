//! Write a `yinhe_core::YinModel` as Standard MIDI File bytes.
//!
//! Produces a Type-1 SMF: track 0 is the conductor (tempo + time-sig),
//! tracks 1..N+1 are the YinModel tracks. Each YinModel track flattens
//! `notes / automation_lanes / program_change` into one event stream
//! sorted by tick. RPN/NRPN lanes expand to their CC selector sequences.

use std::io::{BufWriter, Cursor, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use midly::num::{u4, u7, u24};
use midly::{MetaMessage, MidiMessage, PitchBend, TrackEventKind};

use yinhe_core::{TrackData, YinModel};
use yinhe_types::automation::{MidiBinding, binding_max, builtin_param};
use yinhe_types::{AutomationLane, AutomationTarget, SegmentShape};

use crate::encoding::MidiImportEncoding;
use crate::error::MidiError;

/// MIDI导出选项（对应 设置→MIDI导出 栏）。
#[derive(Debug, Clone)]
pub struct MidiExportOptions {
    pub encoding: MidiImportEncoding,
    pub rpn_full: bool,
    pub curve_interpolate: bool,
    pub curve_density: u32,
    pub strip_empty_tracks: bool,
    pub dedup_overlaps: bool,
    /// 黑乐谱工作区：只导出纯 MIDI 自动化 target。
    pub midi_only_automation: bool,
}

impl Default for MidiExportOptions {
    fn default() -> Self {
        Self {
            encoding: MidiImportEncoding::Utf8,
            rpn_full: true,
            curve_interpolate: false,
            curve_density: 1,
            strip_empty_tracks: true,
            dedup_overlaps: false,
            midi_only_automation: false,
        }
    }
}

/// 导出进度阶段。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MidiExportStage {
    /// 扫描模型、按轨道收集紧凑音符索引。
    Indexing,
    /// 逐轨排序并对重叠音符去重（失败路径不影响进度）。
    Dedup,
    /// 逐轨排序并写出事件。
    Writing,
}

/// MIDI 导出进度快照。
///
/// `notes_done / notes_total` 在索引阶段是"已扫描音符"，写出阶段是
/// "已写出 NoteOn 数"。回调按 [`PROGRESS_NOTE_INTERVAL`] 音符节流。
#[derive(Clone, Copy, Debug)]
pub struct MidiExportProgress {
    pub stage: MidiExportStage,
    pub notes_done: u64,
    pub notes_total: u64,
    pub track_index: usize,
    pub total_tracks: usize,
}

impl MidiExportProgress {
    /// 0..1 进度：索引 40%，去重 10%，写出 50%。
    pub fn fraction(self) -> f32 {
        let ratio = (self.notes_done as f32 / self.notes_total.max(1) as f32).min(1.0);
        match self.stage {
            MidiExportStage::Indexing => ratio * 0.4,
            MidiExportStage::Dedup => 0.4 + ratio * 0.1,
            MidiExportStage::Writing => 0.5 + ratio * 0.5,
        }
    }
}

/// 进度回调的音符节流间隔：每帧 UI 拉取一次即可，过密只会增加锁竞争。
const PROGRESS_NOTE_INTERVAL: u64 = 65_536;

fn encode_text(encoding: MidiImportEncoding, s: &str) -> Vec<u8> {
    if encoding == MidiImportEncoding::Utf8 {
        s.as_bytes().to_vec()
    } else {
        encoding.encode(s)
    }
}

fn leak_bytes(v: Vec<u8>) -> &'static [u8] {
    Box::leak(v.into_boxed_slice())
}

/// Serialize a `YinModel` to SMF bytes (Standard MIDI File, format 1).
pub fn write_to_bytes(model: &YinModel) -> Result<Vec<u8>, MidiError> {
    write_with_options(model, &MidiExportOptions::default())
}

/// 带选项的导出（供设置栏驱动），结果写入内存缓冲。
pub fn write_with_options(
    model: &YinModel,
    opts: &MidiExportOptions,
) -> Result<Vec<u8>, MidiError> {
    let mut out = Cursor::new(Vec::new());
    write_to_writer(model, opts, &mut out)?;
    Ok(out.into_inner())
}

/// 流式导出到文件：只在内存里保留当前轨的索引和 `MTrk` 缓冲。
///
/// 旧实现把全部轨的事件和最终 SMF 都放在内存里；2000 万音符时额外峰值
/// 可达 2~3GB，移动端会被系统直接杀掉。
pub fn write_to_file(
    model: &YinModel,
    path: impl AsRef<std::path::Path>,
    opts: &MidiExportOptions,
) -> Result<(), MidiError> {
    write_to_file_with_progress(model, path, opts, |_| {})
}

/// 流式导出到文件，并在扫描/写出过程中回调进度。
///
/// 与 [`write_to_file`] 的输出逐字节一致，只是多了进度通知。
/// 先在同目录写临时文件，全部成功后再原子替换目标；失败/取消不会留下半成品，
/// 也不会破坏已有成品。
pub fn write_to_file_with_progress(
    model: &YinModel,
    path: impl AsRef<std::path::Path>,
    opts: &MidiExportOptions,
    progress: impl FnMut(MidiExportProgress),
) -> Result<(), MidiError> {
    write_prepared_to_target(model, opts, None, path.as_ref(), progress)
}

fn write_prepared_to_target(
    model: &YinModel,
    opts: &MidiExportOptions,
    filter: Option<&[bool]>,
    target: &Path,
    mut progress: impl FnMut(MidiExportProgress),
) -> Result<(), MidiError> {
    let prepared = prepare_export_filtered(model, opts, filter, &mut progress)?;
    let tmp = temp_output_path(target);
    let result = (|| -> Result<(), MidiError> {
        let file = std::fs::File::create(&tmp)?;
        let mut out = BufWriter::new(file);
        write_prepared(model, prepared, opts, &mut out, &mut progress)?;
        out.flush()?;
        drop(out);
        std::fs::rename(&tmp, target)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

static NEXT_TMP_OUTPUT: AtomicU64 = AtomicU64::new(1);

fn temp_output_path(target: &Path) -> PathBuf {
    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("export.mid");
    let seq = NEXT_TMP_OUTPUT.fetch_add(1, Ordering::Relaxed);
    parent.join(format!(".{name}.{}.{seq}.tmp", std::process::id()))
}

/// 流式导出的通用 writer 版本（测试可用 `Cursor<Vec<u8>>`）。
pub fn write_to_writer<W: Write>(
    model: &YinModel,
    opts: &MidiExportOptions,
    out: &mut W,
) -> Result<(), MidiError> {
    write_to_writer_with_progress(model, opts, out, |_| {})
}

/// 流式导出的通用 writer 版本，带进度回调。
pub fn write_to_writer_with_progress<W: Write>(
    model: &YinModel,
    opts: &MidiExportOptions,
    out: &mut W,
    mut progress: impl FnMut(MidiExportProgress),
) -> Result<(), MidiError> {
    let prepared = prepare_export(model, opts, &mut progress)?;
    write_prepared(model, prepared, opts, out, &mut progress)
}

/// Type 1 导出固定写出的独立指挥轨数。
const CONDUCTOR_TRACK_COUNT: usize = 1;
/// SMF 文件头 `ntrks` 为 u16，最多只能写 65,535 条 MTrk。
const MAX_MTRK_COUNT: usize = u16::MAX as usize;
/// 保留独立指挥轨时，每份文件最多写出的内容轨数。
pub const MAX_CONTENT_TRACKS_PER_VOLUME: usize = MAX_MTRK_COUNT - CONDUCTOR_TRACK_COUNT;

/// 自动分卷的一个输出文件。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MidiVolumeOutput {
    pub index: u32,
    pub path: PathBuf,
    pub content_tracks: usize,
    /// 内容轨在过滤后顺序中的半开区间 `[start, end)`。
    pub content_track_start: usize,
    pub content_track_end: usize,
}

/// MIDI 导出预检/分卷计划；不写盘。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MidiVolumePlan {
    pub content_tracks: usize,
    pub total_mtrks: usize,
    pub needs_split: bool,
    pub volumes: Vec<MidiVolumeOutput>,
    /// 已存在、需要用户确认覆盖的输出路径（按卷顺序）。
    pub conflicts: Vec<PathBuf>,
}

fn include_as_filtered_included(
    model: &YinModel,
    opts: &MidiExportOptions,
    filter: Option<&[bool]>,
) -> Vec<bool> {
    model
        .tracks
        .iter()
        .enumerate()
        .map(|(i, track)| {
            let has_notes =
                model.track_note_count.get(i).copied().unwrap_or(0) > 0 || !track.notes.is_empty();
            track_is_exported(track, has_notes, opts)
                && filter.is_none_or(|f| f.get(i).copied().unwrap_or(false))
        })
        .collect()
}

fn included_content_track_indices(model: &YinModel, opts: &MidiExportOptions) -> Vec<usize> {
    include_as_filtered_included(model, opts, None)
        .into_iter()
        .enumerate()
        .filter_map(|(i, included)| included.then_some(i))
        .collect()
}

/// 预检导出：统计实际会写出的内容轨数、分卷文件名和冲突，不读取音符、不写盘。
pub fn plan_midi_volumes(
    model: &YinModel,
    opts: &MidiExportOptions,
    base_path: &Path,
) -> MidiVolumePlan {
    let included = included_content_track_indices(model, opts);
    let content_tracks = included.len();
    let needs_split = content_tracks > MAX_CONTENT_TRACKS_PER_VOLUME;
    let mut volumes = Vec::new();
    if !needs_split {
        volumes.push(MidiVolumeOutput {
            index: 1,
            path: base_path.to_path_buf(),
            content_tracks,
            content_track_start: 0,
            content_track_end: content_tracks,
        });
    } else {
        let parent = base_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let stem = base_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("export");
        let ext = base_path
            .extension()
            .and_then(|e| e.to_str())
            .filter(|e| !e.is_empty())
            .unwrap_or("mid");
        for (idx, chunk) in included.chunks(MAX_CONTENT_TRACKS_PER_VOLUME).enumerate() {
            let start = idx * MAX_CONTENT_TRACKS_PER_VOLUME;
            volumes.push(MidiVolumeOutput {
                index: (idx + 1) as u32,
                path: parent.join(format!("{stem}.part{:03}.{ext}", idx + 1)),
                content_tracks: chunk.len(),
                content_track_start: start,
                content_track_end: start + chunk.len(),
            });
        }
    }
    let conflicts = volumes
        .iter()
        .filter(|v| v.path.exists())
        .map(|v| v.path.clone())
        .collect();
    MidiVolumePlan {
        content_tracks,
        total_mtrks: CONDUCTOR_TRACK_COUNT.saturating_add(content_tracks),
        needs_split,
        volumes,
        conflicts,
    }
}

/// 按预检计划写出 MIDI：不超限时写单份，超限时自动分成多卷。
///
/// 默认不允许覆盖已存在的输出（返回 [`MidiError::OutputExists`]）；用户确认覆盖时传
/// `overwrite_existing = true`。所有卷先写同目录临时文件，全部成功后再发布；
/// 任一卷失败会清理临时文件，不留下貌似完整的结果。
pub fn write_midi_volumes_with_progress(
    model: &YinModel,
    opts: &MidiExportOptions,
    base_path: &Path,
    overwrite_existing: bool,
    mut progress: impl FnMut(MidiExportProgress),
) -> Result<MidiVolumePlan, MidiError> {
    let plan = plan_midi_volumes(model, opts, base_path);
    if !overwrite_existing && let Some(path) = plan.conflicts.first() {
        return Err(MidiError::OutputExists {
            path: path.to_string_lossy().into_owned(),
        });
    }
    let included = included_content_track_indices(model, opts);
    if included.len() != plan.content_tracks {
        return Err(MidiError::Io(std::io::Error::other(
            "MIDI 分卷预检与轨道统计不一致",
        )));
    }
    if !plan.needs_split {
        if let Some(volume) = plan.volumes.first() {
            write_prepared_to_target(model, opts, None, &volume.path, &mut progress)?;
        }
        return Ok(plan);
    }

    let mut staged: Vec<(PathBuf, PathBuf)> = Vec::with_capacity(plan.volumes.len());
    let result = (|| -> Result<(), MidiError> {
        for volume in &plan.volumes {
            let chunk = &included[volume.content_track_start..volume.content_track_end];
            let mut filter = vec![false; model.tracks.len()];
            for &track_idx in chunk {
                filter[track_idx] = true;
            }
            let prepared = prepare_export_filtered(model, opts, Some(&filter), &mut progress)?;
            let tmp = temp_output_path(&volume.path);
            let write_res = (|| -> Result<(), MidiError> {
                let file = std::fs::File::create(&tmp)?;
                let mut out = BufWriter::new(file);
                write_prepared(model, prepared, opts, &mut out, &mut progress)?;
                out.flush()?;
                Ok(())
            })();
            if let Err(e) = write_res {
                let _ = std::fs::remove_file(&tmp);
                return Err(e);
            }
            staged.push((tmp, volume.path.clone()));
        }
        // 全部临时文件写完才发布；发布失败时清理尚未替换的临时文件。
        for (tmp, target) in &staged {
            if let Err(e) = std::fs::rename(tmp, target) {
                for (leftover, _) in &staged {
                    let _ = std::fs::remove_file(leftover);
                }
                return Err(MidiError::Io(e));
            }
        }
        staged.clear();
        Ok(())
    })();
    if result.is_err() {
        for (tmp, _) in &staged {
            let _ = std::fs::remove_file(tmp);
        }
    }
    result.map(|()| plan)
}

/// 按实际内容轨数（已过滤 Folder/Audio/空轨）校验 SMF MTrk 总数。
///
/// 总数 = 1 条独立指挥轨 + `content_tracks`；超过 u16 上限时返回
/// [`MidiError::TooManyTracks`]，禁止窄化回绕成损坏文件头。
fn checked_ntrks(content_tracks: usize) -> Result<u16, MidiError> {
    let total = CONDUCTOR_TRACK_COUNT.saturating_add(content_tracks);
    if total > MAX_MTRK_COUNT {
        return Err(MidiError::TooManyTracks {
            total,
            max: MAX_MTRK_COUNT,
        });
    }
    Ok(total as u16)
}

fn count_exported_tracks(included: &[bool]) -> usize {
    included.iter().filter(|&&included| included).count()
}

/// 单轨是否写出为内容轨：Folder/Audio 恒不写；启用空轨过滤时，
/// 无音符、无自动化、无 Program Change、无歌词的空轨不写。
fn track_is_exported(track: &TrackData, has_notes: bool, opts: &MidiExportOptions) -> bool {
    if matches!(
        track.kind,
        yinhe_core::TrackKind::Folder | yinhe_core::TrackKind::Audio
    ) {
        return false;
    }
    !opts.strip_empty_tracks
        || has_notes
        || !track.automation_lanes.is_empty()
        || !track.program_change.is_empty()
        || !track.lyrics.is_empty()
}

fn exported_tracks(
    model: &YinModel,
    per_track_notes: &[Vec<NoteRef>],
    opts: &MidiExportOptions,
) -> Vec<bool> {
    model
        .tracks
        .iter()
        .enumerate()
        .map(|(i, t)| {
            let has_notes = per_track_notes
                .get(i)
                .is_some_and(|notes| !notes.is_empty());
            track_is_exported(t, has_notes, opts)
        })
        .collect()
}

/// 写文件头前完成的导出准备：音符索引、去重、轨道过滤与轨数校验。
struct PreparedExport {
    per_track_notes: Vec<Vec<NoteRef>>,
    included: Vec<bool>,
    ntrks: u16,
    notes_total: u64,
    total_tracks: usize,
}

fn prepare_export(
    model: &YinModel,
    opts: &MidiExportOptions,
    progress: &mut impl FnMut(MidiExportProgress),
) -> Result<PreparedExport, MidiError> {
    prepare_export_filtered(model, opts, None, progress)
}

fn prepare_export_filtered(
    model: &YinModel,
    opts: &MidiExportOptions,
    filter: Option<&[bool]>,
    progress: &mut impl FnMut(MidiExportProgress),
) -> Result<PreparedExport, MidiError> {
    let total_tracks = model.tracks.len();
    let mut per_track_notes = build_note_index(model, total_tracks, &mut *progress);
    // 索引阶段用 `model.note_count` 作总数为上界；收集完再以实际入轨数校正
    // （极少见：音符的 track 越界会被丢弃）。取两者较大值，保证进度不回退。
    let actual_notes: u64 = per_track_notes.iter().map(|v| v.len() as u64).sum();
    let notes_total = u64::from(model.note_count).max(actual_notes);
    progress(MidiExportProgress {
        stage: MidiExportStage::Indexing,
        notes_done: notes_total,
        notes_total,
        track_index: 0,
        total_tracks,
    });

    if opts.dedup_overlaps {
        let dedup_total = actual_notes;
        let mut dedup_done = 0u64;
        for notes in &mut per_track_notes {
            let scanned = notes.len() as u64;
            dedup_note_index(notes, |done| {
                progress(MidiExportProgress {
                    stage: MidiExportStage::Dedup,
                    notes_done: dedup_done + done,
                    notes_total: dedup_total,
                    track_index: 0,
                    total_tracks,
                });
            });
            dedup_done += scanned;
            progress(MidiExportProgress {
                stage: MidiExportStage::Dedup,
                notes_done: dedup_done,
                notes_total: dedup_total,
                track_index: 0,
                total_tracks,
            });
        }
    }

    let mut included = exported_tracks(model, &per_track_notes, opts);
    if let Some(filter) = filter {
        for (i, slot) in included.iter_mut().enumerate() {
            *slot = *slot && filter.get(i).copied().unwrap_or(false);
        }
    }
    let ntrks = checked_ntrks(count_exported_tracks(&included))?;
    Ok(PreparedExport {
        per_track_notes,
        included,
        ntrks,
        notes_total,
        total_tracks,
    })
}

fn write_prepared<W: Write>(
    model: &YinModel,
    prepared: PreparedExport,
    opts: &MidiExportOptions,
    out: &mut W,
    progress: &mut impl FnMut(MidiExportProgress),
) -> Result<(), MidiError> {
    let PreparedExport {
        mut per_track_notes,
        included,
        ntrks,
        notes_total,
        total_tracks,
    } = prepared;
    let ppq = model.meta.ppq;
    let color_payloads: Vec<Option<Vec<u8>>> = model
        .tracks
        .iter()
        .map(|t| {
            if t.color != yinhe_core::DEFAULT_TRACK_COLOR {
                Some(vec![
                    0x00,
                    0x0F,
                    0x7F,
                    0x00,
                    (t.color[0] * 255.0).round() as u8,
                    (t.color[1] * 255.0).round() as u8,
                    (t.color[2] * 255.0).round() as u8,
                    (t.color[3] * 255.0).round() as u8,
                ])
            } else {
                None
            }
        })
        .collect();

    // SMF 头（format 1）。逐轨写 `MTrk`，mem 里只有当前轨的字节缓冲。
    out.write_all(b"MThd")?;
    out.write_all(&6u32.to_be_bytes())?;
    out.write_all(&1u16.to_be_bytes())?;
    out.write_all(&ntrks.to_be_bytes())?;
    out.write_all(&(ppq.min(0x7FFF) as u16).to_be_bytes())?;

    let mut conductor = EventBuf::new();
    if !model.meta.name.is_empty() {
        if opts.encoding == MidiImportEncoding::Utf8 {
            conductor.push(
                0,
                &TrackEventKind::Meta(MetaMessage::TrackName(model.meta.name.as_bytes())),
            );
        } else {
            let encoded = encode_text(opts.encoding, &model.meta.name);
            conductor.push(0, &TrackEventKind::Meta(MetaMessage::TrackName(&encoded)));
        }
    }
    for (tick, kind) in build_conductor_events(model, opts.encoding) {
        conductor.push(tick, &kind);
    }
    write_chunk(out, conductor.finish())?;

    let export_channels = export_channel_map(model);
    let mut written = 0u64;
    for (i, t) in model.tracks.iter().enumerate() {
        if !included[i] {
            continue;
        }
        // 取走本轨索引，写完立即释放；不让已导出的轨继续占内存。
        let mut notes = std::mem::take(&mut per_track_notes[i]);
        write_note_track(
            out,
            t,
            &mut notes,
            color_payloads[i].as_deref(),
            opts,
            &mut written,
            notes_total,
            i,
            total_tracks,
            export_channels[i].0,
            export_channels[i].1,
            &mut *progress,
        )?;
    }
    // 空轨被 strip 掉时 notes_total 已是实际总数；这里保证进度能到 100%。
    progress(MidiExportProgress {
        stage: MidiExportStage::Writing,
        notes_done: notes_total,
        notes_total,
        track_index: total_tracks,
        total_tracks,
    });
    Ok(())
}

/// 单个音符的紧凑导出索引（12 字节）。
///
/// `Note` 的 `id` / `track` 字段导出时用不上；2000 万音符时每音符省 8 字节
/// 就是 160MB。
#[derive(Clone, Copy, Debug)]
struct NoteRef {
    key: u8,
    velocity: u8,
    start_tick: u32,
    end_tick: u32,
}

/// 一次扫描 `model.notes`，按轨道收集紧凑索引。
///
/// 遍历顺序是 key 桶升序、桶内 `start_tick` 升序，因此每条轨的索引天然按
/// `(key, start_tick)` 有序；去重和归并都依赖这个顺序。
///
/// 每轨容量直接用 `track_note_count` 预分配：黑乐谱常见"单轨几千万音符"，
/// `Vec::push` 的翻倍扩容会让峰值容量达到实际音符数的 1.5~2 倍。
fn build_note_index(
    model: &YinModel,
    total_tracks: usize,
    progress: &mut impl FnMut(MidiExportProgress),
) -> Vec<Vec<NoteRef>> {
    let notes_total = u64::from(model.note_count);
    let mut per_track: Vec<Vec<NoteRef>> = (0..total_tracks)
        .map(|i| {
            Vec::with_capacity(
                model
                    .track_note_count
                    .get(i)
                    .copied()
                    .unwrap_or(0)
                    .min(usize::MAX as u32) as usize,
            )
        })
        .collect();
    let mut scanned = 0u64;
    let mut next_report = PROGRESS_NOTE_INTERVAL;
    progress(MidiExportProgress {
        stage: MidiExportStage::Indexing,
        notes_done: 0,
        notes_total,
        track_index: 0,
        total_tracks,
    });
    for (key, bucket) in model.notes.iter().enumerate() {
        for n in bucket.iter() {
            scanned += 1;
            if let Some(notes) = per_track.get_mut(n.track as usize) {
                notes.push(NoteRef {
                    key: key as u8,
                    velocity: n.velocity,
                    start_tick: n.start_tick,
                    end_tick: n.end_tick,
                });
            }
            if scanned >= next_report {
                next_report = scanned + PROGRESS_NOTE_INTERVAL;
                progress(MidiExportProgress {
                    stage: MidiExportStage::Indexing,
                    notes_done: scanned,
                    notes_total,
                    track_index: 0,
                    total_tracks,
                });
            }
        }
    }
    progress(MidiExportProgress {
        stage: MidiExportStage::Indexing,
        notes_done: scanned.max(notes_total),
        notes_total: notes_total.max(scanned),
        track_index: 0,
        total_tracks,
    });
    per_track
}

/// `dedup_overlaps`：丢弃同 key 上与上一个音符重叠的音符。
fn dedup_note_index(notes: &mut Vec<NoteRef>, mut on_scan: impl FnMut(u64)) {
    if notes.len() <= 1 {
        on_scan(notes.len() as u64);
        return;
    }
    // 桶内只保证 start_tick 有序，同 start 的 end 顺序不定；按
    // `(key, start, end)` 排序后重叠判定与旧实现一致。相同三元组的
    // 音符互相重叠，保留哪一个都不影响结果，用不稳定排序省临时缓冲。
    notes.sort_unstable_by_key(|n| (n.key, n.start_tick, n.end_tick));
    let mut write = 0;
    let mut last_key = 0u8;
    let mut last_end = 0u32;
    for read in 0..notes.len() {
        if (read as u64).is_multiple_of(PROGRESS_NOTE_INTERVAL) {
            on_scan(read as u64);
        }
        let n = notes[read];
        if write > 0 && n.key == last_key && n.start_tick < last_end {
            continue;
        }
        last_key = n.key;
        last_end = n.end_tick;
        notes[write] = n;
        write += 1;
    }
    let scanned = notes.len() as u64;
    notes.truncate(write);
    on_scan(scanned);
}

/// 逐轨流式写一条音符轨：音符与非音符事件按 tick 归并，边归并边编码。
///
/// 内存：本轨紧凑索引（12B/音符）+ NoteOff 顺序表（4B/音符）。旧实现另建
/// 两份 `(tick, index)`（各 8B/音符）并在同 tick 收 `same_tick` 向量；
/// 黑乐谱单个 tick 叠几百万音符时会多出几十 MB。
/// 方案 C 导出通道分配：独立 Track 只占 Port A 的 16 个通道；
/// AP Track 保留自己的 MIDI 通道（A01..P16）。
///
/// 返回每轨 `(port, channel)`，索引与 `model.tracks` 对齐。
fn export_channel_map(model: &YinModel) -> Vec<(u8, u8)> {
    use yinhe_core::{TrackAudioTarget, TrackKind};

    let mut out: Vec<(u8, u8)> = model
        .tracks
        .iter()
        .map(|t| (t.port & 0x0F, t.channel & 0x0F))
        .collect();
    let mut used_a = [false; 16];

    // AP 轨先占位（保留原通道，含 Port A）。
    for (i, track) in model.tracks.iter().enumerate() {
        if track.kind != TrackKind::Midi {
            continue;
        }
        if matches!(
            track.effective_audio_target(),
            Some(TrackAudioTarget::Ap { .. })
        ) {
            let port = track.port & 0x0F;
            let ch = track.channel & 0x0F;
            out[i] = (port, ch);
            if port == 0 {
                used_a[ch as usize] = true;
            }
        }
    }

    // 独立轨（OwnLc）只用 Port A 的空闲通道；满了就复用 A1..。
    let mut next = 0usize;
    for (i, track) in model.tracks.iter().enumerate() {
        if track.kind != TrackKind::Midi {
            continue;
        }
        if matches!(
            track.effective_audio_target(),
            Some(TrackAudioTarget::Ap { .. })
        ) {
            continue;
        }
        let mut tries = 0;
        while used_a[next] && tries < 16 {
            next = (next + 1) % 16;
            tries += 1;
        }
        out[i] = (0, next as u8);
        next = (next + 1) % 16;
    }
    out
}

#[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
fn write_note_track<W: Write>(
    out: &mut W,
    track: &TrackData,
    notes: &mut [NoteRef],
    color_payload: Option<&[u8]>,
    opts: &MidiExportOptions,
    written: &mut u64,
    notes_total: u64,
    track_index: usize,
    total_tracks: usize,
    port: u8,
    channel: u8,
    progress: &mut impl FnMut(MidiExportProgress),
) -> Result<(), MidiError> {
    let ch = u4::new(channel & 0x0F);
    let aux = build_aux_events(track, color_payload, opts, port, channel);
    progress(MidiExportProgress {
        stage: MidiExportStage::Writing,
        notes_done: *written,
        notes_total,
        track_index,
        total_tracks,
    });

    // NoteOn 直接按 start_tick 排序（原地，省一份 4B/音符的索引表）；
    // NoteOff 另建 4B 下标表。同 tick 的音符相对顺序不影响音乐内容。
    notes.sort_unstable_by_key(|n| n.start_tick);
    let mut off_order: Vec<u32> = (0..notes.len() as u32).collect();
    off_order.sort_unstable_by_key(|&i| (notes[i as usize].end_tick, i));

    // 预留输出缓冲：running status 下每音符约 6 字节（On + Off），
    // 自动化/音色等 aux 事件按 8 字节/条估算。避免 Vec 翻倍扩容在峰值时
    // 同时持有新旧两份。
    let buf_capacity = notes
        .len()
        .saturating_mul(6)
        .saturating_add(aux.len().saturating_mul(8))
        .saturating_add(4096);
    let mut buf = EventBuf::with_capacity(buf_capacity);
    if !track.name.is_empty() {
        if opts.encoding == MidiImportEncoding::Utf8 {
            buf.push(
                0,
                &TrackEventKind::Meta(MetaMessage::TrackName(track.name.as_bytes())),
            );
        } else {
            let encoded = encode_text(opts.encoding, &track.name);
            buf.push(0, &TrackEventKind::Meta(MetaMessage::TrackName(&encoded)));
        }
    }

    let mut on_pos = 0usize;
    let mut off_pos = 0usize;
    let mut aux_pos = 0usize;
    let mut last_report = *written;

    loop {
        let mut tick = u32::MAX;
        if let Some(n) = notes.get(on_pos) {
            tick = tick.min(n.start_tick);
        }
        if let Some(&i) = off_order.get(off_pos) {
            tick = tick.min(notes[i as usize].end_tick);
        }
        if let Some((t, _)) = aux.get(aux_pos) {
            tick = tick.min(*t);
        }
        if tick == u32::MAX {
            break;
        }

        // 同 tick 的非音符事件（MidiPort/TrackName 之外的控制事件、Program Change、
        // CC/弯音等）必须先于音符写入：否则 tick 0 的 NoteOn 会落在 MidiPort meta
        // 之前，解析端按旧端口配对而丢失音符；Program Change/CC 也应在同刻起音前生效。
        while aux.get(aux_pos).map(|e| e.0) == Some(tick) {
            buf.push(tick, &aux[aux_pos].1);
            aux_pos += 1;
        }

        // 归并同 tick 的 NoteOn / NoteOff：下标小者先写；同一下标 On 先于 Off。
        loop {
            let next_on = notes
                .get(on_pos)
                .filter(|n| n.start_tick == tick)
                .map(|_| on_pos as u32);
            let next_off = off_order
                .get(off_pos)
                .copied()
                .filter(|&i| notes[i as usize].end_tick == tick);
            let (idx, is_off) = match (next_on, next_off) {
                (Some(on), Some(off)) if off < on => (off, true),
                (Some(on), Some(_)) => (on, false),
                (Some(on), None) => (on, false),
                (None, Some(off)) => (off, true),
                (None, None) => break,
            };
            let n = notes[idx as usize];
            if is_off {
                off_pos += 1;
                // NoteOff 写成 NoteOn(vel=0)：两者语义等价（SMF 规范明确允许），
                // 但状态字节与 NoteOn 相同，running status 才能跨 NoteOn/NoteOff
                // 连续省略。用 0x8n 时状态字节在 On/Off 之间交替，几乎无法压缩
                // （实测 555 万音符的黑乐谱导出小 17%）。
                buf.push(
                    tick,
                    &TrackEventKind::Midi {
                        channel: ch,
                        message: MidiMessage::NoteOn {
                            key: u7::new(n.key & 0x7F),
                            vel: u7::new(0),
                        },
                    },
                );
            } else {
                on_pos += 1;
                *written += 1;
                buf.push(
                    tick,
                    &TrackEventKind::Midi {
                        channel: ch,
                        message: MidiMessage::NoteOn {
                            key: u7::new(n.key & 0x7F),
                            vel: u7::new(n.velocity & 0x7F),
                        },
                    },
                );
                // 同 tick 叠几百万音符的黑乐谱：不能等整批写完才更新进度。
                if *written - last_report >= PROGRESS_NOTE_INTERVAL {
                    last_report = *written;
                    progress(MidiExportProgress {
                        stage: MidiExportStage::Writing,
                        notes_done: *written,
                        notes_total,
                        track_index,
                        total_tracks,
                    });
                }
            }
        }

        if *written - last_report >= PROGRESS_NOTE_INTERVAL {
            last_report = *written;
            progress(MidiExportProgress {
                stage: MidiExportStage::Writing,
                notes_done: *written,
                notes_total,
                track_index,
                total_tracks,
            });
        }
    }

    write_chunk(out, buf.finish())?;
    progress(MidiExportProgress {
        stage: MidiExportStage::Writing,
        notes_done: *written,
        notes_total,
        track_index,
        total_tracks,
    });
    Ok(())
}

fn build_conductor_events<'a>(
    model: &'a YinModel,
    encoding: MidiImportEncoding,
) -> Vec<(u32, TrackEventKind<'a>)> {
    let mut events: Vec<(u32, TrackEventKind<'a>)> = Vec::new();

    for ev in &model.conductor.tempo.events {
        // 0 BPM 是“跳转”标记；MIDI 无法表示 BPM 0，写成 24-bit 最大 MPQ
        //（= 最低可行 BPM，约 3.576）。保留事件和原始时间轴，不展平。
        let mpq = if ev.value > 0.0 {
            (60_000_000.0 / ev.value as f64).round() as u32
        } else {
            0x00FF_FFFF
        };
        events.push((
            ev.tick,
            TrackEventKind::Meta(MetaMessage::Tempo(u24::new(mpq))),
        ));
    }
    for ev in &model.conductor.time_sig {
        events.push((
            ev.tick,
            TrackEventKind::Meta(MetaMessage::TimeSignature(
                ev.numerator,
                ev.denominator,
                24,
                8,
            )),
        ));
    }
    for ev in &model.conductor.key_sig {
        let (sf, mi) = ev.scale.to_midi_sf_mi(ev.root);
        events.push((
            ev.tick,
            TrackEventKind::Meta(MetaMessage::KeySignature(sf, mi != 0)),
        ));
    }
    for ev in &model.conductor.markers {
        let bytes: &'a [u8] = if encoding == MidiImportEncoding::Utf8 {
            ev.text.as_bytes()
        } else {
            leak_bytes(encode_text(encoding, &ev.text))
        };
        events.push((ev.tick, TrackEventKind::Meta(MetaMessage::Marker(bytes))));
    }
    for ev in &model.conductor.lyrics {
        let bytes: &'a [u8] = if encoding == MidiImportEncoding::Utf8 {
            ev.text.as_bytes()
        } else {
            leak_bytes(encode_text(encoding, &ev.text))
        };
        events.push((ev.tick, TrackEventKind::Meta(MetaMessage::Lyric(bytes))));
    }

    // 艺术家写回 track 0 的 Copyright（FF 02），每位一条，编码方式与 name 一致。
    // 旧工程没有 artists 时回退单 artist 字段。
    let mut artist_names: Vec<&str> = model
        .meta
        .artists
        .iter()
        .map(|a| a.name.trim())
        .filter(|s| !s.is_empty())
        .collect();
    if artist_names.is_empty() && !model.meta.artist.trim().is_empty() {
        artist_names.push(model.meta.artist.trim());
    }
    for name in artist_names {
        let bytes: &'a [u8] = if encoding == MidiImportEncoding::Utf8 {
            name.as_bytes()
        } else {
            leak_bytes(encode_text(encoding, name))
        };
        events.push((0, TrackEventKind::Meta(MetaMessage::Copyright(bytes))));
    }

    events.sort_by_key(|e| e.0);
    events
}

/// 一条轨除音符外的事件（自动化 / 音色 / 端口 / 颜色 / 歌词）。
///
/// 这些事件通常远少于音符，可以直接在内存里排序；音符走
/// [`write_note_track`] 的归并流。
fn build_aux_events<'a>(
    track: &'a TrackData,
    color_payload: Option<&'a [u8]>,
    opts: &MidiExportOptions,
    port: u8,
    channel: u8,
) -> Vec<(u32, TrackEventKind<'a>)> {
    let ch = u4::new(channel & 0x0F);
    let mut events: Vec<(u32, TrackEventKind<'a>)> = Vec::new();

    // 端口/颜色/通道前缀 meta 先于同 tick 的控制与音符事件写入。
    if port != 0 {
        events.push((
            0,
            TrackEventKind::Meta(MetaMessage::MidiPort(midly::num::u7::new(port & 0x7F))),
        ));
    }
    if let Some(payload) = color_payload {
        events.push((0, TrackEventKind::Meta(MetaMessage::Unknown(0x0A, payload))));
    }
    if let Some(ch) = track.channel_prefix {
        events.push((
            0,
            TrackEventKind::Meta(MetaMessage::MidiChannel(midly::num::u4::new(ch & 0x0F))),
        ));
    }

    for lane in &track.automation_lanes {
        if opts.midi_only_automation && !lane.target.is_midi_native() {
            continue;
        }
        let n = lane.events.len();
        for (idx, ev) in lane.events.iter().enumerate() {
            push_lane_event(&mut events, lane, ev.tick, ev.value, ch, opts.rpn_full);
            if opts.curve_interpolate && idx + 1 < n && !matches!(ev.shape, SegmentShape::Step) {
                let next = &lane.events[idx + 1];
                let tick1 = ev.tick;
                let tick2 = next.tick;
                if tick2 > tick1 {
                    let v1 = ev.value;
                    let v2 = next.value;
                    let span = (tick2 - tick1) as f32;
                    let density = opts.curve_density.max(1);
                    let mut t = tick1.saturating_add(density);
                    while t < tick2 {
                        let frac = (t - tick1) as f32 / span;
                        let f = ev.shape.interpolate(frac);
                        let v = v1 + (v2 - v1) * f;
                        push_lane_event(&mut events, lane, t, v, ch, opts.rpn_full);
                        t = t.saturating_add(density);
                    }
                }
            }
        }
    }

    for ev in &track.program_change {
        if ev.bank_msb != 0xFF {
            events.push((
                ev.tick,
                TrackEventKind::Midi {
                    channel: ch,
                    message: MidiMessage::Controller {
                        controller: u7::new(0),
                        value: u7::new(ev.bank_msb & 0x7F),
                    },
                },
            ));
        }
        if ev.bank_lsb != 0xFF {
            events.push((
                ev.tick,
                TrackEventKind::Midi {
                    channel: ch,
                    message: MidiMessage::Controller {
                        controller: u7::new(32),
                        value: u7::new(ev.bank_lsb & 0x7F),
                    },
                },
            ));
        }
        events.push((
            ev.tick,
            TrackEventKind::Midi {
                channel: ch,
                message: MidiMessage::ProgramChange {
                    program: u7::new(ev.program & 0x7F),
                },
            },
        ));
    }

    for ev in &track.lyrics {
        let bytes: &'a [u8] = if opts.encoding == MidiImportEncoding::Utf8 {
            ev.text.as_bytes()
        } else {
            leak_bytes(encode_text(opts.encoding, &ev.text))
        };
        events.push((ev.tick, TrackEventKind::Meta(MetaMessage::Lyric(bytes))));
    }

    events.sort_by_key(|e| e.0);
    events
}

/// 归一化值 → 原始整数（四舍五入并夹取到 `0..max`）。
fn normalized_to_raw(value: f32, max: f32) -> u16 {
    (value * max).round().clamp(0.0, max) as u16
}

fn push_cc<'a>(
    events: &mut Vec<(u32, TrackEventKind<'a>)>,
    tick: u32,
    ch: u4,
    controller: u8,
    value: u8,
) {
    events.push((
        tick,
        TrackEventKind::Midi {
            channel: ch,
            message: MidiMessage::Controller {
                controller: u7::new(controller),
                value: u7::new(value),
            },
        },
    ));
}

/// RPN/NRPN 数据输入序列：选择参数（CC101/100 或 CC99/98）+ CC6 高 7 位
/// + 14-bit 时的 CC38 低 7 位。
fn push_data_entry<'a>(
    events: &mut Vec<(u32, TrackEventKind<'a>)>,
    tick: u32,
    ch: u4,
    nrpn: bool,
    parameter: u16,
    value: f32,
    rpn_full: bool,
) {
    let (ccs, n) = yinhe_types::automation::rpn_cc_sequence(parameter, value, nrpn, rpn_full);
    for &(controller, val) in &ccs[..n] {
        push_cc(events, tick, ch, controller, val);
    }
}

fn push_lane_event<'a>(
    events: &mut Vec<(u32, TrackEventKind<'a>)>,
    lane: &AutomationLane,
    tick: u32,
    value: f32,
    ch: u4,
    rpn_full: bool,
) {
    match &lane.target {
        AutomationTarget::Param { device, id, .. } => {
            // 非内置参数（第三方插件）无 MIDI 语义，与 Tempo 一样不导出。
            let Some(info) = builtin_param(device, *id) else {
                return;
            };
            let max = binding_max(info.midi);
            match info.midi {
                MidiBinding::Cc(controller) => {
                    push_cc(
                        events,
                        tick,
                        ch,
                        controller,
                        normalized_to_raw(value, max) as u8,
                    );
                }
                MidiBinding::PitchBend => {
                    events.push((
                        tick,
                        TrackEventKind::Midi {
                            channel: ch,
                            message: MidiMessage::PitchBend {
                                bend: PitchBend(midly::num::u14::new(normalized_to_raw(
                                    value, max,
                                ))),
                            },
                        },
                    ));
                }
                MidiBinding::Rpn(parameter) => {
                    push_data_entry(events, tick, ch, false, parameter, value, rpn_full);
                }
            }
        }
        AutomationTarget::CC { controller } => {
            push_cc(
                events,
                tick,
                ch,
                *controller,
                normalized_to_raw(value, 127.0) as u8,
            );
        }
        AutomationTarget::PitchBend => {
            events.push((
                tick,
                TrackEventKind::Midi {
                    channel: ch,
                    message: MidiMessage::PitchBend {
                        bend: PitchBend(midly::num::u14::new(normalized_to_raw(value, 16383.0))),
                    },
                },
            ));
        }
        AutomationTarget::Rpn { parameter } => {
            push_data_entry(events, tick, ch, false, *parameter, value, rpn_full);
        }
        AutomationTarget::Nrpn { parameter } => {
            push_data_entry(events, tick, ch, true, *parameter, value, rpn_full);
        }
        AutomationTarget::Tempo
        | AutomationTarget::MixerGain { .. }
        | AutomationTarget::MixerPan { .. }
        | AutomationTarget::MixerSend { .. }
        | AutomationTarget::InsertParam { .. } => {}
    }
}

/// SMF 轨道事件编码缓冲。
///
/// 复刻 midly 的编码方式（含 running status 压缩），但逐事件追加，不需要
/// 先把整轨变成 `Vec<TrackEvent>`。2000 万音符时后者光事件数组就要几百 MB。
struct EventBuf {
    buf: Vec<u8>,
    running_status: Option<u8>,
    last_tick: u32,
}

impl EventBuf {
    fn new() -> Self {
        Self {
            buf: Vec::new(),
            running_status: None,
            last_tick: 0,
        }
    }

    fn with_capacity(capacity: usize) -> Self {
        Self {
            buf: Vec::with_capacity(capacity),
            running_status: None,
            last_tick: 0,
        }
    }

    /// 追加一个绝对 tick 的事件；delta 由内部计算。
    fn push(&mut self, tick: u32, kind: &TrackEventKind<'_>) {
        write_varlen(&mut self.buf, tick.saturating_sub(self.last_tick));
        self.last_tick = tick;
        match kind {
            TrackEventKind::Midi { channel, message } => {
                let status = midi_status_nibble(message) << 4 | channel.as_int();
                if self.running_status != Some(status) {
                    self.buf.push(status);
                    self.running_status = Some(status);
                }
                push_midi_message(&mut self.buf, message);
            }
            TrackEventKind::SysEx(data) => {
                self.running_status = None;
                self.buf.push(0xF0);
                write_varlen(&mut self.buf, data.len() as u32);
                self.buf.extend_from_slice(data);
            }
            TrackEventKind::Escape(data) => {
                self.running_status = None;
                self.buf.push(0xF7);
                write_varlen(&mut self.buf, data.len() as u32);
                self.buf.extend_from_slice(data);
            }
            TrackEventKind::Meta(meta) => {
                self.running_status = None;
                self.buf.push(0xFF);
                push_meta(&mut self.buf, meta);
            }
        }
    }

    /// 追加 EndOfTrack 并取走字节缓冲。
    fn finish(mut self) -> Vec<u8> {
        self.push(
            self.last_tick,
            &TrackEventKind::Meta(MetaMessage::EndOfTrack),
        );
        self.buf
    }
}

/// 把一条轨的字节缓冲包成 `MTrk` chunk 写出去。
fn write_chunk<W: Write>(out: &mut W, bytes: Vec<u8>) -> Result<(), MidiError> {
    let len = u32::try_from(bytes.len())
        .map_err(|_| MidiError::Io(std::io::Error::other("MIDI 轨道超过 4GB")))?;
    out.write_all(b"MTrk")?;
    out.write_all(&len.to_be_bytes())?;
    out.write_all(&bytes)?;
    Ok(())
}

/// 7-bit 变长整数（SMF delta time / 元事件长度）。
fn write_varlen(out: &mut Vec<u8>, value: u32) {
    let mut skipping = true;
    for i in (0..4).rev() {
        let byte = ((value >> (i * 7)) & 0x7F) as u8;
        if skipping && byte == 0 && i != 0 {
            continue;
        }
        skipping = false;
        out.push(if i == 0 { byte } else { byte | 0x80 });
    }
}

fn midi_status_nibble(message: &MidiMessage) -> u8 {
    match message {
        MidiMessage::NoteOff { .. } => 0x8,
        MidiMessage::NoteOn { .. } => 0x9,
        MidiMessage::Aftertouch { .. } => 0xA,
        MidiMessage::Controller { .. } => 0xB,
        MidiMessage::ProgramChange { .. } => 0xC,
        MidiMessage::ChannelAftertouch { .. } => 0xD,
        MidiMessage::PitchBend { .. } => 0xE,
    }
}

fn push_midi_message(out: &mut Vec<u8>, message: &MidiMessage) {
    match *message {
        MidiMessage::NoteOff { key, vel }
        | MidiMessage::NoteOn { key, vel }
        | MidiMessage::Aftertouch { key, vel } => {
            out.push(key.as_int());
            out.push(vel.as_int());
        }
        MidiMessage::Controller { controller, value } => {
            out.push(controller.as_int());
            out.push(value.as_int());
        }
        MidiMessage::ProgramChange { program } => out.push(program.as_int()),
        MidiMessage::ChannelAftertouch { vel } => out.push(vel.as_int()),
        MidiMessage::PitchBend { bend } => {
            // PitchBend 在 SMF 里是 LSB 在前。
            let raw = bend.0.as_int();
            out.push((raw & 0x7F) as u8);
            out.push((raw >> 7) as u8);
        }
    }
}

fn push_meta(out: &mut Vec<u8>, meta: &MetaMessage<'_>) {
    fn write_msg(out: &mut Vec<u8>, type_byte: u8, data: &[u8]) {
        out.push(type_byte);
        write_varlen(out, data.len() as u32);
        out.extend_from_slice(data);
    }
    match meta {
        MetaMessage::TrackNumber(track_num) => match track_num {
            None => write_msg(out, 0x00, &[]),
            Some(n) => write_msg(out, 0x00, &n.to_be_bytes()),
        },
        MetaMessage::Text(data) => write_msg(out, 0x01, data),
        MetaMessage::Copyright(data) => write_msg(out, 0x02, data),
        MetaMessage::TrackName(data) => write_msg(out, 0x03, data),
        MetaMessage::InstrumentName(data) => write_msg(out, 0x04, data),
        MetaMessage::Lyric(data) => write_msg(out, 0x05, data),
        MetaMessage::Marker(data) => write_msg(out, 0x06, data),
        MetaMessage::CuePoint(data) => write_msg(out, 0x07, data),
        MetaMessage::ProgramName(data) => write_msg(out, 0x08, data),
        MetaMessage::DeviceName(data) => write_msg(out, 0x09, data),
        MetaMessage::MidiChannel(chan) => write_msg(out, 0x20, &[chan.as_int()]),
        MetaMessage::MidiPort(port) => write_msg(out, 0x21, &[port.as_int()]),
        MetaMessage::EndOfTrack => write_msg(out, 0x2F, &[]),
        MetaMessage::Tempo(micros_per_beat) => {
            write_msg(out, 0x51, &micros_per_beat.as_int().to_be_bytes()[1..])
        }
        // 导出器不会产生 SmpteOffset；midly 的编码函数不公开，这里留空。
        MetaMessage::SmpteOffset(_) => write_msg(out, 0x54, &[]),
        MetaMessage::TimeSignature(num, den, ticks_per_click, thirty_seconds) => {
            write_msg(out, 0x58, &[*num, *den, *ticks_per_click, *thirty_seconds])
        }
        MetaMessage::KeySignature(sharps, minor) => {
            write_msg(out, 0x59, &[*sharps as u8, u8::from(*minor)])
        }
        MetaMessage::SequencerSpecific(data) => write_msg(out, 0x7F, data),
        MetaMessage::Unknown(type_byte, data) => write_msg(out, *type_byte, data),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use yinhe_core::{NoteEvent, PcEvent, ProjectMeta, TrackKind};
    use yinhe_types::LyricsEvent;

    fn track(kind: TrackKind) -> TrackData {
        let mut t = TrackData::new(0, 0);
        t.kind = kind;
        t
    }

    fn lane() -> AutomationLane {
        AutomationLane {
            target: AutomationTarget::CC { controller: 7 },
            track: 0,
            events: Vec::new(),
        }
    }

    fn model_with_repeated_empty_midi(count: usize) -> YinModel {
        let track = Arc::new(track(TrackKind::Midi));
        YinModel {
            tracks: vec![track; count],
            meta: ProjectMeta {
                ppq: 480,
                ..ProjectMeta::default()
            },
            ..Default::default()
        }
    }

    fn opts_keep_empty() -> MidiExportOptions {
        MidiExportOptions {
            strip_empty_tracks: false,
            ..MidiExportOptions::default()
        }
    }

    fn header_ntrks(bytes: &[u8]) -> u16 {
        assert_eq!(&bytes[0..4], b"MThd");
        u16::from_be_bytes([bytes[10], bytes[11]])
    }

    #[test]
    fn checked_ntrks_enforces_smf_u16_limit() {
        assert_eq!(checked_ntrks(0).unwrap(), 1);
        assert_eq!(checked_ntrks(65_534).unwrap(), u16::MAX);
        for (content_tracks, expected_total) in [(65_535usize, 65_536usize), (65_536, 65_537)] {
            match checked_ntrks(content_tracks) {
                Err(MidiError::TooManyTracks { total, max }) => {
                    assert_eq!(total, expected_total);
                    assert_eq!(max, 65_535);
                }
                other => panic!(
                    "expected TooManyTracks for {content_tracks} content tracks, got {other:?}"
                ),
            }
        }
    }

    #[test]
    fn track_is_exported_filters_kind_and_empty_content() {
        let opts = MidiExportOptions::default();

        let mut folder = track(TrackKind::Folder);
        folder.automation_lanes.push(lane());
        assert!(!track_is_exported(&folder, true, &opts));

        let mut audio = track(TrackKind::Audio);
        audio.program_change.push(PcEvent {
            tick: 0,
            program: 1,
            bank_msb: 0xFF,
            bank_lsb: 0xFF,
        });
        assert!(!track_is_exported(&audio, true, &opts));

        let empty_midi = track(TrackKind::Midi);
        assert!(!track_is_exported(&empty_midi, false, &opts));
        assert!(track_is_exported(&empty_midi, true, &opts));

        let mut lane_midi = track(TrackKind::Midi);
        lane_midi.automation_lanes.push(lane());
        assert!(track_is_exported(&lane_midi, false, &opts));

        let mut pc_midi = track(TrackKind::Midi);
        pc_midi.program_change.push(PcEvent {
            tick: 0,
            program: 1,
            bank_msb: 0xFF,
            bank_lsb: 0xFF,
        });
        assert!(track_is_exported(&pc_midi, false, &opts));

        let mut lyrics_midi = track(TrackKind::Midi);
        lyrics_midi.lyrics.push(LyricsEvent {
            tick: 0,
            text: "la".to_string(),
        });
        assert!(track_is_exported(&lyrics_midi, false, &opts));

        let empty_master = track(TrackKind::Master);
        assert!(!track_is_exported(&empty_master, false, &opts));
        assert!(track_is_exported(&empty_master, true, &opts));

        let mut lane_master = track(TrackKind::Master);
        lane_master.automation_lanes.push(lane());
        assert!(track_is_exported(&lane_master, false, &opts));

        let keep_empty = opts_keep_empty();
        assert!(track_is_exported(&empty_midi, false, &keep_empty));
        assert!(track_is_exported(&empty_master, false, &keep_empty));
        assert!(!track_is_exported(&folder, true, &keep_empty));
        assert!(!track_is_exported(&audio, true, &keep_empty));

        let included: Vec<bool> = [
            &folder,
            &audio,
            &empty_midi,
            &lane_midi,
            &pc_midi,
            &lyrics_midi,
            &empty_master,
            &lane_master,
        ]
        .iter()
        .map(|t| track_is_exported(t, false, &opts))
        .collect();
        assert_eq!(count_exported_tracks(&included), 4);
        assert_eq!(checked_ntrks(count_exported_tracks(&included)).unwrap(), 5);
    }

    #[test]
    fn filters_folder_audio_and_empty_tracks_in_smf_header() {
        let mut folder = track(TrackKind::Folder);
        folder.automation_lanes.push(lane());
        let mut audio = track(TrackKind::Audio);
        audio.automation_lanes.push(lane());
        let empty_midi = track(TrackKind::Midi);
        let mut lane_midi = track(TrackKind::Midi);
        lane_midi.automation_lanes.push(lane());
        let mut pc_midi = track(TrackKind::Midi);
        pc_midi.program_change.push(PcEvent {
            tick: 0,
            program: 1,
            bank_msb: 0xFF,
            bank_lsb: 0xFF,
        });
        let mut lyrics_midi = track(TrackKind::Midi);
        lyrics_midi.lyrics.push(LyricsEvent {
            tick: 0,
            text: "la".to_string(),
        });
        let note_midi = track(TrackKind::Midi);
        let empty_master = track(TrackKind::Master);
        let mut lane_master = track(TrackKind::Master);
        lane_master.automation_lanes.push(lane());

        let mut model = YinModel {
            tracks: vec![
                Arc::new(folder),
                Arc::new(audio),
                Arc::new(empty_midi),
                Arc::new(lane_midi),
                Arc::new(pc_midi),
                Arc::new(lyrics_midi),
                Arc::new(note_midi),
                Arc::new(empty_master),
                Arc::new(lane_master),
            ],
            meta: ProjectMeta {
                ppq: 480,
                ..ProjectMeta::default()
            },
            ..Default::default()
        };
        let mut notes_per_track = vec![Vec::new(); model.tracks.len()];
        notes_per_track[6].push(NoteEvent {
            id: 0,
            start_tick: 0,
            end_tick: 480,
            key: 60,
            velocity: 100,
        });
        model.load_track_notes(notes_per_track);

        let bytes = write_with_options(&model, &MidiExportOptions::default()).unwrap();
        assert_eq!(header_ntrks(&bytes), 6);
        assert_eq!(midly::Smf::parse(&bytes).unwrap().tracks.len(), 6);

        let bytes = write_with_options(&model, &opts_keep_empty()).unwrap();
        assert_eq!(header_ntrks(&bytes), 8);
        assert_eq!(midly::Smf::parse(&bytes).unwrap().tracks.len(), 8);
    }

    #[test]
    fn exports_65534_content_tracks_with_conductor() {
        let model = model_with_repeated_empty_midi(65_534);
        let bytes = write_with_options(&model, &opts_keep_empty()).unwrap();
        assert_eq!(header_ntrks(&bytes), u16::MAX);
        assert_eq!(midly::Smf::parse(&bytes).unwrap().tracks.len(), 65_535);
    }

    #[test]
    fn rejects_65535_content_tracks_without_touching_output() {
        let model = model_with_repeated_empty_midi(65_535);
        let opts = opts_keep_empty();

        match write_with_options(&model, &opts) {
            Err(MidiError::TooManyTracks { total, max }) => {
                assert_eq!(total, 65_536);
                assert_eq!(max, 65_535);
            }
            other => panic!("expected TooManyTracks, got {other:?}"),
        }

        let mut cursor = Cursor::new(Vec::new());
        let err = write_to_writer(&model, &opts, &mut cursor).unwrap_err();
        assert!(matches!(err, MidiError::TooManyTracks { .. }));
        assert!(cursor.get_ref().is_empty(), "超限时不得写出任何文件头字节");

        let dir = tempfile::tempdir().unwrap();
        let existing = dir.path().join("existing.mid");
        std::fs::write(&existing, b"original").unwrap();
        let err = write_to_file_with_progress(&model, &existing, &opts, |_| {}).unwrap_err();
        assert!(matches!(err, MidiError::TooManyTracks { .. }));
        assert_eq!(std::fs::read(&existing).unwrap(), b"original");

        let missing = dir.path().join("missing.mid");
        let err = write_to_file(&model, &missing, &opts).unwrap_err();
        assert!(matches!(err, MidiError::TooManyTracks { .. }));
        assert!(!missing.exists());
    }

    #[test]
    fn volume_plan_boundaries_and_part_names() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("作品.mid");
        let opts = opts_keep_empty();

        let p = plan_midi_volumes(&model_with_repeated_empty_midi(65_534), &opts, &base);
        assert_eq!(p.content_tracks, 65_534);
        assert_eq!(p.total_mtrks, 65_535);
        assert!(!p.needs_split);
        assert_eq!(p.volumes.len(), 1);
        assert_eq!(p.volumes[0].path, base);
        assert_eq!(p.volumes[0].content_track_start, 0);
        assert_eq!(p.volumes[0].content_track_end, 65_534);

        let p = plan_midi_volumes(&model_with_repeated_empty_midi(65_535), &opts, &base);
        assert_eq!(p.content_tracks, 65_535);
        assert!(p.needs_split);
        assert_eq!(p.volumes.len(), 2);
        assert_eq!(p.volumes[0].path, dir.path().join("作品.part001.mid"));
        assert_eq!(p.volumes[1].path, dir.path().join("作品.part002.mid"));
        assert_eq!(p.volumes[0].content_tracks, 65_534);
        assert_eq!(p.volumes[1].content_tracks, 1);
        assert_eq!(p.volumes[0].content_track_start, 0);
        assert_eq!(p.volumes[0].content_track_end, 65_534);
        assert_eq!(p.volumes[1].content_track_start, 65_534);
        assert_eq!(p.volumes[1].content_track_end, 65_535);

        let p = plan_midi_volumes(&model_with_repeated_empty_midi(65_536), &opts, &base);
        assert_eq!(p.volumes[0].content_tracks, 65_534);
        assert_eq!(p.volumes[1].content_tracks, 2);
        assert!(!base.exists());
    }

    #[test]
    fn volume_plan_reports_conflicts_and_writer_requires_overwrite() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("作品.mid");
        let opts = opts_keep_empty();
        let model = model_with_repeated_empty_midi(2);
        std::fs::write(&base, b"existing").unwrap();
        let plan = plan_midi_volumes(&model, &opts, &base);
        assert_eq!(plan.conflicts, vec![base.clone()]);
        assert!(matches!(
            write_midi_volumes_with_progress(&model, &opts, &base, false, |_| {}),
            Err(MidiError::OutputExists { .. })
        ));
        assert_eq!(std::fs::read(&base).unwrap(), b"existing");
        let plan = write_midi_volumes_with_progress(&model, &opts, &base, true, |_| {}).unwrap();
        assert_eq!(plan.volumes.len(), 1);
        let bytes = std::fs::read(&base).unwrap();
        assert_eq!(header_ntrks(&bytes), 3);
        // 临时文件不残留。
        for entry in std::fs::read_dir(dir.path()).unwrap() {
            let name = entry.unwrap().file_name().to_string_lossy().into_owned();
            assert!(!name.ends_with(".tmp"), "残留临时文件 {name}");
        }
    }

    #[test]
    fn volume_writer_splits_65535_content_tracks_with_same_conductor_header() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("作品.mid");
        let opts = opts_keep_empty();
        let model = model_with_repeated_empty_midi(65_535);
        let plan = write_midi_volumes_with_progress(&model, &opts, &base, false, |_| {}).unwrap();
        assert_eq!(plan.volumes.len(), 2);
        assert!(!base.exists());
        let part1 = std::fs::read(&plan.volumes[0].path).unwrap();
        let part2 = std::fs::read(&plan.volumes[1].path).unwrap();
        assert_eq!(header_ntrks(&part1), u16::MAX);
        assert_eq!(header_ntrks(&part2), 2);
        assert_eq!(midly::Smf::parse(&part1).unwrap().tracks.len(), 65_535);
        assert_eq!(midly::Smf::parse(&part2).unwrap().tracks.len(), 2);
        // 两卷从同一时间基准写出：文件头 PPQ 相同。
        assert_eq!(&part1[12..14], &part2[12..14]);
        for entry in std::fs::read_dir(dir.path()).unwrap() {
            let name = entry.unwrap().file_name().to_string_lossy().into_owned();
            assert!(!name.ends_with(".tmp"), "残留临时文件 {name}");
        }
    }
}
