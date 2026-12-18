//! Parse Standard MIDI File bytes directly into a `yinhe_core::YinModel`.
//!
//! Single-pass per track: NoteOn/NoteOff pairing, port/channel prefix
//! tracking, CC/PB/PC collection, and RPN/NRPN state-machine decoding all
//! happen in one walk. Conductor events (tempo, time signature) are
//! collected across all tracks first.
//!
//! Control events are unified into `AutomationLane` — one lane per
//! parameter per track. Pitch Bend / standard RPN / NRPN / CC all stay
//! MIDI-native targets (`PitchBend` / `Rpn` / `Nrpn` / `CC`); values are
//! normalized 0..1 over each target's binding max.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use rayon::prelude::*;

use yinhe_core::{
    ArtistRef, ConductorData, NoteEvent, NoteLoader, PcEvent, ProjectMeta, TrackData, YinModel,
};
use yinhe_types::automation::{MidiBinding, binding_max};
use yinhe_types::{
    AutomationEvent, AutomationLane, AutomationTarget, KEY_COUNT, SegmentShape, TimeSigEvent,
};

use crate::encoding::MidiImportEncoding;
use crate::error::MidiError;

/// Progress reporter type for long-running parses.
#[derive(Clone, Copy, Debug)]
pub struct LoadProgress {
    pub current_track: usize,
    pub total_tracks: usize,
    /// 已解析的 NoteOn 数（未配对也计入，是真实扫描量）。
    pub notes_done: u64,
    /// 第一遍扫描得到的 NoteOn 总数（上界）。
    pub notes_total: u64,
    /// 整体进度 0..1，已按“扫描/解析/写回”阶段加权。
    pub fraction: f32,
}

/// 解析阶段按 NoteOn 数回报进度的批次大小：既避免每音符加锁，
/// 又保证 1 亿音符也有约 1500 次中间回调。
const PARSE_PROGRESS_NOTE_BATCH: u64 = 65_536;

