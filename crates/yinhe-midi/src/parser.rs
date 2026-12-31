//! Parse Standard MIDI File bytes directly into a `yinhe_core::YinModel`.
//!
//! 读取路径使用自研 [`crate::smf`] 字节解析器，不构建全量事件对象：
//! 第一遍为轻量结构扫描（指挥事件、RPN 选择器原文、按轨/按音高计数），
//! 第二遍各轨并行单次解码并完成 NoteOn/NoteOff 配对、控制器与 RPN 决策、
//! 轨道内音符排序，再批量写入 `NoteLoader`。
//!
//! Control events are unified into `AutomationLane` — one lane per
//! parameter per track. Pitch Bend / standard RPN / NRPN / CC all stay
//! MIDI-native targets (`PitchBend` / `Rpn` / `Nrpn` / `CC`); values are
//! normalized 0..1 over each target's binding max.

use std::collections::HashMap;
use std::path::Path;

use rayon::prelude::*;

use yinhe_core::SysexEvent;
use yinhe_core::tick_order::{OrderAux, OrderedAux, TickOrder};
use yinhe_core::{
    ArtistRef, ConductorData, NoteInput, NoteLoader, PcEvent, ProjectMeta, TrackData, TrackKind,
    YinModel,
};
use yinhe_types::midi_interpret::{RpnCcOutcome, RpnDecoder, RpnMode};
use yinhe_types::{
    AutomationEvent, AutomationLane, AutomationTarget, KEY_COUNT, SegmentShape, TimeSigEvent,
};

use crate::encoding::MidiImportEncoding;
use crate::error::MidiError;
use crate::smf::{SmfTiming, TrackSink, parse_smf, walk_track};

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

/// Parse a .mid file from disk.
pub fn parse_path(path: impl AsRef<Path>) -> Result<YinModel, MidiError> {
    parse_file_with_encoding(path, MidiImportEncoding::Utf8, |_| {})
}

