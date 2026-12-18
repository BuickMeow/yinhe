//! 当前分区按需深度分析：单次遍历音符桶，汇总每轨 gate、力度、起音密度、
//! 音域与控制事件，并给出可人工更正的类别建议。
//!
//! 分析只读模型，不修改轨道/音符/混音，不自动分区、静音、卸载或删音；
//! 只在用户主动发起时运行，支持进度与取消。

use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};
use yinhe_core::{TrackKind, YinModel};
use yinhe_types::KEY_COUNT;

/// 进度/取消检查批次（与 MIDI 解析的 NoteOn 批次同量级）。
const ANALYSIS_NOTE_BATCH: u64 = 65_536;
/// 起音密度（每拍音符数）达到该值建议视为音符画。
pub const NOTE_ART_MIN_NOTES_PER_BEAT: f32 = 32.0;
/// 控制事件数达到该值才参与重负载 FX/混合判定。
pub const FX_MIN_CONTROL_EVENTS: u64 = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrackCategory {
    Music,
    HeavyFx,
    NoteArt,
    Mixed,
    Unknown,
}

impl TrackCategory {
    pub fn label_key(self) -> &'static str {
        match self {
            Self::Music => "track_analysis.category.music",
            Self::HeavyFx => "track_analysis.category.heavy_fx",
            Self::NoteArt => "track_analysis.category.note_art",
            Self::Mixed => "track_analysis.category.mixed",
            Self::Unknown => "track_analysis.category.unknown",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrackAnalysisError {
    Cancelled,
}

impl std::fmt::Display for TrackAnalysisError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cancelled => write!(f, "分析已取消"),
        }
    }
}

impl std::error::Error for TrackAnalysisError {}

