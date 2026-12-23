//! FL Studio 12.3 FLP event stream encoding.
//!
//! All multi-byte values are little-endian. Event IDs 0..63 carry one byte,
//! 64..127 carry a word, 128..191 carry a dword, 192..255 carry a varint
//! length followed by that many bytes.

use std::time::{SystemTime, UNIX_EPOCH};

use yinhe_core::YinModel;

use crate::error::FlpError;
use crate::plan::{ChannelMeta, ExportPlan, PatternMeta};

/// FL Studio 12.3 baseline version string written to event 199.
pub(crate) const FLP_VERSION: &str = "12.3.0.33";

const EVT_CHANNEL_ENABLED: u8 = 0x00;
const EVT_IS_SONG_MODE: u8 = 0x09;
const EVT_SHOW_INFO_ON_OPEN: u8 = 0x0A;
const EVT_SHUFFLE: u8 = 0x0B;
const EVT_TIME_SIG_NUM: u8 = 0x11;
const EVT_TIME_SIG_DEN: u8 = 0x12;
const EVT_CHANNEL_LOOP_TYPE: u8 = 0x14;
const EVT_CHANNEL_TYPE: u8 = 0x15;
const EVT_TARGET_FX_TRACK: u8 = 0x16;
const EVT_PANNING_LAW: u8 = 0x17;
const EVT_IS_REGISTERED: u8 = 0x1C;
const EVT_APDC: u8 = 0x1D;
const EVT_PLAY_TRUNCATED_NOTES: u8 = 0x1E;
const EVT_UNK_31: u8 = 0x1F;
const EVT_UNK_37: u8 = 0x25;
const EVT_NEW_CHANNEL: u8 = 0x40;
const EVT_NEW_PATTERN: u8 = 0x41;
const EVT_SELECTED_PATTERN: u8 = 0x43;
const EVT_SWING_MIX: u8 = 0x61;
const EVT_FX: u8 = 0x45;
const EVT_FX3: u8 = 0x56;
const EVT_CUT_OFF: u8 = 0x47;
const EVT_PRE_AMP: u8 = 0x4A;
const EVT_DECAY: u8 = 0x4B;
const EVT_ATTACK: u8 = 0x4C;
const EVT_MASTER_PITCH: u8 = 0x50;
const EVT_RESONANCE: u8 = 0x53;
const EVT_ST_DEL: u8 = 0x55;
const EVT_SHIFT_DELAY: u8 = 0x59;
const EVT_PLUGIN_COLOR: u8 = 0x80;
const EVT_FX_SINE: u8 = 0x83;
const EVT_DELAY_RESO: u8 = 0x8A;
const EVT_REVERB: u8 = 0x8B;
const EVT_CHANNEL_SAMPLE_FLAGS: u8 = 0x8F;
const EVT_CHANNEL_LAYER_FLAGS: u8 = 0x90;
const EVT_CHAN_FILTER_NUM: u8 = 0x91;
const EVT_CUR_FILTER_NUM: u8 = 0x92;
const EVT_PATTERN_COLOR: u8 = 0x96;
const EVT_PLUGIN_ICON: u8 = 0x9B;
const EVT_FINE_TEMPO: u8 = 0x9C;
const EVT_FADE_STEREO: u8 = 0x46;
const EVT_CUT_CUT_BY: u8 = 0x84;
const EVT_PATTERN_NAME: u8 = 0xC1;
const EVT_PROJECT_TITLE: u8 = 0xC2;
const EVT_PROJECT_COMMENT: u8 = 0xC3;
const EVT_VERSION: u8 = 0xC7;
const EVT_REGISTRATION_ID: u8 = 0xC8;
const EVT_DEF_PLUGIN_NAME: u8 = 0xC9;
const EVT_PROJECT_DATA_PATH: u8 = 0xCA;
const EVT_PLUGIN_NAME: u8 = 0xCB;
const EVT_PROJECT_GENRE: u8 = 0xCE;
const EVT_PROJECT_AUTHOR: u8 = 0xCF;
const EVT_DELAY: u8 = 0xD1;
const EVT_NEW_PLUGIN: u8 = 0xD4;
const EVT_PLUGIN_PARAMS: u8 = 0xD5;
const EVT_CHANNEL_PARAMS: u8 = 0xD7;
const EVT_CTRL_REC_CHAN: u8 = 0xD8;
const EVT_CHANNEL_ENVELOPE: u8 = 0xDA;
const EVT_BASIC_CHANNEL_PARAMS: u8 = 0xDB;
const EVT_CHAN_POLY: u8 = 0xDD;
const EVT_PATTERN_NOTES: u8 = 0xE0;
const EVT_MIDI_INFO: u8 = 0xE2;
const EVT_CHANNEL_TRACKING: u8 = 0xE4;
const EVT_CHAN_OFS_LEVELS: u8 = 0xE5;
const EVT_CHAN_FILTER_NAME: u8 = 0xE7;
const EVT_PLAYLIST_ITEMS: u8 = 0xE9;
const EVT_PROJECT_TIME: u8 = 0xED;
const EVT_NEW_PLAYLIST_TRACK: u8 = 0xEE;
const EVT_PLAYLIST_TRACK_NAME: u8 = 0xEF;

