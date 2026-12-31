mod audio_model;
mod audio_out;
mod audio_renderer;
mod audio_ring;
pub mod audio_source;
#[cfg(test)]
mod bitmap_bench;
mod builtin_insert;
mod channel;
mod channel_dsp;
pub mod channel_layout;
pub mod clap_insert;
mod diagnostics;
pub mod engine;
mod engine_mixer;
mod engine_preview;
mod engine_render;
mod engine_state;
pub mod export;
pub mod freeze;
mod instrument;
mod live_queue;
pub mod live_synth;
mod live_timeline;
mod midi_device;
mod midi_live;
pub(crate) mod midi_message;
mod onsets;
mod output_guard;
mod playback_cursor;
mod prepare_model;
mod preview_engine;
pub mod soft_synth;
mod soft_synth_probe;
pub mod spawn;
mod synth_events;
mod voice_budget;

// 音源 crate re-export
pub use yinhe_synth as synth;
pub use yinhe_synth::{DEFAULT_MAX_VOICES, VoiceStats};

pub use audio_out::BufferSize;
pub use audio_renderer::log_playing_midi;
pub use audio_source::{
    AudioInfo, DecodedAudio, WavePeaks, decode_audio, encode_wav_bytes, probe_audio_info,
    resample_channel,
};
pub use builtin_insert::BuiltinInsert;
pub use clap_insert::ClapInsert;
pub use diagnostics::VoiceDiagnostics;
pub use engine::MAX_ENGINE_BLOCK_FRAMES;
pub use live_queue::{
    MidiLiveQueueStats, MidiLiveReceiver, MidiLiveSender, TimedLiveMidiMessage, midi_live_queue,
};
pub use live_synth::LiveSynth;
pub use live_timeline::{LiveBlockClock, LiveScheduleStats, OutputClockAnchor};
pub use midi_message::MidiInputMessage;
pub use output_guard::OutputSafetyDiagnostics;
pub use soft_synth::{
    DEFAULT_SOFT_SYNTH_PORT_NAME, DEFAULT_SOFT_SYNTH_VOLUME, SoftSynthConfig, SoftSynthOutputMode,
    SoftSynthService, SoftSynthState, SoftSynthStatus,
};
pub use soft_synth_probe::{
    SoftSynthTimingProbe, TimingArrivalRecord, TimingPcmBlock, TimingRenderRecord,
    TimingScheduleRecord,
};
pub use spawn::{
    AudioCommand, AudioHandle, CpalAudioHandle, InsertTarget, PreviewNoteParams, PreviewSession,
    TrackMasks, channels_for_model, discover_sample_rates, list_input_devices, list_output_devices,
    spawn_cpal_audio, spawn_cpal_audio_with_wake,
};
/// 音频片段有效淡入/淡出（纯片段几何逻辑，实现在 `yinhe-core` 的 `AudioClip` 旁）。
pub use yinhe_core::effective_fades;
