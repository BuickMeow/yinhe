//! Write a `yinhe_core::YinModel` as Standard MIDI File bytes.
//!
//! Produces a Type-1 SMF: track 0 is the conductor (tempo + time-sig),
//! tracks 1..N+1 are the YinModel tracks. Each YinModel track flattens
//! `notes / automation_lanes / program_change` into one event stream
//! sorted by tick. RPN/NRPN lanes expand to their CC selector sequences.

use std::collections::{HashMap, HashSet};
use std::io::{BufWriter, Cursor, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use midly::num::{u4, u7, u24};
use midly::{MetaMessage, MidiMessage, PitchBend, TrackEventKind};
use rayon::prelude::*;

use yinhe_core::SysexEvent;
use yinhe_core::tick_order::{OrderAux, resolve_tick_order, tick_order_at};
use yinhe_core::{TrackData, YinModel};
use yinhe_types::NoteSource;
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
            strip_empty_tracks: false,
            dedup_overlaps: false,
            midi_only_automation: false,
        }
    }
}

/// 导出控制信号：取消与暂停。未设置时行为与旧接口完全一致。
#[derive(Clone, Copy, Default)]
pub struct MidiExportControl<'a> {
    pub cancel: Option<&'a AtomicBool>,
    pub pause: Option<&'a AtomicBool>,
}

fn check_control(control: MidiExportControl<'_>) -> Result<(), MidiError> {
    if let Some(pause) = control.pause {
        while pause.load(Ordering::Relaxed) {
            if control
                .cancel
                .is_some_and(|cancel| cancel.load(Ordering::Relaxed))
            {
                return Err(MidiError::Cancelled);
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
    if control
        .cancel
        .is_some_and(|cancel| cancel.load(Ordering::Relaxed))
    {
        return Err(MidiError::Cancelled);
    }
    Ok(())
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

/// 导出事件：普通事件直接借用模型；文本 meta 保留原文引用，
/// 写到 `EventBuf` 时才按导出编码转码，不泄漏内存。
#[derive(Clone)]
enum ExportEvent<'a> {
    Kind(TrackEventKind<'a>),
    TextMeta { type_byte: u8, text: &'a str },
}

impl ExportEvent<'_> {
    fn push_to(&self, buf: &mut EventBuf, tick: u32, encoding: MidiImportEncoding) {
        match self {
            Self::Kind(kind) => buf.push(tick, kind),
            Self::TextMeta { type_byte, text } => {
                buf.push_text_meta(tick, *type_byte, text, encoding)
            }
        }
    }
}

/// 轨道辅助事件 + 可选稀疏排序身份（仅 lane/PC 控制事件有）。
struct AuxEntry<'a> {
    tick: u32,
    event: ExportEvent<'a>,
    order: Option<OrderAux>,
}

fn push_aux_kind<'a>(
    events: &mut Vec<AuxEntry<'a>>,
    tick: u32,
    kind: TrackEventKind<'a>,
    order: Option<OrderAux>,
) {
    events.push(AuxEntry {
        tick,
        event: ExportEvent::Kind(kind),
        order,
    });
}

fn push_kind<'a>(events: &mut Vec<(u32, ExportEvent<'a>)>, tick: u32, kind: TrackEventKind<'a>) {
    events.push((tick, ExportEvent::Kind(kind)));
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
pub fn write_to_file_with_progress(
    model: &YinModel,
    path: impl AsRef<std::path::Path>,
    opts: &MidiExportOptions,
    progress: impl FnMut(MidiExportProgress),
) -> Result<(), MidiError> {
    write_to_file_with_progress_and_control(
        model,
        path,
        opts,
        MidiExportControl::default(),
        progress,
    )
}

/// 带取消/暂停控制信号的流式导出到文件。
pub fn write_to_file_with_progress_and_control(
    model: &YinModel,
    path: impl AsRef<std::path::Path>,
    opts: &MidiExportOptions,
    control: MidiExportControl<'_>,
    mut progress: impl FnMut(MidiExportProgress),
) -> Result<(), MidiError> {
    let path = path.as_ref();
    // 先完成索引、过滤和轨数校验，再创建临时文件：超限或预检失败时不得
    // 覆盖已有成品，也不得留下空文件。
    let prepared = prepare_export(model, opts, control, &mut progress)?;
    let tmp_path = temp_output_path(path)?;
    let result = (|| -> Result<(), MidiError> {
        let file = std::fs::File::create(&tmp_path)?;
        let mut out = BufWriter::new(file);
        write_prepared(model, prepared, opts, &mut out, control, &mut progress)?;
        out.flush()?;
        drop(out);
        // 写完整后再替换目标；导出中途失败由下方清理临时文件。
        yinhe_core::io_util::replace_file(&tmp_path, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp_path);
    }
    result
}

static NEXT_EXPORT_TMP: AtomicU64 = AtomicU64::new(0);

fn temp_output_path(path: &Path) -> Result<PathBuf, MidiError> {
    let name = path.file_name().ok_or_else(|| {
        MidiError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "导出路径缺少文件名",
        ))
    })?;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    Ok(parent.join(format!(
        ".{}.{}.{}.tmp",
        name.to_string_lossy(),
        std::process::id(),
        NEXT_EXPORT_TMP.fetch_add(1, Ordering::Relaxed)
    )))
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
    progress: impl FnMut(MidiExportProgress),
) -> Result<(), MidiError> {
    write_to_writer_with_progress_and_control(
        model,
        opts,
        out,
        MidiExportControl::default(),
        progress,
    )
}

/// 带取消/暂停控制信号的流式导出到任意 writer。
pub fn write_to_writer_with_progress_and_control<W: Write>(
    model: &YinModel,
    opts: &MidiExportOptions,
    out: &mut W,
    control: MidiExportControl<'_>,
    mut progress: impl FnMut(MidiExportProgress),
) -> Result<(), MidiError> {
    let prepared = prepare_export(model, opts, control, &mut progress)?;
    write_prepared(model, prepared, opts, out, control, &mut progress)
}

/// Type 1 导出固定写出的独立指挥轨数。
const CONDUCTOR_TRACK_COUNT: usize = 1;
/// SMF 文件头 `ntrks` 为 u16，最多只能写 65,535 条 MTrk。
const MAX_MTRK_COUNT: usize = u16::MAX as usize;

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
fn track_is_exported(
    track: &TrackData,
    has_notes: bool,
    has_sysex: bool,
    opts: &MidiExportOptions,
) -> bool {
    if matches!(
        track.kind,
        yinhe_core::TrackKind::Folder
            | yinhe_core::TrackKind::Audio
            | yinhe_core::TrackKind::Master
    ) {
        return false;
    }
    !opts.strip_empty_tracks
        || has_sysex
        || has_notes
        || !track.automation_lanes.is_empty()
        || !track.program_change.is_empty()
        || !track.lyrics.is_empty()
}

fn exported_tracks(
    model: &YinModel,
    per_track_notes: &[Vec<NoteRef>],
    sysex_by_track: &[Vec<SysexEvent>],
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
            let has_sysex = sysex_by_track.get(i).is_some_and(|v| !v.is_empty());
            track_is_exported(t, has_notes, has_sysex, opts)
        })
        .collect()
}

