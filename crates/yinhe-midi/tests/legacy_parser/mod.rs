#![allow(dead_code, clippy::all)]

use std::fmt;

#[derive(Debug)]
pub enum LegacyError {
    Io(std::io::Error),
    Midly(midly::Error),
}

impl fmt::Display for LegacyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "io error: {e}"),
            Self::Midly(e) => write!(f, "midly parse error: {e}"),
        }
    }
}

impl std::error::Error for LegacyError {}

impl From<std::io::Error> for LegacyError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

impl From<midly::Error> for LegacyError {
    fn from(value: midly::Error) -> Self {
        Self::Midly(value)
    }
}

// Parse Standard MIDI File bytes directly into a `yinhe_core::YinModel`.
//
// Single-pass per track: NoteOn/NoteOff pairing, port/channel prefix
// tracking, CC/PB/PC collection, and RPN/NRPN state-machine decoding all
// happen in one walk. Conductor events (tempo, time signature) are
// collected across all tracks first.
//
// Control events are unified into `AutomationLane` — one lane per
// parameter per track. Pitch Bend / standard RPN / NRPN / CC all stay
// MIDI-native targets (`PitchBend` / `Rpn` / `Nrpn` / `CC`); values are
// normalized 0..1 over each target's binding max.

use std::path::Path;

use rayon::prelude::*;

use yinhe_core::{
    ArtistRef, ConductorData, NoteLoader, PcEvent, ProjectMeta, TrackData, TrackKind, YinModel,
};
use yinhe_types::automation::{MidiBinding, binding_max};
use yinhe_types::{
    AutomationEvent, AutomationLane, AutomationTarget, KEY_COUNT, SegmentShape, TimeSigEvent,
};

use yinhe_midi::MidiImportEncoding;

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
pub fn parse_path(path: impl AsRef<Path>) -> Result<YinModel, LegacyError> {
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
) -> Result<YinModel, LegacyError> {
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
                // 打开失败时交给 fs::read 报真实错误；空文件则由 midly 统一报格式错误。
                let data = std::fs::read(path)?;
                parse_bytes_with_encoding(&data, encoding, progress)
            }
        }
    })
}

/// Parse .mid bytes (UTF-8 track names) without progress callback.
pub fn parse_bytes(data: &[u8]) -> Result<YinModel, LegacyError> {
    parse_bytes_with_encoding(data, MidiImportEncoding::Utf8, |_| {})
}

