//! 多工程合并导出 MIDI 的临时模型构造。
//!
//! 只读选中的独立 `.yin` 工程，把其中 MIDI 内容轨与音符按选择顺序拼成一个
//! **临时** `YinModel` 交给现有 MIDI 导出器；不写回 `.yin`、不保存合并工程或
//! 会话关系。音频/文件夹轨不进入 MIDI 导出；所有来源必须使用同一 PPQ 与
//! 指挥数据（速度/拍号等），否则明确阻止，不做自动对齐或重采样。

use std::fmt;
use std::sync::Arc;

use yinhe_core::{ConductorData, NoteLoader, ProjectMeta, TrackData, TrackKind, YinModel};
use yinhe_types::{AutomationEvent, KEY_COUNT};

/// 合并后最多保留的 MIDI 内容轨数。
///
/// SMF 文件头 `ntrks` 为 u16（含独立指挥轨）；同时给 `strip_empty_tracks`
/// 关闭时可能带入的空 Master 轨留出余量，确保现有导出器不会窄化回绕。
pub const MAX_MERGED_MIDI_TRACKS: usize = u16::MAX as usize - 2;
/// 合并后最多音符数（单临时模型仍使用 u32 音符计数与 ID）。
pub const MAX_MERGED_MIDI_NOTES: u64 = u32::MAX as u64;

/// 单个来源合并阶段进度回调的音符节流间隔。
const NOTE_PROGRESS_INTERVAL: u64 = 65_536;
/// 合并前 75% 分给各来源加载与拼接，最后 25% 留给全局音符排序/建桶。
const LOAD_MERGE_PROGRESS_SPAN: f32 = 0.75;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MultiProjectMidiError {
    NoProjects,
    LoadFailed { path: String, error: String },
    TimelineConflict { path: String, detail: String },
    NoMidiTracks,
    TooManyTracks { count: usize, max: usize },
    TooManyNotes { count: u64, max: u64 },
}

impl fmt::Display for MultiProjectMidiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoProjects => write!(f, "没有选择要合并导出的工程"),
            Self::LoadFailed { path, error } => write!(f, "读取工程失败：{path}：{error}"),
            Self::TimelineConflict { path, detail } => {
                write!(f, "工程时间基准与首个工程不一致：{path}：{detail}")
            }
            Self::NoMidiTracks => write!(f, "所选工程没有可导出的 MIDI 轨道"),
            Self::TooManyTracks { count, max } => write!(
                f,
                "合并后共 {count} 条 MIDI 内容轨，超过 MIDI 导出上限 {max} 条"
            ),
            Self::TooManyNotes { count, max } => {
                write!(f, "合并后共 {count} 个音符，超过临时合并上限 {max} 个")
            }
        }
    }
}

impl std::error::Error for MultiProjectMidiError {}

/// 指挥数据语义相等：自动化事件 id 是加载后的会话发号，不参与时间基准比较。
fn automation_events_match(a: &[AutomationEvent], b: &[AutomationEvent]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b.iter()).all(|(x, y)| {
            x.tick == y.tick && x.value.to_bits() == y.value.to_bits() && x.shape == y.shape
        })
}

fn conductors_match(a: &ConductorData, b: &ConductorData) -> bool {
    a.tempo.target == b.tempo.target
        && a.tempo.track == b.tempo.track
        && automation_events_match(&a.tempo.events, &b.tempo.events)
        && a.time_sig == b.time_sig
        && a.key_sig == b.key_sig
        && a.markers == b.markers
        && a.lyrics == b.lyrics
        && a.chord == b.chord
}

fn time_sig_denominator(exp: u8) -> u32 {
    1u32.checked_shl(u32::from(exp)).unwrap_or(0)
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
    max_tick
}

/// 流式接收已加载的 `.yin` 模型，累积成 MIDI 导出用的临时合并模型。
pub struct MultiProjectMidiBuilder {
    base_ppq: Option<u32>,
    base_conductor: Option<Arc<ConductorData>>,
    base_meta: Option<ProjectMeta>,
    tracks: Vec<Arc<TrackData>>,
    loader: NoteLoader,
    total_notes: u64,
    max_tick: u64,
}