const PLAYLIST_PATTERN_BASE: u16 = 20_480;
const PLAYLIST_ITEM_LEN: usize = 32;
const TRACK_DATA_LEN: usize = 49;
const PLAYLIST_ITEM_MUTED: u16 = 0x2000;
const PLAYLIST_ITEM_DEFAULT_FLAGS: u16 = 0x0040;

const DELAY: [u8; 20] = [
    0x00, 0x00, 0x00, 0x00, 0x00, 0x19, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00,
    0x90, 0x00, 0x00, 0x00,
];
const BASIC_CHANNEL_PARAMS: [u8; 24] = [
    0x00, 0x19, 0x00, 0x00, 0x10, 0x27, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];
const CHANNEL_PARAMS: [u8; 125] = [
    0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x01, 0xff, 0xff, 0xff, 0xff,
    0x3c, 0x00, 0x00, 0x00, 0x00, 0x00, 0x80, 0x3f, 0x00, 0x00, 0x80, 0x3f, 0x00, 0x00, 0x80, 0x3f,
    0x00, 0x00, 0x80, 0x3f, 0x00, 0x00, 0x80, 0x3f, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00,
    0xff, 0xff, 0xff, 0xff, 0x00, 0x04, 0x00, 0x00, 0x30, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00,
    0xa7, 0x05, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x02, 0x00, 0x00, 0x00, 0xfe, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00,
];
const ENVELOPE_OTHER: [u8; 68] = [
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x64, 0x00, 0x00, 0x00, 0x20, 0x4e, 0x00, 0x00,
    0x20, 0x4e, 0x00, 0x00, 0x30, 0x75, 0x00, 0x00, 0x32, 0x00, 0x00, 0x00, 0x20, 0x4e, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x64, 0x00, 0x00, 0x00, 0x20, 0x4e, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0xb6, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00,
];
const ENVELOPE_1: [u8; 68] = [
    0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x64, 0x00, 0x00, 0x00, 0x20, 0x4e, 0x00, 0x00,
    0x20, 0x4e, 0x00, 0x00, 0x30, 0x75, 0x00, 0x00, 0x32, 0x00, 0x00, 0x00, 0x20, 0x4e, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x64, 0x00, 0x00, 0x00, 0x20, 0x4e, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0xb6, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x9b, 0xff, 0xff, 0xff,
];
const CHAN_OFS_LEVELS: [u8; 20] = [
    0x00, 0x00, 0x00, 0x00, 0x00, 0x32, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00,
];
const CHAN_POLY: [u8; 9] = [0x00, 0x00, 0x00, 0x00, 0xf4, 0x01, 0x00, 0x00, 0x00];
const TRACKING_0: [u8; 16] = [
    0x64, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];
