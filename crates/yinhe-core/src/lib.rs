//! Yinhe DAW 内核数据模型。
//!
//! `YinModel` 是整个项目的唯一内存数据结构。MIDI 仅作为 import/export
//! 适配器，.yin 文件通过 postcard + zstd 序列化。
//!
//! 设计要点：
//! - NoteEvent 不带 channel/track，由所属 TrackData 隐含
//! - 每个音符由全局唯一 id: u32 区分（由 YinModel 发号器分配）
//! - 内存用 start_tick + end_tick（播放友好），无 length 加法
//! - C1 模式：tracks 为 Vec<Arc<TrackData>>，编辑时只 clone 受影响的 track
//! - 派生索引 (key_notes_cache 等) 在 rebuild() 时全量重建

mod audio_warp;
mod automation;
pub mod channel_drum;
mod clip;
mod events;
pub mod io_util;
mod model;
mod model_stats;
mod model_transform;
mod note_hit;
mod note_write;
pub mod overlap_remover;
mod selection;
mod selection_highlight;
mod source;
pub mod sysex;
mod tempo_map;
pub mod tick_order;
mod wake;

pub use audio_warp::{WarpMap, WarpMarker};
pub use clip::{Clip, clip_at, clips_in_range, validate_clips};
pub use events::NoteEvent;
pub use model::DEFAULT_TRACK_COLOR;
pub use model::{
    ArtistRef, AudioClip, AudioSource, ChannelInstrument, ConductorData, CoverArt, ProjectMeta,
    SongInfo, TrackAudioTarget, TrackCapabilities, TrackContent, TrackData, TrackInfo, TrackKind,
    YinModel, clip_fade_gain, effective_fades, resolve_capable_track, resolve_track_content,
    track_display_name,
};
pub use model_stats::{NoteInput, NoteLoader, RescaleProgress, TrackStatsDelta};
pub use model_transform::remove_notes_by_id_range;
pub use note_hit::best_note_hit;
pub use overlap_remover::{
    OrCommand, OrGrouping, OrInput, OrMode, OrOptions, OrPriority, OrStats,
    analyze_overlap_remover, run_overlap_remover,
};
pub use selection::{Selection, SelectionFilter};
pub use selection_highlight::{
    build_exclude_table_gpu, build_selection_exclude_set, exclude_hash, exclude_key,
    exclude_table_signature,
};
pub use source::note_geometry_signature;
pub use sysex::SysexEvent;
pub use tempo_map::{
    DEFAULT_BPM, DEFAULT_MPQ, TempoMap, TempoSegment, bar_at_tick, bar_divide, bpm_from_mpq,
    mpq_from_bpm, recompute_tempo_start_times, seconds_to_ticks, ticks_to_seconds, total_bars,
};
pub use tick_order::{OrderAux, OrderedAux, TickOrder, tick_order_at, upsert_tick_order};
pub use wake::WakeNotifier;
pub use yinhe_types::{Note, NoteBitset, PcEvent};