/// Parse a .mid file from disk with a chosen track-name encoding and progress callback.
///
/// 用只读 mmap 把文件页直接交给自研 SMF 解析器：大 MIDI 不额外复制一份匿名堆内存，
/// 文件页在系统内存压力下也可回收。mmap 失败（空文件/特殊文件）回退到
/// `fs::read`，行为与旧实现一致。
pub fn parse_file_with_encoding(
    path: impl AsRef<Path>,
    encoding: MidiImportEncoding,
    progress: impl FnMut(LoadProgress) + Send,
) -> Result<YinModel, MidiError> {
    yinhe_memtrace::with_tag(yinhe_memtrace::AllocTag::Midi, || {
        let path = path.as_ref();
        let map = std::fs::File::open(path).and_then(|file| {
            if file.metadata()?.len() == 0 {
                return Err(std::io::Error::other("empty file"));
            }
            // SAFETY: 只读映射，解析期间不修改文件。
            unsafe { memmap2::MmapOptions::new().map(&file) }
        });
        match map {
            Ok(map) => parse_bytes_with_encoding(&map, encoding, progress),
            Err(_) => {
                // 打开失败时交给 fs::read 报真实错误；空文件则由 SMF 解析统一报格式错误。
                let data = std::fs::read(path)?;
                parse_bytes_with_encoding(&data, encoding, progress)
            }
        }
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
    mut progress: impl FnMut(LoadProgress) + Send,
) -> Result<YinModel, MidiError> {
    yinhe_memtrace::with_tag(yinhe_memtrace::AllocTag::Midi, || {
        progress(LoadProgress {
            current_track: 0,
            total_tracks: 0,
            notes_done: 0,
            notes_total: 0,
            fraction: 0.0,
        });
        // 只切出 header + MTrk 字节切片，不构建事件树，也不依赖 midly。
        let smf = parse_smf(data)?;
        let ticks_per_beat = match smf.header.timing {
            SmfTiming::Metrical(t) => u32::from(t),
            SmfTiming::Timecode { .. } => TIMECODE_FALLBACK_TPB,
        };
        let total_tracks = smf.tracks.len();

        // Pass 1：按轨并行做轻量结构扫描，只统计计数/收集指挥元信息与 RPN 原文，
        // 不配对音符、不构建自动化 lane。结果按原轨序归并，保持全局语义。
        let scans: Vec<TrackScan> = smf
            .tracks
            .par_iter()
            .enumerate()
            .map(|(track_idx, track)| scan_track(track, track_idx, encoding))
            .collect();
        let collected = merge_conductor(scans, total_tracks);
        let conductor = collected.conductor;
        let cond_meta = collected.meta;
        let per_key_count = collected.per_key_count;
        let per_track_count = collected.per_track_count;
        let rpn_decisions = collected.rpn_decisions;
        let kar_lyrics_by_track = collected.kar_lyrics_by_track;
        let notes_total: u64 = per_track_count.iter().map(|&n| n as u64).sum();
        progress(LoadProgress {
            current_track: 0,
            total_tracks: 0,
            notes_done: 0,
            notes_total,
            fraction: 0.05,
        });

        // Pass 2: per-track parse → TrackData, run in parallel across tracks.
        // Each track parses independently (all state in parse_track is local),
        // so we fan the track slices out with rayon and gather in original order.
        // Skip "conductor-only" tracks: those with no MIDI messages at all
        // (only meta events). Typical of SMF format-1 files where track 0 is a
        // conductor track.
        let done = std::sync::atomic::AtomicUsize::new(0);
        let notes_done = std::sync::atomic::AtomicU64::new(0);
        let progress = std::sync::Mutex::new(progress);

        // 音符按批并行解析后立刻写入最终存储并释放该批解析期音符，
        // 避免全部轨道暂存与最终存储两份同时常驻。
        // 批大小取并行度的固定倍数：批次内按轨并行，批间按原轨序汇入
        // NoteLoader（全局 id 顺序与轨序一致）；每轨笔记内部保持 NoteOn
        // 顺序（起点天然非降序），不再做整轨排序。
        // 轨道统计槽位含预置的 0 号 Master；finish 会按最终轨数截断。
        let mut loader = NoteLoader::new(total_tracks + 1, 1, per_key_count);
        let mut merged_sysex: Vec<SysexEvent> = Vec::new();
        let mut tracks: Vec<TrackData> = Vec::with_capacity(total_tracks + 1);
        // MIDI 解析保留的轨道都不带 Master 角色，最终轨序固定为 Master 在前、
        // 内容轨按原轨序从 1 开始。提前预置，入桶与 lane 直接使用最终轨号，
        // 避免解析完 ensure_conductor_track 改写全部音符轨号后再全量重算统计。
        let mut master = TrackData::new(0, 0);
        master.name = "Master".to_string();
        master.kind = TrackKind::Master;
        tracks.push(master.clone());
        let batch_tracks = rayon::current_num_threads().max(1) * 4;
        // 与 NoteLoader::feed_auto_tracks 的发号顺序保持一致：按批/轨序累计，
        // 把 TickOrder 的本地音符槽位转换为全局 note id（0 = 已丢弃槽位）。
        let mut next_order_note_id = 1u32;
        for (batch_idx, batch) in smf.tracks.chunks(batch_tracks).enumerate() {
            let base_track = batch_idx * batch_tracks;
            let parsed: Vec<Option<ParsedTrack>> = batch
                .par_iter()
                .enumerate()
                .map(|(i, track_bytes)| {
                    let track_idx = base_track + i;
                    let expected = per_track_count.get(track_idx).copied().unwrap_or(0) as usize;
                    let decisions = rpn_decisions
                        .get(track_idx)
                        .map(Vec::as_slice)
                        .unwrap_or(&[]);
                    let kar_lyrics = kar_lyrics_by_track
                        .get(&track_idx)
                        .map(Vec::as_slice)
                        .unwrap_or(&[]);
                    let r = parse_track(
                        track_bytes,
                        track_idx,
                        encoding,
                        expected,
                        decisions,
                        kar_lyrics,
                        &mut |batch: u64| {
                            let d = notes_done
                                .fetch_add(batch, std::sync::atomic::Ordering::Relaxed)
                                + batch;
                            let ratio = (d as f32 / notes_total.max(1) as f32).min(1.0);
                            if let Ok(mut p) = progress.lock() {
                                p(LoadProgress {
                                    current_track: done.load(std::sync::atomic::Ordering::Relaxed),
                                    total_tracks,
                                    notes_done: d.min(notes_total),
                                    notes_total,
                                    fraction: 0.05 + ratio * 0.75,
                                });
                            }
                        },
                    );
                    let n = done.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                    if let Ok(mut p) = progress.lock() {
                        let ratio = (notes_done.load(std::sync::atomic::Ordering::Relaxed) as f32
                            / notes_total.max(1) as f32)
                            .min(1.0);
                        p(LoadProgress {
                            current_track: n,
                            total_tracks,
                            notes_done: notes_done
                                .load(std::sync::atomic::Ordering::Relaxed)
                                .min(notes_total),
                            notes_total,
                            fraction: 0.05 + ratio * 0.75,
                        });
                    }
                    r
                })
                .collect();

            // 保持原轨顺序：最终轨号 = 保留下来的轨道在 tracks 中的位置。
            let mut kept_notes: Vec<(u16, Vec<NoteInput>)> = Vec::with_capacity(parsed.len());
            for parsed_track in parsed.into_iter().flatten() {
                let ParsedTrack {
                    data: td,
                    notes,
                    sysex_events,
                    source_index,
                    has_midi_message,
                    absorbable_into_master,
                } = parsed_track;
                let mut td = td;
                if absorbable_into_master && source_index == 0 {
                    // 源轨 0 只有全局 Meta/纯空/纯名称/纯歌词：由 Master 承载其源轨身份
                    // 与轨尾，避免额外附加一条合成空指挥轨；全局事件已进 conductor。
                    master.source_index = Some(0);
                    master.source_end_tick = td.source_end_tick;
                    master.port = td.port;
                    master.channel = td.channel;
                    master.channel_prefix = td.channel_prefix;
                    master.color = td.color;
                    // 若源轨 0 含歌词，已由 conductor.lyrics 统一承载，不重复写入 Master。
                    tracks[0] = master.clone();
                    continue;
                }
                let _ = has_midi_message;
                // 保留原始轨名（含空名）；显示层的未命名回退不写回数据。
                // 直接用最终 model 轨号（含预置 Master 的偏移），不依赖后处理改号。
                let track_idx = tracks.len() as u16;
                let order_note_base = next_order_note_id;
                next_order_note_id =
                    next_order_note_id.saturating_add(notes.len().min(u32::MAX as usize) as u32);
                for order in &mut td.tick_orders {
                    for id in &mut order.notes {
                        *id = if *id == u32::MAX {
                            0
                        } else {
                            order_note_base.saturating_add(*id)
                        };
                    }
                }
                for lane in td.automation_lanes.iter_mut() {
                    lane.track = track_idx;
                }
                tracks.push(td);
                kept_notes.push((track_idx, notes));
                for mut sx in sysex_events {
                    sx.track = track_idx;
                    merged_sysex.push(sx);
                }
            }
            let batch_feeds: Vec<(u16, &[NoteInput])> = kept_notes
                .iter()
                .map(|(track_idx, notes)| (*track_idx, notes.as_slice()))
                .collect();
            loader.feed_auto_tracks(&batch_feeds);
        }

        if let Ok(mut p) = progress.lock() {
            p(LoadProgress {
                current_track: done.load(std::sync::atomic::Ordering::Relaxed),
                total_tracks,
                notes_done: notes_total,
                notes_total,
                fraction: 0.80,
            });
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
            language: cond_meta.language,
            ..ProjectMeta::default()
        };

        merged_sysex.sort_by_key(|e| (e.tick, e.track));
        let mut model = YinModel {
            sysex_events: merged_sysex,
            conductor: std::sync::Arc::new(conductor),
            tracks: tracks.into_iter().map(std::sync::Arc::new).collect(),
            meta,
            ..Default::default()
        };
        model.ensure_sysex_ids();
        loader.finish_with_progress(&mut model, |done_notes| {
            let ratio = (done_notes as f32 / notes_total.max(1) as f32).min(1.0);
            if let Ok(mut p) = progress.lock() {
                p(LoadProgress {
                    current_track: total_tracks,
                    total_tracks,
                    notes_done: done_notes,
                    notes_total,
                    fraction: 0.80 + ratio * 0.15,
                });
            }
        });
        // 自动化事件 id 不落盘：解析后统一发号（会话内身份，选择集/undo 用）。
        // 保留同 lane 同 tick 的重复 CC/控制事件，保持原始 MIDI 控制事件流往返计数一致；
        // 同 tick 的语义仍是后到值覆盖（事件顺序稳定保留）。
        model.renumber_automation_ids_keep_duplicates();
        // loader 已经写入完整统计与有序桶，这里只需让缓存知道所有 key 变了；
        // 不再跑一次全量 rebuild（旧路径会多扫 1 亿音符）。
        model.refresh_tempo_map();
        model.bump_all_note_revisions();

        // Purge mimalloc free pages: after load_track_notes drops the
        // per-track temporary Vecs, many pages are idle in mimalloc's
        // free list.  This hint tells it to munmap them back to the OS,
        // reducing RSS without affecting future allocations.
        yinhe_memtrace::purge_free_pages();

        if let Ok(mut p) = progress.lock() {
            p(LoadProgress {
                current_track: total_tracks,
                total_tracks,
                notes_done: notes_total,
                notes_total,
                fraction: 1.0,
            });
        }

        Ok(model)
    })
}

// =========================================================
//  Pass 1: lightweight structural scan (parallel per track)
// =========================================================

/// 一轨的轻量扫描结果：只收集指挥元信息、计数和 RPN 原始事件。
struct TrackScan {
    tempo: Vec<AutomationEvent>,
    time_sig: Vec<TimeSigEvent>,
    key_sig: Vec<yinhe_types::KeySigEvent>,
    markers: Vec<yinhe_types::MarkerEvent>,
    /// 仅 0 号轨的 FF 05 歌词进入 conductor。
    lyrics: Vec<yinhe_types::LyricsEvent>,
    /// 0 号轨首个 FF 03 文本（空也算）作为 song title。
    first_track_name: Option<String>,
    /// KAR 扫描：首个非空 FF 03 文本与全部 FF 01 文本。
    kar_name: String,
    texts: Vec<(u32, String)>,
    has_lyric: bool,
    /// 仅 0 号轨的非空不重复 Copyright。
    artists: Vec<String>,
    per_key_count: [u32; KEY_COUNT],
    note_count: u32,
    rpn_raw: Vec<RpnRawEvent>,
}

struct ScanSink<'a> {
    track_idx: usize,
    encoding: MidiImportEncoding,
    scan: &'a mut TrackScan,
    current_port: u8,
    rpn_seq: u32,
}

fn scan_track(track: &[u8], track_idx: usize, encoding: MidiImportEncoding) -> TrackScan {
    let mut scan = TrackScan {
        tempo: Vec::new(),
        time_sig: Vec::new(),
        key_sig: Vec::new(),
        markers: Vec::new(),
        lyrics: Vec::new(),
        first_track_name: None,
        kar_name: String::new(),
        texts: Vec::new(),
        has_lyric: false,
        artists: Vec::new(),
        per_key_count: [0; KEY_COUNT],
        note_count: 0,
        rpn_raw: Vec::new(),
    };
    let mut sink = ScanSink {
        track_idx,
        encoding,
        scan: &mut scan,
        current_port: 0,
        rpn_seq: 0,
    };
    walk_track(track, &mut sink);
    scan
}

impl TrackSink for ScanSink<'_> {
    #[inline]
    fn channel(&mut self, tick: u32, status: u8, data: [u8; 2]) {
        let kind = status & 0xF0;
        if kind == 0xB0 {
            let cc = data[0];
            if matches!(cc, 6 | 38 | 96 | 97 | 98..=101 | 121) {
                let channel = status & 0x0F;
                let global_ch = ((self.current_port & 0x0F) << 4) | channel;
                self.scan.rpn_raw.push(RpnRawEvent {
                    tick,
                    track_idx: self.track_idx,
                    seq: self.rpn_seq,
                    global_ch,
                    cc,
                    value: data[1],
                });
            }
            self.rpn_seq = self.rpn_seq.wrapping_add(1);
        } else if kind == 0x90 && data[1] > 0 {
            let key = usize::from(data[0]);
            if key < KEY_COUNT {
                self.scan.per_key_count[key] += 1;
                self.scan.note_count += 1;
            }
        }
    }

    #[inline]
    fn meta(&mut self, tick: u32, kind: u8, payload: &[u8]) {
        match kind {
            0x01 => {
                let text = self.encoding.decode(payload);
                self.scan.texts.push((tick, text));
            }
            0x02 if self.track_idx == 0 => {
                let decoded = self.encoding.decode(payload);
                let decoded = decoded.trim();
                if !decoded.is_empty() && !self.scan.artists.iter().any(|a| a == decoded) {
                    self.scan.artists.push(decoded.to_string());
                }
            }
            0x03 => {
                let decoded = self.encoding.decode(payload);
                if self.scan.first_track_name.is_none() {
                    self.scan.first_track_name = Some(decoded.clone());
                }
                if self.scan.kar_name.is_empty() {
                    self.scan.kar_name = decoded;
                }
            }
            0x05 => {
                self.scan.has_lyric = true;
                if self.track_idx == 0 {
                    self.scan.lyrics.push(yinhe_types::LyricsEvent {
                        tick,
                        text: self.encoding.decode(payload),
                    });
                }
            }
            0x06 | 0x07 => {
                self.scan.markers.push(yinhe_types::MarkerEvent {
                    tick,
                    text: self.encoding.decode(payload),
                });
            }
            0x21 if !payload.is_empty() => {
                self.current_port = payload[0] & 0x7F;
            }
            0x51 if payload.len() >= 3 => {
                let mpq = (u32::from(payload[0]) << 16
                    | u32::from(payload[1]) << 8
                    | u32::from(payload[2])) as u64;
                // 24-bit 最大 MPQ = MIDI 的最低可行 BPM：约定为 0 BPM
                //“跳转”标记，模型内部用 0 表示。
                let bpm = if mpq == 0 {
                    120.0
                } else if mpq == 0x00FF_FFFF {
                    0.0
                } else {
                    60_000_000.0 / mpq as f64
                };
                // MIDI 导入一律使用 Step（保留 MIDI 原生语义）。
                self.scan.tempo.push(AutomationEvent {
                    id: 0,
                    tick,
                    value: bpm as f32,
                    shape: SegmentShape::Step,
                });
            }
            0x58 if payload.len() >= 4 => {
                self.scan.time_sig.push(TimeSigEvent {
                    tick,
                    numerator: payload[0],
                    denominator: payload[1],
                });
            }
            0x59 if payload.len() >= 2 => {
                let sf = payload[0] as i8;
                let mi = if payload[1] != 0 { 1 } else { 0 };
                let (root, scale) = yinhe_types::from_midi_sf_mi(sf, mi);
                self.scan
                    .key_sig
                    .push(yinhe_types::KeySigEvent { tick, root, scale });
            }
            _ => {}
        }
    }
}

