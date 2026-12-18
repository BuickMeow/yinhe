//! 分区工程显式操作：按选中轨另存独立工程，或把多个同时间基准来源合并为新工程。
//!
//! 所有操作只读取源模型并构造全新 `YinModel`，不修改源工程，也不建立后续引用。
//! 输出是普通完整工程：保留选中轨及其必要依赖，过滤未引用音频，重排轨道/片段 ID。

use std::collections::{BTreeSet, HashMap};
use std::error::Error;
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use yinhe_core::{
    AudioSource, ConductorData, NoteEvent, ProjectMeta, TrackData, TrackKind, YinModel,
};
use yinhe_types::KEY_COUNT;

/// 单个独立模型建议最多占用的轨道槽（含 0 号 Master 指挥轨）。
pub const MAX_MODEL_TRACK_SLOTS: usize = yinhe_core::MAX_TRACK_SLOTS;

/// 合并来源描述。
#[derive(Clone, Copy)]
pub struct PartitionSourceRef<'a> {
    pub model: &'a YinModel,
    /// `None` = 全部非 Master 轨；`Some` = 只取指定轨号（Master 始终由新工程自带）。
    pub selected_tracks: Option<&'a BTreeSet<u16>>,
    /// 在统一曲目时间轴上的对齐起点（基准 PPQ 下的 tick）。首版默认 0。
    pub alignment_origin: u32,
}

/// 显式合并选项。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MergeOptions {
    /// 不同 PPQ / 指挥数据时，是否明确以第一来源为基准时间线（源 tick 会重采样到基准 PPQ）。
    /// 默认关闭，发现差异直接报错，避免静默合并。
    pub accept_base_timeline: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PartitionOpError {
    NoSources,
    EmptySelection,
    InvalidTrackIndex(usize),
    TimelineConflict(String),
    AudioAlignmentUnsupported(usize),
    MissingAudioSource { source_index: usize, uuid: String },
    TooManyTracks { count: usize, max: usize },
    NoteCountExhausted,
    Cancelled,
}

impl fmt::Display for PartitionOpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoSources => write!(f, "没有可合并的来源"),
            Self::EmptySelection => write!(f, "没有选中可写入新工程的轨道"),
            Self::InvalidTrackIndex(i) => write!(f, "选中的轨号越界: {i}"),
            Self::TimelineConflict(detail) => write!(f, "时间基准冲突: {detail}"),
            Self::AudioAlignmentUnsupported(i) => {
                write!(f, "来源 {i} 含音频片段，首版不支持在偏移或不同 PPQ 后合并")
            }
            Self::MissingAudioSource { source_index, uuid } => {
                write!(
                    f,
                    "来源 {source_index} 的音频片段引用了不存在的素材: {uuid}"
                )
            }
            Self::TooManyTracks { count, max } => {
                write!(f, "合并后共 {count} 条轨道，超过单工程上限 {max}")
            }
            Self::NoteCountExhausted => write!(f, "合并后的音符总数超过 u32 编号容量"),
            Self::Cancelled => write!(f, "操作已取消"),
        }
    }
}

impl Error for PartitionOpError {}

fn transform_tick(tick: u32, new_ppq: u32, old_ppq: u32, offset: u32) -> u32 {
    let old_ppq = old_ppq.max(1) as u128;
    let new_ppq = new_ppq.max(1) as u128;
    let scaled = (tick as u128 * new_ppq + old_ppq / 2) / old_ppq;
    (scaled + offset as u128).min(u32::MAX as u128) as u32
}

fn tick_transform_identity(new_ppq: u32, old_ppq: u32, offset: u32) -> bool {
    new_ppq.max(1) == old_ppq.max(1) && offset == 0
}

fn conductor_fingerprint(c: &ConductorData) -> String {
    // AutomationLane/AutomationEvent 不都实现 PartialEq，Debug 对排序后的结构足够稳定。
    format!("{c:?}")
}

