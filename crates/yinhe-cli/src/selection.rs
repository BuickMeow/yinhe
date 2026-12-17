//! 查询/批量操作共用的筛选与轨道解析规则。

use yinhe_core::{TrackKind, YinModel};
use yinhe_types::{AutomationLane, AutomationTarget};

use crate::error::{CliError, CliResult};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EventKind {
    Note,
    Cc,
    PitchBend,
    Rpn,
    Nrpn,
    ProgramChange,
    Tempo,
    TimeSig,
}

impl EventKind {
    pub fn parse_list(value: &str) -> CliResult<Vec<Self>> {
        let mut out = Vec::new();
        for raw in value.split(',') {
            let v = raw.trim().to_ascii_lowercase().replace(['-', ' '], "_");
            if v.is_empty() {
                continue;
            }
            let items: Vec<Self> = match v.as_str() {
                "all" => vec![
                    Self::Note,
                    Self::Cc,
                    Self::PitchBend,
                    Self::Rpn,
                    Self::Nrpn,
                    Self::ProgramChange,
                ],
                "note" | "notes" => vec![Self::Note],
                "cc" | "controller" => vec![Self::Cc],
                "controller_subset" => vec![Self::Cc],
                "controls" | "control" | "control_events" => vec![
                    Self::Cc,
                    Self::PitchBend,
                    Self::Rpn,
                    Self::Nrpn,
                    Self::ProgramChange,
                ],
                "pitch_bend" | "pitchbend" | "pb" | "bend" => vec![Self::PitchBend],
                "program_change" | "programchange" | "pc" | "program" => {
                    vec![Self::ProgramChange]
                }
                "rpn" => vec![Self::Rpn],
                "nrpn" => vec![Self::Nrpn],
                "tempo" => vec![Self::Tempo],
                "time_sig" | "timesig" | "time_signature" => vec![Self::TimeSig],
                _ => {
                    return Err(CliError::argument(format!(
                        "未知事件种类: {raw}（可用: note, cc, pitch_bend, program_change, rpn, nrpn, tempo, time_sig, controls, all）"
                    )));
                }
            };
            for item in items {
                if !out.contains(&item) {
                    out.push(item);
                }
            }
        }
        Ok(out)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Note => "note",
            Self::Cc => "cc",
            Self::PitchBend => "pitch_bend",
            Self::Rpn => "rpn",
            Self::Nrpn => "nrpn",
            Self::ProgramChange => "program_change",
            Self::Tempo => "tempo",
            Self::TimeSig => "time_sig",
        }
    }

    pub fn sort_order(self) -> u8 {
        match self {
            Self::Note => 0,
            Self::ProgramChange => 1,
            Self::Cc => 2,
            Self::Rpn => 3,
            Self::Nrpn => 4,
            Self::PitchBend => 5,
            Self::Tempo => 6,
            Self::TimeSig => 7,
        }
    }
}

#[derive(Clone, Debug)]
pub struct QueryFilter {
    pub tracks: Vec<String>,
    pub ports: Vec<u8>,
    pub channels: Vec<u8>,
    pub from: u32,
    pub to: u32,
    pub key_min: u8,
    pub key_max: u8,
    pub velocity_min: u8,
    pub velocity_max: u8,
    pub kinds: Option<Vec<EventKind>>,
    pub cc: Option<Vec<u8>>,
    pub playable_only: bool,
    pub overlap: bool,
    pub clip_id: Option<u32>,
}

impl Default for QueryFilter {
    fn default() -> Self {
        Self {
            tracks: Vec::new(),
            ports: Vec::new(),
            channels: Vec::new(),
            from: 0,
            to: u32::MAX,
            key_min: 0,
            key_max: 127,
            velocity_min: 0,
            velocity_max: 127,
            kinds: None,
            cc: None,
            playable_only: false,
            overlap: false,
            clip_id: None,
        }
    }
}

impl QueryFilter {
    pub fn validate(&self) -> CliResult<()> {
        if self.from > self.to {
            return Err(CliError::argument_with(
                format!("无效范围: from={} 大于 to={}", self.from, self.to),
                serde_json::json!({
                    "kind": "invalid_range",
                    "from": self.from,
                    "to": self.to,
                }),
            ));
        }
        if self.key_min > self.key_max {
            return Err(CliError::argument_with(
                format!("无效音高范围: {} > {}", self.key_min, self.key_max),
                serde_json::json!({ "kind": "invalid_range", "key_min": self.key_min, "key_max": self.key_max }),
            ));
        }
        if self.velocity_min > self.velocity_max {
            return Err(CliError::argument_with(
                format!(
                    "无效力度范围: {} > {}",
                    self.velocity_min, self.velocity_max
                ),
                serde_json::json!({ "kind": "invalid_range", "velocity_min": self.velocity_min, "velocity_max": self.velocity_max }),
            ));
        }
        for p in &self.ports {
            if *p > 15 {
                return Err(CliError::argument(format!("端口超出 0..15 范围: {p}")));
            }
        }
        for ch in &self.channels {
            if *ch > 15 {
                return Err(CliError::argument(format!("通道超出 0..15 范围: {ch}")));
            }
        }
        if let Some(ccs) = &self.cc {
            for c in ccs {
                if *c > 127 {
                    return Err(CliError::argument(format!("CC 编号超出 0..127 范围: {c}")));
                }
            }
        }
        Ok(())
    }