const TRACKING_1: [u8; 16] = [
    0x3c, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];
const MIDI_INFO: [u8; 20] = [
    0xff, 0x00, 0x00, 0x00, 0xff, 0x00, 0x00, 0x00, 0x04, 0x00, 0xff, 0x0f, 0x04, 0x00, 0x00, 0x00,
    0x00, 0xfe, 0xff, 0xff,
];

pub(crate) fn varint_len(mut value: u32) -> usize {
    let mut len = 1;
    while value >= 0x80 {
        value >>= 7;
        len += 1;
    }
    len
}

fn push_varint(buf: &mut Vec<u8>, mut value: u32) {
    loop {
        if value < 0x80 {
            buf.push(value as u8);
            return;
        }
        buf.push(((value & 0x7f) | 0x80) as u8);
        value >>= 7;
    }
}

pub(crate) fn push_byte(buf: &mut Vec<u8>, id: u8, value: u8) {
    buf.push(id);
    buf.push(value);
}

pub(crate) fn push_word(buf: &mut Vec<u8>, id: u8, value: u16) {
    buf.push(id);
    buf.extend_from_slice(&value.to_le_bytes());
}

pub(crate) fn push_dword(buf: &mut Vec<u8>, id: u8, value: u32) {
    buf.push(id);
    buf.extend_from_slice(&value.to_le_bytes());
}

pub(crate) fn push_data(buf: &mut Vec<u8>, id: u8, payload: &[u8]) {
    buf.push(id);
    let len = u32::try_from(payload.len()).unwrap_or(u32::MAX);
    push_varint(buf, len);
    buf.extend_from_slice(payload);
}

fn push_utf16(buf: &mut Vec<u8>, id: u8, value: &str) {
    let mut payload = Vec::with_capacity(value.len() * 2 + 2);
    for unit in value.encode_utf16() {
        payload.extend_from_slice(&unit.to_le_bytes());
    }
    payload.extend_from_slice(&[0, 0]);
    push_data(buf, id, &payload);
}

fn push_ascii_z(buf: &mut Vec<u8>, id: u8, value: &str) {
    let mut payload = Vec::with_capacity(value.len() + 1);
    payload.extend_from_slice(value.as_bytes());
    payload.push(0);
    push_data(buf, id, &payload);
}

fn color_value(color: [u8; 3]) -> u32 {
    u32::from(color[0]) | (u32::from(color[1]) << 8) | (u32::from(color[2]) << 16)
}

pub(crate) fn push_new_pattern(buf: &mut Vec<u8>, id: u16) {
    push_word(buf, EVT_NEW_PATTERN, id);
}

pub(crate) fn push_pattern_notes_header(buf: &mut Vec<u8>, payload_len: u32) {
    buf.push(EVT_PATTERN_NOTES);
    push_varint(buf, payload_len);
}