// =========================================================
//  Conductor merge (across tracks)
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
    /// track 0 的首个 TrackName（FF 03）。
    song_title: Option<String>,
    /// track 0 的全部 Copyright（FF 02）；每个非空事件对应一位艺术家。
    artists: Vec<String>,
    /// KAR `@L` 识别的语言码（普通 MIDI 为空）。
    language: String,
}

struct ConductorPass {
    conductor: ConductorData,
    meta: ConductorMeta,
    per_key_count: [u32; KEY_COUNT],
    per_track_count: Vec<u32>,
    rpn_decisions: Vec<Vec<Option<RpnDecision>>>,
    /// KAR FF 01 歌词：原轨下标 → 歌词（无 KAR 标记或已有 FF 05 时为空）。
    kar_lyrics_by_track: std::collections::HashMap<usize, Vec<yinhe_types::LyricsEvent>>,
}

fn merge_conductor(scans: Vec<TrackScan>, track_count: usize) -> ConductorPass {
    let mut tempo_events: Vec<AutomationEvent> = Vec::new();
    let mut time_sig: Vec<TimeSigEvent> = Vec::new();
    let mut key_sig: Vec<yinhe_types::KeySigEvent> = Vec::new();
    let mut markers: Vec<yinhe_types::MarkerEvent> = Vec::new();
    let mut lyrics: Vec<yinhe_types::LyricsEvent> = Vec::new();
    let mut per_key_count = [0u32; KEY_COUNT];
    let mut per_track_count: Vec<u32> = Vec::with_capacity(track_count);
    let mut rpn_events: Vec<RpnRawEvent> = Vec::new();
    let mut kar_scans: Vec<crate::kar::KarTrackScan> = Vec::with_capacity(track_count);
    let mut song_title: Option<String> = None;
    let mut artists: Vec<String> = Vec::new();

    for (track_idx, mut scan) in scans.into_iter().enumerate() {
        tempo_events.append(&mut scan.tempo);
        time_sig.append(&mut scan.time_sig);
        key_sig.append(&mut scan.key_sig);
        markers.append(&mut scan.markers);
        lyrics.append(&mut scan.lyrics);
        for (total, count) in per_key_count.iter_mut().zip(scan.per_key_count) {
            *total = total.saturating_add(count);
        }
        per_track_count.push(scan.note_count);
        rpn_events.append(&mut scan.rpn_raw);
        if track_idx == 0 {
            song_title = scan.first_track_name.take();
            artists = std::mem::take(&mut scan.artists);
        }
        kar_scans.push(crate::kar::KarTrackScan {
            name: std::mem::take(&mut scan.kar_name),
            texts: std::mem::take(&mut scan.texts),
            has_lyric: scan.has_lyric,
        });
    }

    let mut language = String::new();
    let mut kar_lyrics_by_track = std::collections::HashMap::new();
    if let Some(kar) = crate::kar::extract(&kar_scans) {
        // KAR `@T` 是显式的歌曲标题/作者；比轨名更可信。
        if let Some(title) = kar.title {
            song_title = Some(title);
        }
        for artist in kar.artists {
            if !artist.trim().is_empty() && !artists.iter().any(|a| a == &artist) {
                artists.push(artist);
            }
        }
        language = kar.language;
        kar_lyrics_by_track = kar.lyrics_by_track;
    }

    dedup_conductor_keep_last(&mut tempo_events, |e| e.tick);
    dedup_conductor_keep_last(&mut time_sig, |e| e.tick);
    dedup_conductor_keep_last(&mut key_sig, |e| e.tick);
    markers.sort_by_key(|e| e.tick);
    lyrics.sort_by_key(|e| e.tick);

    // 全局重放 RPN/NRPN 选择与 Data Entry：先按绝对 tick、再按轨序（同 tick
    // 跨轨时以轨顺序作为确定性先后）处理，跨轨同通道共享选择器状态。
    rpn_events.sort_by_key(|e| (e.tick, e.track_idx, e.seq));
    let mut rpn_decisions: Vec<Vec<Option<RpnDecision>>> = vec![Vec::new(); track_count];
    let mut channel_rpn = [RpnDecoder::default(); 256];
    for ev in rpn_events {
        let state = &mut channel_rpn[usize::from(ev.global_ch)];
        match state.handle_cc(ev.cc, ev.value) {
            RpnCcOutcome::DataEntry {
                mode,
                parameter,
                data_msb,
                data_lsb,
                ..
            } => {
                if let Some(decisions) = rpn_decisions.get_mut(ev.track_idx) {
                    let max = RpnDecoder::data_entry_max(mode, parameter);
                    let raw = if max <= 127.0 {
                        u16::from(data_msb)
                    } else {
                        (u16::from(data_msb) << 7) | u16::from(data_lsb)
                    };
                    let target = match mode {
                        RpnMode::Rpn => AutomationTarget::Rpn { parameter },
                        RpnMode::Nrpn => AutomationTarget::Nrpn { parameter },
                    };
                    decisions.push(Some(RpnDecision {
                        target,
                        value: raw as f32 / max,
                    }));
                }
            }
            RpnCcOutcome::PlainCc {
                controller: 6 | 38 | 96 | 97,
                ..
            } => {
                if let Some(decisions) = rpn_decisions.get_mut(ev.track_idx) {
                    decisions.push(None);
                }
            }
            _ => {}
        }
    }

    ConductorPass {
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
            language,
        },
        per_key_count,
        per_track_count,
        rpn_decisions,
        kar_lyrics_by_track,
    }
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