fn max_event_tick(track: &TrackData) -> u32 {
    let mut max_tick = 0u32;
    for lane in &track.automation_lanes {
        if let Some(ev) = lane.events.last() {
            max_tick = max_tick.max(ev.tick);
        }
    }
    if let Some(ev) = track.program_change.last() {
        max_tick = max_tick.max(ev.tick);
    }
    if let Some(ev) = track.lyrics.last() {
        max_tick = max_tick.max(ev.tick);
    }
    if let Some(ev) = track.chord.last() {
        max_tick = max_tick.max(ev.tick);
    }
    for clip in &track.clips {
        max_tick = max_tick.max(clip.end_tick);
    }
    max_tick
}

fn max_conductor_tick(c: &ConductorData) -> u32 {
    let mut max_tick = 0u32;
    if let Some(ev) = c.tempo.events.last() {
        max_tick = max_tick.max(ev.tick);
    }
    if let Some(ev) = c.time_sig.iter().map(|e| e.tick).max() {
        max_tick = max_tick.max(ev);
    }
    if let Some(ev) = c.key_sig.iter().map(|e| e.tick).max() {
        max_tick = max_tick.max(ev);
    }
    if let Some(ev) = c.markers.iter().map(|e| e.tick).max() {
        max_tick = max_tick.max(ev);
    }
    if let Some(ev) = c.lyrics.iter().map(|e| e.tick).max() {
        max_tick = max_tick.max(ev);
    }
    if let Some(ev) = c.chord.iter().map(|e| e.tick).max() {
        max_tick = max_tick.max(ev);
    }
    max_tick
}

/// 从单个模型按选中轨另存一份独立工程。
///
/// 未选中的轨、未引用音频、封面/混音等不进入新模型；缺失父文件夹时由
/// `normalize_folder_structure` 保留有效层级。源模型不会被修改。
pub fn extract_tracks(
    model: &YinModel,
    selected: &BTreeSet<u16>,
) -> Result<YinModel, PartitionOpError> {
    merge_partitions(
        &[PartitionSourceRef {
            model,
            selected_tracks: Some(selected),
            alignment_origin: 0,
        }],
        MergeOptions::default(),
    )
}