pub(crate) fn build_project_prefix(model: &YinModel) -> Result<Vec<u8>, FlpError> {
    let meta = &model.meta;
    let fine_tempo = validate_tempo(meta.default_bpm)?;
    let (sig_num, sig_den) = validate_time_sig(meta.default_time_sig)?;
    let mut buf = Vec::with_capacity(512);

    push_ascii_z(&mut buf, EVT_VERSION, FLP_VERSION);
    push_byte(&mut buf, EVT_IS_REGISTERED, 0);
    push_byte(&mut buf, EVT_UNK_37, 1);
    push_utf16(&mut buf, EVT_REGISTRATION_ID, "");
    push_dword(&mut buf, EVT_FINE_TEMPO, fine_tempo);
    push_word(&mut buf, EVT_SELECTED_PATTERN, 1);
    push_byte(&mut buf, EVT_IS_SONG_MODE, 1);
    push_byte(&mut buf, EVT_SHUFFLE, 0);
    push_word(&mut buf, EVT_MASTER_PITCH, 0);
    push_byte(&mut buf, EVT_TIME_SIG_NUM, sig_num);
    push_byte(&mut buf, EVT_TIME_SIG_DEN, sig_den);
    push_byte(&mut buf, EVT_PANNING_LAW, 0);
    push_byte(&mut buf, EVT_PLAY_TRUNCATED_NOTES, 1);
    push_byte(&mut buf, EVT_SHOW_INFO_ON_OPEN, 0);

    push_utf16(&mut buf, EVT_PROJECT_TITLE, &meta.name);
    push_utf16(&mut buf, EVT_PROJECT_GENRE, &meta.genre);
    let author = if meta.artist.is_empty() {
        meta.artists
            .first()
            .map(|artist| artist.name.as_str())
            .unwrap_or("")
    } else {
        meta.artist.as_str()
    };
    push_utf16(&mut buf, EVT_PROJECT_AUTHOR, author);
    push_utf16(&mut buf, EVT_PROJECT_DATA_PATH, "");
    push_utf16(&mut buf, EVT_PROJECT_COMMENT, &meta.description);
    let time_payload = project_time_payload();
    push_data(&mut buf, EVT_PROJECT_TIME, &time_payload);

    push_utf16(&mut buf, EVT_CHAN_FILTER_NAME, "Unsorted");
    push_dword(&mut buf, EVT_CUR_FILTER_NUM, u32::MAX);
    push_data(&mut buf, EVT_CTRL_REC_CHAN, &[]);
    Ok(buf)
}

pub(crate) fn build_suffix(plan: &ExportPlan) -> Vec<u8> {
    let mut buf = Vec::with_capacity(4096 + plan.channels.len() * 900);
    push_data(&mut buf, EVT_MIDI_INFO, &MIDI_INFO);
    for (index, channel) in plan.channels.iter().enumerate() {
        push_channel(&mut buf, index as u16, channel);
    }
    for pattern in &plan.patterns {
        push_pattern_info(&mut buf, pattern);
    }
    let playlist = build_playlist(plan);
    push_data(&mut buf, EVT_PLAYLIST_ITEMS, &playlist);
    for (index, lane) in plan.lanes.iter().enumerate() {
        let mut data = [0u8; TRACK_DATA_LEN];
        data[0..4].copy_from_slice(&(index as u32 + 1).to_le_bytes());
        data[4] = lane.color[0];
        data[5] = lane.color[1];
        data[6] = lane.color[2];
        data[7] = 0;
        data[12] = 1;
        data[13..17].copy_from_slice(&1.0f32.to_le_bytes());
        data[17..21].copy_from_slice(&(-16i32).to_le_bytes());
        data[30..34].copy_from_slice(&5u32.to_le_bytes());
        data[38] = 1;
        push_data(&mut buf, EVT_NEW_PLAYLIST_TRACK, &data);
        if let Some(name) = &lane.name {
            push_utf16(&mut buf, EVT_PLAYLIST_TRACK_NAME, name);
        }
    }
    push_byte(&mut buf, EVT_APDC, 1);
    push_byte(&mut buf, EVT_UNK_31, 0);
    buf
}