impl Default for MultiProjectMidiBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl MultiProjectMidiBuilder {
    pub fn new() -> Self {
        let mut master = TrackData::new(0, 0);
        master.name = "Master".to_string();
        master.kind = TrackKind::Master;
        master.uuid = uuid::Uuid::new_v4().to_string();
        Self {
            base_ppq: None,
            base_conductor: None,
            base_meta: None,
            tracks: vec![Arc::new(master)],
            loader: NoteLoader::new(u16::MAX as usize, 1, [0; KEY_COUNT]),
            total_notes: 0,
            max_tick: 0,
        }
    }

    pub fn source_count(&self) -> usize {
        usize::from(self.base_meta.is_some())
    }

    /// 把一个来源的 MIDI 内容轨（非 Master/Folder/Audio）追加到临时模型。
    /// 源模型只读，不改动源数据。
    pub fn push_model(
        &mut self,
        path: &str,
        model: &YinModel,
    ) -> Result<(), MultiProjectMidiError> {
        self.push_model_with_progress(path, model, |_| {})
    }

    /// 同 [`push_model`](Self::push_model)，进度覆盖本来源的轨道与音符拼接 0.0..=1.0。
    pub fn push_model_with_progress(
        &mut self,
        path: &str,
        model: &YinModel,
        mut on_progress: impl FnMut(f32),
    ) -> Result<(), MultiProjectMidiError> {
        if let Some(base_ppq) = self.base_ppq {
            if model.meta.ppq != base_ppq {
                return Err(MultiProjectMidiError::TimelineConflict {
                    path: path.to_string(),
                    detail: format!("PPQ {} 与基准 PPQ {base_ppq} 不一致", model.meta.ppq),
                });
            }
            let base = self
                .base_conductor
                .as_deref()
                .expect("基准 PPQ 与基准指挥数据同时初始化");
            let base_meta = self
                .base_meta
                .as_ref()
                .expect("基准 PPQ 与基准元数据同时初始化");
            if model.meta.default_bpm.to_bits() != base_meta.default_bpm.to_bits()
                || model.meta.default_time_sig != base_meta.default_time_sig
            {
                return Err(MultiProjectMidiError::TimelineConflict {
                    path: path.to_string(),
                    detail: format!(
                        "默认速度/拍号 {:.3} BPM / {}/{} 与基准 {:.3} BPM / {}/{} 不一致",
                        model.meta.default_bpm,
                        model.meta.default_time_sig.0,
                        time_sig_denominator(model.meta.default_time_sig.1),
                        base_meta.default_bpm,
                        base_meta.default_time_sig.0,
                        time_sig_denominator(base_meta.default_time_sig.1),
                    ),
                });
            }
            if !conductors_match(base, &model.conductor) {
                return Err(MultiProjectMidiError::TimelineConflict {
                    path: path.to_string(),
                    detail: "速度、拍号、调号、标记或歌词事件与基准不一致".to_string(),
                });
            }
        }

        let mut incoming_tracks = 0usize;
        let mut incoming_notes = 0u64;
        for (i, track) in model.tracks.iter().enumerate() {
            if track.kind != TrackKind::Midi {
                continue;
            }
            incoming_tracks += 1;
            incoming_notes = incoming_notes.saturating_add(u64::from(
                model.track_note_count.get(i).copied().unwrap_or(0),
            ));
        }
        let content_tracks = (self.tracks.len() - 1).saturating_add(incoming_tracks);
        if content_tracks > MAX_MERGED_MIDI_TRACKS {
            return Err(MultiProjectMidiError::TooManyTracks {
                count: content_tracks,
                max: MAX_MERGED_MIDI_TRACKS,
            });
        }
        let total_notes = self.total_notes.saturating_add(incoming_notes);
        if total_notes > MAX_MERGED_MIDI_NOTES {
            return Err(MultiProjectMidiError::TooManyNotes {
                count: total_notes,
                max: MAX_MERGED_MIDI_NOTES,
            });
        }

        if self.base_ppq.is_none() {
            self.base_ppq = Some(model.meta.ppq);
            self.base_conductor = Some(Arc::clone(&model.conductor));
            self.base_meta = Some(model.meta.clone());
        }
        self.max_tick = self.max_tick.max(model.tick_length);

        let mut last_progress = -1.0f32;
        let mut report = |fraction: f32| {
            let fraction = fraction.clamp(0.0, 1.0);
            if fraction > last_progress {
                last_progress = fraction;
                on_progress(fraction);
            }
        };
        report(0.0);

        let mut track_map = vec![u16::MAX; model.tracks.len()];
        for (old_idx, track) in model.tracks.iter().enumerate() {
            if track.kind != TrackKind::Midi {
                continue;
            }
            let new_idx = self.tracks.len();
            let mut new_track = (**track).clone();
            new_track.uuid = uuid::Uuid::new_v4().to_string();
            new_track.notes.clear();
            for lane in &mut new_track.automation_lanes {
                lane.track = new_idx as u16;
            }
            self.max_tick = self.max_tick.max(u64::from(max_event_tick(&new_track)));
            track_map[old_idx] = new_idx as u16;
            self.tracks.push(Arc::new(new_track));
        }

        let progress_total = incoming_notes.max(1);
        let mut fed_notes = 0u64;
        let mut next_report = NOTE_PROGRESS_INTERVAL;
        for key in 0..model.notes.len() {
            let bucket = model.view_bucket(key as u8);
            for note in bucket.iter() {
                let Some(&new_track) = track_map.get(note.track as usize) else {
                    continue;
                };
                if new_track == u16::MAX {
                    continue;
                }
                if self.total_notes >= MAX_MERGED_MIDI_NOTES {
                    return Err(MultiProjectMidiError::TooManyNotes {
                        count: self.total_notes.saturating_add(1),
                        max: MAX_MERGED_MIDI_NOTES,
                    });
                }
                self.loader.feed(
                    key as u8,
                    new_track,
                    note.start_tick,
                    note.end_tick,
                    note.velocity,
                    0,
                );
                self.total_notes += 1;
                fed_notes += 1;
                self.max_tick = self.max_tick.max(u64::from(note.end_tick));
                if fed_notes >= next_report {
                    next_report = fed_notes.saturating_add(NOTE_PROGRESS_INTERVAL);
                    report((fed_notes as f32 / progress_total as f32).min(1.0));
                }
            }
        }
        report(1.0);
        Ok(())
    }

