//! Standard MIDI File (.mid) ↔ `yinhe_core::YinModel`.
//!
//! 不经过任何 MidiFile 中间结构。parser 直接从 midly 的 SMF 输出
//! 聚合成 YinModel。writer 反向，从 YinModel 直接产出 SMF。

mod encoding;
mod error;
mod parser;
mod writer;

pub use encoding::MidiImportEncoding;
pub use error::MidiError;
pub use parser::{
    LoadProgress, MidiTrackCatalog, MidiTrackCatalogEntry, parse_bytes, parse_bytes_with_encoding,
    parse_bytes_with_track_selection, parse_bytes_with_track_selection_cancel,
    parse_file_with_encoding, parse_file_with_track_selection,
    parse_file_with_track_selection_cancel, parse_path, scan_bytes, scan_bytes_with_encoding,
    scan_bytes_with_encoding_cancel, scan_file_with_encoding, scan_file_with_encoding_cancel,
};
pub use writer::{
    MAX_CONTENT_TRACKS_PER_VOLUME, MidiExportOptions, MidiExportProgress, MidiExportStage,
    MidiVolumeOutput, MidiVolumePlan, plan_midi_volumes, write_midi_volumes_with_progress,
    write_to_bytes, write_to_file, write_to_file_with_progress, write_to_writer,
    write_to_writer_with_progress, write_with_options,
};