fn push_channel(buf: &mut Vec<u8>, index: u16, channel: &ChannelMeta) {
    push_word(buf, EVT_NEW_CHANNEL, index);
    push_byte(buf, EVT_CHANNEL_TYPE, 2);
    push_utf16(buf, EVT_DEF_PLUGIN_NAME, "MIDI Out");
    let new_plugin = new_plugin_payload();
    push_data(buf, EVT_NEW_PLUGIN, &new_plugin);
    push_utf16(buf, EVT_PLUGIN_NAME, &channel.name);
    push_dword(buf, EVT_PLUGIN_ICON, 0);
    push_dword(buf, EVT_PLUGIN_COLOR, color_value(channel.color));
    let params = midi_out_params(channel);
    push_data(buf, EVT_PLUGIN_PARAMS, &params);
    push_byte(buf, EVT_CHANNEL_ENABLED, 1);
    push_data(buf, EVT_DELAY, &DELAY);
    push_dword(buf, EVT_DELAY_RESO, 0x0080_0080);
    push_dword(buf, EVT_REVERB, 0x0001_0000);
    push_word(buf, EVT_SHIFT_DELAY, 0);
    push_word(buf, EVT_SWING_MIX, 0x80);
    push_word(buf, EVT_FX, 0x80);
    push_word(buf, EVT_FX3, 0x100);
    push_word(buf, EVT_CUT_OFF, 0x400);
    push_word(buf, EVT_RESONANCE, 0);
    push_word(buf, EVT_PRE_AMP, 0);
    push_word(buf, EVT_DECAY, 0);
    push_word(buf, EVT_ATTACK, 0);
    push_word(buf, EVT_ST_DEL, 0x800);
    push_dword(buf, EVT_FX_SINE, 0x0080_0000);
    push_word(buf, EVT_FADE_STEREO, 0);
    push_byte(buf, EVT_TARGET_FX_TRACK, 0);
    push_data(buf, EVT_BASIC_CHANNEL_PARAMS, &BASIC_CHANNEL_PARAMS);
    push_data(buf, EVT_CHAN_OFS_LEVELS, &CHAN_OFS_LEVELS);
    push_data(buf, EVT_CHAN_POLY, &CHAN_POLY);
    push_data(buf, EVT_CHANNEL_PARAMS, &CHANNEL_PARAMS);
    push_dword(buf, EVT_CUT_CUT_BY, (u32::from(index) + 1) * 0x10_001);
    push_dword(buf, EVT_CHANNEL_LAYER_FLAGS, 0);
    push_dword(buf, EVT_CHAN_FILTER_NUM, 0);
    push_byte(buf, 0x20, 0);
    push_data(buf, EVT_CHANNEL_TRACKING, &TRACKING_0);
    push_data(buf, EVT_CHANNEL_TRACKING, &TRACKING_1);
    push_data(buf, EVT_CHANNEL_ENVELOPE, &ENVELOPE_OTHER);
    push_data(buf, EVT_CHANNEL_ENVELOPE, &ENVELOPE_1);
    push_data(buf, EVT_CHANNEL_ENVELOPE, &ENVELOPE_OTHER);
    push_data(buf, EVT_CHANNEL_ENVELOPE, &ENVELOPE_OTHER);
    push_data(buf, EVT_CHANNEL_ENVELOPE, &ENVELOPE_OTHER);
    push_dword(buf, EVT_CHANNEL_SAMPLE_FLAGS, 0b1010);
    push_byte(buf, EVT_CHANNEL_LOOP_TYPE, 0);
}

fn push_pattern_info(buf: &mut Vec<u8>, pattern: &PatternMeta) {
    push_word(buf, EVT_NEW_PATTERN, pattern.id);
    if !pattern.name.is_empty() {
        push_utf16(buf, EVT_PATTERN_NAME, &pattern.name);
    }
    push_dword(buf, EVT_PATTERN_COLOR, color_value(pattern.color));
}

fn build_playlist(plan: &ExportPlan) -> Vec<u8> {
    let mut out = Vec::with_capacity(plan.patterns.len() * PLAYLIST_ITEM_LEN);
    for pattern in &plan.patterns {
        out.extend_from_slice(&0u32.to_le_bytes()); // position
        out.extend_from_slice(&PLAYLIST_PATTERN_BASE.to_le_bytes());
        let item_index = PLAYLIST_PATTERN_BASE.saturating_add(pattern.id);
        out.extend_from_slice(&item_index.to_le_bytes());
        out.extend_from_slice(&plan.song_end.to_le_bytes());
        let track_rvidx = (crate::plan::FL12_PLAYLIST_TRACKS - 1 - pattern.lane) as u16;
        out.extend_from_slice(&track_rvidx.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // group
        out.extend_from_slice(&[0x78, 0x00]); // note_fine_pitch default 120
        let flags = PLAYLIST_ITEM_DEFAULT_FLAGS
            | if pattern.muted {
                PLAYLIST_ITEM_MUTED
            } else {
                0
            };
        out.extend_from_slice(&flags.to_le_bytes());
        out.extend_from_slice(&[0x40, 0x64, 0x80, 0x80]); // note defaults
        out.extend_from_slice(&0u32.to_le_bytes()); // start offset
        out.extend_from_slice(&plan.song_end.to_le_bytes()); // end offset
    }
    out
}

fn new_plugin_payload() -> [u8; 52] {
    let words: [u32; 13] = [0, 0, 2, 0, 0x154, 0, 0, 0, 0, 4, 4, 0, 0];
    let mut out = [0u8; 52];
    for (i, word) in words.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_le_bytes());
    }
    out
}

