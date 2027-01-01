//! Core MIDI data types shared across the yinhe workspace.

pub mod arr_row_layout;
pub mod arrangement_view;
pub mod automation;
pub mod automation_panel_view;
pub mod event_rows;
pub mod gm;
mod hash;
pub mod hidden_notes;
mod log_zoom;
pub mod metadata;
pub mod midi_interpret;
pub mod midi_value;
pub mod mirinae;
mod mixer_node;
mod mute_group;
mod note;
pub mod note_bitset;
pub mod note_bucket;
pub mod palette;
pub mod param_table;
pub mod pc_event;
pub mod piano_roll_view;
pub mod pitch_layout;
pub mod polyphony;
pub mod region;
pub mod region_edit;
mod source;
pub mod synth;
pub mod synth_params;
pub mod sysex;
pub mod time_format;
pub mod view_base;

pub use arr_row_layout::{ArRow, ArRowLayout};
pub use arrangement_view::{
    ArrangementView, LANE_HEIGHT_MAX, LANE_HEIGHT_MIN, LANE_HEIGHT_STEP, snap_lane_height,
};
pub use automation::{
    AmMuteState, AutomationEdit, AutomationEvent, AutomationLane, AutomationTarget,
    BUILTIN_SYNTH_PARAMS, BuiltinParamInfo, CHANNEL_DSP_PARAMS, LineInsertion, MidiBinding,
    ParamDevice, SegmentShape, binding_max, builtin_param, builtin_synth_param,
    builtin_synth_param_id_for_midi, channel_dsp_param,
};
pub use automation_panel_view::{
    AnchorSelRect, AnchorSelection, AutomationPanelView, VELOCITY_GHOST_MARGIN,
    VELOCITY_MARKER_RADIUS_DESKTOP, VELOCITY_MARKER_RADIUS_MOBILE, velocity_axis_pad,
    velocity_marker_pad, velocity_marker_radius,
};
pub use event_rows::{EventRowKind, EventRowState, EventRowsState};
pub use hash::*;
pub use hidden_notes::{HiddenFilter, HiddenNoteEntry, HiddenNotes, HiddenNotesBuilder};
pub use metadata::{ChordEvent, KeySigEvent, LyricsEvent, MarkerEvent, ScaleType, from_midi_sf_mi};
pub use midi_interpret::{
    DeviceEffect, DeviceMode, DeviceState, RpnCcOutcome, RpnDecoder, RpnMode, gs_part_x_to_channel,
    nrpn_alias_cc,
};
pub use mirinae::{
    MIRINAE_GENERATOR_VERSION, MirinaeRegion, RegionGrid, RegionGridAlign, RegionId, RegionNote,
    VelocityGradient,
};
pub use mixer_node::{
    ApChannelId, ApGroupId, AutomationOwner, ChannelId, ChannelSource, LogicalChannelId,
    RACK_COUNT, RackId, RackOutputMode, TRACK_LC_BASE,
};
pub use mute_group::solo_mute_group;
pub use note::{Note, PencilNoteDrag, TimeSigEvent, VelocityEdit};
pub use note_bitset::{NoteBitset, NoteBitsetBuilder};
pub use note_bucket::{
    BUCKET_CHUNK_CAP, MergedNoteIter, MergedNoteRangeIter, NoteBucket, NoteCursor, NoteIter,
    NoteRangeIter,
};
pub use palette::TRACK_PALETTE;
pub use param_table::{
    ParamClass, ParamInfo, ParamKind, ParamNumberError, ParamScope, ParamSearchResult, ParamUnit,
    known_params, param_display_name, param_info, parse_param_number, search_params, split_msb_lsb,
};
pub use pc_event::PcEvent;
pub use piano_roll_view::{Orientation, PianoRollView};
pub use pitch_layout::{
    HIDDEN_ROW, KeySet, PIANO88_START, PitchLayout, PitchShift, ScaleViewMode, WorkingScale,
};
pub use polyphony::{
    DEFAULT_KEY_VOICE_LIMIT, DEFAULT_MAX_VOICES, GlobalVoiceLimit, PolyphonyConfig, PolyphonyLimits,
};
pub use region::{Anchor, Contour, Pt, Region};
pub use region_edit::EdgeLink;
pub use source::NoteSource;
pub use synth::Interpolation;
pub use synth_params::{
    SYNTH_PARAMS, SynthParamCategory, SynthParamId, SynthParamInfo, SynthParams, synth_param_info,
};
pub use sysex::{
    HexErrorKind, HexParseError, SysexCategory, SysexChecksum, SysexInfo, SysexKind, SysexVendor,
    format_hex_bytes, interpret_sysex, parse_hex_bytes, roland_expected_checksum,
};
pub use time_format::{
    build_time_sig_segments, compute_bar_offsets, compute_measure_divisor, measure_bounds_at_tick,
    measure_ticks,
};
pub use view_base::{
    PIXELS_PER_TICK_MAX, PIXELS_PER_TICK_MIN, TimelineViewBase, split_time_scroll,
};

/// 内部音高空间的 key 总数（桶数）。标准 MIDI 只有 128 键（0-127），
/// yinhe 内部支持 256 键（0-255）：128-255 是扩展音域，数据无损保存，
/// 仅在导出标准 MIDI / 标准 MIDI 设备发声时受 7 位上限约束。
pub const KEY_COUNT: usize = 256;

/// 源 MIDI 通道总数：A01..P16（16 port × 16 通道）。
///
/// 混音条、默认乐器表、内置音源参数表都按这个全局通道号索引，
/// 不要另写 `16` 或 `256` 字面量。
pub const MIDI_CHANNEL_COUNT: usize = 256;

/// 最大合法 key（桶下标上界，含）。
pub const MAX_KEY: u8 = (KEY_COUNT - 1) as u8;

/// Returns true if the given key (0–255) is a black key on a piano.
pub fn is_black_key(key: u8) -> bool {
    matches!(key % 12, 1 | 3 | 6 | 8 | 10)
}

/// 升号音名表：`NOTE_NAMES[i]` 是音级 i 的名字。
pub const NOTE_NAMES: [&str; 12] = [
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];

/// MIDI key 号 → 音名（升号，MIDI 60 = C4）。
///
/// 桌面键盘、音名标签、事件详情等统一从这里取口径，不再各自拼
/// `NOTE_NAMES[key % 12] + (key / 12 - 1)`。
pub fn key_name(key: u8) -> String {
    let octave = i32::from(key) / 12 - 1;
    format!("{}{}", NOTE_NAMES[(key % 12) as usize], octave)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_name_uses_c4_midi_60() {
        assert_eq!(key_name(60), "C4");
        assert_eq!(key_name(61), "C#4");
        assert_eq!(key_name(0), "C-1");
        assert_eq!(key_name(127), "G9");
        assert_eq!(key_name(255), "D#20");
    }
}