/// 每个全局通道（端口 4 位 + 通道 4 位，共 0..=255）的 128 个音高配对栈，
/// 存 `notes` 中的音符下标。懒创建并保留空栈至轨解析结束，避免密集短音符
/// 反复分配/删除栈。
type PitchStacks = Box<[Vec<u32>; 128]>;

/// 单条轨道的解析产物：轨道元数据与解析期音符列表。
struct ParsedTrack {
    data: TrackData,
    notes: Vec<NoteInput>,
    sysex_events: Vec<SysexEvent>,
    /// 原始 SMF MTrk 序号（0 起）。
    source_index: u16,
    /// 该轨是否有通道消息或 SysEx（纯 Meta 轨为 false）。
    has_midi_message: bool,
    /// 源轨 0 纯 Meta/空轨，可由 Master 承载源身份。
    absorbable_into_master: bool,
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

/// 可供折叠的 Bank Select 连续块（同一轨/通道/tick、CC0 在前、至多各一次）。
///
/// 只有紧邻 PC 之前、且能由 `PcEvent` 无损展开的块才折叠；其他 Bank 事件
/// 立即冲入普通 CC lane，保持原 tick、归属与相对顺序。
struct PendingBank {
    channel: u8,
    tick: u32,
    /// `(value, order_token_index)`
    msb: Option<(u8, usize)>,
    lsb: Option<(u8, usize)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RawOrderKind {
    Pc,
    Cc(u8),
    Rpn(u16),
    Nrpn(u16),
    PitchBend,
    SysEx,
}

impl RawOrderKind {
    fn canonical_rank(self) -> (u8, u16) {
        use yinhe_core::tick_order::{
            CANONICAL_CC, CANONICAL_NRPN, CANONICAL_PC, CANONICAL_PITCH_BEND, CANONICAL_RPN,
            CANONICAL_SYSEX,
        };
        match self {
            // 与实时派发/CLI 共用的默认规范：SysEx → CC → RPN → NRPN → PC → PB。
            RawOrderKind::SysEx => (CANONICAL_SYSEX, 0),
            RawOrderKind::Cc(cc) => (CANONICAL_CC, u16::from(cc)),
            RawOrderKind::Rpn(p) => (CANONICAL_RPN, p),
            RawOrderKind::Nrpn(p) => (CANONICAL_NRPN, p),
            RawOrderKind::Pc => (CANONICAL_PC, 0),
            RawOrderKind::PitchBend => (CANONICAL_PITCH_BEND, 0),
        }
    }
}

struct RawOrderToken {
    notes_before: u32,
    kind: RawOrderKind,
    removed: bool,
}

/// 单轨同 tick 秩序采集器：只在当前 tick 暂存轻量 token，tick 结束时仅对
/// 偏离默认顺序的 tick 生成 [`TickOrder`]；不逐音符持久化序号。
#[derive(Default)]
struct OrderRecorder {
    current_tick: Option<u32>,
    /// 当前 tick 开始时 `notes` 的长度（本地 NoteInput 下标基准）。
    tick_note_base: u32,
    note_count: u32,
    tokens: Vec<RawOrderToken>,
}

impl OrderRecorder {
    fn start_tick(&mut self, tick: u32, note_base: u32) {
        self.current_tick = Some(tick);
        self.tick_note_base = note_base;
        self.note_count = 0;
        self.tokens.clear();
    }