/// 单轨深度分析汇总；所有字段均可由模型直接核对。
#[derive(Clone, Debug, PartialEq)]
pub struct TrackAnalysisMetrics {
    pub track_index: u16,
    /// 工程内稳定轨道身份（持久化 `.yin` 保留的 Track UUID）；人工更正按此关联。
    pub track_uuid: String,
    pub name: String,
    pub note_count: u64,
    pub audible_note_count: u64,
    pub min_gate_ticks: Option<u32>,
    pub max_gate_ticks: Option<u32>,
    pub average_gate_ticks: f32,
    pub min_velocity: Option<u8>,
    pub max_velocity: Option<u8>,
    pub average_velocity: f32,
    pub min_key: Option<u8>,
    pub max_key: Option<u8>,
    pub distinct_keys: u16,
    pub onset_start_tick: Option<u32>,
    /// 最后一个音符的起音 tick。
    pub onset_end_tick: Option<u32>,
    /// 起音密度：总音符数 / 起音跨度所占整数拍数（至少 1 拍；
    /// 拍数 = ceil((onset_end - onset_start + 1) / ppq)）。
    pub notes_per_beat: f32,
    pub control_event_count: u64,
    pub suggestion: TrackCategory,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PartitionTrackAnalysis {
    pub ppq: u32,
    pub model_note_count: u64,
    pub tracks: Vec<TrackAnalysisMetrics>,
}

#[derive(Clone, Copy)]
struct TrackAcc {
    note_count: u64,
    audible_note_count: u64,
    min_gate_ticks: Option<u32>,
    max_gate_ticks: Option<u32>,
    gate_sum: u64,
    min_velocity: Option<u8>,
    max_velocity: Option<u8>,
    velocity_sum: u64,
    min_key: Option<u8>,
    max_key: Option<u8>,
    key_bits: [u64; 2],
    onset_start_tick: Option<u32>,
    onset_end_tick: Option<u32>,
    control_event_count: u64,
}

impl TrackAcc {
    fn new() -> Self {
        Self {
            note_count: 0,
            audible_note_count: 0,
            min_gate_ticks: None,
            max_gate_ticks: None,
            gate_sum: 0,
            min_velocity: None,
            max_velocity: None,
            velocity_sum: 0,
            min_key: None,
            max_key: None,
            key_bits: [0; 2],
            onset_start_tick: None,
            onset_end_tick: None,
            control_event_count: 0,
        }
    }
}

fn onset_beats(acc: &TrackAcc, ppq: u32) -> f64 {
    let ppq = ppq.max(1);
    let start = acc.onset_start_tick.unwrap_or(0);
    let end = acc.onset_end_tick.unwrap_or(start);
    let span = end.saturating_sub(start).saturating_add(1);
    (f64::from(span) / f64::from(ppq)).ceil().max(1.0)
}

fn notes_per_beat(acc: &TrackAcc, ppq: u32) -> f32 {
    acc.note_count as f32 / onset_beats(acc, ppq) as f32
}

fn suggest_category(acc: &TrackAcc, ppq: u32) -> TrackCategory {
    if acc.note_count == 0 {
        return if acc.control_event_count > 0 {
            TrackCategory::HeavyFx
        } else {
            TrackCategory::Unknown
        };
    }
    let density = notes_per_beat(acc, ppq);
    let dense = density >= NOTE_ART_MIN_NOTES_PER_BEAT;
    let fx_present = acc.control_event_count >= FX_MIN_CONTROL_EVENTS
        && acc.control_event_count * 4 >= acc.note_count;
    let fx_heavy = acc.control_event_count >= FX_MIN_CONTROL_EVENTS
        && acc.control_event_count >= acc.note_count;
    if dense && fx_present {
        TrackCategory::Mixed
    } else if dense {
        TrackCategory::NoteArt
    } else if fx_heavy {
        TrackCategory::HeavyFx
    } else if fx_present {
        TrackCategory::Mixed
    } else {
        TrackCategory::Music
    }
}

fn control_event_count(model: &YinModel, track_idx: usize) -> u64 {
    let Some(track) = model.tracks.get(track_idx) else {
        return 0;
    };
    let lanes: u64 = track
        .automation_lanes
        .iter()
        .map(|lane| lane.events.len() as u64)
        .sum();
    lanes + track.program_change.len() as u64
}

/// 分析当前模型（当前分区）的非 Master/Folder 轨。
///
/// `on_progress` 收到 0.0..=1.0 单调进度；`cancel` 置位后在下一个批次返回
/// `TrackAnalysisError::Cancelled`。模型只读，不会被修改。
pub fn analyze_partition_with_control(
    model: &YinModel,
    mut on_progress: impl FnMut(f32),
    cancel: Option<&AtomicBool>,
) -> Result<PartitionTrackAnalysis, TrackAnalysisError> {
    let is_cancelled = || cancel.is_some_and(|flag| flag.load(Ordering::Relaxed));
    on_progress(0.0);
    if is_cancelled() {
        return Err(TrackAnalysisError::Cancelled);
    }
    let ppq = model.meta.ppq.max(1);
    let track_count = model.tracks.len();
    let mut acc = vec![TrackAcc::new(); track_count];
    for (idx, slot) in acc.iter_mut().enumerate() {
        slot.control_event_count = control_event_count(model, idx);
    }

    let total_notes = u64::from(model.note_count);
    let mut processed = 0u64;
    for key in 0..KEY_COUNT {
        if is_cancelled() {
            return Err(TrackAnalysisError::Cancelled);
        }
        let bucket = &model.notes[key];
        for note in bucket.iter() {
            let track = note.track as usize;
            if let Some(slot) = acc.get_mut(track) {
                slot.note_count = slot.note_count.saturating_add(1);
                if note.velocity > 1 {
                    slot.audible_note_count = slot.audible_note_count.saturating_add(1);
                }
                let gate = note.end_tick.saturating_sub(note.start_tick);
                slot.min_gate_ticks = Some(slot.min_gate_ticks.map_or(gate, |v| v.min(gate)));
                slot.max_gate_ticks = Some(slot.max_gate_ticks.map_or(gate, |v| v.max(gate)));
                slot.gate_sum = slot.gate_sum.saturating_add(u64::from(gate));
                let vel = note.velocity;
                slot.min_velocity = Some(slot.min_velocity.map_or(vel, |v| v.min(vel)));
                slot.max_velocity = Some(slot.max_velocity.map_or(vel, |v| v.max(vel)));
                slot.velocity_sum = slot.velocity_sum.saturating_add(u64::from(vel));
                let k = key as u8;
                slot.min_key = Some(slot.min_key.map_or(k, |v| v.min(k)));
                slot.max_key = Some(slot.max_key.map_or(k, |v| v.max(k)));
                if (k as usize) < 128 {
                    slot.key_bits[(k as usize) / 64] |= 1u64 << ((k as usize) % 64);
                }
                slot.onset_start_tick = Some(
                    slot.onset_start_tick
                        .map_or(note.start_tick, |v| v.min(note.start_tick)),
                );
                slot.onset_end_tick = Some(
                    slot.onset_end_tick
                        .map_or(note.start_tick, |v| v.max(note.start_tick)),
                );
            }
            processed = processed.saturating_add(1);
            if processed.is_multiple_of(ANALYSIS_NOTE_BATCH) {
                if is_cancelled() {
                    return Err(TrackAnalysisError::Cancelled);
                }
                let ratio = (processed as f32 / total_notes.max(1) as f32).min(1.0);
                on_progress(ratio * 0.99);
            }
        }
    }
    if is_cancelled() {
        return Err(TrackAnalysisError::Cancelled);
    }

    let mut tracks = Vec::new();
    for (idx, (track, slot)) in model.tracks.iter().zip(acc.iter()).enumerate() {
        if matches!(track.kind, TrackKind::Master | TrackKind::Folder) {
            continue;
        }
        let note_count = slot.note_count;
        let avg_gate = if note_count > 0 {
            slot.gate_sum as f32 / note_count as f32
        } else {
            0.0
        };
        let avg_velocity = if note_count > 0 {
            slot.velocity_sum as f32 / note_count as f32
        } else {
            0.0
        };
        let notes_per_beat = notes_per_beat(slot, ppq);
        let distinct_keys = slot.key_bits.iter().map(|b| b.count_ones()).sum::<u32>() as u16;
        tracks.push(TrackAnalysisMetrics {
            track_index: idx as u16,
            track_uuid: track.uuid.clone(),
            name: track.name.clone(),
            note_count,
            audible_note_count: slot.audible_note_count,
            min_gate_ticks: slot.min_gate_ticks,
            max_gate_ticks: slot.max_gate_ticks,
            average_gate_ticks: avg_gate,
            min_velocity: slot.min_velocity,
            max_velocity: slot.max_velocity,
            average_velocity: avg_velocity,
            min_key: slot.min_key,
            max_key: slot.max_key,
            distinct_keys,
            onset_start_tick: slot.onset_start_tick,
            onset_end_tick: slot.onset_end_tick,
            notes_per_beat,
            control_event_count: slot.control_event_count,
            suggestion: suggest_category(slot, ppq),
        });
    }
    on_progress(1.0);
    Ok(PartitionTrackAnalysis {
        ppq,
        model_note_count: total_notes,
        tracks,
    })
}

/// 无进度/取消的便捷包装。
pub fn analyze_partition(model: &YinModel) -> PartitionTrackAnalysis {
    analyze_partition_with_control(model, |_| {}, None).unwrap_or_else(|_| PartitionTrackAnalysis {
        ppq: model.meta.ppq.max(1),
        model_note_count: u64::from(model.note_count),
        tracks: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use yinhe_core::{NoteEvent, PcEvent, ProjectMeta, TrackData, TrackKind, YinModel};
    use yinhe_types::{AutomationEvent, AutomationLane, AutomationTarget, SegmentShape};

    use super::*;

    fn make_model(notes_per_track: Vec<Vec<NoteEvent>>) -> YinModel {
        let mut tracks = vec![Arc::new({
            let mut m = TrackData::new(0, 0);
            m.name = "Master".into();
            m.kind = TrackKind::Master;
            m
        })];
        for (i, _) in notes_per_track.iter().enumerate() {
            let mut t = TrackData::new(0, (i % 16) as u8);
            t.name = format!("T{}", i + 1);
            tracks.push(Arc::new(t));
        }
        let mut model = YinModel {
            tracks,
            meta: ProjectMeta {
                ppq: 480,
                ..Default::default()
            },
            ..Default::default()
        };
        // load_track_notes 列表按 model.tracks 下标对齐：0 号 Master 占一个空槽。
        let mut aligned = Vec::with_capacity(notes_per_track.len() + 1);
        aligned.push(Vec::new());
        aligned.extend(notes_per_track);
        model.load_track_notes(aligned);
        model.rebuild();
        model
    }

    fn note(start: u32, end: u32, key: u8, vel: u8) -> NoteEvent {
        NoteEvent {
            id: 0,
            start_tick: start,
            end_tick: end,
            key,
            velocity: vel,
        }
    }

    fn add_controls(model: &mut YinModel, track_idx: usize, count: usize) {
        let track = Arc::make_mut(&mut model.tracks[track_idx]);
        track.automation_lanes.push(AutomationLane {
            target: AutomationTarget::CC { controller: 7 },
            track: track_idx as u16,
            events: (0..count)
                .map(|i| AutomationEvent {
                    id: i as u32,
                    tick: i as u32,
                    value: 0.5,
                    shape: SegmentShape::Step,
                })
                .collect(),
        });
    }

    #[test]
    fn aggregates_single_pass_metrics_and_suggestions_without_mutating_model() {
        // T1: 音乐轨；T2: 重负载 FX（控制事件主导）；T3: 音符画；T4: 混合；T5: 空轨未知。
        let t1 = vec![
            note(0, 240, 60, 100),
            note(480, 720, 64, 80),
            note(480, 600, 67, 1),
        ];
        // T2: 4 音符 + 128 控制事件（>= FX_MIN_CONTROL_EVENTS 且控制数 >= 音符数）
        let t2 = vec![note(0, 480, 60, 90); 4];
        // T3: 每拍 64 个音符 -> 密度 64 >= 32
        let t3 = (0..64)
            .map(|i| note(i as u32, i as u32 + 240, 60, 90))
            .collect();
        // T4: 16 拍 160 音符（密度 10）+ 80 控制事件（>=64，80*4 >= 160）-> Mixed
        let t4 = (0..160)
            .map(|i| {
                let beat = (i / 10) as u32;
                note(beat * 480, beat * 480 + 240, 60, 90)
            })
            .collect();
        let t5: Vec<NoteEvent> = Vec::new();
        let mut model = make_model(vec![t1, t2, t3, t4, t5]);
        add_controls(&mut model, 2, 128);
        add_controls(&mut model, 4, 80);
        let before_note_count = model.note_count;
        let before_tracks = model.tracks.len();

        let mut progress = Vec::new();
        let analysis =
            analyze_partition_with_control(&model, |p| progress.push(p), None).expect("analysis");
        assert_eq!(model.note_count, before_note_count);
        assert_eq!(model.tracks.len(), before_tracks);
        assert_eq!(analysis.ppq, 480);
        assert_eq!(analysis.tracks.len(), 5, "跳过 Master，只分析内容轨");
        for (i, item) in analysis.tracks.iter().enumerate() {
            assert_eq!(item.track_index as usize, i + 1);
        }

        let m1 = &analysis.tracks[0];
        assert_eq!(m1.note_count, 3);
        assert_eq!(m1.audible_note_count, 2, "vel=1 不算可听");
        assert_eq!(m1.min_gate_ticks, Some(120));
        assert_eq!(m1.max_gate_ticks, Some(240));
        assert!((m1.average_gate_ticks - 200.0).abs() < 1e-3);
        assert_eq!(m1.min_velocity, Some(1));
        assert_eq!(m1.max_velocity, Some(100));
        assert_eq!(m1.min_key, Some(60));
        assert_eq!(m1.max_key, Some(67));
        assert_eq!(m1.distinct_keys, 3);
        assert_eq!(m1.onset_start_tick, Some(0));
        assert_eq!(m1.onset_end_tick, Some(480));
        assert!((m1.notes_per_beat - 1.5).abs() < 1e-3);
        assert_eq!(m1.suggestion, TrackCategory::Music);

        let m2 = &analysis.tracks[1];
        assert_eq!(m2.note_count, 4);
        assert_eq!(m2.control_event_count, 128);
        assert_eq!(m2.suggestion, TrackCategory::HeavyFx);

        let m3 = &analysis.tracks[2];
        assert_eq!(m3.note_count, 64);
        assert!(
            (m3.notes_per_beat - 64.0).abs() < 1e-3,
            "密度 {}",
            m3.notes_per_beat
        );
        assert_eq!(m3.suggestion, TrackCategory::NoteArt);

        let m4 = &analysis.tracks[3];
        assert_eq!(m4.note_count, 160);
        assert_eq!(m4.control_event_count, 80);
        assert!((m4.notes_per_beat - 10.0).abs() < 1e-3);
        assert_eq!(m4.suggestion, TrackCategory::Mixed);

        let m5 = &analysis.tracks[4];
        assert_eq!(m5.note_count, 0);
        assert_eq!(m5.control_event_count, 0);
        assert_eq!(m5.suggestion, TrackCategory::Unknown);

        assert!(progress.windows(2).all(|w| w[1] >= w[0]));
        assert_eq!(progress.last().copied(), Some(1.0));
    }

    #[test]
    fn control_only_track_and_program_changes_are_counted() {
        let mut model = make_model(vec![Vec::new()]);
        add_controls(&mut model, 1, 64);
        let pc_track = Arc::make_mut(&mut model.tracks[1]);
        pc_track.program_change.push(PcEvent {
            tick: 0,
            program: 3,
            bank_msb: 0xFF,
            bank_lsb: 0xFF,
        });
        let analysis = analyze_partition(&model);
        assert_eq!(analysis.tracks[0].control_event_count, 65);
        assert_eq!(analysis.tracks[0].suggestion, TrackCategory::HeavyFx);
    }

    #[test]
    fn cancellation_aborts_mid_scan() {
        let cancel = AtomicBool::new(false);
        let mut notes = Vec::new();
        for i in 0..70_000u32 {
            notes.push(note(i, i + 1, (i % 128) as u8, 100));
        }
        let model = make_model(vec![notes]);
        let err = analyze_partition_with_control(
            &model,
            |p| {
                if p > 0.0 {
                    cancel.store(true, Ordering::Relaxed);
                }
            },
            Some(&cancel),
        )
        .unwrap_err();
        assert_eq!(err, TrackAnalysisError::Cancelled);

        cancel.store(true, Ordering::Relaxed);
        assert_eq!(
            analyze_partition_with_control(&model, |_| {}, Some(&cancel)).unwrap_err(),
            TrackAnalysisError::Cancelled
        );
    }
}