    pub fn finish(self) -> Result<YinModel, MultiProjectMidiError> {
        self.finish_with_progress(|_| {})
    }

    /// 同 [`finish`](Self::finish)，进度覆盖全局音符排序与建桶 0.0..=1.0。
    pub fn finish_with_progress(
        self,
        mut on_progress: impl FnMut(f32),
    ) -> Result<YinModel, MultiProjectMidiError> {
        if self.tracks.len() <= 1 {
            return Err(MultiProjectMidiError::NoMidiTracks);
        }
        let Self {
            base_conductor,
            base_meta,
            tracks,
            loader,
            total_notes,
            max_tick,
            ..
        } = self;
        let conductor = base_conductor.ok_or(MultiProjectMidiError::NoProjects)?;
        let meta = base_meta.ok_or(MultiProjectMidiError::NoProjects)?;
        let mut model = YinModel {
            conductor,
            tracks,
            meta,
            ..Default::default()
        };
        let mut last_progress = -1.0f32;
        let mut report = |fraction: f32| {
            let fraction = fraction.clamp(0.0, 1.0);
            if fraction > last_progress {
                last_progress = fraction;
                on_progress(fraction);
            }
        };
        report(0.0);
        loader.finish_with_progress(&mut model, |done| {
            let fraction = if total_notes == 0 {
                1.0
            } else {
                (done as f32 / total_notes as f32).min(1.0)
            };
            report(fraction);
        });
        model.tick_length = model.tick_length.max(max_tick);
        model.refresh_tempo_map();
        model.bump_all_note_revisions();
        report(1.0);
        Ok(model)
    }
}