    fn note_on(&mut self) {
        self.note_count = self.note_count.saturating_add(1);
    }

    fn push_aux(&mut self, kind: RawOrderKind) -> usize {
        let idx = self.tokens.len();
        self.tokens.push(RawOrderToken {
            notes_before: self.note_count,
            kind,
            removed: false,
        });
        idx
    }

    fn remove_token(&mut self, idx: usize) {
        if let Some(tok) = self.tokens.get_mut(idx) {
            tok.removed = true;
        }
    }

    fn finish_tick(&mut self) -> Option<TickOrder> {
        let tick = self.current_tick.take()?;
        let tokens = std::mem::take(&mut self.tokens);
        let tick_note_count = self.note_count;
        self.note_count = 0;
        let live: Vec<&RawOrderToken> = tokens.iter().filter(|t| !t.removed).collect();
        if live.is_empty() {
            return None;
        }
        let mut cc_counts = [0u16; 128];
        let mut pb_count = 0u16;
        let mut pc_count = 0u16;
        let mut rpn_counts: HashMap<u16, u16> = HashMap::new();
        let mut nrpn_counts: HashMap<u16, u16> = HashMap::new();
        let mut sys_count = 0u16;
        let mut aux = Vec::with_capacity(live.len());
        for tok in &live {
            let event = match tok.kind {
                RawOrderKind::Pc => {
                    let ordinal = pc_count;
                    pc_count = pc_count.saturating_add(1);
                    OrderAux::ProgramChange { ordinal }
                }
                RawOrderKind::Cc(cc) => {
                    let ordinal = cc_counts[usize::from(cc)];
                    cc_counts[usize::from(cc)] = ordinal.saturating_add(1);
                    OrderAux::Cc {
                        controller: cc,
                        ordinal,
                    }
                }
                RawOrderKind::Rpn(p) => {
                    let ordinal = *rpn_counts.entry(p).or_insert(0);
                    *rpn_counts.get_mut(&p).unwrap() = ordinal.saturating_add(1);
                    OrderAux::Rpn {
                        parameter: p,
                        ordinal,
                    }
                }
                RawOrderKind::Nrpn(p) => {
                    let ordinal = *nrpn_counts.entry(p).or_insert(0);
                    *nrpn_counts.get_mut(&p).unwrap() = ordinal.saturating_add(1);
                    OrderAux::Nrpn {
                        parameter: p,
                        ordinal,
                    }
                }
                RawOrderKind::PitchBend => {
                    let ordinal = pb_count;
                    pb_count = pb_count.saturating_add(1);
                    OrderAux::PitchBend { ordinal }
                }
                RawOrderKind::SysEx => {
                    let ordinal = sys_count;
                    sys_count = sys_count.saturating_add(1);
                    OrderAux::SysEx { ordinal }
                }
            };
            aux.push(OrderedAux {
                notes_before: tok.notes_before,
                event,
            });
        }
        // 与默认规范比较：所有 aux 在 notes 之前，且 aux 顺序为 lane（目标排序）
        // 之后接 PC（PC 相对顺序不变）。相同则无需记录。
        let all_notes_zero = aux.iter().all(|a| a.notes_before == 0);
        // 稳定排序：同类事件（含多个 PC、同控制器重复 CC）仍保持原始相对顺序。
        let mut canonical: Vec<RawOrderKind> = live.iter().map(|t| t.kind).collect();
        canonical.sort_by_key(|k| k.canonical_rank());
        let actual: Vec<RawOrderKind> = live.iter().map(|t| t.kind).collect();
        if all_notes_zero && actual == canonical {
            return None;
        }
        // 仅当控制事件夹在多个音符之间（0 < notes_before < note_count）时，
        // 才需要保存该 tick 的 NoteOn 身份顺序；否则不存音符列表。
        let needs_note_identity = live
            .iter()
            .any(|t| t.notes_before > 0 && t.notes_before < tick_note_count);
        let notes = if needs_note_identity {
            let base = self.tick_note_base;
            (0..tick_note_count)
                .map(|i| base.saturating_add(i))
                .collect()
        } else {
            Vec::new()
        };
        Some(TickOrder { tick, aux, notes })
    }
}

struct TrackParserSink<'a, F: FnMut(u64)> {
    td: TrackData,
    notes: Vec<NoteInput>,
    encoding: MidiImportEncoding,
    rpn_decisions: &'a [Option<RpnDecision>],
    on_notes: &'a mut F,
    pending_report: u64,
    current_port: u8,
    first_global_channel: Option<u8>,
    has_midi_message: bool,
    rpn_cursor: usize,
    pending_bank: Option<PendingBank>,
    order_tick: Option<u32>,
    order: OrderRecorder,
    color_events: Vec<(u8, [f32; 4])>,
    auto_events: Vec<(AutomationTarget, AutomationEvent)>,
    sysex_events: Vec<SysexEvent>,
    active_notes: [Option<PitchStacks>; 256],
    active_count: usize,
    /// 原始 MTrk 最后一个事件的 tick（EndOfTrack 事件也计入）。
    end_tick: u32,
}

impl<F: FnMut(u64)> TrackParserSink<'_, F> {
    #[inline]
    fn begin_tick(&mut self, tick: u32) {
        self.end_tick = self.end_tick.max(tick);
        if self.order_tick == Some(tick) {
            return;
        }
        self.flush_pending_bank();
        if let Some(order) = self.order.finish_tick() {
            self.td.tick_orders.push(order);
        }
        let note_base = self.notes.len() as u32;
        self.order.start_tick(tick, note_base);
        self.order_tick = Some(tick);
    }

