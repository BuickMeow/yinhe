//! Export `YinModel` as a FL Studio 12.3+ `.flp` project (or zipped project).
//!
//! Layout baseline: FL Studio 12.3–12.5 format (199 Playlist tracks, 32-byte
//! Playlist items, 24-byte note records, 125-byte channel parameter block,
//! UTF-16LE text except the ASCII version event).
//!
//! Mapping:
//! - Yinhe MIDI track -> FL Pattern + one Pattern Clip on a Playlist lane;
//! - active Yinhe global channel (port * 16 + channel) -> FL Channel Rack row
//!   using the built-in "MIDI Out" plugin;
//! - Pattern note channel = rack row index;
//! - More than 199 tracks stack clips on the fixed 199 Playlist lanes; mute is
//!   stored on each clip so notes are never dropped.

mod archive;
mod error;
mod events;
mod plan;
mod progress;
mod writer;

pub use archive::{write_zip_to_file, write_zip_to_file_with_progress};
pub use error::FlpError;
pub use progress::{FlpExportProgress, FlpExportStage};
pub use writer::{write_to_bytes, write_to_file, write_to_file_with_progress};

/// Summary of a completed export.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FlpExportStats {
    pub notes: u64,
    pub patterns: usize,
    pub channels: usize,
    pub playlist_tracks: usize,
    pub bytes: u64,
}

#[cfg(test)]
mod tests;