/// Parse .mid bytes with a chosen track-name encoding and progress callback.
pub fn parse_bytes_with_encoding(
    data: &[u8],
    encoding: MidiImportEncoding,
    mut progress: impl FnMut(LoadProgress) + Send,
) -> Result<YinModel, LegacyError> {
    yinhe_memtrace::with_tag(yinhe_memtrace::AllocTag::Midi, || {
        progress(LoadProgress {
            current_track: 0,
            total_tracks: 0,
            notes_done: 0,
            notes_total: 0,
            fraction: 0.0,
        });
        // 惰性解析：只切出 header + track 块迭代器，不构建全量事件树喵～
        let (header, track_iter) = midly::parse(data)?;

        let ticks_per_beat = match header.timing {
            midly::Timing::Metrical(t) => t.as_int() as u32,
            midly::Timing::Timecode(_, _) => TIMECODE_FALLBACK_TPB,
        };

        // Pass 1: collect conductor events (tempo + time-sig + key-sig + markers + song title + artist) across ALL tracks.
        // 克隆一个惰性迭代器逐事件扫描，扫完即丢，常驻 O(1)。
        // 同时统计每个 key 的 NoteOn 数，给 NoteLoader 精确预分配（上界：
        // 未配对的 NoteOn 也计入，容量略大不会影响正确性）。
        let collected = collect_conductor(track_iter.clone(), encoding)?;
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
        // so we collect the per-track EventIters first, then fan them out with
        // rayon. Results are gathered in original track order.
        // Skip "conductor-only" tracks: those with no MIDI messages at all
        // (only meta events). These are typical of SMF format-1 files where
        // track 0 is a conductor track.
        let track_events: Vec<midly::EventIter> =
            track_iter.clone().collect::<Result<Vec<_>, _>>()?;
        let total_tracks = track_events.len();

        // 并行解析进度：按**已解析 NoteOn 数**回调，每 65536 个音符锁一次；
        // 单轨黑乐谱也能持续前进，不再只看“完成了几条轨”。
        // FnMut 不能直接跨并行闭包共享，用 Mutex 包一层。
        let done = std::sync::atomic::AtomicUsize::new(0);
        let notes_done = std::sync::atomic::AtomicU64::new(0);
        let progress = std::sync::Mutex::new(progress);

        // 音符边解析边写入最终存储：一批 = 一个并行波次（核数条轨道），
        // 解析完立刻喂 NoteLoader 并释放该轨的解析期音符。旧实现等全部
        // 轨道解析完再一次性喂，导致"全部轨道暂存 + 最终存储"两份同时常驻。
        //
        // 不按音符数切批：parse_track 的产出单位是整条轨道（为保证 id 顺序，
        // 每轨要先整体排序再发号），轨内无法拆批。批次大小取设备并行度，
        // 既是内存下界，也避免引入与硬件无关的魔法数。
        // 轨道统计槽位含预置的 0 号 Master；finish 会按最终轨数截断。
        let mut loader = NoteLoader::new(total_tracks + 1, 1, per_key_count);
        let mut tracks: Vec<TrackData> = Vec::with_capacity(total_tracks + 1);
        // MIDI 解析保留的轨道都不带 Master 角色，最终轨序固定为 Master 在前、
        // 内容轨按原轨序从 1 开始。提前预置，入桶与 lane 直接使用最终轨号，
        // 避免解析完 ensure_conductor_track 改写全部音符轨号后再全量重算统计。
        let mut master = TrackData::new(0, 0);
        master.name = "Master".to_string();
        master.kind = TrackKind::Master;
        tracks.push(master);
        let batch_tracks = rayon::current_num_threads().max(1);
        for (batch_idx, batch) in track_events.chunks(batch_tracks).enumerate() {
            let base_track = batch_idx * batch_tracks;
            let parsed: Vec<Option<ParsedTrack>> = batch
                .to_vec()
                .into_par_iter()
                .enumerate()
                .map(|(i, events)| {
                    let expected =
                        per_track_count.get(base_track + i).copied().unwrap_or(0) as usize;
                    let decisions = rpn_decisions
                        .get(base_track + i)
                        .map(Vec::as_slice)
                        .unwrap_or(&[]);
                    let kar_lyrics = kar_lyrics_by_track
                        .get(&(base_track + i))
                        .map(Vec::as_slice)
                        .unwrap_or(&[]);
                    let r = parse_track(
                        events,
                        base_track + i,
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
                .collect::<Result<Vec<_>, _>>()?;

            // 保持原轨顺序：最终轨号 = 保留下来的轨道在 tracks 中的位置。
            for parsed_track in parsed.into_iter().flatten() {
                let ParsedTrack {
                    data: mut td,
                    notes,
                } = parsed_track;
                if td.name.is_empty() {
                    // tracks 已包含 0 号 Master，tracks.len() 恰好是当前内容轨的 1 起编号。
                    td.name = format!("Track {}", tracks.len());
                }
                // 直接用最终 model 轨号（含预置 Master 的偏移），不依赖后处理改号。
                let track_idx = tracks.len() as u16;
                for lane in td.automation_lanes.iter_mut() {
                    lane.track = track_idx;
                }
                tracks.push(td);
                for note in notes {
                    loader.feed(
                        note.key,
                        track_idx,
                        note.start_tick,
                        note.end_tick,
                        note.velocity,
                        0,
                    );
                }
            }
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

        let mut model = YinModel {
            conductor: std::sync::Arc::new(conductor),
            tracks: tracks.into_iter().map(std::sync::Arc::new).collect(),
            meta,
            ..Default::default()
        };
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

fn collect_conductor(
    track_iter: midly::TrackIter,
    encoding: MidiImportEncoding,
) -> Result<ConductorPass, LegacyError> {
    let mut tempo_events: Vec<AutomationEvent> = Vec::new();
    let mut time_sig: Vec<TimeSigEvent> = Vec::new();
    let mut key_sig: Vec<yinhe_types::KeySigEvent> = Vec::new();
    let mut markers: Vec<yinhe_types::MarkerEvent> = Vec::new();
    let mut lyrics: Vec<yinhe_types::LyricsEvent> = Vec::new();
    let mut song_title: Option<String> = None;
    let mut artists: Vec<String> = Vec::new();
    // 每轨文本事件扫描：用于识别 KAR（FF 01 歌词）与元信息。
    let mut kar_scans: Vec<crate::kar::KarTrackScan> = Vec::new();
    // 每个 key 的 NoteOn 数（含未配对）：NoteLoader 精确预分配容量的上界。
    let mut per_key_count = [0u32; KEY_COUNT];
    // 每条轨的 NoteOn 数：parse_track 的 `td.notes` 上界，避免 Vec 翻倍扩容。
    let mut per_track_count: Vec<u32> = Vec::new();
    // RPN/NRPN 选择与 Data Entry 事件：收集后按全局 (tick, 轨序) 重放状态机，
    // 让跨轨共享通道的 RPN 选择序列也能正确解析（每轨独立解析会拆错）。
    let mut rpn_events: Vec<RpnRawEvent> = Vec::new();

    for (track_idx, track_result) in track_iter.enumerate() {
        if per_track_count.len() <= track_idx {
            per_track_count.resize(track_idx + 1, 0);
        }
        if kar_scans.len() <= track_idx {
            kar_scans.resize_with(track_idx + 1, crate::kar::KarTrackScan::default);
        }
        let events = track_result?;
        let mut tick: u32 = 0;
        let mut current_port: u8 = 0;
        let mut rpn_seq: u32 = 0;
        for ev in events {
            let ev = ev?;
            tick += ev.delta.as_int();
            match ev.kind {
                midly::TrackEventKind::Meta(midly::MetaMessage::Tempo(us)) => {
                    let mpq = us.as_int() as u64;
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
                    tempo_events.push(AutomationEvent {
                        id: 0,
                        tick,
                        value: bpm as f32,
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
                    let decoded = encoding.decode(name);
                    song_title = Some(decoded.clone());
                    if kar_scans[track_idx].name.is_empty() {
                        kar_scans[track_idx].name = decoded;
                    }
                }
                midly::TrackEventKind::Meta(midly::MetaMessage::TrackName(name)) => {
                    if kar_scans[track_idx].name.is_empty() {
                        kar_scans[track_idx].name = encoding.decode(name);
                    }
                }
                midly::TrackEventKind::Meta(midly::MetaMessage::Text(text)) => {
                    kar_scans[track_idx]
                        .texts
                        .push((tick, encoding.decode(text)));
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
                    kar_scans[track_idx].has_lyric = true;
                    lyrics.push(yinhe_types::LyricsEvent {
                        tick,
                        text: encoding.decode(text),
                    });
                }
                midly::TrackEventKind::Meta(midly::MetaMessage::Lyric(_)) => {
                    kar_scans[track_idx].has_lyric = true;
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
                        midly::MidiMessage::NoteOn { key, vel } if vel.as_int() > 0 => {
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
    let mut rpn_decisions: Vec<Vec<Option<RpnDecision>>> = vec![Vec::new(); per_track_count.len()];
    let mut channel_rpn = [ChannelRpnState::default(); 256];
    for ev in rpn_events {
        let state = &mut channel_rpn[usize::from(ev.global_ch)];
        match ev.cc {
            98..=101 => apply_rpn_selector(state, ev.cc, ev.value),
            6 | 38 => {
                if let Some(decisions) = rpn_decisions.get_mut(ev.track_idx) {
                    decisions.push(decode_data_entry(state, ev.cc, ev.value));
                }
            }
            _ => {}
        }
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
            language,
        },
        per_key_count,
        per_track_count,
        rpn_decisions,
        kar_lyrics_by_track,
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
    velocity: u8,
    start_tick: u32,
}

/// 每个全局通道（端口 4 位 + 通道 4 位，共 0..=255）的 128 个音高配对栈。
/// 懒创建并保留空栈至轨解析结束，避免密集短音符反复分配/删除栈。
type PitchStacks = Box<[Vec<ActiveNote>; 128]>;

/// 解析期音符：id 由 `NoteLoader::feed` 统一发号，不在临时结构里占 4 字节。
/// `start/end` 各 4B，`key/velocity` 各 1B，对齐后共 12B。
#[derive(Clone, Copy, Debug)]
struct ParsedNote {
    start_tick: u32,
    end_tick: u32,
    key: u8,
    velocity: u8,
}

const _: () = assert!(std::mem::size_of::<ParsedNote>() == 12);

/// 单条轨道的解析产物：轨道元数据与解析期音符列表。
struct ParsedTrack {
    data: TrackData,
    notes: Vec<ParsedNote>,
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
    kar_lyrics: &[yinhe_types::LyricsEvent],
    on_notes: &mut dyn FnMut(u64),
) -> Result<Option<ParsedTrack>, LegacyError> {
    let mut pending_report = 0u64;
    let mut td = TrackData::new(0, 0);
    td.uuid = uuid::Uuid::new_v4().to_string();
    // NoteOn 数作上界（未配对 NoteOn 不会被计入音符），避免大轨 Vec 翻倍扩容。
    let mut notes: Vec<ParsedNote> = Vec::with_capacity(expected_notes);

    let mut current_tick: u32 = 0;
    let mut current_port: u8 = 0;
    // 全局通道 -> 该通道 128 个音高各自的 NoteOn 栈（LIFO 配对）。
    // 不能用 Vec + swap_remove：删除其他 key 会把末尾元素搬到空洞，
    // 破坏同音高重叠的音符相对顺序，导致 NoteOff 配错。
    // 每通道按需分配在堆上；不能用 16 通道代替 global_ch（port 也参与寻址）。
    let mut active_notes: [Option<PitchStacks>; 256] = std::array::from_fn(|_| None);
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

    for ev in events {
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
                            let channels =
                                active_notes[usize::from(global_ch)].get_or_insert_with(|| {
                                    Box::new(std::array::from_fn(|_| Vec::new()))
                                });
                            channels[usize::from(k)].push(ActiveNote {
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
                                &mut notes,
                            );
                        }
                    }
                    midly::MidiMessage::NoteOff { key, .. } => {
                        let k = key.as_int();
                        resolve_note_off(k, global_ch, current_tick, &mut active_notes, &mut notes);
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

    if pending_report > 0 {
        on_notes(pending_report);
    }

    // Skip conductor-only tracks (no MIDI messages at all).
    // KAR 歌词轨或非 0 号纯歌词轨可能只有文本/Lyric 事件：保留以维持轨道归属。
    // 0 号纯歌词轨按既有语义归入 conductor，不额外保留内容轨避免重复。
    if !has_midi_message && kar_lyrics.is_empty() && (track_idx == 0 || td.lyrics.is_empty()) {
        return Ok(None);
    }

    if !kar_lyrics.is_empty() {
        td.lyrics.extend(kar_lyrics.iter().cloned());
        td.lyrics.sort_by_key(|e| e.tick);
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

    // 音符 id 由 NoteLoader::feed 按喂入顺序统一分配，这里不需要预分配。
    // 在喂入前按确定性顺序排序，使 ID 顺序不依赖 MIDI 字节流细节：
    //   1. start_tick 升序（位置）
    //   2. key 升序
    //   3. end_tick 降序（长度从大到小）
    //   4. velocity 降序
    // 平级音符的相对顺序不影响音乐内容；用不稳定排序避免几千万音符时
    // 稳定排序申请 O(N) 的临时缓冲（黑乐谱单轨可达数百 MB）。
    notes.sort_unstable_by(|a, b| {
        a.start_tick
            .cmp(&b.start_tick)
            .then_with(|| a.key.cmp(&b.key))
            .then_with(|| b.end_tick.cmp(&a.end_tick))
            .then_with(|| b.velocity.cmp(&a.velocity))
    });

    td.program_change.sort_by_key(|e| e.tick);

    // Build automation_lanes from accumulated events.
    // Sort by (target, tick) then group into lanes.
    auto_events.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.tick.cmp(&b.1.tick)));

    td.automation_lanes = group_automation_events(auto_events, td.port, td.channel, track_idx);

    if pending_report > 0 {
        on_notes(pending_report);
    }
    Ok(Some(ParsedTrack { data: td, notes }))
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
    active: &mut [Option<PitchStacks>; 256],
    notes: &mut Vec<ParsedNote>,
) {
    let Some(channels) = active[usize::from(global_ch)].as_mut() else {
        return;
    };
    let Some(n) = channels[usize::from(key)].pop() else {
        return;
    };
    notes.push(ParsedNote {
        start_tick: n.start_tick,
        end_tick,
        key,
        velocity: n.velocity,
    });
}