    fn push_cc_lane(&mut self, cc: u8, val: u8, tick: u32) {
        self.auto_events.push((
            AutomationTarget::CC { controller: cc },
            AutomationEvent {
                tick,
                value: val as f32 / 127.0,
                ..Default::default()
            },
        ));
    }

    fn flush_bank_block(&mut self, block: PendingBank) {
        if let Some((val, _)) = block.msb {
            self.push_cc_lane(0, val, block.tick);
        }
        if let Some((val, _)) = block.lsb {
            self.push_cc_lane(32, val, block.tick);
        }
    }

    fn flush_pending_bank(&mut self) {
        if let Some(block) = self.pending_bank.take() {
            self.flush_bank_block(block);
        }
    }

    fn finish_orders(&mut self) {
        self.flush_pending_bank();
        if let Some(order) = self.order.finish_tick() {
            self.td.tick_orders.push(order);
        }
    }
}

fn order_kind_for_target(target: &AutomationTarget) -> Option<RawOrderKind> {
    match target {
        AutomationTarget::CC { controller } => Some(RawOrderKind::Cc(*controller)),
        AutomationTarget::PitchBend => Some(RawOrderKind::PitchBend),
        AutomationTarget::Rpn { parameter } => Some(RawOrderKind::Rpn(*parameter)),
        AutomationTarget::Nrpn { parameter } => Some(RawOrderKind::Nrpn(*parameter)),
        _ => None,
    }
}