/// 合并多个同时间基准来源；`None` 选择表示取全部非 Master 轨。
///
/// 不同 PPQ 或指挥数据默认报 `TimelineConflict`，必须显式设置
/// `MergeOptions::accept_base_timeline` 才以第一来源为基准继续。
pub fn merge_partitions(
    sources: &[PartitionSourceRef<'_>],
    options: MergeOptions,
) -> Result<YinModel, PartitionOpError> {
    merge_partitions_with_control(sources, options, |_| {}, None)
}

/// 带进度、可取消的显式合并；`on_progress` 回调 0.0..1.0 总体进度。
///
/// 取消在轨复制、每个 key 桶扫描之间和最终重建之前检查；已完成的局部模型会被丢弃。
pub fn merge_partitions_with_control(
    sources: &[PartitionSourceRef<'_>],
    options: MergeOptions,
    mut on_progress: impl FnMut(f32),
    cancel: Option<&AtomicBool>,
) -> Result<YinModel, PartitionOpError> {
    let is_cancelled = || cancel.is_some_and(|c| c.load(Ordering::Relaxed));
    let Some(first) = sources.first() else {
        return Err(PartitionOpError::NoSources);
    };
    on_progress(0.0);
    if is_cancelled() {
        return Err(PartitionOpError::Cancelled);
    }
    let source_count = sources.len() as f32;
    let base_ppq = first.model.meta.ppq.max(1);
    let base_conductor = (*first.model.conductor).clone();
    let base_conductor_fp = conductor_fingerprint(&base_conductor);

    let mut out_tracks: Vec<Arc<TrackData>> = Vec::new();
    let mut track_notes: Vec<Vec<NoteEvent>> = Vec::new();
    let mut out_audio_sources: Vec<Arc<AudioSource>> = Vec::new();
    let mut audio_uuid_map: HashMap<(usize, String), String> = HashMap::new();
    let mut next_clip_id = 1u32;
    let mut next_audio_clip_id = 1u32;
    let mut max_tick = max_conductor_tick(&base_conductor) as u64;
    let mut any_content_track = false;

    // 新工程固定带一条 Master 指挥轨；来源里的 Master 不重复复制。
    let mut master = first
        .model
        .tracks
        .iter()
        .find(|t| t.kind == TrackKind::Master)
        .map(|t| (**t).clone())
        .unwrap_or_else(|| {
            let mut t = TrackData::new(0, 0);
            t.name = "Master".to_string();
            t.kind = TrackKind::Master;
            t
        });
    master.uuid = uuid::Uuid::new_v4().to_string();
    master.notes.clear();
    master.clips.clear();
    master.audio_clips.clear();
    master.automation_lanes.clear();
    master.program_change.clear();
    master.lyrics.clear();
    master.chord.clear();
    master.folder_depth = 0;
    master.collapsed = false;
    out_tracks.push(Arc::new(master));
    track_notes.push(Vec::new());

    for (source_index, source_ref) in sources.iter().enumerate() {
        if is_cancelled() {
            return Err(PartitionOpError::Cancelled);
        }
        let source_span = 1.0 / source_count;
        let source_base = source_index as f32 / source_count;
        on_progress(source_base);
        let src = source_ref.model;
        let src_ppq = src.meta.ppq.max(1);
        let offset = source_ref.alignment_origin;
        let identity_ticks = tick_transform_identity(base_ppq, src_ppq, offset);

        if src_ppq != base_ppq && !options.accept_base_timeline {
            return Err(PartitionOpError::TimelineConflict(format!(
                "来源 {} 的 PPQ {} 与基准 PPQ {} 不一致，未确认以基准时间线合并",
                source_index + 1,
                src_ppq,
                base_ppq
            )));
        }
        if source_index > 0
            && !options.accept_base_timeline
            && conductor_fingerprint(&src.conductor) != base_conductor_fp
        {
            return Err(PartitionOpError::TimelineConflict(format!(
                "来源 {} 的速度、拍号或指挥事件与基准不一致，未确认以基准时间线合并",
                source_index + 1
            )));
        }

        let mut selected_indices: Vec<usize> = Vec::new();
        match source_ref.selected_tracks {
            Some(selected) => {
                for &track in selected {
                    let idx = track as usize;
                    if idx >= src.tracks.len() {
                        return Err(PartitionOpError::InvalidTrackIndex(idx));
                    }
                    if src.tracks[idx].kind == TrackKind::Master {
                        continue;
                    }
                    selected_indices.push(idx);
                }
                selected_indices.sort_unstable();
                selected_indices.dedup();
            }
            None => {
                for (idx, track) in src.tracks.iter().enumerate() {
                    if track.kind != TrackKind::Master {
                        selected_indices.push(idx);
                    }
                }
            }
        }

        let content_start = out_tracks.len();
        if content_start.saturating_add(selected_indices.len()) > MAX_MODEL_TRACK_SLOTS {
            return Err(PartitionOpError::TooManyTracks {
                count: content_start + selected_indices.len(),
                max: MAX_MODEL_TRACK_SLOTS,
            });
        }

        let mut track_map: HashMap<usize, usize> = HashMap::with_capacity(selected_indices.len());
        on_progress(source_base + source_span * 0.05);
        for old_idx in selected_indices {
            if is_cancelled() {
                return Err(PartitionOpError::Cancelled);
            }
            let mut new_track = src.tracks[old_idx].as_ref().clone();
            new_track.uuid = uuid::Uuid::new_v4().to_string();
            new_track.notes.clear();
            let new_idx = out_tracks.len();
            track_map.insert(old_idx, new_idx);

            if !new_track.audio_clips.is_empty() && !identity_ticks {
                return Err(PartitionOpError::AudioAlignmentUnsupported(
                    source_index + 1,
                ));
            }
            if !identity_ticks {
                for ev in &mut new_track.program_change {
                    ev.tick = transform_tick(ev.tick, base_ppq, src_ppq, offset);
                }
                for ev in &mut new_track.lyrics {
                    ev.tick = transform_tick(ev.tick, base_ppq, src_ppq, offset);
                }
                for ev in &mut new_track.chord {
                    ev.tick = transform_tick(ev.tick, base_ppq, src_ppq, offset);
                }
                for lane in &mut new_track.automation_lanes {
                    for ev in &mut lane.events {
                        ev.tick = transform_tick(ev.tick, base_ppq, src_ppq, offset);
                    }
                    lane.events.sort_by_key(|e| e.tick);
                }
                for clip in &mut new_track.clips {
                    clip.start_tick = transform_tick(clip.start_tick, base_ppq, src_ppq, offset);
                    clip.end_tick = transform_tick(clip.end_tick, base_ppq, src_ppq, offset);
                    if clip.end_tick <= clip.start_tick {
                        clip.end_tick = clip.start_tick.saturating_add(1);
                    }
                }
            }
            for lane in &mut new_track.automation_lanes {
                lane.track = new_idx as u16;
            }
            for clip in &mut new_track.clips {
                clip.id = next_clip_id;
                next_clip_id = next_clip_id.saturating_add(1);
                max_tick = max_tick.max(clip.end_tick as u64);
            }

            for clip in &mut new_track.audio_clips {
                let old_uuid = clip.source.clone();
                let key = (source_index, old_uuid.clone());
                let new_uuid = if let Some(existing) = audio_uuid_map.get(&key) {
                    existing.clone()
                } else {
                    let source = src
                        .audio_sources
                        .iter()
                        .find(|s| s.uuid == old_uuid)
                        .ok_or_else(|| PartitionOpError::MissingAudioSource {
                            source_index: source_index + 1,
                            uuid: old_uuid.clone(),
                        })?;
                    let uuid = uuid::Uuid::new_v4().to_string();
                    out_audio_sources.push(Arc::new(AudioSource {
                        uuid: uuid.clone(),
                        name: source.name.clone(),
                        data: Arc::clone(&source.data),
                        duration_seconds: source.duration_seconds,
                    }));
                    audio_uuid_map.insert(key, uuid.clone());
                    uuid
                };
                clip.source = new_uuid;
                clip.id = next_audio_clip_id;
                next_audio_clip_id = next_audio_clip_id.saturating_add(1);
            }

            max_tick = max_tick.max(max_event_tick(&new_track) as u64);
            out_tracks.push(Arc::new(new_track));
            track_notes.push(Vec::new());
            any_content_track = true;
        }

        on_progress(source_base + source_span * 0.10);
        // 音符按 key 桶逐个扫描；只复制映射到新轨号的音符并重新分配 id。
        for key in 0..KEY_COUNT {
            if is_cancelled() {
                return Err(PartitionOpError::Cancelled);
            }
            for note in src.notes[key].iter() {
                let Some(&new_track) = track_map.get(&(note.track as usize)) else {
                    continue;
                };
                let start_tick = if identity_ticks {
                    note.start_tick
                } else {
                    transform_tick(note.start_tick, base_ppq, src_ppq, offset)
                };
                let mut end_tick = if identity_ticks {
                    note.end_tick
                } else {
                    transform_tick(note.end_tick, base_ppq, src_ppq, offset)
                };
                if end_tick <= start_tick {
                    end_tick = start_tick.saturating_add(1);
                }
                track_notes[new_track].push(NoteEvent {
                    id: 0,
                    start_tick,
                    end_tick,
                    key: key as u8,
                    velocity: note.velocity,
                });
                max_tick = max_tick.max(end_tick as u64);
            }
            if key % 4 == 3 || key == KEY_COUNT - 1 {
                on_progress(
                    source_base
                        + source_span * (0.10 + 0.88 * ((key + 1) as f32 / KEY_COUNT as f32)),
                );
            }
        }
    }

    if !any_content_track {
        return Err(PartitionOpError::EmptySelection);
    }
    if is_cancelled() {
        return Err(PartitionOpError::Cancelled);
    }
    on_progress(0.99);

    let total_notes: u64 = track_notes.iter().map(|notes| notes.len() as u64).sum();
    if total_notes >= u64::from(u32::MAX) {
        return Err(PartitionOpError::NoteCountExhausted);
    }

    let meta: ProjectMeta = first.model.meta.clone();
    let mut out = YinModel {
        conductor: Arc::new(base_conductor),
        tracks: out_tracks,
        meta,
        channel_instruments: first.model.channel_instruments.clone(),
        synth_params: first.model.synth_params.clone(),
        audio_sources: out_audio_sources,
        ..Default::default()
    };
    out.normalize_folder_structure();
    out.sanitize_track_content();
    out.load_track_notes(track_notes);
    // 只保留选中轨/来源中需要的有效指挥信息；上面已根据显式选项决定是否采用基准。
    out.tick_length = out.tick_length.max(max_tick);
    out.refresh_tempo_map();
    out.bump_all_note_revisions();
    out.renumber_automation_ids();
    out.next_clip_id = next_clip_id.max(1);
    out.next_audio_clip_id = next_audio_clip_id.max(1);
    if is_cancelled() {
        return Err(PartitionOpError::Cancelled);
    }
    on_progress(1.0);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use yinhe_core::{AudioClip, PcEvent};
    use yinhe_types::{AutomationEvent, AutomationLane, AutomationTarget, TimeSigEvent};

    fn source_note(key: u8, start: u32, end: u32) -> NoteEvent {
        NoteEvent {
            id: 0,
            start_tick: start,
            end_tick: end,
            key,
            velocity: 100,
        }
    }

    fn model_with_tracks(track_count: usize) -> YinModel {
        let mut tracks = Vec::new();
        let mut master = TrackData::new(0, 0);
        master.name = "Master".into();
        master.kind = TrackKind::Master;
        tracks.push(Arc::new(master));
        for i in 1..=track_count {
            let mut t = TrackData::new(0, (i % 16) as u8);
            t.name = format!("T{i}");
            tracks.push(Arc::new(t));
        }
        YinModel {
            tracks,
            meta: ProjectMeta {
                ppq: 480,
                name: "源工程".into(),
                ..ProjectMeta::default()
            },
            ..Default::default()
        }
    }

    fn set_notes(model: &mut YinModel, per_track: Vec<Vec<NoteEvent>>) {
        let mut all = vec![Vec::new(); model.tracks.len()];
        for (i, notes) in per_track.into_iter().enumerate() {
            all[i + 1] = notes;
        }
        model.load_track_notes(all);
        model.refresh_tempo_map();
    }

    #[test]
    fn extract_tracks_keeps_selected_content_and_drops_unreferenced_audio() {
        let mut src = model_with_tracks(3);
        set_notes(
            &mut src,
            vec![
                vec![source_note(60, 0, 480), source_note(64, 480, 960)],
                vec![source_note(67, 0, 120)],
                vec![source_note(72, 120, 240)],
            ],
        );
        // 选中的 1 号轨含自动化与 PC；2 号轨是音频轨并引用 a1。
        let t1 = Arc::make_mut(&mut src.tracks[1]);
        t1.program_change.push(PcEvent {
            tick: 0,
            program: 12,
            bank_msb: 0,
            bank_lsb: 0,
        });
        t1.automation_lanes.push(AutomationLane {
            target: AutomationTarget::CC { controller: 7 },
            track: 1,
            events: vec![AutomationEvent {
                id: 0,
                tick: 240,
                value: 0.5,
                shape: Default::default(),
            }],
        });
        let t2 = Arc::make_mut(&mut src.tracks[2]);
        t2.kind = TrackKind::Audio;
        t2.audio_clips.push(AudioClip {
            id: 10,
            source: "a1".into(),
            start_seconds: 0.0,
            offset_seconds: 0.0,
            duration_seconds: 1.0,
            gain: 1.0,
            fade_in_seconds: 0.0,
            fade_out_seconds: 0.0,
            reversed: false,
            start_beat: None,
            warp: None,
        });
        src.audio_sources.push(Arc::new(AudioSource {
            uuid: "a1".into(),
            name: "used.wav".into(),
            data: Arc::new(vec![1, 2, 3]),
            duration_seconds: 1.0,
        }));
        src.audio_sources.push(Arc::new(AudioSource {
            uuid: "a2".into(),
            name: "unused.wav".into(),
            data: Arc::new(vec![9, 9]),
            duration_seconds: 1.0,
        }));
        src.rebuild();

        let selected: BTreeSet<u16> = [1, 2].into_iter().collect();
        let out = extract_tracks(&src, &selected).expect("另存成功");
        assert_eq!(out.tracks.len(), 3, "Master + 两条选中轨");
        assert_eq!(out.tracks[0].kind, TrackKind::Master);
        assert_eq!(out.tracks[1].name, "T1");
        assert_eq!(out.tracks[2].name, "T2");
        assert_eq!(out.note_count, 3, "未选中轨的 67 音符不得带入");
        assert_eq!(out.tracks[1].program_change.len(), 1);
        assert_eq!(out.tracks[1].automation_lanes.len(), 1);
        assert_eq!(out.audio_sources.len(), 1, "未引用音频必须被过滤");
        assert!(out.audio_sources[0].name.contains("used.wav"));
        assert_ne!(out.audio_sources[0].uuid, "a1");
        assert_eq!(
            out.tracks[2].audio_clips[0].source,
            out.audio_sources[0].uuid
        );
        // 源模型不变（轨数、音频素材、未选中轨音符均保留原样）。
        assert_eq!(src.tracks.len(), 4);
        assert_eq!(src.audio_sources.len(), 2);
        let source_keys: Vec<u8> = src
            .notes
            .iter()
            .enumerate()
            .filter(|(_, b)| !b.is_empty())
            .map(|(k, _)| k as u8)
            .collect();
        assert!(source_keys.contains(&67), "原工程仍保留未选中轨音符");
    }

    #[test]
    fn extract_normalizes_missing_parent_folder_depth() {
        let mut src = model_with_tracks(3);
        let master = Arc::make_mut(&mut src.tracks[0]);
        master.folder_depth = 0;
        let folder = Arc::make_mut(&mut src.tracks[1]);
        folder.kind = TrackKind::Folder;
        folder.folder_depth = 0;
        let child = Arc::make_mut(&mut src.tracks[2]);
        child.folder_depth = 1;

        let only_child: BTreeSet<u16> = [2].into_iter().collect();
        let out = extract_tracks(&src, &only_child).unwrap();
        assert_eq!(out.tracks.len(), 2);
        assert_eq!(out.tracks[1].folder_depth, 0, "缺失父文件夹时压回有效层级");

        let both: BTreeSet<u16> = [1, 2].into_iter().collect();
        let out = extract_tracks(&src, &both).unwrap();
        assert_eq!(out.tracks.len(), 3);
        assert_eq!(out.tracks[1].kind, TrackKind::Folder);
        assert_eq!(out.tracks[1].folder_depth, 0);
        assert_eq!(out.tracks[2].folder_depth, 1);
    }

    #[test]
    fn extract_rejects_empty_or_invalid_selection() {
        let src = model_with_tracks(2);
        assert!(matches!(
            extract_tracks(&src, &BTreeSet::new()),
            Err(PartitionOpError::EmptySelection)
        ));
        let master_only: BTreeSet<u16> = [0].into_iter().collect();
        assert!(matches!(
            extract_tracks(&src, &master_only),
            Err(PartitionOpError::EmptySelection)
        ));
        let invalid: BTreeSet<u16> = [99].into_iter().collect();
        assert!(matches!(
            extract_tracks(&src, &invalid),
            Err(PartitionOpError::InvalidTrackIndex(99))
        ));
    }

    #[test]
    fn merge_partitions_preserves_notes_events_and_new_ids() {
        let mut a = model_with_tracks(1);
        set_notes(&mut a, vec![vec![source_note(60, 0, 480)]]);
        let mut b = model_with_tracks(1);
        set_notes(&mut b, vec![vec![source_note(64, 120, 360)]]);
        let b_track = Arc::make_mut(&mut b.tracks[1]);
        b_track.name = "T1".into();
        b_track.program_change.push(PcEvent {
            tick: 120,
            program: 5,
            bank_msb: 0,
            bank_lsb: 0,
        });
        let b_uuid = b.tracks[1].uuid.clone();
        let out = merge_partitions(
            &[
                PartitionSourceRef {
                    model: &a,
                    selected_tracks: None,
                    alignment_origin: 0,
                },
                PartitionSourceRef {
                    model: &b,
                    selected_tracks: None,
                    alignment_origin: 0,
                },
            ],
            MergeOptions::default(),
        )
        .unwrap();
        assert_eq!(out.tracks.len(), 3);
        assert_eq!(out.note_count, 2);
        assert_ne!(out.tracks[1].uuid, out.tracks[2].uuid);
        assert_ne!(out.tracks[2].uuid, b_uuid);
        let pc: Vec<(u16, PcEvent)> = out
            .tracks
            .iter()
            .enumerate()
            .flat_map(|(i, t)| t.program_change.iter().map(move |ev| (i as u16, *ev)))
            .collect();
        assert_eq!(pc.len(), 1);
        assert_eq!(pc[0].0, 2);
        assert_eq!(pc[0].1.program, 5);
        let all_notes: Vec<u32> = out
            .notes
            .iter()
            .flat_map(|b| b.iter().map(|n| n.id))
            .collect();
        assert_eq!(all_notes.len(), 2);
        assert!(all_notes.iter().all(|&id| id > 0));
        assert_eq!(out.next_note_id, 3);
    }

    #[test]
    fn merge_rejects_timeline_conflicts_unless_baseline_accepted() {
        let mut a = model_with_tracks(1);
        set_notes(&mut a, vec![vec![source_note(60, 0, 480)]]);
        let mut b = model_with_tracks(1);
        b.meta.ppq = 240;
        set_notes(&mut b, vec![vec![source_note(60, 120, 240)]]);
        let refs = [
            PartitionSourceRef {
                model: &a,
                selected_tracks: None,
                alignment_origin: 0,
            },
            PartitionSourceRef {
                model: &b,
                selected_tracks: None,
                alignment_origin: 0,
            },
        ];
        assert!(matches!(
            merge_partitions(&refs, MergeOptions::default()),
            Err(PartitionOpError::TimelineConflict(_))
        ));
        let out = merge_partitions(
            &refs,
            MergeOptions {
                accept_base_timeline: true,
            },
        )
        .unwrap();
        // 240 PPQ 的 120..240 在 480 PPQ 下变为 240..480。
        let starts: Vec<(u16, u32, u32)> = out
            .notes
            .iter()
            .flat_map(|bucket| bucket.iter().map(|n| (n.track, n.start_tick, n.end_tick)))
            .collect();
        assert!(starts.contains(&(1, 0, 480)));
        assert!(starts.contains(&(2, 240, 480)));

        // 同 PPQ 但拍号/速度数据不同也默认阻止合并。
        let mut c = model_with_tracks(1);
        Arc::make_mut(&mut c.conductor).time_sig.push(TimeSigEvent {
            tick: 0,
            numerator: 3,
            denominator: 2,
        });
        let refs = [
            PartitionSourceRef {
                model: &a,
                selected_tracks: None,
                alignment_origin: 0,
            },
            PartitionSourceRef {
                model: &c,
                selected_tracks: None,
                alignment_origin: 0,
            },
        ];
        assert!(matches!(
            merge_partitions(&refs, MergeOptions::default()),
            Err(PartitionOpError::TimelineConflict(_))
        ));
        assert!(
            merge_partitions(
                &refs,
                MergeOptions {
                    accept_base_timeline: true
                }
            )
            .is_ok()
        );
    }

    #[test]
    fn merge_control_reports_progress_and_cancels() {
        let mut a = model_with_tracks(2);
        set_notes(
            &mut a,
            vec![
                vec![source_note(60, 0, 480)],
                vec![source_note(64, 480, 960)],
            ],
        );
        let refs = [PartitionSourceRef {
            model: &a,
            selected_tracks: None,
            alignment_origin: 0,
        }];
        let cancel = AtomicBool::new(true);
        assert!(matches!(
            merge_partitions_with_control(&refs, MergeOptions::default(), |_| {}, Some(&cancel)),
            Err(PartitionOpError::Cancelled)
        ));

        let cancel = AtomicBool::new(false);
        let mut samples = Vec::new();
        let out = merge_partitions_with_control(
            &refs,
            MergeOptions::default(),
            |p| samples.push(p),
            Some(&cancel),
        )
        .unwrap();
        assert_eq!(out.note_count, 2);
        assert_eq!(samples.first().copied(), Some(0.0));
        assert_eq!(samples.last().copied(), Some(1.0));
        assert!(
            samples.windows(2).all(|w| w[1] >= w[0]),
            "合并进度必须单调：{samples:?}"
        );
        assert!(
            samples.iter().any(|&p| p > 0.0 && p < 1.0),
            "应报告中间进度：{samples:?}"
        );
    }

    #[test]
    fn merge_supports_alignment_origin_and_rejects_offset_audio() {
        let mut a = model_with_tracks(1);
        set_notes(&mut a, vec![vec![source_note(60, 0, 480)]]);
        let out = merge_partitions(
            &[PartitionSourceRef {
                model: &a,
                selected_tracks: None,
                alignment_origin: 960,
            }],
            MergeOptions::default(),
        )
        .unwrap();
        let notes: Vec<(u32, u32)> = out
            .notes
            .iter()
            .flat_map(|b| b.iter().map(|n| (n.start_tick, n.end_tick)))
            .collect();
        assert_eq!(notes, vec![(960, 1440)]);

        let mut audio_model = model_with_tracks(1);
        let t = Arc::make_mut(&mut audio_model.tracks[1]);
        t.kind = TrackKind::Audio;
        t.audio_clips.push(AudioClip {
            id: 1,
            source: "s".into(),
            start_seconds: 0.0,
            offset_seconds: 0.0,
            duration_seconds: 1.0,
            gain: 1.0,
            fade_in_seconds: 0.0,
            fade_out_seconds: 0.0,
            reversed: false,
            start_beat: None,
            warp: None,
        });
        audio_model.audio_sources.push(Arc::new(AudioSource {
            uuid: "s".into(),
            name: "s.wav".into(),
            data: Arc::new(Vec::new()),
            duration_seconds: 1.0,
        }));
        assert!(matches!(
            merge_partitions(
                &[PartitionSourceRef {
                    model: &audio_model,
                    selected_tracks: None,
                    alignment_origin: 480,
                }],
                MergeOptions::default()
            ),
            Err(PartitionOpError::AudioAlignmentUnsupported(1))
        ));
        assert!(matches!(
            merge_partitions(
                &[PartitionSourceRef {
                    model: &audio_model,
                    selected_tracks: None,
                    alignment_origin: 480,
                }],
                MergeOptions {
                    accept_base_timeline: true
                }
            ),
            Err(PartitionOpError::AudioAlignmentUnsupported(1))
        ));
    }
}