/// Fallback ticks-per-beat for SMPTE-timecode MIDI files (which we don't
/// fully support; treat as if metrical with 480 ppq).
const TIMECODE_FALLBACK_TPB: u32 = 480;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MidiTrackCatalogEntry {
    /// 在原始 SMF 中的 MTrk 序号（0 起，含只带 meta 的指挥轨）。
    pub raw_index: usize,
    pub name: String,
    pub port: u8,
    pub channel: u8,
    /// 这条原始轨是否含 MIDI 通道消息；仅这些轨会被转换为编辑器音轨。
    pub has_midi_message: bool,
    /// 原始 NoteOn（力度 > 0）总数（含未配对，是转换后音符数的上界）。
    pub note_count: u64,
    /// 原始 NoteOn 中力度 > 1 的数量；只作预检参考，不代表实际可听性。
    pub audible_note_count: u64,
    /// 含控制器/ProgramChange/PitchBend 等控制消息（预检显示用）。
    pub has_automation: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MidiTrackCatalog {
    pub ppq: u32,
    /// 所有原始 MTrk，顺序与文件一致。
    pub tracks: Vec<MidiTrackCatalogEntry>,
    pub note_count: u64,
    pub audible_note_count: u64,
    pub tempo_events: usize,
    pub time_sig_events: usize,
    pub key_sig_events: usize,
    pub marker_events: usize,
    pub lyric_events: usize,
    pub song_title: Option<String>,
    pub artists: Vec<String>,
}

fn cancel_requested(cancel: Option<&AtomicBool>) -> bool {
    cancel.is_some_and(|flag| flag.load(Ordering::Relaxed))
}

fn open_midi_file_bytes<T>(
    path: &Path,
    run: impl FnOnce(&[u8]) -> Result<T, MidiError>,
) -> Result<T, MidiError> {
    let map = std::fs::File::open(path).and_then(|file| {
        if file.metadata()?.len() == 0 {
            return Err(std::io::Error::other("empty file"));
        }
        // SAFETY: 只读映射，解析期间不修改文件。
        unsafe { memmap2::MmapOptions::new().map(&file) }
    });
    match map {
        Ok(map) => run(&map),
        Err(_) => {
            // 打开失败时交给 fs::read 报真实错误；空文件则由 midly 统一报格式错误。
            let data = std::fs::read(path)?;
            run(&data)
        }
    }
}

fn timing_ppq(header: &midly::Header) -> u32 {
    match header.timing {
        midly::Timing::Metrical(t) => t.as_int() as u32,
        midly::Timing::Timecode(_, _) => TIMECODE_FALLBACK_TPB,
    }
}

/// 解析一个 .mid 文件，只扫描原始轨目录与指挥数据，不构建全曲音符模型。
///
/// 返回的 `tracks` 按原始 MTrk 顺序排列，供 UI 先选整轨分区，再用
/// [`parse_file_with_track_selection`] 只转换选中的轨。
pub fn scan_file_with_encoding(
    path: impl AsRef<Path>,
    encoding: MidiImportEncoding,
    progress: impl FnMut(LoadProgress) + Send,
) -> Result<MidiTrackCatalog, MidiError> {
    scan_file_internal(path.as_ref(), encoding, None, progress)
}

/// 同 [`scan_file_with_encoding`]，可在扫描过程中置位 `cancel` 中止。
pub fn scan_file_with_encoding_cancel(
    path: impl AsRef<Path>,
    encoding: MidiImportEncoding,
    cancel: &AtomicBool,
    progress: impl FnMut(LoadProgress) + Send,
) -> Result<MidiTrackCatalog, MidiError> {
    scan_file_internal(path.as_ref(), encoding, Some(cancel), progress)
}

fn scan_file_internal(
    path: &Path,
    encoding: MidiImportEncoding,
    cancel: Option<&AtomicBool>,
    progress: impl FnMut(LoadProgress) + Send,
) -> Result<MidiTrackCatalog, MidiError> {
    yinhe_memtrace::with_tag(yinhe_memtrace::AllocTag::Midi, || {
        open_midi_file_bytes(path, |bytes| {
            scan_bytes_internal(bytes, encoding, cancel, progress)
        })
    })
}

/// 扫描 .mid 字节的原始轨目录与指挥数据；UTF-8 轨名。
pub fn scan_bytes(data: &[u8]) -> Result<MidiTrackCatalog, MidiError> {
    scan_bytes_with_encoding(data, MidiImportEncoding::Utf8, |_| {})
}

/// 扫描 .mid 字节的原始轨目录与指挥数据，不构建 YinModel。
pub fn scan_bytes_with_encoding(
    data: &[u8],
    encoding: MidiImportEncoding,
    progress: impl FnMut(LoadProgress) + Send,
) -> Result<MidiTrackCatalog, MidiError> {
    scan_bytes_internal(data, encoding, None, progress)
}

/// 同 [`scan_bytes_with_encoding`]，可在扫描过程中置位 `cancel` 中止。
pub fn scan_bytes_with_encoding_cancel(
    data: &[u8],
    encoding: MidiImportEncoding,
    cancel: &AtomicBool,
    progress: impl FnMut(LoadProgress) + Send,
) -> Result<MidiTrackCatalog, MidiError> {
    scan_bytes_internal(data, encoding, Some(cancel), progress)
}

fn scan_bytes_internal(
    data: &[u8],
    encoding: MidiImportEncoding,
    cancel: Option<&AtomicBool>,
    mut progress: impl FnMut(LoadProgress) + Send,
) -> Result<MidiTrackCatalog, MidiError> {
    let cancelled = || cancel_requested(cancel);
    yinhe_memtrace::with_tag(yinhe_memtrace::AllocTag::Midi, || {
        if cancelled() {
            return Err(MidiError::Cancelled);
        }
        progress(LoadProgress {
            current_track: 0,
            total_tracks: 0,
            notes_done: 0,
            notes_total: 0,
            fraction: 0.0,
        });
        let (header, track_iter) = midly::parse(data)?;
        let ppq = timing_ppq(&header);
        let track_events: Vec<midly::EventIter> = track_iter.collect::<Result<Vec<_>, _>>()?;
        let total_tracks = track_events.len();
        if cancelled() {
            return Err(MidiError::Cancelled);
        }

        let mut tempo_events: Vec<AutomationEvent> = Vec::new();
        let mut time_sig: Vec<TimeSigEvent> = Vec::new();
        let mut key_sig: Vec<yinhe_types::KeySigEvent> = Vec::new();
        let mut marker_events = 0usize;
        let mut lyric_events = 0usize;
        let mut song_title: Option<String> = None;
        let mut artists: Vec<String> = Vec::new();
        let mut tracks = Vec::with_capacity(total_tracks);
        let mut total_notes = 0u64;
        let mut total_audible = 0u64;

        for (track_idx, events) in track_events.into_iter().enumerate() {
            if cancelled() {
                return Err(MidiError::Cancelled);
            }
            let mut tick: u32 = 0;
            let mut current_port: u8 = 0;
            let mut first_global_channel: Option<u8> = None;
            let mut name = String::new();
            let mut has_midi_message = false;
            let mut note_count = 0u64;
            let mut audible_note_count = 0u64;
            let mut has_automation = false;
            let mut events_seen = 0u32;

            for ev in events {
                events_seen = events_seen.wrapping_add(1);
                if events_seen & 0x3FF == 0 && cancelled() {
                    return Err(MidiError::Cancelled);
                }
                let ev = ev?;
                tick += ev.delta.as_int();
                match ev.kind {
                    midly::TrackEventKind::Meta(midly::MetaMessage::TrackName(name_bytes)) => {
                        if name.is_empty() {
                            name = encoding.decode(name_bytes);
                        }
                        if track_idx == 0 && song_title.is_none() {
                            song_title = Some(encoding.decode(name_bytes));
                        }
                    }
                    midly::TrackEventKind::Meta(midly::MetaMessage::Tempo(us)) => {
                        tempo_events.push(AutomationEvent {
                            id: 0,
                            tick,
                            value: bpm_from_mpq(us.as_int() as u64),
                            shape: SegmentShape::Step,
                        });
                    }
                    midly::TrackEventKind::Meta(midly::MetaMessage::TimeSignature(
                        num,
                        den,
                        _,
                        _,
                    )) => {
                        time_sig.push(TimeSigEvent {
                            tick,
                            numerator: num,
                            denominator: den,
                        });
                    }
                    midly::TrackEventKind::Meta(midly::MetaMessage::KeySignature(sf, minor)) => {
                        let mi = if minor { 1 } else { 0 };
                        let (root, scale) = yinhe_types::from_midi_sf_mi(sf, mi);
                        key_sig.push(yinhe_types::KeySigEvent { tick, root, scale });
                    }
                    midly::TrackEventKind::Meta(midly::MetaMessage::Marker(_))
                    | midly::TrackEventKind::Meta(midly::MetaMessage::CuePoint(_)) => {
                        marker_events += 1;
                    }
                    midly::TrackEventKind::Meta(midly::MetaMessage::Lyric(_)) if track_idx == 0 => {
                        lyric_events += 1;
                    }
                    midly::TrackEventKind::Meta(midly::MetaMessage::Copyright(text))
                        if track_idx == 0 =>
                    {
                        let decoded = encoding.decode(text);
                        let decoded = decoded.trim();
                        if !decoded.is_empty() && !artists.iter().any(|a| a == decoded) {
                            artists.push(decoded.to_string());
                        }
                    }
                    midly::TrackEventKind::Meta(midly::MetaMessage::MidiPort(port)) => {
                        current_port = port.as_int();
                    }
                    midly::TrackEventKind::Midi { channel, message } => {
                        has_midi_message = true;
                        let global_ch = (current_port & 0x0F) << 4 | (channel.as_int() & 0x0F);
                        if first_global_channel.is_none() {
                            first_global_channel = Some(global_ch);
                        }
                        match message {
                            midly::MidiMessage::NoteOn { vel, .. } if vel.as_int() > 0 => {
                                note_count = note_count.saturating_add(1);
                                if vel.as_int() > 1 {
                                    audible_note_count = audible_note_count.saturating_add(1);
                                }
                            }
                            midly::MidiMessage::Controller { controller, .. } => {
                                if !matches!(controller.as_int(), 98..=101) {
                                    has_automation = true;
                                }
                            }
                            midly::MidiMessage::ProgramChange { .. }
                            | midly::MidiMessage::PitchBend { .. } => {
                                has_automation = true;
                            }
                            _ => {}
                        }
                    }
                    _ => {}
                }
            }

            total_notes = total_notes.saturating_add(note_count);
            total_audible = total_audible.saturating_add(audible_note_count);
            tracks.push(MidiTrackCatalogEntry {
                raw_index: track_idx,
                name,
                port: current_port,
                channel: first_global_channel.unwrap_or(0) & 0x0F,
                has_midi_message,
                note_count,
                audible_note_count,
                has_automation,
            });

            let done = track_idx + 1;
            progress(LoadProgress {
                current_track: done,
                total_tracks,
                notes_done: total_notes,
                notes_total: 0,
                fraction: if total_tracks == 0 {
                    1.0
                } else {
                    (done as f32 / total_tracks as f32 * 0.95).min(0.95)
                },
            });
        }

        dedup_conductor_keep_last(&mut tempo_events, |e| e.tick);
        dedup_conductor_keep_last(&mut time_sig, |e| e.tick);
        dedup_conductor_keep_last(&mut key_sig, |e| e.tick);

        progress(LoadProgress {
            current_track: total_tracks,
            total_tracks,
            notes_done: total_notes,
            notes_total: 0,
            fraction: 1.0,
        });

        Ok(MidiTrackCatalog {
            ppq,
            tracks,
            note_count: total_notes,
            audible_note_count: total_audible,
            tempo_events: tempo_events.len(),
            time_sig_events: time_sig.len(),
            key_sig_events: key_sig.len(),
            marker_events,
            lyric_events,
            song_title,
            artists,
        })
    })
}

/// Parse a .mid file from disk.
pub fn parse_path(path: impl AsRef<Path>) -> Result<YinModel, MidiError> {
    parse_file_with_encoding(path, MidiImportEncoding::Utf8, |_| {})
}

/// Parse a .mid file from disk with a chosen track-name encoding and progress callback.
///
/// 用只读 mmap 把文件页直接交给 midly：大 MIDI 不再额外复制一份匿名堆内存，
/// 文件页在系统内存压力下也可回收。mmap 失败（空文件/特殊文件）回退到
/// `fs::read`，行为与旧实现一致。
pub fn parse_file_with_encoding(
    path: impl AsRef<Path>,
    encoding: MidiImportEncoding,
    progress: impl FnMut(LoadProgress) + Send,
) -> Result<YinModel, MidiError> {
    parse_file_internal(path.as_ref(), encoding, None, None, progress)
}

/// 只转换选中的原始 MTrk（索引对应 [`MidiTrackCatalog::tracks`] 的 raw_index）。
///
/// 未选中的原始轨不进入模型与音符统计，但仍参与指挥数据与跨轨 RPN/NRPN
/// 状态重放，保证选中轨的解码语义与全量解析一致。命令条数不匹配会报错。
pub fn parse_file_with_track_selection(
    path: impl AsRef<Path>,
    encoding: MidiImportEncoding,
    selected: &[bool],
    progress: impl FnMut(LoadProgress) + Send,
) -> Result<YinModel, MidiError> {
    parse_file_internal(path.as_ref(), encoding, Some(selected), None, progress)
}

/// 同 [`parse_file_with_track_selection`]，可在解析/汇总过程中置位 `cancel` 中止。
///
/// 取消命中返回 [`MidiError::Cancelled`]，不发布半成品模型。
pub fn parse_file_with_track_selection_cancel(
    path: impl AsRef<Path>,
    encoding: MidiImportEncoding,
    selected: &[bool],
    cancel: &AtomicBool,
    progress: impl FnMut(LoadProgress) + Send,
) -> Result<YinModel, MidiError> {
    parse_file_internal(
        path.as_ref(),
        encoding,
        Some(selected),
        Some(cancel),
        progress,
    )
}

fn parse_file_internal(
    path: &Path,
    encoding: MidiImportEncoding,
    selection: Option<&[bool]>,
    cancel: Option<&AtomicBool>,
    progress: impl FnMut(LoadProgress) + Send,
) -> Result<YinModel, MidiError> {
    yinhe_memtrace::with_tag(yinhe_memtrace::AllocTag::Midi, || {
        open_midi_file_bytes(path, |bytes| {
            parse_bytes_internal(bytes, encoding, selection, cancel, progress)
        })
    })
}

/// Parse .mid bytes (UTF-8 track names) without progress callback.
pub fn parse_bytes(data: &[u8]) -> Result<YinModel, MidiError> {
    parse_bytes_with_encoding(data, MidiImportEncoding::Utf8, |_| {})
}

/// Parse .mid bytes with a chosen track-name encoding and progress callback.
pub fn parse_bytes_with_encoding(
    data: &[u8],
    encoding: MidiImportEncoding,
    progress: impl FnMut(LoadProgress) + Send,
) -> Result<YinModel, MidiError> {
    parse_bytes_internal(data, encoding, None, None, progress)
}

/// 从 .mid 字节只转换选中的原始 MTrk（索引对应 [`MidiTrackCatalog::tracks`]）。
pub fn parse_bytes_with_track_selection(
    data: &[u8],
    encoding: MidiImportEncoding,
    selected: &[bool],
    progress: impl FnMut(LoadProgress) + Send,
) -> Result<YinModel, MidiError> {
    parse_bytes_internal(data, encoding, Some(selected), None, progress)
}

/// 同 [`parse_bytes_with_track_selection`]，可在解析/汇总过程中置位 `cancel` 中止。
///
/// 取消命中返回 [`MidiError::Cancelled`]，不发布半成品模型。
pub fn parse_bytes_with_track_selection_cancel(
    data: &[u8],
    encoding: MidiImportEncoding,
    selected: &[bool],
    cancel: &AtomicBool,
    progress: impl FnMut(LoadProgress) + Send,
) -> Result<YinModel, MidiError> {
    parse_bytes_internal(data, encoding, Some(selected), Some(cancel), progress)
}

fn parse_bytes_internal(
    data: &[u8],
    encoding: MidiImportEncoding,
    selection: Option<&[bool]>,
    cancel: Option<&AtomicBool>,
    mut progress: impl FnMut(LoadProgress) + Send,
) -> Result<YinModel, MidiError> {
    let cancelled = || cancel_requested(cancel);
    yinhe_memtrace::with_tag(yinhe_memtrace::AllocTag::Midi, || {
        if cancelled() {
            return Err(MidiError::Cancelled);
        }
        progress(LoadProgress {
            current_track: 0,
            total_tracks: 0,
            notes_done: 0,
            notes_total: 0,
            fraction: 0.0,
        });
        let (header, track_iter) = midly::parse(data)?;
        let ticks_per_beat = timing_ppq(&header);
        let mut track_events: Vec<midly::EventIter> = Vec::new();
        for track in track_iter {
            if cancelled() {
                return Err(MidiError::Cancelled);
            }
            track_events.push(track?);
        }
        let total_raw_tracks = track_events.len();
        if cancelled() {
            return Err(MidiError::Cancelled);
        }
        if let Some(sel) = selection
            && sel.len() != total_raw_tracks
        {
            return Err(MidiError::InvalidTrackSelection {
                expected: total_raw_tracks,
                actual: sel.len(),
            });
        }
        let is_selected =
            |idx: usize| selection.is_none_or(|sel| sel.get(idx).copied().unwrap_or(false));

        // Pass 1: conductor/meta + selected note counts + global RPN state replay.
        // 未选中的轨也扫描控制事件，保持跨轨同通道 RPN/NRPN 选择器状态与
        // 同 tick 轨序语义；只是不为其分配音符统计或 TrackData。
        let collected = collect_conductor(&track_events, encoding, selection, cancel)?;
        if cancelled() {
            return Err(MidiError::Cancelled);
        }
        let conductor = collected.conductor;
        let cond_meta = collected.meta;
        let per_key_count = collected.per_key_count;
        let per_track_count = collected.per_track_count;
        let rpn_decisions = collected.rpn_decisions;
        let selected_indices: Vec<usize> = (0..total_raw_tracks)
            .filter(|&idx| is_selected(idx))
            .collect();
        let selected_total_tracks = selected_indices.len();
        let notes_total: u64 = per_track_count.iter().map(|&n| n as u64).sum();
        if cancelled() {
            return Err(MidiError::Cancelled);
        }
        progress(LoadProgress {
            current_track: 0,
            total_tracks: selected_total_tracks,
            notes_done: 0,
            notes_total,
            fraction: 0.05,
        });
        if cancelled() {
            return Err(MidiError::Cancelled);
        }

        // Pass 2: only selected raw tracks are materialized as TrackData, in
        // parallel batches while preserving their original raw-track order.
        let mut selected_events: Vec<(usize, midly::EventIter)> =
            Vec::with_capacity(selected_total_tracks);
        for &idx in &selected_indices {
            if cancelled() {
                return Err(MidiError::Cancelled);
            }
            selected_events.push((idx, track_events[idx].clone()));
        }
        let done = std::sync::atomic::AtomicUsize::new(0);
        let notes_done = std::sync::atomic::AtomicU64::new(0);
        let progress = std::sync::Mutex::new(progress);

        let mut loader = NoteLoader::new(selected_total_tracks, 1, per_key_count);
        let mut tracks: Vec<TrackData> = Vec::with_capacity(selected_total_tracks);
        let batch_tracks = rayon::current_num_threads().max(1);
        for batch in selected_events.chunks(batch_tracks) {
            if cancelled() {
                return Err(MidiError::Cancelled);
            }
            let parsed: Vec<Option<TrackData>> = batch
                .to_vec()
                .into_par_iter()
                .map(|(raw_idx, events)| {
                    if cancelled() {
                        return Err(MidiError::Cancelled);
                    }
                    let expected = per_track_count.get(raw_idx).copied().unwrap_or(0) as usize;
                    let decisions = rpn_decisions.get(raw_idx).map(Vec::as_slice).unwrap_or(&[]);
                    let r = parse_track(
                        events,
                        raw_idx,
                        encoding,
                        expected,
                        decisions,
                        cancel,
                        &mut |batch: u64| {
                            let d = notes_done
                                .fetch_add(batch, std::sync::atomic::Ordering::Relaxed)
                                + batch;
                            let ratio = (d as f32 / notes_total.max(1) as f32).min(1.0);
                            if let Ok(mut p) = progress.lock() {
                                p(LoadProgress {
                                    current_track: done.load(std::sync::atomic::Ordering::Relaxed),
                                    total_tracks: selected_total_tracks,
                                    notes_done: d.min(notes_total),
                                    notes_total,
                                    fraction: 0.05 + ratio * 0.75,
                                });
                            }
                        },
                    );
                    let track = r?;
                    if cancelled() {
                        return Err(MidiError::Cancelled);
                    }
                    let n = done.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                    if let Ok(mut p) = progress.lock() {
                        let ratio = (notes_done.load(std::sync::atomic::Ordering::Relaxed) as f32
                            / notes_total.max(1) as f32)
                            .min(1.0);
                        p(LoadProgress {
                            current_track: n,
                            total_tracks: selected_total_tracks,
                            notes_done: notes_done
                                .load(std::sync::atomic::Ordering::Relaxed)
                                .min(notes_total),
                            notes_total,
                            fraction: 0.05 + ratio * 0.75,
                        });
                    }
                    Ok(track)
                })
                .collect::<Result<Vec<_>, _>>()?;
            if cancelled() {
                return Err(MidiError::Cancelled);
            }

            for mut td in parsed.into_iter().flatten() {
                if cancelled() {
                    return Err(MidiError::Cancelled);
                }
                if td.name.is_empty() {
                    td.name = format!("Track {}", tracks.len() + 1);
                }
                let track_idx = tracks.len() as u16;
                for lane in td.automation_lanes.iter_mut() {
                    lane.track = track_idx;
                }
                let notes = std::mem::take(&mut td.notes);
                tracks.push(td);
                for (fed, note) in notes.into_iter().enumerate() {
                    if fed & 0xFFF == 0 && cancelled() {
                        return Err(MidiError::Cancelled);
                    }
                    loader.feed(
                        note.key,
                        track_idx,
                        note.start_tick,
                        note.end_tick,
                        note.velocity,
                        note.id,
                    );
                }
            }
        }

        if cancelled() {
            return Err(MidiError::Cancelled);
        }
        if let Ok(mut p) = progress.lock() {
            p(LoadProgress {
                current_track: done.load(std::sync::atomic::Ordering::Relaxed),
                total_tracks: selected_total_tracks,
                notes_done: notes_total,
                notes_total,
                fraction: 0.80,
            });
        }
        if cancelled() {
            return Err(MidiError::Cancelled);
        }

        let artists: Vec<ArtistRef> = cond_meta
            .artists
            .into_iter()
            .map(|name| ArtistRef {
                id: String::new(),
                name,
                role: String::new(),
                websites: Vec::new(),
                bio: String::new(),
            })
            .collect();
        let meta = ProjectMeta {
            name: cond_meta.song_title.unwrap_or_default(),
            artist: artists.first().map(|a| a.name.clone()).unwrap_or_default(),
            artists,
            ppq: ticks_per_beat,
            ..ProjectMeta::default()
        };

        let mut model = YinModel {
            conductor: std::sync::Arc::new(conductor),
            tracks: tracks.into_iter().map(std::sync::Arc::new).collect(),
            meta,
            ..Default::default()
        };
        let finished = loader.finish_with_progress_checked(&mut model, &cancelled, |done_notes| {
            let ratio = (done_notes as f32 / notes_total.max(1) as f32).min(1.0);
            if let Ok(mut p) = progress.lock() {
                p(LoadProgress {
                    current_track: selected_total_tracks,
                    total_tracks: selected_total_tracks,
                    notes_done: done_notes,
                    notes_total,
                    fraction: 0.80 + ratio * 0.15,
                });
            }
        });
        if !finished || cancelled() {
            return Err(MidiError::Cancelled);
        }
        model.renumber_automation_ids_keep_duplicates();
        model.refresh_tempo_map();
        model.bump_all_note_revisions();

        if model.ensure_conductor_track() {
            model.rebuild_stats_only();
        }

        if cancelled() {
            return Err(MidiError::Cancelled);
        }
        yinhe_memtrace::purge_free_pages();

        if let Ok(mut p) = progress.lock() {
            p(LoadProgress {
                current_track: selected_total_tracks,
                total_tracks: selected_total_tracks,
                notes_done: notes_total,
                notes_total,
                fraction: 1.0,
            });
        }

        Ok(model)
    })
}

// =========================================================
//  Conductor pass (across all tracks)
// =========================================================

/// 按 tick 稳定排序并去重。同一 tick 出现多个 conductor 事件时，
/// MIDI 语义是按顺序依次生效、后者覆盖前者（如 tan90.mid 的 tick 0
/// 处有连续三个 tempo 事件），因此保留每个 tick 的**最后一个**。
/// 稳定排序保序后反转，让"最后一个"变成去重保留的"第一个"，再反转还原。
fn dedup_conductor_keep_last<T>(events: &mut Vec<T>, mut tick_of: impl FnMut(&T) -> u32) {
    events.sort_by_key(|e| tick_of(e));
    events.reverse();
    events.dedup_by_key(|e| tick_of(e));
    events.reverse();
}

/// 工程级元数据：均来自 SMF track 0。
struct ConductorMeta {
    /// track 0 的 TrackName（FF 03）。
    song_title: Option<String>,
    /// track 0 的全部 Copyright（FF 02）；每个非空事件对应一位艺术家。
    artists: Vec<String>,
}

struct ConductorPass {
    conductor: ConductorData,
    meta: ConductorMeta,
    per_key_count: [u32; KEY_COUNT],
    per_track_count: Vec<u32>,
    rpn_decisions: Vec<Vec<Option<RpnDecision>>>,
}

fn bpm_from_mpq(mpq: u64) -> f32 {
    // 24-bit 最大 MPQ = MIDI 的最低可行 BPM：约定为 0 BPM“跳转”标记，模型内部用 0 表示。
    if mpq == 0 {
        120.0
    } else if mpq == 0x00FF_FFFF {
        0.0
    } else {
        (60_000_000.0 / mpq as f64) as f32
    }
}

fn collect_conductor(
    track_events: &[midly::EventIter],
    encoding: MidiImportEncoding,
    selection: Option<&[bool]>,
    cancel: Option<&AtomicBool>,
) -> Result<ConductorPass, MidiError> {
    let cancelled = || cancel_requested(cancel);
    if cancelled() {
        return Err(MidiError::Cancelled);
    }
    let mut tempo_events: Vec<AutomationEvent> = Vec::new();
    let mut time_sig: Vec<TimeSigEvent> = Vec::new();
    let mut key_sig: Vec<yinhe_types::KeySigEvent> = Vec::new();
    let mut markers: Vec<yinhe_types::MarkerEvent> = Vec::new();
    let mut lyrics: Vec<yinhe_types::LyricsEvent> = Vec::new();
    let mut song_title: Option<String> = None;
    let mut artists: Vec<String> = Vec::new();
    // 每个 key 的 NoteOn 数（含未配对）：NoteLoader 精确预分配容量的上界。
    let mut per_key_count = [0u32; KEY_COUNT];
    // 每条原始轨的 NoteOn 数（未选中保持 0）：parse_track 的 `td.notes` 上界。
    let mut per_track_count: Vec<u32> = vec![0u32; track_events.len()];
    // RPN/NRPN 选择与 Data Entry 事件：收集后按全局 (tick, 轨序) 重放状态机，
    // 让跨轨共享通道的 RPN 选择序列也能正确解析（每轨独立解析会拆错）。
    let mut rpn_events: Vec<RpnRawEvent> = Vec::new();
    let mut rpn_decisions: Vec<Vec<Option<RpnDecision>>> = vec![Vec::new(); track_events.len()];

    for (track_idx, events_src) in track_events.iter().enumerate() {
        if cancelled() {
            return Err(MidiError::Cancelled);
        }
        let selected = selection.is_none_or(|sel| sel.get(track_idx).copied().unwrap_or(false));
        let events = events_src.clone();
        let mut tick: u32 = 0;
        let mut current_port: u8 = 0;
        let mut rpn_seq: u32 = 0;
        let mut events_seen = 0u32;
        for ev in events {
            events_seen = events_seen.wrapping_add(1);
            if events_seen & 0x3FF == 0 && cancelled() {
                return Err(MidiError::Cancelled);
            }
            let ev = ev?;
            tick += ev.delta.as_int();
            match ev.kind {
                midly::TrackEventKind::Meta(midly::MetaMessage::Tempo(us)) => {
                    // MIDI 导入一律使用 Step（保留 MIDI 原生语义）。
                    tempo_events.push(AutomationEvent {
                        id: 0,
                        tick,
                        value: bpm_from_mpq(us.as_int() as u64),
                        shape: SegmentShape::Step,
                    });
                }
                midly::TrackEventKind::Meta(midly::MetaMessage::TimeSignature(num, den, _, _)) => {
                    time_sig.push(TimeSigEvent {
                        tick,
                        numerator: num,
                        denominator: den,
                    });
                }
                midly::TrackEventKind::Meta(midly::MetaMessage::KeySignature(sf, minor)) => {
                    let mi = if minor { 1 } else { 0 };
                    let (root, scale) = yinhe_types::from_midi_sf_mi(sf, mi);
                    key_sig.push(yinhe_types::KeySigEvent { tick, root, scale });
                }
                midly::TrackEventKind::Meta(midly::MetaMessage::Marker(text)) => {
                    markers.push(yinhe_types::MarkerEvent {
                        tick,
                        text: encoding.decode(text),
                    });
                }
                midly::TrackEventKind::Meta(midly::MetaMessage::CuePoint(text)) => {
                    markers.push(yinhe_types::MarkerEvent {
                        tick,
                        text: encoding.decode(text),
                    });
                }
                // SMF 标准：track 0 的 TrackName（FF 03）= song title。
                // 读为 meta.name，避免被 parse_track 当作普通 track name
                // 然后被 conductor 覆盖为 "Conductor" 而丢失。
                midly::TrackEventKind::Meta(midly::MetaMessage::TrackName(name))
                    if track_idx == 0 && song_title.is_none() =>
                {
                    song_title = Some(encoding.decode(name));
                }
                // SMF 标准：track 0 的 Copyright（FF 02）= artist。
                // 允许一个文件写多条 Copyright，每条对应一位艺术家；
                // 空文本和重复文本忽略。
                midly::TrackEventKind::Meta(midly::MetaMessage::Copyright(text))
                    if track_idx == 0 =>
                {
                    let decoded = encoding.decode(text);
                    let decoded = decoded.trim();
                    if !decoded.is_empty() && !artists.iter().any(|a| a == decoded) {
                        artists.push(decoded.to_string());
                    }
                }
                // SMF 允许歌词放在 track 0（conductor-only track）。
                // 这些歌词在 parse_track 里会因为 track 0 无 MIDI 消息被丢弃，
                // 因此这里在 collect_conductor 抢先收集到 ConductorData.lyrics。
                midly::TrackEventKind::Meta(midly::MetaMessage::Lyric(text)) if track_idx == 0 => {
                    lyrics.push(yinhe_types::LyricsEvent {
                        tick,
                        text: encoding.decode(text),
                    });
                }
                midly::TrackEventKind::Meta(midly::MetaMessage::MidiPort(port)) => {
                    current_port = port.as_int();
                }
                midly::TrackEventKind::Midi { channel, message } => {
                    let ch = channel.as_int();
                    let global_ch = (current_port & 0x0F) << 4 | (ch & 0x0F);
                    match message {
                        midly::MidiMessage::Controller { controller, value } => {
                            let cc = controller.as_int();
                            if matches!(cc, 6 | 38 | 98 | 99 | 100 | 101) {
                                rpn_events.push(RpnRawEvent {
                                    tick,
                                    track_idx,
                                    seq: rpn_seq,
                                    global_ch,
                                    cc,
                                    value: value.as_int(),
                                });
                            }
                            rpn_seq = rpn_seq.wrapping_add(1);
                        }
                        // 顺带统计音符数，避免加载时为精确预分配再扫一遍全部事件。
                        midly::MidiMessage::NoteOn { key, vel } if vel.as_int() > 0 && selected => {
                            per_key_count[key.as_int() as usize] += 1;
                            per_track_count[track_idx] += 1;
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
    }

    if cancelled() {
        return Err(MidiError::Cancelled);
    }
    dedup_conductor_keep_last(&mut tempo_events, |e| e.tick);
    dedup_conductor_keep_last(&mut time_sig, |e| e.tick);
    dedup_conductor_keep_last(&mut key_sig, |e| e.tick);
    markers.sort_by_key(|e| e.tick);
    lyrics.sort_by_key(|e| e.tick);
    if cancelled() {
        return Err(MidiError::Cancelled);
    }

    // 全局重放 RPN/NRPN 选择与 Data Entry：先按绝对 tick、再按轨序（同 tick
    // 跨轨时以轨顺序作为确定性先后）处理，跨轨同通道共享选择器状态。
    rpn_events.sort_by_key(|e| (e.tick, e.track_idx, e.seq));
    let mut channel_rpn = [ChannelRpnState::default(); 256];
    let mut rpn_seen = 0u32;
    for ev in rpn_events {
        rpn_seen = rpn_seen.wrapping_add(1);
        if rpn_seen & 0x3FF == 0 && cancelled() {
            return Err(MidiError::Cancelled);
        }
        let state = &mut channel_rpn[usize::from(ev.global_ch)];
        match ev.cc {
            98..=101 => apply_rpn_selector(state, ev.cc, ev.value),
            6 | 38 => {
                let decision = decode_data_entry(state, ev.cc, ev.value);
                let selected =
                    selection.is_none_or(|sel| sel.get(ev.track_idx).copied().unwrap_or(false));
                if selected && let Some(decisions) = rpn_decisions.get_mut(ev.track_idx) {
                    decisions.push(decision);
                }
            }
            _ => {}
        }
    }
    if cancelled() {
        return Err(MidiError::Cancelled);
    }

    Ok(ConductorPass {
        conductor: ConductorData {
            tempo: AutomationLane {
                target: AutomationTarget::Tempo,
                track: 0,
                events: tempo_events,
            },
            time_sig,
            key_sig,
            markers,
            lyrics,
            chord: Vec::new(),
        },
        meta: ConductorMeta {
            song_title,
            artists,
        },
        per_key_count,
        per_track_count,
        rpn_decisions,
    })
}

// =========================================================
//  Per-track pass
// =========================================================

/// 解析 ImageToMidi 私有颜色事件（伪装成 FF 0A meta）。
///
/// payload 布局：`[0x00, 0x0F, channel, 0x00, R, G, B, A, (R2, G2, B2, A2)]`
/// 8 字节 = 单色；12 字节 = 渐变（只取第一组颜色）。
/// channel 为 0..15（指定通道）或 0x7F（全部通道）。
/// 返回 (channel, [r, g, b, a])，RGBA 已归一化到 0..1。
fn parse_color_event(data: &[u8]) -> Option<(u8, [f32; 4])> {
    if (data.len() != 8 && data.len() != 12)
        || data[0] != 0x00
        || data[1] != 0x0F
        || data[3] != 0x00
    {
        return None;
    }
    let channel = data[2];
    if channel > 15 && channel != 0x7F {
        return None;
    }
    Some((
        channel,
        [
            data[4] as f32 / 255.0,
            data[5] as f32 / 255.0,
            data[6] as f32 / 255.0,
            data[7] as f32 / 255.0,
        ],
    ))
}

#[derive(Clone, Copy, Debug)]
struct ActiveNote {
    key: u8,
    velocity: u8,
    start_tick: u32,
}

/// RPN/NRPN 选择器模式（MIDI 共用同一组 Data Entry 寄存器，后选者生效）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RpnMode {
    Rpn,
    Nrpn,
}

/// 每全局通道的 RPN/NRPN 状态机（含 Data Entry 高低位）。
#[derive(Clone, Copy, Debug, Default)]
struct ChannelRpnState {
    mode: Option<RpnMode>,
    msb: Option<u8>,
    lsb: Option<u8>,
    data_msb: u8,
    data_lsb: u8,
}

impl ChannelRpnState {
    fn select(&mut self, mode: RpnMode, is_msb: bool, value: u8) {
        if self.mode != Some(mode) {
            *self = Self::default();
            self.mode = Some(mode);
        }
        if is_msb {
            self.msb = Some(value);
        } else {
            self.lsb = Some(value);
        }
        // 重新选参数后 Data Entry 高/低位从 0 开始，避免沿用上一个参数的 LSB。
        self.data_msb = 0;
        self.data_lsb = 0;
        // RPN/NRPN 127/127 为 null 选择：清除当前参数。
        if self.msb == Some(127) && self.lsb == Some(127) {
            *self = Self::default();
        }
    }

    fn active_parameter(&self) -> Option<(RpnMode, u16)> {
        let mode = self.mode?;
        let msb = self.msb?;
        let lsb = self.lsb?;
        // RPN/NRPN 127/127 为 null 选择，表示取消当前参数。
        if msb == 127 && lsb == 127 {
            return None;
        }
        Some((mode, (u16::from(msb) << 7) | u16::from(lsb)))
    }
}

/// 预解析阶段产生的一条 Data Entry 决策；`None` 表示该 CC6/38 不属于
/// 有效 RPN/NRPN，parse_track 应落回普通 CC lane。
#[derive(Clone, Debug)]
struct RpnDecision {
    target: AutomationTarget,
    value: f32,
}

/// 预扫描阶段收集的原始 RPN/NRPN 相关 CC 事件。
#[derive(Clone, Copy, Debug)]
struct RpnRawEvent {
    tick: u32,
    track_idx: usize,
    seq: u32,
    global_ch: u8,
    cc: u8,
    value: u8,
}

fn apply_rpn_selector(state: &mut ChannelRpnState, cc: u8, value: u8) {
    match cc {
        101 => state.select(RpnMode::Rpn, true, value),
        100 => state.select(RpnMode::Rpn, false, value),
        99 => state.select(RpnMode::Nrpn, true, value),
        98 => state.select(RpnMode::Nrpn, false, value),
        _ => {}
    }
}

fn data_entry_max(mode: RpnMode, parameter: u16) -> f32 {
    match (mode, parameter) {
        (RpnMode::Rpn, 2) => binding_max(MidiBinding::Rpn(2)),
        _ => 16383.0,
    }
}

/// 处理 CC6（Data Entry MSB）/ CC38（Data Entry LSB）：
/// - RPN0 Pitch Bend Sensitivity：14-bit 原始值 `MSB 半音 << 7 | LSB 音分`；
/// - RPN1 Fine Tune / NRPN / 其它 RPN：14-bit；
/// - RPN2 Coarse Tune：7-bit，CC38 无低位语义返回 `None`（落回普通 CC38）。
fn decode_data_entry(state: &mut ChannelRpnState, cc: u8, value: u8) -> Option<RpnDecision> {
    let (mode, parameter) = state.active_parameter()?;
    let max = data_entry_max(mode, parameter);
    if cc == 6 {
        state.data_msb = value;
    } else if max > 127.0 {
        state.data_lsb = value;
    } else {
        return None;
    }
    let raw = if max <= 127.0 {
        u16::from(state.data_msb)
    } else {
        (u16::from(state.data_msb) << 7) | u16::from(state.data_lsb)
    };
    let target = match mode {
        RpnMode::Rpn => AutomationTarget::Rpn { parameter },
        RpnMode::Nrpn => AutomationTarget::Nrpn { parameter },
    };
    Some(RpnDecision {
        target,
        value: raw as f32 / max,
    })
}

/// Per-channel pending Bank Select state.
///
/// CC 0 (Bank MSB) and CC 32 (Bank LSB) are buffered here and folded into
/// the next ProgramChange on the same tick. If no PC follows, they are
/// flushed to automation_lanes at the end of the track.
#[derive(Default, Clone, Copy)]
struct PendingBank {
    msb: Option<(u8, u32)>, // (value, tick)
    lsb: Option<(u8, u32)>, // (value, tick)
}

fn parse_track(
    events: midly::EventIter,
    track_idx: usize,
    encoding: MidiImportEncoding,
    expected_notes: usize,
    rpn_decisions: &[Option<RpnDecision>],
    cancel: Option<&AtomicBool>,
    on_notes: &mut dyn FnMut(u64),
) -> Result<Option<TrackData>, MidiError> {
    let cancelled = || cancel_requested(cancel);
    if cancelled() {
        return Err(MidiError::Cancelled);
    }
    let mut pending_report = 0u64;
    let mut td = TrackData::new(0, 0);
    td.uuid = uuid::Uuid::new_v4().to_string();
    // NoteOn 数作上界（未配对 NoteOn 不会被计入音符），避免大轨 Vec 翻倍扩容。
    td.notes = Vec::with_capacity(expected_notes);

    let mut current_tick: u32 = 0;
    let mut current_port: u8 = 0;
    // (global_channel << 7 | key) -> 该通道该音高的 NoteOn 栈（LIFO 配对）。
    // 不能用 Vec + swap_remove：删除其他 key 会把末尾元素搬到空洞，
    // 破坏同音高重叠的音符相对顺序，导致 NoteOff 配错。
    let mut active_notes: HashMap<u16, Vec<ActiveNote>> = HashMap::new();
    let mut first_global_channel: Option<u8> = None;
    // Track whether this track carries any MIDI message. Conductor-only tracks
    // (meta events only, typical of SMF format-1 track 0) are skipped — their
    // tempo/time-sig were already collected by `collect_conductor`.
    let mut has_midi_message = false;

    // 预扫描阶段按全局状态机预先算好的 CC6/CC38 决策游标。
    let mut rpn_cursor = 0usize;

    // Pending Bank Select per channel (CC 0 / CC 32).
    let mut pending_bank: [PendingBank; 16] = [PendingBank::default(); 16];

    // ImageToMidi 颜色事件（伪装成 FF 0A Copyright meta）列表：
    // (channel, rgba)。channel = 0..15 指定通道，0x7F = 全部通道。
    let mut color_events: Vec<(u8, [f32; 4])> = Vec::new();

    // Accumulate automation events per target during parsing.
    // Key = (target_variant, controller_or_parameter).
    // We use a Vec<(AutomationTarget, AutomationEvent)> and sort at the end.
    let mut auto_events: Vec<(AutomationTarget, AutomationEvent)> = Vec::new();
    let mut events_seen = 0u32;

    for ev in events {
        events_seen = events_seen.wrapping_add(1);
        if events_seen & 0x3FF == 0 && cancelled() {
            return Err(MidiError::Cancelled);
        }
        let ev = ev?;
        current_tick += ev.delta.as_int();
        match ev.kind {
            midly::TrackEventKind::Meta(midly::MetaMessage::TrackName(name_bytes)) => {
                if td.name.is_empty() {
                    td.name = encoding.decode(name_bytes);
                }
            }
            midly::TrackEventKind::Meta(midly::MetaMessage::Lyric(text)) => {
                td.lyrics.push(yinhe_types::LyricsEvent {
                    tick: current_tick,
                    text: encoding.decode(text),
                });
            }
            midly::TrackEventKind::Meta(midly::MetaMessage::MidiPort(port)) => {
                current_port = port.as_int();
            }
            midly::TrackEventKind::Meta(midly::MetaMessage::MidiChannel(ch)) => {
                td.channel_prefix = Some(ch.as_int());
            }
            // ImageToMidi 私有颜色事件：FF 0A meta + 魔数 00 0F。
            // 0x0A 在 SMF 规范中未定义，midly 解析为 Unknown；
            // 非颜色事件的同类 meta 保持忽略。
            midly::TrackEventKind::Meta(midly::MetaMessage::Unknown(0x0A, text)) => {
                if let Some(ev) = parse_color_event(text) {
                    color_events.push(ev);
                }
            }
            midly::TrackEventKind::Midi { channel, message } => {
                has_midi_message = true;
                let ch_raw = channel.as_int();
                let global_ch = (current_port & 0x0F) << 4 | (ch_raw & 0x0F);
                if first_global_channel.is_none() {
                    first_global_channel = Some(global_ch);
                }

                match message {
                    midly::MidiMessage::NoteOn { key, vel } => {
                        let k = key.as_int();
                        let v = vel.as_int();
                        if v > 0 {
                            pending_report += 1;
                            if pending_report >= PARSE_PROGRESS_NOTE_BATCH {
                                on_notes(pending_report);
                                pending_report = 0;
                            }
                            let slot = (u16::from(global_ch) << 7) | u16::from(k);
                            active_notes.entry(slot).or_default().push(ActiveNote {
                                key: k,
                                velocity: v,
                                start_tick: current_tick,
                            });
                        } else {
                            // NoteOn with vel=0 == NoteOff
                            resolve_note_off(
                                k,
                                global_ch,
                                current_tick,
                                &mut active_notes,
                                &mut td.notes,
                            );
                        }
                    }
                    midly::MidiMessage::NoteOff { key, .. } => {
                        let k = key.as_int();
                        resolve_note_off(
                            k,
                            global_ch,
                            current_tick,
                            &mut active_notes,
                            &mut td.notes,
                        );
                    }
                    midly::MidiMessage::Controller { controller, value } => {
                        let cc = controller.as_int();
                        let val = value.as_int();
                        let ch_idx = ch_raw as usize;
                        match cc {
                            // RPN/NRPN 选择器由预扫描状态机消费，不落普通 CC lane。
                            98..=101 => {}
                            0 => {
                                // Bank MSB: buffer for potential PC folding
                                pending_bank[ch_idx].msb = Some((val, current_tick));
                            }
                            32 => {
                                // Bank LSB: buffer for potential PC folding
                                pending_bank[ch_idx].lsb = Some((val, current_tick));
                            }
                            6 | 38 => {
                                let decision =
                                    rpn_decisions.get(rpn_cursor).and_then(|d| d.clone());
                                rpn_cursor += 1;
                                if let Some(decision) = decision {
                                    upsert_automation_event(
                                        &mut auto_events,
                                        decision.target,
                                        current_tick,
                                        decision.value,
                                    );
                                } else {
                                    auto_events.push((
                                        AutomationTarget::CC { controller: cc },
                                        AutomationEvent {
                                            tick: current_tick,
                                            value: val as f32 / 127.0,
                                            ..Default::default()
                                        },
                                    ));
                                }
                            }
                            _ => {
                                // 所有 CC 保持低层事件（值归一化）：回放时广播给
                                // insert 链上订阅的效果器（内置 DSP 模块经
                                // handled_ccs 接管），同时走常规路径透传乐器插件。
                                // "谁消费 CC"由运行时订阅决定，不按 CC 号转换身份。
                                auto_events.push((
                                    AutomationTarget::CC { controller: cc },
                                    AutomationEvent {
                                        tick: current_tick,
                                        value: val as f32 / 127.0,
                                        ..Default::default()
                                    },
                                ));
                            }
                        }
                    }
                    midly::MidiMessage::ProgramChange { program } => {
                        let ch_idx = ch_raw as usize;
                        let bank_msb_val = pending_bank[ch_idx].msb;
                        let bank_lsb_val = pending_bank[ch_idx].lsb;
                        let bank_msb = bank_msb_val
                            .filter(|&(_, t)| t == current_tick)
                            .map(|(v, _)| v)
                            .unwrap_or(0xFF);
                        let bank_lsb = bank_lsb_val
                            .filter(|&(_, t)| t == current_tick)
                            .map(|(v, _)| v)
                            .unwrap_or(0xFF);
                        td.program_change.push(PcEvent {
                            tick: current_tick,
                            program: program.as_int(),
                            bank_msb,
                            bank_lsb,
                        });
                        // Clear pending bank values that were consumed (same tick)
                        if bank_msb_val.is_some_and(|(_, t)| t == current_tick) {
                            pending_bank[ch_idx].msb = None;
                        }
                        if bank_lsb_val.is_some_and(|(_, t)| t == current_tick) {
                            pending_bank[ch_idx].lsb = None;
                        }
                    }
                    midly::MidiMessage::PitchBend { bend } => {
                        auto_events.push((
                            AutomationTarget::PitchBend,
                            AutomationEvent {
                                tick: current_tick,
                                value: bend.0.as_int() as f32 / 16383.0,
                                ..Default::default()
                            },
                        ));
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    if cancelled() {
        return Err(MidiError::Cancelled);
    }
    if pending_report > 0 {
        on_notes(pending_report);
    }

    // Skip conductor-only tracks (no MIDI messages at all).
    if !has_midi_message {
        return Ok(None);
    }

    // Pin port/channel from first MIDI event seen, or default.
    let _ = track_idx; // (kept for future use)
    td.port = current_port;
    td.channel = first_global_channel.map(|gc| gc & 0x0F).unwrap_or(0);

    // 应用颜色事件：优先精确通道匹配，其次 0x7F 全通道通配，最后取第一个。
    // 颜色是音轨级属性，事件出现在音轨内任意位置都作用于整轨。
    if let Some((_, color)) = color_events
        .iter()
        .find(|(ch, _)| *ch == td.channel)
        .or_else(|| color_events.iter().find(|(ch, _)| *ch == 0x7F))
        .or_else(|| color_events.first())
    {
        td.color = *color;
    }

    // Flush pending bank values that were NOT consumed by a ProgramChange.
    // These become plain CC events so nothing is lost.
    for bank in pending_bank.iter() {
        if let Some((val, tick)) = bank.msb {
            auto_events.push((
                AutomationTarget::CC { controller: 0 },
                AutomationEvent {
                    tick,
                    value: val as f32 / 127.0,
                    ..Default::default()
                },
            ));
        }
        if let Some((val, tick)) = bank.lsb {
            auto_events.push((
                AutomationTarget::CC { controller: 32 },
                AutomationEvent {
                    tick,
                    value: val as f32 / 127.0,
                    ..Default::default()
                },
            ));
        }
    }

    // NoteEvent.id 由 YinModel::load_track_notes 统一分配，这里不需要预分配。
    // 在发号前按确定性顺序排序，使 ID 顺序不依赖 MIDI 字节流细节：
    //   1. start_tick 升序（位置）
    //   2. key 升序
    //   3. end_tick 降序（长度从大到小）
    //   4. velocity 降序
    // 平级音符的相对顺序不影响音乐内容；用不稳定排序避免几千万音符时
    // 稳定排序申请 O(N) 的临时缓冲（黑乐谱单轨可达数百 MB）。
    if cancelled() {
        return Err(MidiError::Cancelled);
    }
    td.notes.sort_unstable_by(|a, b| {
        a.start_tick
            .cmp(&b.start_tick)
            .then_with(|| a.key.cmp(&b.key))
            .then_with(|| b.end_tick.cmp(&a.end_tick))
            .then_with(|| b.velocity.cmp(&a.velocity))
    });
    if cancelled() {
        return Err(MidiError::Cancelled);
    }

    td.program_change.sort_by_key(|e| e.tick);

    // Build automation_lanes from accumulated events.
    // Sort by (target, tick) then group into lanes.
    auto_events.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.tick.cmp(&b.1.tick)));

    td.automation_lanes = group_automation_events(auto_events, td.port, td.channel, track_idx);

    if cancelled() {
        return Err(MidiError::Cancelled);
    }
    if pending_report > 0 {
        on_notes(pending_report);
    }
    Ok(Some(td))
}

/// Group sorted (target, event) pairs into AutomationLane vecs.
fn group_automation_events(
    events: Vec<(AutomationTarget, AutomationEvent)>,
    _port: u8,
    _channel: u8,
    track_idx: usize,
) -> Vec<AutomationLane> {
    if events.is_empty() {
        return Vec::new();
    }
    let mut lanes: Vec<AutomationLane> = Vec::new();
    let mut i = 0;
    while i < events.len() {
        let target = events[i].0.clone();
        let start = i;
        while i < events.len() && events[i].0 == target {
            i += 1;
        }
        let lane_events: Vec<AutomationEvent> = events[start..i].iter().map(|(_, e)| *e).collect();
        lanes.push(AutomationLane {
            target,
            track: track_idx as u16,
            events: lane_events,
        });
    }
    lanes
}

/// 写入/覆盖同 target 同 tick 的事件（MIDI 同 tick 后到者覆盖前者；
/// CC38 先于 CC6 到达时最终值由后到的 CC6 补齐高位）。
fn upsert_automation_event(
    auto_events: &mut Vec<(AutomationTarget, AutomationEvent)>,
    target: AutomationTarget,
    tick: u32,
    value: f32,
) {
    if let Some((_, last)) = auto_events
        .iter_mut()
        .rev()
        .find(|(t, e)| *t == target && e.tick == tick)
    {
        last.value = value;
    } else {
        auto_events.push((
            target,
            AutomationEvent {
                tick,
                value,
                ..Default::default()
            },
        ));
    }
}

/// Match a NoteOff (or NoteOn vel=0) to the most recent matching NoteOn.
fn resolve_note_off(
    key: u8,
    global_ch: u8,
    end_tick: u32,
    active: &mut HashMap<u16, Vec<ActiveNote>>,
    notes: &mut Vec<NoteEvent>,
) {
    let slot = (u16::from(global_ch) << 7) | u16::from(key);
    let pop = active.get_mut(&slot).and_then(|stack| stack.pop());
    let Some(n) = pop else {
        return;
    };
    if active.get(&slot).is_some_and(|stack| stack.is_empty()) {
        active.remove(&slot);
    }
    notes.push(NoteEvent {
        id: 0, // 由 YinModel::load_track_notes 统一分配
        start_tick: n.start_tick,
        end_tick,
        key: n.key,
        velocity: n.velocity,
    });
}
