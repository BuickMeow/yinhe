//! Standard MIDI File (.mid) ↔ `yinhe_core::YinModel`.
//!
//! 读取路径使用自研 SMF 字节解析器，不经过任何 MidiFile / 事件数组中间结构，
//! 直接聚合成 YinModel。写出路径继续复用 midly 的事件编码类型。

mod encoding;
mod error;
mod export_channel;
mod kar;
mod parser;
mod smf;
mod writer;

pub use encoding::MidiImportEncoding;
pub use error::MidiError;
pub use export_channel::export_channel_map;
pub use parser::{
    LoadProgress, parse_bytes, parse_bytes_with_encoding, parse_file_with_encoding, parse_path,
};
pub use writer::{
    MidiExportControl, MidiExportOptions, MidiExportProgress, MidiExportStage, write_to_bytes,
    write_to_file, write_to_file_with_progress, write_to_file_with_progress_and_control,
    write_to_writer, write_to_writer_with_progress, write_to_writer_with_progress_and_control,
    write_with_options,
};