/// 写文件头前完成的导出准备：音符索引、去重、轨道过滤与轨数校验。
struct PreparedExport {
    per_track_notes: Vec<Vec<NoteRef>>,
    /// 仅含稀疏秩序记录引用到的音符 id → NoteRef（普通轨道为空，不增加逐音符内存）。
    special_notes: Vec<HashMap<u32, NoteRef>>,
    sysex_by_track: Vec<Vec<SysexEvent>>,
    included: Vec<bool>,
    /// 源轨 0 是带通道/SysEx 的内容轨时，把全局指挥事件并入该轨以保留源布局。
    embedded_conductor: Option<usize>,
    ntrks: u16,
    notes_total: u64,
    total_tracks: usize,
}

fn prepare_export(
    model: &YinModel,
    opts: &MidiExportOptions,
    control: MidiExportControl<'_>,
    progress: &mut impl FnMut(MidiExportProgress),
) -> Result<PreparedExport, MidiError> {
    check_control(control)?;
    let total_tracks = model.tracks.len();
    let (mut per_track_notes, special_notes) =
        build_note_index(model, total_tracks, control, &mut *progress)?;
    // 索引阶段用 `model.note_count` 作总数为上界；收集完再以实际入轨数校正
    // （极少见：音符的 track 越界会被丢弃）。取两者较大值，保证进度不回退。
    let actual_notes: u64 = per_track_notes.iter().map(|v| v.len() as u64).sum();
    let notes_total = model.view_note_count().max(actual_notes);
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
            check_control(control)?;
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

    let mut sysex_by_track: Vec<Vec<SysexEvent>> = vec![Vec::new(); total_tracks];
    for sx in &model.sysex_events {
        if let Some(slot) =
            sysex_by_track.get_mut(usize::from(sx.track).min(total_tracks.saturating_sub(1)))
        {
            slot.push(sx.clone());
        }
    }
    let included = exported_tracks(model, &per_track_notes, &sysex_by_track, opts);
    let master_has_source0 = model
        .tracks
        .iter()
        .any(|t| t.kind == yinhe_core::TrackKind::Master && t.source_index == Some(0));
    let embedded_conductor = if master_has_source0 {
        None
    } else {
        model
            .tracks
            .iter()
            .enumerate()
            .find(|(i, t)| {
                t.kind != yinhe_core::TrackKind::Master
                    && t.source_index == Some(0)
                    && included.get(*i).copied().unwrap_or(false)
            })
            .map(|(i, _)| i)
    };
    let content_count = count_exported_tracks(&included);
    let ntrks = checked_ntrks(if embedded_conductor.is_some() {
        content_count.saturating_sub(1)
    } else {
        content_count
    })?;
    Ok(PreparedExport {
        per_track_notes,
        special_notes,
        sysex_by_track,
        included,
        embedded_conductor,
        ntrks,
        notes_total,
        total_tracks,
    })
}

/// 估算单轨导出期间除 `per_track_notes` 外的额外占用：NoteOff 顺序表、
/// EventBuf 输出缓冲、以及自动化/歌词/Program Change 展开后的事件与文本。
/// 这是并行批次预算用的保守估算，不是严格的 OS 内存上限。
fn estimate_track_export_bytes(track: &yinhe_core::TrackData, notes: usize) -> usize {
    let automation_events: usize = track
        .automation_lanes
        .iter()
        .map(|lane| lane.events.len())
        .sum();
    let lyric_bytes: usize = track.lyrics.iter().map(|e| e.text.len()).sum();
    let aux_sources = automation_events
        .saturating_add(track.lyrics.len())
        .saturating_add(track.program_change.len().saturating_mul(4))
        .saturating_add(4);
    notes
        .saturating_mul(10)
        .saturating_add(aux_sources.saturating_mul(64))
        .saturating_add(lyric_bytes)
        .saturating_add(4096)
}