/// 读取多个 `.yin` 路径并按顺序合并为临时 MIDI 导出模型。
///
/// `on_progress` 覆盖读取、拼接、全局排序与建桶 0.0..=1.0。任一文件读取失败、
/// 时间基准不一致或超限立即返回错误，已构造的临时模型随栈释放，不写盘。
pub fn load_and_merge_yin_files_for_midi(
    paths: &[String],
    mut on_progress: impl FnMut(f32) + Send,
) -> Result<YinModel, MultiProjectMidiError> {
    if paths.is_empty() {
        return Err(MultiProjectMidiError::NoProjects);
    }
    let mut builder = MultiProjectMidiBuilder::new();
    let total = paths.len() as f32;
    let mut last_progress = -1.0f32;
    let mut report = |fraction: f32| {
        let fraction = fraction.clamp(0.0, 1.0);
        if fraction > last_progress {
            last_progress = fraction;
            on_progress(fraction);
        }
    };
    report(0.0);
    for (idx, path) in paths.iter().enumerate() {
        let base = (idx as f32 / total) * LOAD_MERGE_PROGRESS_SPAN;
        let span = LOAD_MERGE_PROGRESS_SPAN / total;
        let merge_start = base + span * 0.5;
        let loaded = yinhe_yin::load_yin_with_sf_progress(path, |progress| {
            let fraction = progress.fraction.clamp(0.0, 1.0);
            report(base + (merge_start - base) * fraction);
        });
        let (model, _sf, _mapping, _mixer, _cover) =
            loaded.map_err(|error| MultiProjectMidiError::LoadFailed {
                path: path.clone(),
                error: error.to_string(),
            })?;
        builder.push_model_with_progress(path, &model, |fraction| {
            let fraction = fraction.clamp(0.0, 1.0);
            report(merge_start + (base + span - merge_start) * fraction);
        })?;
        drop(model);
        report(base + span);
    }
    let model = builder.finish_with_progress(|fraction| {
        report(
            LOAD_MERGE_PROGRESS_SPAN + (1.0 - LOAD_MERGE_PROGRESS_SPAN) * fraction.clamp(0.0, 1.0),
        );
    })?;
    report(1.0);
    Ok(model)
}

#[cfg(test)]
mod tests {
    use super::*;

    use yinhe_core::{ConductorData, NoteEvent, PcEvent, TrackData, TrackKind};
    use yinhe_types::{
        AutomationEvent, AutomationLane, AutomationTarget, KeySigEvent, TimeSigEvent,
    };

    fn unique_temp_dir(name: &str) -> std::path::PathBuf {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "yinhe-merge-midi-{name}-{}-{unique}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn note(start: u32, end: u32, key: u8) -> NoteEvent {
        NoteEvent {
            id: 0,
            start_tick: start,
            end_tick: end,
            key,
            velocity: 100,
        }
    }

    fn model_with_tracks(ppq: u32, tracks: Vec<TrackData>, notes: Vec<Vec<NoteEvent>>) -> YinModel {
        let mut all = vec![Arc::new({
            let mut master = TrackData::new(0, 0);
            master.name = "Master".into();
            master.kind = TrackKind::Master;
            master
        })];
        all.extend(tracks.into_iter().map(Arc::new));
        let mut model = YinModel {
            tracks: all,
            meta: ProjectMeta {
                name: "Song".into(),
                ppq,
                ..Default::default()
            },
            conductor: Arc::new(ConductorData::default()),
            ..Default::default()
        };
        let mut aligned = vec![Vec::new()];
        aligned.extend(notes);
        model.load_track_notes(aligned);
        model.refresh_tempo_map();
        model.bump_all_note_revisions();
        model
    }