fn midi_out_params(channel: &ChannelMeta) -> [u8; 383] {
    let mut out = [0u8; 383];
    out[0..4].copy_from_slice(&6u32.to_le_bytes());
    out[4..8].copy_from_slice(&u32::from(channel.midi_channel).to_le_bytes());
    out[8..12].copy_from_slice(&(-1i32).to_le_bytes());
    out[12..16].copy_from_slice(&(-1i32).to_le_bytes());
    out[16..20].copy_from_slice(&(-1i32).to_le_bytes());
    out[20..24].copy_from_slice(&0i32.to_le_bytes());
    out[24..28].copy_from_slice(&u32::from(channel.bank).to_le_bytes());
    out[28..30].copy_from_slice(&1u16.to_le_bytes());
    out[30..32].copy_from_slice(&u16::from(channel.program.saturating_add(1)).to_le_bytes());
    out[322] = 0xff;
    let mut at = 323;
    for page in 1..=8 {
        let label = format!("Page {page}");
        out[at] = label.len() as u8;
        out[at + 1..at + 1 + label.len()].copy_from_slice(label.as_bytes());
        at += 7;
    }
    out
}

fn project_time_payload() -> [u8; 16] {
    const UNIX_EPOCH_DAYS: f64 = 25_569.0;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let days = UNIX_EPOCH_DAYS + (now.as_secs_f64() / 86_400.0);
    let mut out = [0u8; 16];
    out[0..8].copy_from_slice(&days.to_le_bytes());
    out[8..16].copy_from_slice(&0.0f64.to_le_bytes());
    out
}

fn validate_tempo(bpm: f32) -> Result<u32, FlpError> {
    if !bpm.is_finite() || bpm <= 0.0 {
        return Err(FlpError::InvalidTempo(bpm));
    }
    let scaled = (bpm * 1000.0).round();
    if !scaled.is_finite() || scaled < 1.0 || scaled > u32::MAX as f32 {
        return Err(FlpError::InvalidTempo(bpm));
    }
    Ok(scaled as u32)
}

fn validate_time_sig((numerator, denominator_power): (u8, u8)) -> Result<(u8, u8), FlpError> {
    if numerator == 0 || denominator_power >= 8 {
        return Err(FlpError::InvalidTimeSignature(format!(
            "{numerator}/{denominator_power}"
        )));
    }
    let denominator = 1u8
        .checked_shl(u32::from(denominator_power))
        .filter(|value| *value != 0)
        .ok_or_else(|| {
            FlpError::InvalidTimeSignature(format!("{numerator}/{denominator_power}"))
        })?;
    Ok((numerator, denominator))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn varint_lengths() {
        assert_eq!(varint_len(0), 1);
        assert_eq!(varint_len(0x7f), 1);
        assert_eq!(varint_len(0x80), 2);
        assert_eq!(varint_len(0x3fff), 2);
        assert_eq!(varint_len(0x4000), 3);
    }

    #[test]
    fn color_follows_rgb_low_bytes() {
        assert_eq!(crate::plan::flp_color([1.0, 0.0, 0.5, 1.0]), [255, 0, 128]);
    }
}
