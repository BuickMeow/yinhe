use std::collections::BTreeMap;

use yinhe_core::{TrackKind, YinModel};

use crate::error::FlpError;

pub(crate) const FL12_PLAYLIST_TRACKS: usize = 199;
pub(crate) const FL12_MAX_PATTERNS: usize = 999;
pub(crate) const NOTE_RECORD_LEN: usize = 24;
/// FL parses the PatternNotes event length as signed 32-bit.
pub(crate) const MAX_PATTERN_NOTES: usize = (i32::MAX as usize) / NOTE_RECORD_LEN;

const MIDI_OUT_DEFAULT_COLOR: [u8; 3] = [96, 114, 115];
const DEFAULT_LANE_COLOR: [u8; 3] = [72, 81, 86];

pub(crate) struct ChannelMeta {
    pub name: String,
    pub color: [u8; 3],
    pub midi_channel: u8,
    pub bank: u8,
    pub program: u8,
}

pub(crate) struct PatternMeta {
    pub id: u16,
    pub track_index: usize,
    pub name: String,
    pub color: [u8; 3],
    pub muted: bool,
    pub rack_channel: u16,
    pub note_color: u8,
    pub lane: usize,
}

pub(crate) struct LaneMeta {
    pub name: Option<String>,
    pub color: [u8; 3],
}

pub(crate) struct ExportPlan {
    pub channels: Vec<ChannelMeta>,
    pub patterns: Vec<PatternMeta>,
    pub lanes: Vec<LaneMeta>,
    pub song_end: u32,
    pub notes: u64,
    pub playlist_tracks: usize,
}

impl ExportPlan {
    pub(crate) fn build(
        model: &YinModel,
        per_track_notes: &[usize],
        notes: u64,
        max_note_tick: u32,
    ) -> Result<Self, FlpError> {
        let exportable: Vec<usize> = model
            .tracks
            .iter()
            .enumerate()
            .filter(|(i, t)| {
                t.kind == TrackKind::Midi && per_track_notes.get(*i).copied().unwrap_or(0) > 0
            })
            .map(|(i, _)| i)
            .collect();
        if exportable.is_empty() {
            return Err(FlpError::Empty);
        }
        if exportable.len() > FL12_MAX_PATTERNS {
            return Err(FlpError::TooManyPatterns {
                actual: exportable.len(),
            });
        }
        // Deterministic order follows model tracks; reject any pattern whose
        // PatternNotes event would exceed FL's signed-32-bit event length.
        for (pattern_idx, &track_idx) in exportable.iter().enumerate() {
            let count = per_track_notes[track_idx];
            if count > MAX_PATTERN_NOTES {
                let track = &model.tracks[track_idx];
                let name = if track.name.trim().is_empty() {
                    format!("Pattern {}", pattern_idx + 1)
                } else {
                    track.name.clone()
                };
                return Err(FlpError::PatternTooLarge {
                    name,
                    notes: count,
                    max: MAX_PATTERN_NOTES,
                });
            }
        }

        let mut channel_tracks: BTreeMap<u8, Vec<usize>> = BTreeMap::new();
        for &track_idx in &exportable {
            let track = &model.tracks[track_idx];
            channel_tracks
                .entry(track.global_channel())
                .or_default()
                .push(track_idx);
        }

        let mut channels = Vec::with_capacity(channel_tracks.len());
        let mut channel_map: BTreeMap<u8, u16> = BTreeMap::new();
        for (global_channel, track_indices) in &channel_tracks {
            let first = &model.tracks[track_indices[0]];
            let rack_index = u16::try_from(channels.len()).map_err(|_| FlpError::Empty)?;
            channel_map.insert(*global_channel, rack_index);
            let name = if track_indices.len() == 1 && !first.name.trim().is_empty() {
                first.name.clone()
            } else {
                default_channel_name(*global_channel)
            };
            let color = if track_indices.len() == 1 {
                flp_color(first.color)
            } else {
                MIDI_OUT_DEFAULT_COLOR
            };
            let (bank, program) = model
                .channel_instruments
                .get(*global_channel as usize)
                .and_then(|inst| *inst)
                .map(|inst| (if inst.is_drum { 128 } else { inst.bank_msb }, inst.program))
                .unwrap_or((0, 0));
            channels.push(ChannelMeta {
                name,
                color,
                midi_channel: first.channel & 0x0F,
                bank,
                program,
            });
        }

        let mut lane_members: Vec<Vec<usize>> = vec![Vec::new(); FL12_PLAYLIST_TRACKS];
        let mut patterns = Vec::with_capacity(exportable.len());
        for (idx, &track_idx) in exportable.iter().enumerate() {
            let track = &model.tracks[track_idx];
            let id = u16::try_from(idx + 1).map_err(|_| FlpError::TooManyPatterns {
                actual: exportable.len(),
            })?;
            let lane = idx % FL12_PLAYLIST_TRACKS;
            lane_members[lane].push(idx);
            let rack_channel = channel_map
                .get(&track.global_channel())
                .copied()
                .unwrap_or(0);
            patterns.push(PatternMeta {
                id,
                track_index: track_idx,
                name: track.name.clone(),
                color: flp_color(track.color),
                muted: track.muted,
                rack_channel,
                note_color: track.channel & 0x0F,
                lane,
            });
            debug_assert_eq!(patterns.len(), idx + 1);
        }
        let mut lanes = Vec::with_capacity(FL12_PLAYLIST_TRACKS);
        let mut playlist_tracks = 0usize;
        for members in &lane_members {
            if members.len() == 1 {
                let pattern = &patterns[members[0]];
                let track = &model.tracks[pattern.track_index];
                let name = (!track.name.trim().is_empty()).then(|| track.name.clone());
                lanes.push(LaneMeta {
                    name,
                    color: pattern.color,
                });
                playlist_tracks += 1;
            } else {
                lanes.push(LaneMeta {
                    name: None,
                    color: DEFAULT_LANE_COLOR,
                });
                if !members.is_empty() {
                    playlist_tracks += 1;
                }
            }
        }

        Ok(Self {
            channels,
            patterns,
            lanes,
            song_end: max_note_tick.max(1),
            notes,
            playlist_tracks,
        })
    }
}

fn default_channel_name(global_channel: u8) -> String {
    let port = (global_channel >> 4) & 0x0F;
    let channel = global_channel & 0x0F;
    format!("Port {} · Ch {}", (b'A' + port) as char, channel + 1)
}

pub(crate) fn flp_color(rgba: [f32; 4]) -> [u8; 3] {
    [to_u8(rgba[0]), to_u8(rgba[1]), to_u8(rgba[2])]
}

fn to_u8(v: f32) -> u8 {
    if v.is_finite() {
        (v.clamp(0.0, 1.0) * 255.0).round() as u8
    } else {
        0
    }
}