fn write_prepared<W: Write>(
    model: &YinModel,
    prepared: PreparedExport,
    opts: &MidiExportOptions,
    out: &mut W,
    control: MidiExportControl<'_>,
    progress: &mut impl FnMut(MidiExportProgress),
) -> Result<(), MidiError> {
    let PreparedExport {
        mut per_track_notes,
        special_notes,
        sysex_by_track,
        included,
        embedded_conductor,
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

    let conductor_events = build_conductor_events(model);
    let master_idx = model
        .tracks
        .iter()
        .position(|t| t.kind == yinhe_core::TrackKind::Master);
    let master_source0 = master_idx.filter(|&i| model.tracks[i].source_index == Some(0));
    if embedded_conductor.is_none() {
        let mut conductor = EventBuf::new();
        if !model.meta.name.is_empty() {
            conductor.push_text_meta(0, 0x03, &model.meta.name, opts.encoding);
        }
        if let Some(mi) = master_source0 {
            let mt = &model.tracks[mi];
            if mt.port != 0 {
                conductor.push(
                    0,
                    &TrackEventKind::Meta(MetaMessage::MidiPort(u7::new(mt.port & 0x7F))),
                );
            }
            if let Some(payload) = color_payloads.get(mi).and_then(|p| p.as_deref()) {
                conductor.push(
                    0,
                    &TrackEventKind::Meta(MetaMessage::Unknown(0x0A, payload)),
                );
            }
            if let Some(ch) = mt.channel_prefix {
                conductor.push(
                    0,
                    &TrackEventKind::Meta(MetaMessage::MidiChannel(u4::new(ch & 0x0F))),
                );
            }
        }
        for (tick, event) in &conductor_events {
            event.push_to(&mut conductor, *tick, opts.encoding);
        }
        let end_tick = master_source0
            .and_then(|mi| model.tracks[mi].source_end_tick)
            .unwrap_or(0);
        write_chunk(out, conductor.finish_at(end_tick), control)?;
    }

    let export_channels = crate::export_channel::export_channel_map(model);
    let mut written = 0u64;
    // 多轨编码可以并行，但必须限制同时持有的编码结果，避免大工程导出峰值失控。
    // 预算按编码后字节估算，单轨超预算时独自成批并走串行路径（保留逐音符进度）。
    let mut batches: Vec<Vec<usize>> = Vec::new();
    let mut batch = Vec::new();
    let mut batch_est = 0usize;
    for (i, notes) in per_track_notes.iter().enumerate() {
        if !included[i] {
            continue;
        }
        let est = estimate_track_export_bytes(&model.tracks[i], notes.len());
        if !batch.is_empty() && batch_est.saturating_add(est) > PARALLEL_ENCODE_BUDGET_BYTES {
            batches.push(std::mem::take(&mut batch));
            batch_est = 0;
        }
        batch.push(i);
        batch_est = batch_est.saturating_add(est);
        if batch_est > PARALLEL_ENCODE_BUDGET_BYTES {
            batches.push(std::mem::take(&mut batch));
            batch_est = 0;
        }
    }
    if !batch.is_empty() {
        batches.push(batch);
    }
    // 进入写出阶段先报一次，并行编码/排序期间 UI 与阶段归因都能落在 Writing。
    progress(MidiExportProgress {
        stage: MidiExportStage::Writing,
        notes_done: written,
        notes_total,
        track_index: 0,
        total_tracks,
    });

    for batch in batches {
        check_control(control)?;
        if batch.len() == 1 || rayon::current_num_threads() <= 1 {
            for i in batch {
                let mut notes = std::mem::take(&mut per_track_notes[i]);
                let extra: &[(u32, ExportEvent<'_>)] = if embedded_conductor == Some(i) {
                    &conductor_events
                } else {
                    &[]
                };
                write_note_track(
                    out,
                    &model.tracks[i],
                    &mut notes,
                    &special_notes[i],
                    color_payloads[i].as_deref(),
                    &sysex_by_track[i],
                    extra,
                    opts,
                    &mut written,
                    notes_total,
                    i,
                    total_tracks,
                    export_channels[i].0,
                    export_channels[i].1,
                    control,
                    &mut *progress,
                )?;
            }
            continue;
        }

        struct EncodeJob<'a> {
            track_index: usize,
            track: &'a TrackData,
            notes: Vec<NoteRef>,
            special: &'a HashMap<u32, NoteRef>,
            color_payload: Option<&'a [u8]>,
            sysex: &'a [SysexEvent],
            extra: Vec<(u32, ExportEvent<'a>)>,
            port: u8,
            channel: u8,
        }
        let jobs: Vec<EncodeJob<'_>> = batch
            .into_iter()
            .map(|i| EncodeJob {
                track_index: i,
                track: &model.tracks[i],
                notes: std::mem::take(&mut per_track_notes[i]),
                special: &special_notes[i],
                color_payload: color_payloads[i].as_deref(),
                sysex: &sysex_by_track[i],
                extra: if embedded_conductor == Some(i) {
                    conductor_events.clone()
                } else {
                    Vec::new()
                },
                port: export_channels[i].0,
                channel: export_channels[i].1,
            })
            .collect();
        type EncodedTrack = (usize, u64, Vec<u8>, Vec<u64>);
        let encoded: Result<Vec<EncodedTrack>, MidiError> = jobs
            .into_par_iter()
            .map(|job| -> Result<_, MidiError> {
                let notes_len = job.notes.len() as u64;
                let mut notes = job.notes;
                let mut local_progress = Vec::new();
                let bytes = encode_note_track(
                    job.track,
                    &mut notes,
                    job.special,
                    job.color_payload,
                    job.sysex,
                    &job.extra,
                    opts,
                    job.port,
                    job.channel,
                    control,
                    &mut |done| local_progress.push(done),
                )?;
                Ok((job.track_index, notes_len, bytes, local_progress))
            })
            .collect();
        for (i, notes_len, bytes, local_progress) in encoded? {
            check_control(control)?;
            let base = written;
            for done in local_progress {
                progress(MidiExportProgress {
                    stage: MidiExportStage::Writing,
                    notes_done: base + done.min(notes_len),
                    notes_total,
                    track_index: i,
                    total_tracks,
                });
            }
            write_chunk(out, bytes, control)?;
            written = written.saturating_add(notes_len);
            progress(MidiExportProgress {
                stage: MidiExportStage::Writing,
                notes_done: written,
                notes_total,
                track_index: i,
                total_tracks,
            });
        }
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
type NoteIndexMaps = (Vec<Vec<NoteRef>>, Vec<HashMap<u32, NoteRef>>);

fn build_note_index(
    model: &YinModel,
    total_tracks: usize,
    control: MidiExportControl<'_>,
    progress: &mut impl FnMut(MidiExportProgress),
) -> Result<NoteIndexMaps, MidiError> {
    check_control(control)?;
    let notes_total = model.view_note_count();
    let needed_ids: Vec<HashSet<u32>> = model
        .tracks
        .iter()
        .map(|t| {
            t.tick_orders
                .iter()
                .flat_map(|o| o.notes.iter().copied())
                .filter(|&id| id != 0)
                .collect()
        })
        .collect();
    let mut special_notes: Vec<HashMap<u32, NoteRef>> = (0..total_tracks)
        .map(|i| {
            let cap = needed_ids.get(i).map_or(0, HashSet::len);
            HashMap::with_capacity(cap)
        })
        .collect();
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
    for key in 0..yinhe_types::KEY_COUNT {
        for n in model.key_notes_all(key as u8) {
            scanned += 1;
            if let Some(notes) = per_track.get_mut(n.track as usize) {
                let note = NoteRef {
                    key: key as u8,
                    velocity: n.velocity,
                    start_tick: n.start_tick,
                    end_tick: n.end_tick,
                };
                notes.push(note);
                if needed_ids
                    .get(n.track as usize)
                    .is_some_and(|needed| needed.contains(&n.id))
                    && let Some(slot) = special_notes.get_mut(n.track as usize)
                {
                    slot.insert(n.id, note);
                }
            }
            if scanned >= next_report {
                next_report = scanned + PROGRESS_NOTE_INTERVAL;
                check_control(control)?;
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
    Ok((per_track, special_notes))
}

/// `dedup_overlaps`：使用共享 OR 算法（同轨同键、移除被完全覆盖的音符）
/// 清理导出副本；不改工程。与编辑内核共用 `yinhe_core::run_overlap_remover`，
/// 不再维护独立的整音丢弃实现。
fn dedup_note_index(notes: &mut Vec<NoteRef>, mut on_scan: impl FnMut(u64)) {
    if notes.len() <= 1 {
        on_scan(notes.len() as u64);
        return;
    }
    // 按 (key, start, end) 排序，保证每个 key 段内按 start 有序。
    notes.sort_unstable_by_key(|n| (n.key, n.start_tick, n.end_tick));
    let scanned = notes.len() as u64;
    let opts = yinhe_core::OrOptions {
        grouping: yinhe_core::OrGrouping::SameTrack,
        mode: yinhe_core::OrMode::RemoveCovered,
        priority: yinhe_core::OrPriority::OriginalOrder,
    };
    let mut write = 0usize;
    let mut start = 0usize;
    let mut out_seg: Vec<NoteRef> = Vec::new();
    while start < notes.len() {
        let key = notes[start].key;
        let mut end = start + 1;
        while end < notes.len() && notes[end].key == key {
            end += 1;
        }
        out_seg.clear();
        {
            let seg = &notes[start..end];
            let mut sink = |cmd: yinhe_core::OrCommand| match cmd {
                yinhe_core::OrCommand::Keep { handle } => {
                    if let Some(n) = seg.get(handle as usize) {
                        out_seg.push(*n);
                    }
                }
                yinhe_core::OrCommand::Remove { .. } => {}
                // RemoveCovered 模式只产生 Keep / Remove。
                yinhe_core::OrCommand::Modify { .. } | yinhe_core::OrCommand::AddSegment { .. } => {
                }
            };
            yinhe_core::run_overlap_remover(
                seg.iter().enumerate().map(|(i, n)| yinhe_core::OrInput {
                    handle: i as u32,
                    track: 0,
                    port: 0,
                    channel: 0,
                    start_tick: n.start_tick,
                    end_tick: n.end_tick,
                    velocity: n.velocity,
                }),
                opts,
                &mut sink,
            );
        }
        for n in &out_seg {
            notes[write] = *n;
            write += 1;
        }
        start = end;
        on_scan(end as u64);
    }
    notes.truncate(write);
    on_scan(scanned);
}

/// 逐轨流式写一条音符轨：音符与非音符事件按 tick 归并，边归并边编码。
///
/// 内存：本轨紧凑索引（12B/音符）+ NoteOff 顺序表（4B/音符）。旧实现另建
/// 两份 `(tick, index)`（各 8B/音符）并在同 tick 收 `same_tick` 向量；
/// 黑乐谱单个 tick 叠几百万音符时会多出几十 MB。
const PARALLEL_ENCODE_BUDGET_BYTES: usize = 32 << 20;

#[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
fn write_note_track<W: Write>(
    out: &mut W,
    track: &TrackData,
    notes: &mut [NoteRef],
    special_notes: &HashMap<u32, NoteRef>,
    color_payload: Option<&[u8]>,
    sysex: &[SysexEvent],
    extra: &[(u32, ExportEvent<'_>)],
    opts: &MidiExportOptions,
    written: &mut u64,
    notes_total: u64,
    track_index: usize,
    total_tracks: usize,
    port: u8,
    channel: u8,
    control: MidiExportControl<'_>,
    progress: &mut impl FnMut(MidiExportProgress),
) -> Result<(), MidiError> {
    let base = *written;
    progress(MidiExportProgress {
        stage: MidiExportStage::Writing,
        notes_done: base,
        notes_total,
        track_index,
        total_tracks,
    });
    let bytes = encode_note_track(
        track,
        notes,
        special_notes,
        color_payload,
        sysex,
        extra,
        opts,
        port,
        channel,
        control,
        &mut |local_written| {
            progress(MidiExportProgress {
                stage: MidiExportStage::Writing,
                notes_done: base + local_written,
                notes_total,
                track_index,
                total_tracks,
            });
        },
    )?;
    *written = base + notes.len() as u64;
    write_chunk(out, bytes, control)?;
    progress(MidiExportProgress {
        stage: MidiExportStage::Writing,
        notes_done: *written,
        notes_total,
        track_index,
        total_tracks,
    });
    Ok(())
}

/// 把一条轨编码为 MTrk 负载字节。调用方负责写出 `MTrk` 块头与进度收尾。
#[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
fn encode_note_track<'a>(
    track: &'a TrackData,
    notes: &mut [NoteRef],
    special_notes: &HashMap<u32, NoteRef>,
    color_payload: Option<&'a [u8]>,
    sysex: &'a [SysexEvent],
    extra: &[(u32, ExportEvent<'a>)],
    opts: &MidiExportOptions,
    port: u8,
    channel: u8,
    control: MidiExportControl<'_>,
    on_progress: &mut impl FnMut(u64),
) -> Result<Vec<u8>, MidiError> {
    check_control(control)?;
    let ch = u4::new(channel & 0x0F);
    let mut aux = build_aux_events(track, color_payload, sysex, opts, port, channel);
    if !extra.is_empty() {
        let mut merged: Vec<AuxEntry<'a>> = extra
            .iter()
            .map(|(tick, event)| AuxEntry {
                tick: *tick,
                event: event.clone(),
                order: None,
            })
            .collect();
        merged.append(&mut aux);
        merged.sort_by_key(|e| e.tick);
        aux = merged;
    }

    // NoteOn 按 start_tick 排序；同 start 时结束晚的在前，保证导出再导入时
    // LIFO 音符配对仍能恢复原音长/力度（同 tick 嵌套音符语义）。
    notes.par_sort_unstable_by_key(|n| (n.start_tick, std::cmp::Reverse(n.end_tick)));
    // 有稀疏秩序记录的 tick：音符按 key 升序排列，与播放端逐 key 派发口径一致，
    // 便于按 notes_before 在音符流中插入辅助事件。
    if !track.tick_orders.is_empty() {
        for order in &track.tick_orders {
            let lo = notes.partition_point(|n| n.start_tick < order.tick);
            let hi = notes.partition_point(|n| n.start_tick <= order.tick);
            if hi > lo + 1 {
                notes[lo..hi]
                    .sort_unstable_by_key(|n| (n.key, std::cmp::Reverse(n.end_tick), n.velocity));
            }
        }
    }
    check_control(control)?;
    let mut off_order: Vec<u32> = (0..notes.len() as u32).collect();
    off_order.par_sort_unstable_by_key(|&i| (notes[i as usize].end_tick, i));
    check_control(control)?;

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
        buf.push_text_meta(0, 0x03, &track.name, opts.encoding);
    }

    let mut on_pos = 0usize;
    let mut off_pos = 0usize;
    let mut aux_pos = 0usize;
    let mut local_written = 0u64;
    let mut last_report = 0u64;

    loop {
        check_control(control)?;
        let mut tick = u32::MAX;
        if let Some(n) = notes.get(on_pos) {
            tick = tick.min(n.start_tick);
        }
        if let Some(&i) = off_order.get(off_pos) {
            tick = tick.min(notes[i as usize].end_tick);
        }
        if let Some(e) = aux.get(aux_pos) {
            tick = tick.min(e.tick);
        }
        if tick == u32::MAX {
            break;
        }

        // 有稀疏秩序记录的 tick：按记录顺序交错辅助事件与音符。
        if let Some(order) = tick_order_at(&track.tick_orders, tick) {
            let aux_end = {
                let mut end = aux_pos;
                while aux.get(end).is_some_and(|e| e.tick == tick) {
                    end += 1;
                }
                end
            };
            let mut groups: HashMap<OrderAux, Vec<ExportEvent>> = HashMap::new();
            let wanted: HashSet<OrderAux> = order.aux.iter().map(|a| a.event).collect();
            let mut static_events: Vec<ExportEvent> = Vec::new();
            let mut extras: Vec<ExportEvent> = Vec::new();
            for entry in &mut aux[aux_pos..aux_end] {
                let ev = std::mem::replace(
                    &mut entry.event,
                    ExportEvent::Kind(TrackEventKind::Meta(MetaMessage::EndOfTrack)),
                );
                match entry.order {
                    None => static_events.push(ev),
                    Some(tok) if wanted.contains(&tok) => {
                        groups.entry(tok).or_default().push(ev);
                    }
                    Some(_) => extras.push(ev),
                }
            }
            aux_pos = aux_end;
            // 非控制事件（SysEx/meta/歌词）与未记录控制保持先写；随后按记录顺序。
            for ev in static_events.iter().chain(extras.iter()) {
                ev.push_to(&mut buf, tick, opts.encoding);
            }
            let tick_on_start = on_pos;
            let mut tick_on_end = on_pos;
            while tick_on_end < notes.len() && notes[tick_on_end].start_tick == tick {
                tick_on_end += 1;
            }
            let slice = &notes[tick_on_start..tick_on_end];
            let total_notes = slice.len() as u32;
            // 解析稀疏记录里的音符身份：按 note id 找回当前仍存在的音符，
            // 被删除的槽位保留原位（后面的控制不会前移到更早的音符）。
            let mut present_flags = vec![false; order.notes.len()];
            let mut id_to_local: HashMap<u32, usize> = HashMap::new();
            let mut consumed = vec![false; slice.len()];
            if !order.notes.is_empty() {
                let mut by_attr: HashMap<(u8, u8, u32), Vec<usize>> = HashMap::new();
                for (i, n) in slice.iter().enumerate() {
                    by_attr
                        .entry((n.key, n.velocity, n.end_tick))
                        .or_default()
                        .push(i);
                }
                for (slot, &id) in order.notes.iter().enumerate() {
                    if id == 0 {
                        continue;
                    }
                    let Some(r) = special_notes.get(&id) else {
                        continue;
                    };
                    if r.start_tick != tick {
                        continue;
                    }
                    if let Some(list) = by_attr.get_mut(&(r.key, r.velocity, r.end_tick))
                        && let Some(pos) = list.iter().position(|&i| !consumed[i])
                    {
                        let local_idx = list.swap_remove(pos);
                        consumed[local_idx] = true;
                        present_flags[slot] = true;
                        id_to_local.insert(id, local_idx);
                    }
                }
            }
            let layout = resolve_tick_order(order, &present_flags, slice.len());
            let note_order: Vec<usize> = if let Some(ids) = &layout.ordered_note_ids {
                let mut order_idx: Vec<usize> = ids
                    .iter()
                    .filter_map(|id| id_to_local.get(id).copied())
                    .collect();
                for (i, used) in consumed.iter().enumerate() {
                    if !used {
                        order_idx.push(i);
                    }
                }
                order_idx
            } else {
                (0..slice.len()).collect()
            };
            let mut emitted = 0usize;
            for (item, target) in order.aux.iter().zip(layout.aux_notes_before.iter()) {
                let target = (*target).min(note_order.len());
                while emitted < target {
                    let n = slice[note_order[emitted]];
                    emitted += 1;
                    local_written += 1;
                    buf.push_note_on(tick, ch, n.key, n.velocity);
                    if local_written & 0xFFF == 0 {
                        check_control(control)?;
                    }
                    if local_written - last_report >= PROGRESS_NOTE_INTERVAL {
                        last_report = local_written;
                        on_progress(local_written);
                    }
                }
                if let Some(evs) = groups.remove(&item.event) {
                    for ev in evs {
                        ev.push_to(&mut buf, tick, opts.encoding);
                    }
                }
            }
            while emitted < note_order.len() {
                let n = slice[note_order[emitted]];
                emitted += 1;
                local_written += 1;
                buf.push_note_on(tick, ch, n.key, n.velocity);
                if local_written & 0xFFF == 0 {
                    check_control(control)?;
                }
                if local_written - last_report >= PROGRESS_NOTE_INTERVAL {
                    last_report = local_written;
                    on_progress(local_written);
                }
            }
            let _ = total_notes;
            on_pos = tick_on_end;
            // 同 tick NoteOff 仍在本 tick 音符之后写出（SMF 同 tick 顺序不影响音高，
            // 原模型同 tick NoteOn/Off 的既有约束保持）。
            while let Some(&i) = off_order.get(off_pos) {
                let n = notes[i as usize];
                if n.end_tick != tick {
                    break;
                }
                off_pos += 1;
                buf.push_note_on(tick, ch, n.key, 0);
            }
            continue;
        }

        // 同 tick 的非音符事件（MidiPort/TrackName 之外的控制事件、Program Change、
        // CC/弯音等）必须先于音符写入：否则 tick 0 的 NoteOn 会落在 MidiPort meta
        // 之前，解析端按旧端口配对而丢失音符；Program Change/CC 也应在同刻起音前生效。
        while aux.get(aux_pos).map(|e| e.tick) == Some(tick) {
            aux[aux_pos].event.push_to(&mut buf, tick, opts.encoding);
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
                buf.push_note_on(tick, ch, n.key, 0);
            } else {
                on_pos += 1;
                local_written += 1;
                buf.push_note_on(tick, ch, n.key, n.velocity);
                // 同 tick 叠几百万音符的黑乐谱：不能等整批写完才更新进度。
                if local_written & 0xFFF == 0 {
                    check_control(control)?;
                }
                if local_written - last_report >= PROGRESS_NOTE_INTERVAL {
                    last_report = local_written;
                    on_progress(local_written);
                }
            }
        }

        if local_written - last_report >= PROGRESS_NOTE_INTERVAL {
            last_report = local_written;
            on_progress(local_written);
        }
    }

    check_control(control)?;
    Ok(buf.finish_at(track.source_end_tick.unwrap_or(0)))
}

fn build_conductor_events(model: &YinModel) -> Vec<(u32, ExportEvent<'_>)> {
    let mut events: Vec<(u32, ExportEvent<'_>)> = Vec::new();

    for ev in &model.conductor.tempo.events {
        // 0 BPM 是“跳转”标记；MIDI 无法表示 BPM 0，写成 24-bit 最大 MPQ
        //（= 最低可行 BPM，约 3.576）。保留事件和原始时间轴，不展平。
        let mpq = if ev.value > 0.0 {
            (60_000_000.0 / ev.value as f64).round() as u32
        } else {
            0x00FF_FFFF
        };
        push_kind(
            &mut events,
            ev.tick,
            TrackEventKind::Meta(MetaMessage::Tempo(u24::new(mpq))),
        );
    }
    for ev in &model.conductor.time_sig {
        push_kind(
            &mut events,
            ev.tick,
            TrackEventKind::Meta(MetaMessage::TimeSignature(
                ev.numerator,
                ev.denominator,
                24,
                8,
            )),
        );
    }
    for ev in &model.conductor.key_sig {
        let (sf, mi) = ev.scale.to_midi_sf_mi(ev.root);
        push_kind(
            &mut events,
            ev.tick,
            TrackEventKind::Meta(MetaMessage::KeySignature(sf, mi != 0)),
        );
    }
    for ev in &model.conductor.markers {
        events.push((
            ev.tick,
            ExportEvent::TextMeta {
                type_byte: 0x06,
                text: &ev.text,
            },
        ));
    }
    for ev in &model.conductor.lyrics {
        events.push((
            ev.tick,
            ExportEvent::TextMeta {
                type_byte: 0x05,
                text: &ev.text,
            },
        ));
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
        events.push((
            0,
            ExportEvent::TextMeta {
                type_byte: 0x02,
                text: name,
            },
        ));
    }

    events.sort_by_key(|e| e.0);
    events
}

/// 一条轨除音符外的事件（自动化 / 音色 / 端口 / 颜色 / 歌词）。
///
/// 这些事件通常远少于音符，可以直接在内存里排序；音符走
/// [`write_note_track`] 的归并流。
fn lane_order_aux(target: &AutomationTarget, ordinal: u16) -> Option<OrderAux> {
    match target {
        AutomationTarget::CC { controller } => Some(OrderAux::Cc {
            controller: *controller,
            ordinal,
        }),
        AutomationTarget::PitchBend => Some(OrderAux::PitchBend { ordinal }),
        AutomationTarget::Rpn { parameter } => Some(OrderAux::Rpn {
            parameter: *parameter,
            ordinal,
        }),
        AutomationTarget::Nrpn { parameter } => Some(OrderAux::Nrpn {
            parameter: *parameter,
            ordinal,
        }),
        _ => None,
    }
}

fn build_aux_events<'a>(
    track: &'a TrackData,
    color_payload: Option<&'a [u8]>,
    sysex: &'a [SysexEvent],
    opts: &MidiExportOptions,
    port: u8,
    channel: u8,
) -> Vec<AuxEntry<'a>> {
    let ch = u4::new(channel & 0x0F);
    let mut events: Vec<AuxEntry<'a>> = Vec::new();

    // SysEx 默认排在 PC/lane 之前；源文件有稀疏秩序记录时按记录的 SysEx token
    // 与 CC/PC/音符交错还原原始顺序。
    let mut prev_sx_tick: Option<u32> = None;
    let mut sx_ordinal = 0u16;
    for sx in sysex {
        let ordinal = if prev_sx_tick == Some(sx.tick) {
            sx_ordinal = sx_ordinal.saturating_add(1);
            sx_ordinal
        } else {
            prev_sx_tick = Some(sx.tick);
            sx_ordinal = 0;
            0
        };
        let token = OrderAux::SysEx { ordinal };
        let order = tick_order_at(&track.tick_orders, sx.tick)
            .filter(|o| o.aux.iter().any(|a| a.event == token))
            .map(|_| token);
        let kind = if sx.status == 0xF7 {
            TrackEventKind::Escape(sx.data.as_slice())
        } else {
            TrackEventKind::SysEx(sx.data.as_slice())
        };
        push_aux_kind(&mut events, sx.tick, kind, order);
    }

    // 端口/颜色/通道前缀 meta 先于同 tick 的控制与音符事件写入。
    if port != 0 {
        push_aux_kind(
            &mut events,
            0,
            TrackEventKind::Meta(MetaMessage::MidiPort(midly::num::u7::new(port & 0x7F))),
            None,
        );
    }
    if let Some(payload) = color_payload {
        push_aux_kind(
            &mut events,
            0,
            TrackEventKind::Meta(MetaMessage::Unknown(0x0A, payload)),
            None,
        );
    }
    if let Some(ch) = track.channel_prefix {
        push_aux_kind(
            &mut events,
            0,
            TrackEventKind::Meta(MetaMessage::MidiChannel(midly::num::u4::new(ch & 0x0F))),
            None,
        );
    }

    for lane in &track.automation_lanes {
        if opts.midi_only_automation && !lane.target.is_midi_native() {
            continue;
        }
        let n = lane.events.len();
        let mut prev_tick: Option<u32> = None;
        let mut tick_ordinal = 0u16;
        for (idx, ev) in lane.events.iter().enumerate() {
            let ordinal = if prev_tick == Some(ev.tick) {
                tick_ordinal = tick_ordinal.saturating_add(1);
                tick_ordinal
            } else {
                prev_tick = Some(ev.tick);
                tick_ordinal = 0;
                0
            };
            let order = lane_order_aux(&lane.target, ordinal);
            push_lane_event(
                &mut events,
                lane,
                ev.tick,
                ev.value,
                ch,
                opts.rpn_full,
                order,
            );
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
                        push_lane_event(&mut events, lane, t, v, ch, opts.rpn_full, None);
                        t = t.saturating_add(density);
                    }
                }
            }
        }
    }

    let mut prev_pc_tick: Option<u32> = None;
    let mut pc_ordinal = 0u16;
    for ev in &track.program_change {
        let ordinal = if prev_pc_tick == Some(ev.tick) {
            pc_ordinal = pc_ordinal.saturating_add(1);
            pc_ordinal
        } else {
            prev_pc_tick = Some(ev.tick);
            pc_ordinal = 0;
            0
        };
        let token = Some(OrderAux::ProgramChange { ordinal });
        if ev.bank_msb != 0xFF {
            push_aux_kind(
                &mut events,
                ev.tick,
                TrackEventKind::Midi {
                    channel: ch,
                    message: MidiMessage::Controller {
                        controller: u7::new(0),
                        value: u7::new(ev.bank_msb & 0x7F),
                    },
                },
                token,
            );
        }
        if ev.bank_lsb != 0xFF {
            push_aux_kind(
                &mut events,
                ev.tick,
                TrackEventKind::Midi {
                    channel: ch,
                    message: MidiMessage::Controller {
                        controller: u7::new(32),
                        value: u7::new(ev.bank_lsb & 0x7F),
                    },
                },
                token,
            );
        }
        push_aux_kind(
            &mut events,
            ev.tick,
            TrackEventKind::Midi {
                channel: ch,
                message: MidiMessage::ProgramChange {
                    program: u7::new(ev.program & 0x7F),
                },
            },
            token,
        );
    }

    for ev in &track.lyrics {
        events.push(AuxEntry {
            tick: ev.tick,
            event: ExportEvent::TextMeta {
                type_byte: 0x05,
                text: &ev.text,
            },
            order: None,
        });
    }

    events.sort_by_key(|e| e.tick);
    events
}

/// 归一化值 → 原始整数（四舍五入并夹取到 `0..max`）。
fn normalized_to_raw(value: f32, max: f32) -> u16 {
    (value * max).round().clamp(0.0, max) as u16
}

fn push_cc<'a>(
    events: &mut Vec<AuxEntry<'a>>,
    tick: u32,
    ch: u4,
    controller: u8,
    value: u8,
    order: Option<OrderAux>,
) {
    push_aux_kind(
        events,
        tick,
        TrackEventKind::Midi {
            channel: ch,
            message: MidiMessage::Controller {
                controller: u7::new(controller),
                value: u7::new(value),
            },
        },
        order,
    );
}

/// RPN/NRPN 数据输入序列：选择参数（CC101/100 或 CC99/98）+ CC6 高 7 位
/// + 14-bit 时的 CC38 低 7 位。
#[allow(clippy::too_many_arguments)]
fn push_data_entry<'a>(
    events: &mut Vec<AuxEntry<'a>>,
    tick: u32,
    ch: u4,
    nrpn: bool,
    parameter: u16,
    value: f32,
    rpn_full: bool,
    order: Option<OrderAux>,
) {
    let (ccs, n) = yinhe_types::automation::rpn_cc_sequence(parameter, value, nrpn, rpn_full);
    for &(controller, val) in &ccs[..n] {
        push_cc(events, tick, ch, controller, val, order);
    }
}

fn push_lane_event<'a>(
    events: &mut Vec<AuxEntry<'a>>,
    lane: &AutomationLane,
    tick: u32,
    value: f32,
    ch: u4,
    rpn_full: bool,
    order: Option<OrderAux>,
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
                        order,
                    );
                }
                MidiBinding::PitchBend => {
                    push_aux_kind(
                        events,
                        tick,
                        TrackEventKind::Midi {
                            channel: ch,
                            message: MidiMessage::PitchBend {
                                bend: PitchBend(midly::num::u14::new(normalized_to_raw(
                                    value, max,
                                ))),
                            },
                        },
                        order,
                    );
                }
                MidiBinding::Rpn(parameter) => {
                    push_data_entry(events, tick, ch, false, parameter, value, rpn_full, order);
                }
            }
        }
        AutomationTarget::CC { controller } => {
            if matches!(controller, 6 | 38 | 96 | 97) {
                // 回放/导出防护：裸 CC6/38 与未知设备裸 CC96/97 前先发 RPN Null，
                // 避免沿用前一条 NRPN/RPN 选择器被接收端当作 Data Entry/步进
                // （文件原始选择器另由语义 lane / 秩序记录表达）。
                push_cc(events, tick, ch, 101, 127, order);
                push_cc(events, tick, ch, 100, 127, order);
            }
            push_cc(
                events,
                tick,
                ch,
                *controller,
                normalized_to_raw(value, 127.0) as u8,
                order,
            );
        }
        AutomationTarget::PitchBend => {
            push_aux_kind(
                events,
                tick,
                TrackEventKind::Midi {
                    channel: ch,
                    message: MidiMessage::PitchBend {
                        bend: PitchBend(midly::num::u14::new(normalized_to_raw(value, 16383.0))),
                    },
                },
                order,
            );
        }
        AutomationTarget::Rpn { parameter } => {
            push_data_entry(events, tick, ch, false, *parameter, value, rpn_full, order);
        }
        AutomationTarget::Nrpn { parameter } => {
            push_data_entry(events, tick, ch, true, *parameter, value, rpn_full, order);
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

    /// 单音符 NoteOn（velocity=0 即 NoteOff）快速路径：
    /// 跳过 midly 事件类型构造与 match，直接写 delta/running status/key/vel。
    #[inline]
    fn push_note_on(&mut self, tick: u32, channel: u4, key: u8, velocity: u8) {
        write_varlen(&mut self.buf, tick.saturating_sub(self.last_tick));
        self.last_tick = tick;
        let status = 0x90 | channel.as_int();
        if self.running_status != Some(status) {
            self.buf.push(status);
            self.running_status = Some(status);
        }
        self.buf.push(key & 0x7F);
        self.buf.push(velocity & 0x7F);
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

    /// 追加文本类 meta 事件（TrackName/Lyric/Marker/Copyright 等）：
    /// 仅在此处临时转码，不把编码结果泄漏到 `'static`。
    fn push_text_meta(
        &mut self,
        tick: u32,
        type_byte: u8,
        text: &str,
        encoding: MidiImportEncoding,
    ) {
        write_varlen(&mut self.buf, tick.saturating_sub(self.last_tick));
        self.last_tick = tick;
        self.running_status = None;
        self.buf.push(0xFF);
        if encoding == MidiImportEncoding::Utf8 {
            write_meta_message(&mut self.buf, type_byte, text.as_bytes());
        } else {
            let encoded = encode_text(encoding, text);
            write_meta_message(&mut self.buf, type_byte, &encoded);
        }
    }

    /// 追加 EndOfTrack 并取走字节缓冲；`min_end_tick` 保留源轨尾时长（不得早于最后事件）。
    fn finish_at(mut self, min_end_tick: u32) -> Vec<u8> {
        let tick = self.last_tick.max(min_end_tick);
        self.push(tick, &TrackEventKind::Meta(MetaMessage::EndOfTrack));
        self.buf
    }

    /// 追加 EndOfTrack 并取走字节缓冲（不补额外轨尾）。
    #[allow(dead_code)]
    fn finish(self) -> Vec<u8> {
        self.finish_at(0)
    }
}

/// 把一条轨的字节缓冲包成 `MTrk` chunk 写出去。
///
/// 大轨按固定块写出并在块间检查暂停/取消，避免压缩或写盘阶段无法中止。
fn write_chunk<W: Write>(
    out: &mut W,
    bytes: Vec<u8>,
    control: MidiExportControl<'_>,
) -> Result<(), MidiError> {
    const WRITE_CHUNK_BYTES: usize = 256 * 1024;
    let len = u32::try_from(bytes.len())
        .map_err(|_| MidiError::Io(std::io::Error::other("MIDI 轨道超过 4GB")))?;
    check_control(control)?;
    out.write_all(b"MTrk")?;
    out.write_all(&len.to_be_bytes())?;
    for chunk in bytes.chunks(WRITE_CHUNK_BYTES) {
        check_control(control)?;
        out.write_all(chunk)?;
    }
    Ok(())
}

/// 7-bit 变长整数（SMF delta time / 元事件长度）。
fn write_varlen(out: &mut Vec<u8>, value: u32) {
    if value < 0x80 {
        out.push(value as u8);
        return;
    }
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

fn write_meta_message(out: &mut Vec<u8>, type_byte: u8, data: &[u8]) {
    out.push(type_byte);
    write_varlen(out, data.len() as u32);
    out.extend_from_slice(data);
}

fn push_meta(out: &mut Vec<u8>, meta: &MetaMessage<'_>) {
    match meta {
        MetaMessage::TrackNumber(track_num) => match track_num {
            None => write_meta_message(out, 0x00, &[]),
            Some(n) => write_meta_message(out, 0x00, &n.to_be_bytes()),
        },
        MetaMessage::Text(data) => write_meta_message(out, 0x01, data),
        MetaMessage::Copyright(data) => write_meta_message(out, 0x02, data),
        MetaMessage::TrackName(data) => write_meta_message(out, 0x03, data),
        MetaMessage::InstrumentName(data) => write_meta_message(out, 0x04, data),
        MetaMessage::Lyric(data) => write_meta_message(out, 0x05, data),
        MetaMessage::Marker(data) => write_meta_message(out, 0x06, data),
        MetaMessage::CuePoint(data) => write_meta_message(out, 0x07, data),
        MetaMessage::ProgramName(data) => write_meta_message(out, 0x08, data),
        MetaMessage::DeviceName(data) => write_meta_message(out, 0x09, data),
        MetaMessage::MidiChannel(chan) => write_meta_message(out, 0x20, &[chan.as_int()]),
        MetaMessage::MidiPort(port) => write_meta_message(out, 0x21, &[port.as_int()]),
        MetaMessage::EndOfTrack => write_meta_message(out, 0x2F, &[]),
        MetaMessage::Tempo(micros_per_beat) => {
            write_meta_message(out, 0x51, &micros_per_beat.as_int().to_be_bytes()[1..])
        }
        // 导出器不会产生 SmpteOffset；midly 的编码函数不公开，这里留空。
        MetaMessage::SmpteOffset(_) => write_meta_message(out, 0x54, &[]),
        MetaMessage::TimeSignature(num, den, ticks_per_click, thirty_seconds) => {
            write_meta_message(out, 0x58, &[*num, *den, *ticks_per_click, *thirty_seconds])
        }
        MetaMessage::KeySignature(sharps, minor) => {
            write_meta_message(out, 0x59, &[*sharps as u8, u8::from(*minor)])
        }
        MetaMessage::SequencerSpecific(data) => write_meta_message(out, 0x7F, data),
        MetaMessage::Unknown(type_byte, data) => write_meta_message(out, *type_byte, data),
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
        MidiExportOptions::default()
    }

    fn opts_strip() -> MidiExportOptions {
        MidiExportOptions {
            strip_empty_tracks: true,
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
        assert!(!opts.strip_empty_tracks, "默认必须无损保留空轨");

        let mut folder = track(TrackKind::Folder);
        folder.automation_lanes.push(lane());
        assert!(!track_is_exported(&folder, true, false, &opts));

        let mut audio = track(TrackKind::Audio);
        audio.program_change.push(PcEvent {
            tick: 0,
            program: 1,
            bank_msb: 0xFF,
            bank_lsb: 0xFF,
        });
        assert!(!track_is_exported(&audio, true, false, &opts));

        let empty_midi = track(TrackKind::Midi);
        assert!(track_is_exported(&empty_midi, false, false, &opts));

        let mut lane_midi = track(TrackKind::Midi);
        lane_midi.automation_lanes.push(lane());
        assert!(track_is_exported(&lane_midi, false, false, &opts));

        let mut pc_midi = track(TrackKind::Midi);
        pc_midi.program_change.push(PcEvent {
            tick: 0,
            program: 1,
            bank_msb: 0xFF,
            bank_lsb: 0xFF,
        });
        assert!(track_is_exported(&pc_midi, false, false, &opts));

        let mut lyrics_midi = track(TrackKind::Midi);
        lyrics_midi.lyrics.push(LyricsEvent {
            tick: 0,
            text: "la".to_string(),
        });
        assert!(track_is_exported(&lyrics_midi, false, false, &opts));

        // Master 由独立指挥轨承载，不重复写成内容轨（即使 keep-empty 或带 lane）。
        let empty_master = track(TrackKind::Master);
        assert!(!track_is_exported(&empty_master, false, false, &opts));
        let mut lane_master = track(TrackKind::Master);
        lane_master.automation_lanes.push(lane());
        assert!(!track_is_exported(&lane_master, false, false, &opts));

        let strip = opts_strip();
        assert!(!track_is_exported(&empty_midi, false, false, &strip));
        assert!(track_is_exported(&empty_midi, true, false, &strip));
        assert!(track_is_exported(&lane_midi, false, false, &strip));
        assert!(track_is_exported(&pc_midi, false, false, &strip));
        assert!(track_is_exported(&lyrics_midi, false, false, &strip));
        assert!(!track_is_exported(&folder, true, false, &strip));
        assert!(!track_is_exported(&audio, true, false, &strip));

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
        .map(|t| track_is_exported(t, false, false, &opts))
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

        // 默认无损：空 MIDI 轨保留，Folder/Audio/Master 不写（Master 由指挥轨承载）。
        let bytes = write_with_options(&model, &MidiExportOptions::default()).unwrap();
        assert_eq!(header_ntrks(&bytes), 6);
        assert_eq!(midly::Smf::parse(&bytes).unwrap().tracks.len(), 6);

        // 仅显式精简选项丢弃空轨（Folder/Audio/Master 始终不写）。
        let bytes = write_with_options(&model, &opts_strip()).unwrap();
        assert_eq!(header_ntrks(&bytes), 5);
        assert_eq!(midly::Smf::parse(&bytes).unwrap().tracks.len(), 5);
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
    fn replaces_existing_output_and_cleans_failed_temp() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("out.mid");
        std::fs::write(&target, b"old").unwrap();

        let model = model_with_repeated_empty_midi(1);
        write_to_file(&model, &target, &MidiExportOptions::default()).unwrap();
        let bytes = std::fs::read(&target).unwrap();
        assert!(midly::Smf::parse(&bytes).is_ok());
        assert_eq!(
            std::fs::read_dir(dir.path()).unwrap().count(),
            1,
            "成功后不得残留临时文件"
        );

        let dir_target = dir.path().join("as_dir");
        std::fs::create_dir(&dir_target).unwrap();
        let err = write_to_file(&model, &dir_target, &MidiExportOptions::default()).unwrap_err();
        assert!(matches!(err, MidiError::Io(_)));
        assert!(dir_target.is_dir());
        assert_eq!(
            std::fs::read_dir(dir.path()).unwrap().count(),
            2,
            "写盘失败后必须清理临时文件"
        );
    }

    #[test]
    fn non_utf8_text_export_encodes_name_marker_lyric_and_copyright() {
        let text = "Café";
        let expected = MidiImportEncoding::Windows1252.encode(text);
        let mut model_track = track(TrackKind::Midi);
        model_track.name = text.to_string();
        model_track.lyrics.push(LyricsEvent {
            tick: 120,
            text: text.to_string(),
        });
        let mut model = YinModel {
            tracks: vec![Arc::new(model_track)],
            meta: ProjectMeta {
                name: text.to_string(),
                artist: text.to_string(),
                ppq: 480,
                ..ProjectMeta::default()
            },
            ..Default::default()
        };
        let conductor = Arc::make_mut(&mut model.conductor);
        conductor.markers.push(yinhe_types::MarkerEvent {
            tick: 0,
            text: text.to_string(),
        });
        conductor.lyrics.push(LyricsEvent {
            tick: 240,
            text: text.to_string(),
        });
        let opts = MidiExportOptions {
            encoding: MidiImportEncoding::Windows1252,
            ..MidiExportOptions::default()
        };
        let bytes = write_with_options(&model, &opts).unwrap();
        // 重复导出逐字节一致，且文本 meta 已是目标编码而非 UTF-8。
        assert_eq!(bytes, write_with_options(&model, &opts).unwrap());
        assert!(!bytes.windows(5).any(|w| w == text.as_bytes()));

        let smf = midly::Smf::parse(&bytes).unwrap();
        let mut seen = std::collections::BTreeMap::<u8, usize>::new();
        for event in smf.tracks.iter().flatten() {
            if let TrackEventKind::Meta(meta) = event.kind {
                let (type_byte, data) = match meta {
                    MetaMessage::TrackName(data) => (0x03, data),
                    MetaMessage::Lyric(data) => (0x05, data),
                    MetaMessage::Marker(data) => (0x06, data),
                    MetaMessage::Copyright(data) => (0x02, data),
                    _ => continue,
                };
                assert_eq!(data, expected.as_slice(), "meta {type_byte:#x} 编码不符");
                *seen.entry(type_byte).or_default() += 1;
            }
        }
        assert_eq!(seen.get(&0x03), Some(&2), "工程名与轨道名");
        assert_eq!(seen.get(&0x02), Some(&1), "版权/艺术家");
        assert_eq!(seen.get(&0x05), Some(&2), "工程歌词与轨歌词");
        assert_eq!(seen.get(&0x06), Some(&1), "标记");
    }

    fn cancel_model(tracks: usize, per_track: usize) -> YinModel {
        let tracks_data: Vec<Arc<TrackData>> = (0..tracks)
            .map(|i| {
                let mut t = track(TrackKind::Midi);
                t.name = format!("T{i}");
                Arc::new(t)
            })
            .collect();
        let mut model = YinModel {
            tracks: tracks_data,
            meta: ProjectMeta {
                ppq: 480,
                ..ProjectMeta::default()
            },
            ..Default::default()
        };
        let mut per = Vec::with_capacity(tracks);
        let mut next = 0u32;
        for _ in 0..tracks {
            let mut notes = Vec::with_capacity(per_track);
            for i in 0..per_track {
                next += 1;
                notes.push(NoteEvent {
                    id: next,
                    start_tick: i as u32 * 10,
                    end_tick: i as u32 * 10 + 5 + (i as u32 % 17),
                    key: 48 + (next % 24) as u8,
                    velocity: 80,
                });
            }
            per.push(notes);
        }
        model.load_track_notes(per);
        model.rebuild();
        model
    }

    #[test]
    fn cancel_during_writing_returns_cancelled_and_keeps_existing_target() {
        let model = cancel_model(1, 120_000);
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("out.mid");
        std::fs::write(&target, b"old").unwrap();
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let mut callbacks = 0;
        let err = write_to_file_with_progress_and_control(
            &model,
            &target,
            &MidiExportOptions::default(),
            MidiExportControl {
                cancel: Some(&cancel),
                pause: None,
            },
            |p| {
                callbacks += 1;
                if p.stage == MidiExportStage::Writing && p.notes_done > 0 {
                    cancel.store(true, Ordering::Relaxed);
                }
            },
        )
        .unwrap_err();
        assert!(
            matches!(err, MidiError::Cancelled),
            "应返回取消而不是其他错误"
        );
        assert!(callbacks > 0);
        assert_eq!(std::fs::read(&target).unwrap(), b"old");
        assert_eq!(
            std::fs::read_dir(dir.path()).unwrap().count(),
            1,
            "取消后不残留临时文件"
        );
    }

    #[test]
    fn cancel_before_parallel_batch_returns_cancelled() {
        let model = cancel_model(4, 10_000);
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("out.mid");
        std::fs::write(&target, b"old").unwrap();
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let err = write_to_file_with_progress_and_control(
            &model,
            &target,
            &MidiExportOptions::default(),
            MidiExportControl {
                cancel: Some(&cancel),
                pause: None,
            },
            |p| {
                if p.stage == MidiExportStage::Writing && p.notes_done == 0 {
                    cancel.store(true, Ordering::Relaxed);
                }
            },
        )
        .unwrap_err();
        assert!(matches!(err, MidiError::Cancelled));
        assert_eq!(std::fs::read(&target).unwrap(), b"old");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