impl<F: FnMut(u64)> TrackSink for TrackParserSink<'_, F> {
    #[inline]
    fn sysex(&mut self, current_tick: u32, status: u8, data: &[u8]) {
        self.begin_tick(current_tick);
        self.has_midi_message = true;
        self.order.push_aux(RawOrderKind::SysEx);
        self.sysex_events.push(SysexEvent {
            tick: current_tick,
            track: 0, // 由汇总循环改写为最终 model 轨号
            status,
            data: data.to_vec(),
            id: 0,
        });
    }

    #[inline]
    fn channel(&mut self, current_tick: u32, status: u8, data: [u8; 2]) {
        self.begin_tick(current_tick);
        self.has_midi_message = true;
        let ch_raw = status & 0x0F;
        let global_ch = ((self.current_port & 0x0F) << 4) | (ch_raw & 0x0F);
        if self.first_global_channel.is_none() {
            self.first_global_channel = Some(global_ch);
        }
        match status & 0xF0 {
            0x90 => {
                self.flush_pending_bank();
                let key = data[0];
                let vel = data[1];
                if vel > 0 {
                    self.order.note_on();
                    self.pending_report += 1;
                    if self.pending_report >= PARSE_PROGRESS_NOTE_BATCH {
                        let batch = self.pending_report;
                        self.pending_report = 0;
                        (self.on_notes)(batch);
                    }
                    let note_idx = self.notes.len() as u32;
                    self.notes.push(NoteInput {
                        start_tick: current_tick,
                        end_tick: 0,
                        key,
                        velocity: vel,
                    });
                    let channels = self.active_notes[usize::from(global_ch)]
                        .get_or_insert_with(|| Box::new(std::array::from_fn(|_| Vec::new())));
                    channels[usize::from(key)].push(note_idx);
                    self.active_count += 1;
                } else {
                    // NoteOn with vel=0 == NoteOff
                    if resolve_note_off(
                        key,
                        global_ch,
                        current_tick,
                        &mut self.active_notes,
                        &mut self.notes,
                    ) {
                        self.active_count -= 1;
                    }
                }
            }
            0x80 => {
                self.flush_pending_bank();
                if resolve_note_off(
                    data[0],
                    global_ch,
                    current_tick,
                    &mut self.active_notes,
                    &mut self.notes,
                ) {
                    self.active_count -= 1;
                }
            }
            0xB0 => {
                let cc = data[0];
                let val = data[1];
                if cc == 0 || cc == 32 {
                    // 尝试扩展当前可折叠 Bank 块；不同通道/tick、重复或 CC32→CC0
                    // 反序都会先把旧块冲成独立 CC，保持原位置与归属。
                    let can_extend = self.pending_bank.as_ref().is_some_and(|block| {
                        block.channel == ch_raw
                            && block.tick == current_tick
                            && if cc == 0 {
                                block.msb.is_none() && block.lsb.is_none()
                            } else {
                                block.lsb.is_none()
                            }
                    });
                    if !can_extend {
                        self.flush_pending_bank();
                    }
                    let token = self.order.push_aux(RawOrderKind::Cc(cc));
                    match self.pending_bank.as_mut() {
                        Some(block) => {
                            if cc == 0 {
                                block.msb = Some((val, token));
                            } else {
                                block.lsb = Some((val, token));
                            }
                        }
                        None => {
                            self.pending_bank = Some(PendingBank {
                                channel: ch_raw,
                                tick: current_tick,
                                msb: (cc == 0).then_some((val, token)),
                                lsb: (cc == 32).then_some((val, token)),
                            });
                        }
                    }
                    return;
                }
                self.flush_pending_bank();
                match cc {
                    // RPN/NRPN 选择器由预扫描状态机消费，不落普通 CC lane；
                    // CC121 原样保留（同时预扫描已清空选择器）；CC96/97 对
                    // 已知参数解析为绝对 Data Entry（未知参数保留原始 CC）。
                    98..=101 => {}
                    6 | 38 | 96 | 97 => {
                        let decision = self
                            .rpn_decisions
                            .get(self.rpn_cursor)
                            .and_then(|d| d.clone());
                        self.rpn_cursor += 1;
                        if let Some(decision) = decision {
                            if let Some(kind) = order_kind_for_target(&decision.target) {
                                self.order.push_aux(kind);
                            }
                            upsert_automation_event(
                                &mut self.auto_events,
                                decision.target,
                                current_tick,
                                decision.value,
                            );
                        } else {
                            self.order.push_aux(RawOrderKind::Cc(cc));
                            self.push_cc_lane(cc, val, current_tick);
                        }
                    }
                    _ => {
                        // 所有 CC 保持低层事件（值归一化）：回放时广播给
                        // insert 链上订阅的效果器（内置 DSP 模块经
                        // handled_ccs 接管），同时走常规路径透传乐器插件。
                        // "谁消费 CC"由运行时订阅决定，不按 CC 号转换身份。
                        self.order.push_aux(RawOrderKind::Cc(cc));
                        self.push_cc_lane(cc, val, current_tick);
                    }
                }
            }
            0xC0 => {
                let (bank_msb, bank_lsb) = match self.pending_bank.take() {
                    Some(block) if block.channel == ch_raw && block.tick == current_tick => {
                        // 可无歧义恢复的前置 Bank：取消独立 token，折叠进 PcEvent。
                        if let Some((_, token)) = block.msb {
                            self.order.remove_token(token);
                        }
                        if let Some((_, token)) = block.lsb {
                            self.order.remove_token(token);
                        }
                        (
                            block.msb.map_or(0xFF, |(v, _)| v),
                            block.lsb.map_or(0xFF, |(v, _)| v),
                        )
                    }
                    Some(block) => {
                        self.flush_bank_block(block);
                        (0xFF, 0xFF)
                    }
                    None => (0xFF, 0xFF),
                };
                self.td.program_change.push(PcEvent {
                    tick: current_tick,
                    program: data[0],
                    bank_msb,
                    bank_lsb,
                });
                self.order.push_aux(RawOrderKind::Pc);
            }
            0xE0 => {
                self.flush_pending_bank();
                let raw = (u16::from(data[1]) << 7) | u16::from(data[0]);
                self.order.push_aux(RawOrderKind::PitchBend);
                self.auto_events.push((
                    AutomationTarget::PitchBend,
                    AutomationEvent {
                        tick: current_tick,
                        value: raw as f32 / 16383.0,
                        ..Default::default()
                    },
                ));
            }
            _ => {}
        }
    }

    #[inline]
    fn meta(&mut self, current_tick: u32, kind: u8, payload: &[u8]) {
        self.begin_tick(current_tick);
        match kind {
            0x03 => {
                if self.td.name.is_empty() {
                    self.td.name = self.encoding.decode(payload);
                }
            }
            0x05 => {
                self.td.lyrics.push(yinhe_types::LyricsEvent {
                    tick: current_tick,
                    text: self.encoding.decode(payload),
                });
            }
            0x21 if !payload.is_empty() => {
                self.current_port = payload[0] & 0x7F;
            }
            0x20 if !payload.is_empty() => {
                self.td.channel_prefix = Some(payload[0] & 0x0F);
            }
            // ImageToMidi 私有颜色事件：FF 0A meta + 魔数 00 0F。
            0x0A => {
                if let Some(ev) = parse_color_event(payload) {
                    self.color_events.push(ev);
                }
            }
            _ => {}
        }
    }
}

