//! 直接扫描原始 SMF 字节，统计正力度 NoteOn、零力度关音、未配对与同音重叠配对歧义。

use std::collections::HashMap;
use std::path::Path;

use midly::{MetaMessage, MidiMessage, TrackEventKind};
use serde_json::{Value, json};

use crate::error::{CliError, CliResult};

#[derive(Default, Clone, Debug)]
pub struct RawSmfStats {
    pub format: u16,
    pub ppq: u32,
    pub track_count: usize,
    pub positive_note_on: u64,
    pub zero_velocity_note_on: u64,
    pub note_off: u64,
    pub unmatched_note_off: u64,
    pub unpaired_note_on: u64,
    pub overlapping_same_key_note_on: u64,
    pub overlapping_same_key_pairs: u64,
    pub controller_events: u64,
    pub pitch_bend_events: u64,
    pub program_changes: u64,
    pub sysex_events: u64,
    pub aftertouch_events: u64,
    pub tempo_events: u64,
    pub time_sig_events: u64,
    pub end_tick: u32,
    pub paired_by_lifo: u64,
}

impl RawSmfStats {
    pub fn to_json(&self) -> Value {
        json!({
            "format": self.format,
            "ppq": self.ppq,
            "track_count": self.track_count,
            "positive_note_on": self.positive_note_on,
            "zero_velocity_note_on": self.zero_velocity_note_on,
            "note_off": self.note_off,
            "unmatched_note_off": self.unmatched_note_off,
            "unpaired_note_on": self.unpaired_note_on,
            "overlapping_same_key_note_on": self.overlapping_same_key_note_on,
            "overlapping_same_key_pairs": self.overlapping_same_key_pairs,
            "controller_events": self.controller_events,
            "pitch_bend_events": self.pitch_bend_events,
            "program_changes": self.program_changes,
            "sysex_events": self.sysex_events,
            "aftertouch_events": self.aftertouch_events,
            "tempo_events": self.tempo_events,
            "time_sig_events": self.time_sig_events,
            "end_tick": self.end_tick,
            "same_key_note_pairing_policy": "LIFO: 同一通道同一音高的 NoteOff/零力度 NoteOn 关闭最近一次未结束的 NoteOn",
        })
    }
}

pub fn scan_smf_path(path: &Path) -> CliResult<RawSmfStats> {
    let file = std::fs::File::open(path)
        .map_err(|e| CliError::read(format!("无法打开 MIDI {}: {e}", path.display())))?;
    if file.metadata().map(|m| m.len() != 0).unwrap_or(false)
        && let Ok(map) = unsafe { memmap2::MmapOptions::new().map(&file) }
    {
        return scan_smf_bytes(&map);
    }
    let data = std::fs::read(path).map_err(|e| CliError::read(format!("读取 MIDI 失败: {e}")))?;
    scan_smf_bytes(&data)
}

pub fn scan_smf_bytes(data: &[u8]) -> CliResult<RawSmfStats> {
    let (header, track_iter) = midly::parse(data)
        .map_err(|e| CliError::unsupported_format(format!("MIDI 格式错误: {e}")))?;
    let format = match header.format {
        midly::Format::SingleTrack => 0u16,
        midly::Format::Parallel => 1,
        midly::Format::Sequential => 2,
    };
    let mut stats = RawSmfStats {
        format,
        ..RawSmfStats::default()
    };
    stats.ppq = match header.timing {
        midly::Timing::Metrical(t) => u32::from(t.as_int()),
        midly::Timing::Timecode(_, _) => 480,
    };
    let mut total_tracks = 0usize;
    for track_result in track_iter {
        let events = track_result
            .map_err(|e| CliError::unsupported_format(format!("MIDI 轨道格式错误: {e}")))?;
        total_tracks += 1;
        let mut tick = 0u32;
        let mut port = 0u8;
        // (global_channel, key) -> 活跃 NoteOn 的力度列表（栈顶最近）
        let mut active: HashMap<(u8, u8), Vec<u8>> = HashMap::new();
        for ev in events {
            let ev =
                ev.map_err(|e| CliError::unsupported_format(format!("MIDI 事件格式错误: {e}")))?;
            tick += ev.delta.as_int();
            stats.end_tick = stats.end_tick.max(tick);
            match ev.kind {
                TrackEventKind::Meta(MetaMessage::Tempo(_)) => stats.tempo_events += 1,
                TrackEventKind::Meta(MetaMessage::TimeSignature(_, _, _, _)) => {
                    stats.time_sig_events += 1
                }
                TrackEventKind::Meta(MetaMessage::MidiPort(p)) => port = p.as_int(),
                TrackEventKind::Midi { channel, message } => {
                    let ch = (port & 0x0F) << 4 | (channel.as_int() & 0x0F);
                    match message {
                        MidiMessage::NoteOn { key, vel } => {
                            let key = key.as_int();
                            let vel = vel.as_int();
                            if vel > 0 {
                                stats.positive_note_on += 1;
                                let stack = active.entry((ch, key)).or_default();
                                if !stack.is_empty() {
                                    stats.overlapping_same_key_note_on += 1;
                                    stats.overlapping_same_key_pairs += stack.len() as u64;
                                }
                                stack.push(vel);
                            } else {
                                stats.zero_velocity_note_on += 1;
                                match active.get_mut(&(ch, key)) {
                                    Some(stack) if !stack.is_empty() => {
                                        if stack.len() > 1 {
                                            stats.paired_by_lifo += 1;
                                        }
                                        stack.pop();
                                    }
                                    _ => stats.unmatched_note_off += 1,
                                }
                            }
                        }
                        MidiMessage::NoteOff { key, .. } => {
                            stats.note_off += 1;
                            let key = key.as_int();
                            match active.get_mut(&(ch, key)) {
                                Some(stack) if !stack.is_empty() => {
                                    if stack.len() > 1 {
                                        stats.paired_by_lifo += 1;
                                    }
                                    stack.pop();
                                }
                                _ => stats.unmatched_note_off += 1,
                            }
                        }
                        MidiMessage::Controller { .. } => stats.controller_events += 1,
                        MidiMessage::PitchBend { .. } => stats.pitch_bend_events += 1,
                        MidiMessage::ProgramChange { .. } => stats.program_changes += 1,
                        MidiMessage::Aftertouch { .. } | MidiMessage::ChannelAftertouch { .. } => {
                            stats.aftertouch_events += 1
                        }
                    }
                }
                TrackEventKind::SysEx(_) | TrackEventKind::Escape(_) => stats.sysex_events += 1,
                _ => {}
            }
        }
        stats.unpaired_note_on += active.values().map(|s| s.len() as u64).sum::<u64>();
    }
    stats.track_count = total_tracks;
    Ok(stats)
}