    pub fn kinds_effective(&self) -> Vec<EventKind> {
        self.kinds.clone().unwrap_or_else(|| {
            vec![
                EventKind::Note,
                EventKind::Cc,
                EventKind::PitchBend,
                EventKind::Rpn,
                EventKind::Nrpn,
                EventKind::ProgramChange,
            ]
        })
    }

    pub fn includes_note(&self) -> bool {
        self.includes_kind(EventKind::Note)
    }

    pub fn includes_kind(&self, kind: EventKind) -> bool {
        match &self.kinds {
            Some(k) => k.contains(&kind),
            None => !matches!(kind, EventKind::Tempo | EventKind::TimeSig),
        }
    }

    pub fn filter_json(&self) -> serde_json::Value {
        serde_json::json!({
            "track_uuids": self.tracks,
            "ports_zero_based": self.ports,
            "channels_zero_based": self.channels,
            "from_tick": self.from,
            "to_tick": self.to,
            "key_min": self.key_min,
            "key_max": self.key_max,
            "velocity_min": self.velocity_min,
            "velocity_max": self.velocity_max,
            "event_kinds": self.kinds_effective().iter().map(|k| k.as_str()).collect::<Vec<_>>(),
            "cc": self.cc,
            "mode": if self.overlap { "overlap" } else { "onset" },
            "playable_only": self.playable_only,
            "clip_id": self.clip_id,
        })
    }
}

pub fn any_solo(tracks: &[std::sync::Arc<yinhe_core::TrackData>], mask: &[bool]) -> bool {
    tracks
        .iter()
        .enumerate()
        .any(|(i, t)| mask.get(i).copied().unwrap_or(false) && t.soloed)
}

pub fn is_track_playable(
    tracks: &[std::sync::Arc<yinhe_core::TrackData>],
    idx: usize,
    any_solo: bool,
) -> bool {
    let Some(t) = tracks.get(idx) else {
        return false;
    };
    if t.kind != TrackKind::Midi {
        return false;
    }
    if any_solo { t.soloed } else { !t.muted }
}

/// 解析轨道筛选（UUID / 端口 / 通道 / 可播放）为布尔掩码。
pub fn resolve_track_mask(model: &YinModel, filter: &QueryFilter) -> CliResult<Vec<bool>> {
    let n = model.tracks.len();
    let mut mask = vec![true; n];
    if !filter.tracks.is_empty() {
        mask.fill(false);
        for wanted in &filter.tracks {
            let mut found = false;
            for (i, t) in model.tracks.iter().enumerate() {
                if t.uuid == *wanted {
                    mask[i] = true;
                    found = true;
                }
            }
            if !found {
                return Err(CliError::argument_with(
                    format!("无效轨道引用: {wanted}"),
                    serde_json::json!({ "kind": "invalid_reference", "track": wanted }),
                ));
            }
        }
    }
    if !filter.ports.is_empty() {
        for (i, t) in model.tracks.iter().enumerate() {
            if !filter.ports.contains(&t.port) {
                mask[i] = false;
            }
        }
    }
    if !filter.channels.is_empty() {
        for (i, t) in model.tracks.iter().enumerate() {
            if !filter.channels.contains(&t.channel) {
                mask[i] = false;
            }
        }
    }
    if filter.playable_only {
        let solo = any_solo(&model.tracks, &mask);
        for (i, selected) in mask.iter_mut().enumerate() {
            if *selected && !is_track_playable(&model.tracks, i, solo) {
                *selected = false;
            }
        }
    }
    if let Some(clip_id) = filter.clip_id {
        let mut referenced = false;
        for (i, t) in model.tracks.iter().enumerate() {
            if !mask[i] {
                continue;
            }
            if t.clips.iter().any(|c| c.id == clip_id) {
                referenced = true;
            } else {
                mask[i] = false;
            }
        }
        if !referenced {
            return Err(CliError::argument_with(
                format!("无效片段引用: clip_id={clip_id}"),
                serde_json::json!({ "kind": "invalid_reference", "clip_id": clip_id }),
            ));
        }
    }
    Ok(mask)
}

pub fn note_matches_clip(track: &yinhe_core::TrackData, clip_id: Option<u32>, tick: u32) -> bool {
    match clip_id {
        None => true,
        Some(id) => track
            .clips
            .iter()
            .find(|c| c.id == id)
            .is_some_and(|c| c.contains_tick(tick)),
    }
}

/// 自动化 lane 对应到查询事件类型的分类。内置 Param 目标按 MIDI 绑定归类。
pub fn lane_event_kind(lane: &AutomationLane) -> Option<(EventKind, Option<u8>)> {
    match &lane.target {
        AutomationTarget::CC { controller } => Some((EventKind::Cc, Some(*controller))),
        AutomationTarget::PitchBend => Some((EventKind::PitchBend, None)),
        AutomationTarget::Rpn { .. } => Some((EventKind::Rpn, None)),
        AutomationTarget::Nrpn { .. } => Some((EventKind::Nrpn, None)),
        AutomationTarget::Tempo => Some((EventKind::Tempo, None)),
        AutomationTarget::Param { device, id, .. } => {
            use yinhe_types::automation::{MidiBinding, builtin_param};
            if let Some(info) = builtin_param(device, *id) {
                match info.midi {
                    MidiBinding::Cc(cc) => Some((EventKind::Cc, Some(cc))),
                    MidiBinding::PitchBend => Some((EventKind::PitchBend, None)),
                    MidiBinding::Rpn(_) => Some((EventKind::Rpn, None)),
                }
            } else {
                None
            }
        }
        _ => None,
    }
}