fn parse_track<F: FnMut(u64)>(
    track: &[u8],
    track_idx: usize,
    encoding: MidiImportEncoding,
    expected_notes: usize,
    rpn_decisions: &[Option<RpnDecision>],
    kar_lyrics: &[yinhe_types::LyricsEvent],
    on_notes: &mut F,
) -> Option<ParsedTrack> {
    let mut td = TrackData::new(0, 0);
    td.uuid = uuid::Uuid::new_v4().to_string();
    let mut sink = TrackParserSink {
        td,
        // NoteOn 数作上界（未配对 NoteOn 不会被计入音符），避免大轨 Vec 翻倍扩容。
        notes: Vec::with_capacity(expected_notes),
        encoding,
        rpn_decisions,
        on_notes,
        pending_report: 0,
        current_port: 0,
        first_global_channel: None,
        has_midi_message: false,
        rpn_cursor: 0,
        pending_bank: None,
        order_tick: None,
        order: OrderRecorder::default(),
        color_events: Vec::new(),
        auto_events: Vec::new(),
        sysex_events: Vec::new(),
        active_notes: std::array::from_fn(|_| None),
        active_count: 0,
        end_tick: 0,
    };
    walk_track(track, &mut sink);
    sink.finish_orders();

    if sink.pending_report > 0 {
        let batch = sink.pending_report;
        sink.pending_report = 0;
        (sink.on_notes)(batch);
    }

    // 未配对的 NoteOn 不作为音符保留；提前用 key 最高位标记后一次剔除。
    // 同时把稀疏秩序里的本地音符下标重映射到压缩后的下标（被丢弃的槽位
    // 记为 u32::MAX 哨兵，保留原位置语义）。
    if sink.active_count > 0 {
        for stacks in sink.active_notes.iter_mut().flatten() {
            for stack in stacks.iter_mut() {
                for idx in stack.drain(..) {
                    sink.notes[idx as usize].key |= 0x80;
                }
            }
        }
        let old_len = sink.notes.len();
        let mut old_to_new = vec![u32::MAX; old_len];
        let mut write = 0usize;
        for read in 0..old_len {
            if sink.notes[read].key < 0x80 {
                old_to_new[read] = write as u32;
                let note = sink.notes[read];
                sink.notes[write] = note;
                write += 1;
            }
        }
        sink.notes.truncate(write);
        for order in &mut sink.td.tick_orders {
            for id in &mut order.notes {
                let old = *id as usize;
                *id = old_to_new.get(old).copied().unwrap_or(u32::MAX);
            }
        }
    }

    let TrackParserSink {
        mut td,
        notes,
        current_port,
        first_global_channel,
        has_midi_message,
        color_events,
        mut auto_events,
        sysex_events,
        end_tick,
        ..
    } = sink;

    let absorbable_into_master = track_idx == 0 && !has_midi_message && kar_lyrics.is_empty();
    if !kar_lyrics.is_empty() {
        td.lyrics.extend(kar_lyrics.iter().cloned());
        td.lyrics.sort_by_key(|e| e.tick);
    }

    td.source_index = Some(track_idx.min(u16::MAX as usize) as u16);
    td.source_end_tick = Some(end_tick);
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

    // 未被 PC 折叠的 Bank 已在 tick 结束/事件交错时冲入普通 CC lane。
    // 音符在 NoteOn 时按事件顺序写入、NoteOff 回填结束 tick：轨内起点天然
    // 非降序，配对保持同音高 LIFO 语义；`NoteLoader` 最终按 key 统一按起
    // 点排序，因此这里无需再做一次整轨排序。
    td.program_change.sort_by_key(|e| e.tick);

    // Build automation_lanes from accumulated events.
    // Sort by (target, tick) then group into lanes.
    auto_events.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.tick.cmp(&b.1.tick)));

    td.automation_lanes = group_automation_events(auto_events, td.port, td.channel, track_idx);

    Some(ParsedTrack {
        data: td,
        notes,
        sysex_events,
        source_index: track_idx.min(u16::MAX as usize) as u16,
        has_midi_message,
        absorbable_into_master,
    })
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

/// Match a NoteOff (or NoteOn vel=0) to the most recent matching NoteOn and
/// patch its end tick in place.
fn resolve_note_off(
    key: u8,
    global_ch: u8,
    end_tick: u32,
    active: &mut [Option<PitchStacks>; 256],
    notes: &mut [NoteInput],
) -> bool {
    let Some(channels) = active[usize::from(global_ch)].as_mut() else {
        return false;
    };
    let Some(idx) = channels[usize::from(key)].pop() else {
        return false;
    };
    notes[idx as usize].end_tick = end_tick;
    true
}
