//! yinhe-synth: CPU 音频合成器。
//!
//! 独立的合成器 crate，**只负责音源层**：采样播放、voice 包络（ADSR）、
//! 音高（pitch bend/RPN 调音）、延音踏板、音色选择。
//! 通道级 DSP（音量/声像/滤波/效果/输出限幅）全部由 yinhe-dsp 与混音台负责
//! （见 `docs/2026-11/spec-yinhe-dsp.md`）。
//!
//! - CpuSynth（播放/导出统一接口，多线程分片渲染）
//! - 自研 SFZ/SF2 解析器（本 crate 内完整解析，不依赖第三方音色库解析器）
//! - Voice 状态管理（7 阶段 ADSR envelope + per-voice biquad 滤波器 = 音色自带 filter）
//! - 32 通道 MIDI 状态机（仅音源层：bank/program、pitch bend/RPN、damper、ADSR CC）

mod biquad;
pub mod channel_state;
pub mod cpu_synth;
pub mod denormals;
mod effects;
pub mod events;
pub(crate) mod sf_cache;
pub mod sf_diagnostics;
pub mod sf_parser;
pub mod sfz;
mod voice_params;

pub use channel_state::{ChannelProbe, MAX_CHANNELS};

pub use biquad::biquad_coeffs;
pub use cpu_synth::{CpuSynth, VoiceStats, build_render_pool, render_thread_count};
pub use events::{ControlEvent, SynthEvent};
pub use sf_cache::load_key_maps_merged;
pub use sf_cache::prefetch_key_maps;
pub use sf_cache::prefetch_key_maps_with_progress;
pub use sf_cache::sweep_key_map_cache;
pub use sf_parser::{
    KeyInfo, KeyMapEntry, LoopMode, Sf2PresetInfo, build_key_maps, list_sf2_presets,
    list_soundfont_presets, load_wav_as_f32, select_key_info, select_key_info_multi,
    select_key_infos, select_key_infos_multi,
};
pub use yinhe_types::{DEFAULT_KEY_VOICE_LIMIT, DEFAULT_MAX_VOICES};