    #[test]
    fn merges_tracks_notes_events_in_selection_order_and_exports_midi() {
        let dir = unique_temp_dir("basic");
        let path_a = dir.join("a.yin");
        let path_b = dir.join("b.yin");

        let mut track_a = TrackData::new(0, 0);
        track_a.name = "Lead".into();
        track_a.program_change.push(PcEvent {
            tick: 0,
            program: 12,
            bank_msb: 0,
            bank_lsb: 0,
        });
        track_a.automation_lanes.push(AutomationLane {
            target: AutomationTarget::CC { controller: 7 },
            track: 1,
            events: vec![AutomationEvent {
                id: 1,
                tick: 120,
                value: 0.5,
                shape: Default::default(),
            }],
        });
        let a = model_with_tracks(480, vec![track_a], vec![vec![note(0, 480, 60)]]);
        let mut track_b = TrackData::new(1, 5);
        track_b.name = "Bass".into();
        track_b.automation_lanes.push(AutomationLane {
            target: AutomationTarget::CC { controller: 1 },
            track: 1,
            events: vec![AutomationEvent {
                id: 1,
                tick: 240,
                value: 0.25,
                shape: Default::default(),
            }],
        });
        let b = model_with_tracks(480, vec![track_b], vec![vec![note(120, 360, 36)]]);

        yinhe_yin::save_yin(&a, &path_a).unwrap();
        yinhe_yin::save_yin(&b, &path_b).unwrap();
        let bytes_a = std::fs::read(&path_a).unwrap();
        let bytes_b = std::fs::read(&path_b).unwrap();

        let paths = vec![
            path_a.to_string_lossy().into_owned(),
            path_b.to_string_lossy().into_owned(),
        ];
        let mut progress = Vec::new();
        let merged =
            load_and_merge_yin_files_for_midi(&paths, |p| progress.push(p)).expect("merge");
        assert!(progress.windows(2).all(|w| w[1] + 1e-6 >= w[0]));
        assert_eq!(progress.last().copied(), Some(1.0));
        assert_eq!(merged.tracks.len(), 3, "单 Master + 两轨按选择顺序");
        assert_eq!(merged.tracks[0].kind, TrackKind::Master);
        assert_eq!(merged.tracks[1].name, "Lead");
        assert_eq!(merged.tracks[2].name, "Bass");
        assert_eq!((merged.tracks[1].port, merged.tracks[1].channel), (0, 0));
        assert_eq!((merged.tracks[2].port, merged.tracks[2].channel), (1, 5));
        assert_ne!(merged.tracks[1].uuid, merged.tracks[2].uuid);
        assert_eq!(merged.note_count, 2);
        assert_eq!(
            merged.tracks[1].automation_lanes[0].track, 1,
            "来源 A 的自动化归属新轨 1"
        );
        assert_eq!(merged.tracks[1].automation_lanes[0].events[0].tick, 120);
        assert_eq!(merged.tracks[1].automation_lanes[0].events[0].value, 0.5);
        assert_eq!(
            merged.tracks[2].automation_lanes[0].track, 2,
            "来源 B 的自动化归属新轨 2"
        );
        assert_eq!(merged.tracks[2].automation_lanes[0].events[0].tick, 240);
        assert_eq!(merged.tracks[2].automation_lanes[0].events[0].value, 0.25);
        let n60 = merged.notes[60].iter().next().copied().unwrap();
        let n36 = merged.notes[36].iter().next().copied().unwrap();
        assert_eq!((n60.track, n60.start_tick, n60.end_tick), (1, 0, 480));
        assert_eq!((n36.track, n36.start_tick, n36.end_tick), (2, 120, 360));
        assert!(n60.id > 0 && n36.id > 0 && n60.id != n36.id);
        assert_eq!(merged.tracks[1].program_change[0].program, 12);
        assert!(merged.tick_length >= 480);

        let out_mid = dir.join("merged.mid");
        yinhe_midi::write_to_file(&merged, &out_mid, &yinhe_midi::MidiExportOptions::default())
            .expect("write merged midi");
        let parsed = yinhe_midi::parse_path(&out_mid).expect("reparse merged midi");
        assert_eq!(parsed.track_note_count.iter().sum::<u32>(), 2);
        assert!(
            parsed.tracks.iter().any(|t| t.name == "Lead")
                && parsed.tracks.iter().any(|t| t.name == "Bass"),
            "合并 MIDI 应包含两个来源轨"
        );
        assert_eq!(std::fs::read(&path_a).unwrap(), bytes_a, ".yin 不得被改写");
        assert_eq!(std::fs::read(&path_b).unwrap(), bytes_b, ".yin 不得被改写");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_timeline_conflicts_bad_paths_and_empty_sources() {
        let a = model_with_tracks(
            480,
            vec![TrackData::new(0, 0)],
            vec![vec![note(0, 120, 60)]],
        );
        let b = model_with_tracks(240, vec![TrackData::new(0, 0)], vec![vec![note(0, 60, 60)]]);
        let mut builder = MultiProjectMidiBuilder::new();
        assert!(matches!(
            load_and_merge_yin_files_for_midi(&[], |_| {}),
            Err(MultiProjectMidiError::NoProjects)
        ));
        builder.push_model("/a.yin", &a).unwrap();
        let err = builder.push_model("/b.yin", &b).unwrap_err();
        assert!(matches!(
            err,
            MultiProjectMidiError::TimelineConflict { .. }
        ));

        // 同 PPQ 但指挥事件不同也阻止。
        let mut c = model_with_tracks(
            480,
            vec![TrackData::new(0, 0)],
            vec![vec![note(0, 120, 60)]],
        );
        Arc::make_mut(&mut c.conductor).time_sig.push(TimeSigEvent {
            tick: 0,
            numerator: 3,
            denominator: 2,
        });
        let mut builder = MultiProjectMidiBuilder::new();
        builder.push_model("/a.yin", &a).unwrap();
        let err = builder.push_model("/c.yin", &c).unwrap_err();
        assert!(matches!(
            err,
            MultiProjectMidiError::TimelineConflict { .. }
        ));

        // 调号差异同样阻止。
        let mut d = model_with_tracks(
            480,
            vec![TrackData::new(0, 0)],
            vec![vec![note(0, 120, 60)]],
        );
        Arc::make_mut(&mut d.conductor).key_sig.push(KeySigEvent {
            tick: 0,
            root: 2,
            scale: yinhe_types::ScaleType::Major,
        });
        let mut builder = MultiProjectMidiBuilder::new();
        builder.push_model("/a.yin", &a).unwrap();
        assert!(matches!(
            builder.push_model("/d.yin", &d).unwrap_err(),
            MultiProjectMidiError::TimelineConflict { .. }
        ));

        // 原生指挥事件相同但工程默认速度/拍号兜底不同也阻止。
        let mut e = model_with_tracks(
            480,
            vec![TrackData::new(0, 0)],
            vec![vec![note(0, 120, 60)]],
        );
        e.meta.default_bpm = 140.0;
        let mut builder = MultiProjectMidiBuilder::new();
        builder.push_model("/a.yin", &a).unwrap();
        assert!(matches!(
            builder.push_model("/e.yin", &e).unwrap_err(),
            MultiProjectMidiError::TimelineConflict { .. }
        ));
        let mut f = model_with_tracks(
            480,
            vec![TrackData::new(0, 0)],
            vec![vec![note(0, 120, 60)]],
        );
        f.meta.default_time_sig = (3, 2);
        let mut builder = MultiProjectMidiBuilder::new();
        builder.push_model("/a.yin", &a).unwrap();
        assert!(matches!(
            builder.push_model("/f.yin", &f).unwrap_err(),
            MultiProjectMidiError::TimelineConflict { .. }
        ));

        let dir = unique_temp_dir("badpath");
        let missing = dir.join("missing.yin").to_string_lossy().into_owned();
        let err =
            load_and_merge_yin_files_for_midi(std::slice::from_ref(&missing), |_| {}).unwrap_err();
        assert!(matches!(err, MultiProjectMidiError::LoadFailed { path, .. } if path == missing));
        // 失败后不留下合并产物；临时目录由测试清理。
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn skips_non_midi_tracks_and_requires_at_least_one_midi_track() {
        let mut folder = TrackData::new(0, 0);
        folder.kind = TrackKind::Folder;
        folder.name = "Folder".into();
        let mut audio = TrackData::new(0, 0);
        audio.kind = TrackKind::Audio;
        audio.name = "Audio".into();
        let only_non_midi = model_with_tracks(
            480,
            vec![folder.clone(), audio.clone()],
            vec![Vec::new(), Vec::new()],
        );
        let mut builder = MultiProjectMidiBuilder::new();
        builder.push_model("/only.yin", &only_non_midi).unwrap();
        assert_eq!(
            builder.finish().unwrap_err(),
            MultiProjectMidiError::NoMidiTracks
        );

        let mut midi = TrackData::new(0, 3);
        midi.name = "Midi".into();
        let mixed = model_with_tracks(
            480,
            vec![folder, audio, midi],
            vec![Vec::new(), Vec::new(), vec![note(0, 60, 64)]],
        );
        let mut builder = MultiProjectMidiBuilder::new();
        builder.push_model("/mixed.yin", &mixed).unwrap();
        let merged = builder.finish().unwrap();
        assert_eq!(merged.tracks.len(), 2, "只保留 Master + Midi 轨");
        assert_eq!(merged.tracks[1].name, "Midi");
        assert_eq!(merged.note_count, 1);
    }

    #[test]
    fn timeline_comparison_ignores_loaded_automation_ids() {
        let mut a = model_with_tracks(
            480,
            vec![TrackData::new(0, 0)],
            vec![vec![note(0, 120, 60)]],
        );
        let mut tempo = AutomationEvent {
            id: 7,
            tick: 0,
            value: 120.0,
            shape: Default::default(),
        };
        Arc::make_mut(&mut a.conductor).tempo.events.push(tempo);

        let mut b = model_with_tracks(480, vec![TrackData::new(0, 0)], vec![vec![note(0, 60, 60)]]);
        tempo.id = 999;
        Arc::make_mut(&mut b.conductor).tempo.events.push(tempo);

        let mut builder = MultiProjectMidiBuilder::new();
        builder.push_model("/a.yin", &a).unwrap();
        builder.push_model("/b.yin", &b).unwrap();
        let merged = builder.finish().unwrap();
        assert_eq!(merged.tracks.len(), 3);
        assert_eq!(merged.conductor.tempo.events.len(), 1);
        assert_eq!(merged.note_count, 2);
    }

    #[test]
    fn rejects_track_and_note_counts_beyond_limits() {
        let shared_midi = Arc::new(TrackData::new(0, 0));
        let mut master = TrackData::new(0, 0);
        master.kind = TrackKind::Master;
        let mut tracks = vec![Arc::new(master)];
        tracks.extend((0..=MAX_MERGED_MIDI_TRACKS).map(|_| Arc::clone(&shared_midi)));
        let too_many_tracks = YinModel {
            tracks,
            meta: ProjectMeta {
                ppq: 480,
                ..Default::default()
            },
            conductor: Arc::new(ConductorData::default()),
            ..Default::default()
        };
        let mut builder = MultiProjectMidiBuilder::new();
        let err = builder
            .push_model("/too-many-tracks.yin", &too_many_tracks)
            .unwrap_err();
        assert!(matches!(
            err,
            MultiProjectMidiError::TooManyTracks { count, max }
                if count == MAX_MERGED_MIDI_TRACKS + 1 && max == MAX_MERGED_MIDI_TRACKS
        ));
        assert_eq!(builder.source_count(), 0, "超限失败不得部分接收来源");

        let mut two_tracks = YinModel {
            tracks: vec![
                Arc::new({
                    let mut master = TrackData::new(0, 0);
                    master.kind = TrackKind::Master;
                    master
                }),
                Arc::new(TrackData::new(0, 0)),
                Arc::new(TrackData::new(0, 1)),
            ],
            meta: ProjectMeta {
                ppq: 480,
                ..Default::default()
            },
            conductor: Arc::new(ConductorData::default()),
            ..Default::default()
        };
        two_tracks.track_note_count = vec![0, u32::MAX, 1];
        let mut builder = MultiProjectMidiBuilder::new();
        let err = builder
            .push_model("/too-many-notes.yin", &two_tracks)
            .unwrap_err();
        assert!(matches!(
            err,
            MultiProjectMidiError::TooManyNotes { count, max }
                if count == u64::from(u32::MAX) + 1 && max == MAX_MERGED_MIDI_NOTES
        ));
        assert_eq!(builder.source_count(), 0, "超限失败不得部分接收来源");
    }
}
