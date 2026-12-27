use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use rayon::prelude::*;
use yinhe_core::{TrackKind, YinModel};
use yinhe_types::NoteSource;

use crate::FlpExportStats;
use crate::error::FlpError;
use crate::events;
use crate::plan::{ExportPlan, NOTE_RECORD_LEN};
use crate::progress::{FlpExportProgress, FlpExportStage};

const PROGRESS_NOTE_INTERVAL: u64 = 65_536;
const WRITE_CHUNK_NOTES: usize = 4096;
const WRITE_CHUNK_BYTES: usize = WRITE_CHUNK_NOTES * NOTE_RECORD_LEN;

static NEXT_EXPORT_TMP: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug)]
pub(crate) struct NoteRef {
    start: u32,
    end: u32,
    key: u8,
    velocity: u8,
}

pub(crate) struct NoteIndex {
    pub per_track: Vec<Vec<NoteRef>>,
    pub max_tick: u32,
}

impl NoteIndex {
    pub fn counts(&self) -> Vec<usize> {
        self.per_track.iter().map(Vec::len).collect()
    }
}

/// Serialize a `YinModel` to raw FLP bytes.
pub fn write_to_bytes(model: &YinModel) -> Result<Vec<u8>, FlpError> {
    let mut out = Vec::new();
    let mut progress = |_: FlpExportProgress| {};
    let stats = write_stream(model, &mut out, &mut progress)?;
    debug_assert_eq!(out.len() as u64, stats.bytes);
    Ok(out)
}

/// Export a raw `.flp` file without progress callback.
pub fn write_to_file(model: &YinModel, path: impl AsRef<Path>) -> Result<FlpExportStats, FlpError> {
    write_to_file_with_progress(model, path, |_| {})
}

/// Export a raw `.flp` file, reporting progress through `progress`.
pub fn write_to_file_with_progress(
    model: &YinModel,
    path: impl AsRef<Path>,
    mut progress: impl FnMut(FlpExportProgress),
) -> Result<FlpExportStats, FlpError> {
    let path = path.as_ref();
    let tmp = temp_output_path(path)?;
    let result = (|| -> Result<FlpExportStats, FlpError> {
        let file = std::fs::File::create(&tmp)?;
        let mut out = BufWriter::with_capacity(1 << 20, file);
        let stats = write_stream(model, &mut out, &mut progress)?;
        out.flush()?;
        drop(out);
        match std::fs::rename(&tmp, path) {
            Ok(()) => Ok(stats),
            #[cfg(windows)]
            Err(_) if path.is_file() => {
                std::fs::remove_file(path)?;
                std::fs::rename(&tmp, path)?;
                Ok(stats)
            }
            Err(e) => Err(e.into()),
        }
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

fn temp_output_path(path: &Path) -> Result<PathBuf, FlpError> {
    let name = path.file_name().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "导出路径缺少文件名")
    })?;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    Ok(parent.join(format!(
        ".{}.{}.{}.tmp",
        name.to_string_lossy(),
        std::process::id(),
        NEXT_EXPORT_TMP.fetch_add(1, Ordering::Relaxed)
    )))
}

pub(crate) fn write_stream(
    model: &YinModel,
    out: &mut impl Write,
    progress: &mut impl FnMut(FlpExportProgress),
) -> Result<FlpExportStats, FlpError> {
    let ppq = u16::try_from(model.meta.ppq).map_err(|_| FlpError::InvalidPpq(model.meta.ppq))?;
    if ppq == 0 {
        return Err(FlpError::InvalidPpq(0));
    }

    let index = build_note_index(model, progress)?;
    let counts = index.counts();
    let max_tick = index.max_tick;
    let plan = ExportPlan::build(
        model,
        &counts,
        counts.iter().sum::<usize>() as u64,
        max_tick,
    )?;
    let prefix = events::build_project_prefix(model)?;
    let suffix = events::build_suffix(&plan);

    let mut fltd_len = prefix.len() as u64 + suffix.len() as u64;
    for pattern in &plan.patterns {
        let note_count = counts[pattern.track_index];
        let note_bytes = note_count as u64 * NOTE_RECORD_LEN as u64;
        let note_event_bytes = 1 + events::varint_len(note_bytes as u32) as u64 + note_bytes;
        fltd_len += 3 + note_event_bytes;
    }
    if fltd_len > u64::from(u32::MAX) {
        return Err(FlpError::ChunkTooLarge {
            bytes: fltd_len,
            max: u64::from(u32::MAX),
        });
    }

    let channel_count = u16::try_from(plan.channels.len()).unwrap_or(u16::MAX);
    out.write_all(b"FLhd")?;
    out.write_all(&6u32.to_le_bytes())?;
    out.write_all(&0u16.to_le_bytes())?;
    out.write_all(&channel_count.to_le_bytes())?;
    out.write_all(&ppq.to_le_bytes())?;
    out.write_all(b"FLdt")?;
    out.write_all(&(fltd_len as u32).to_le_bytes())?;
    out.write_all(&prefix)?;

    let notes_total = plan.notes.max(1);
    let mut notes_done = 0u64;
    let mut next_report = PROGRESS_NOTE_INTERVAL;
    progress(FlpExportProgress {
        stage: FlpExportStage::Writing,
        fraction: 0.4,
        notes_done: 0,
        notes_total: plan.notes,
    });

    let mut chunk = Vec::with_capacity(WRITE_CHUNK_BYTES);
    let mut record = [0u8; NOTE_RECORD_LEN];
    for pattern in &plan.patterns {
        events::push_new_pattern(&mut chunk, pattern.id);
        let notes = &index.per_track[pattern.track_index];
        let note_bytes = (notes.len() * NOTE_RECORD_LEN) as u32;
        events::push_pattern_notes_header(&mut chunk, note_bytes);
        for note in notes {
            record.fill(0);
            record[0..4].copy_from_slice(&note.start.to_le_bytes());
            record[4..6].copy_from_slice(&0x4000u16.to_le_bytes());
            record[6..8].copy_from_slice(&pattern.rack_channel.to_le_bytes());
            record[8..12].copy_from_slice(&note.end.saturating_sub(note.start).to_le_bytes());
            record[12..14].copy_from_slice(&u16::from(note.key).to_le_bytes());
            record[14..16].copy_from_slice(&0u16.to_le_bytes());
            record[16] = 120;
            record[17] = 0;
            record[18] = 64;
            record[19] = pattern.note_color;
            record[20] = 64;
            record[21] = note.velocity;
            record[22] = 128;
            record[23] = 128;
            chunk.extend_from_slice(&record);
            if chunk.len() >= WRITE_CHUNK_BYTES {
                out.write_all(&chunk)?;
                chunk.clear();
            }
            notes_done += 1;
            if notes_done >= next_report {
                next_report = notes_done + PROGRESS_NOTE_INTERVAL;
                progress(FlpExportProgress {
                    stage: FlpExportStage::Writing,
                    fraction: 0.4 + 0.6 * (notes_done as f32 / notes_total as f32).min(1.0),
                    notes_done,
                    notes_total: plan.notes,
                });
            }
        }
        if !chunk.is_empty() {
            out.write_all(&chunk)?;
            chunk.clear();
        }
        progress(FlpExportProgress {
            stage: FlpExportStage::Writing,
            fraction: 0.4 + 0.6 * (notes_done as f32 / notes_total as f32).min(1.0),
            notes_done,
            notes_total: plan.notes,
        });
    }
    out.write_all(&suffix)?;
    progress(FlpExportProgress {
        stage: FlpExportStage::Writing,
        fraction: 1.0,
        notes_done: plan.notes,
        notes_total: plan.notes,
    });
    Ok(FlpExportStats {
        notes: plan.notes,
        patterns: plan.patterns.len(),
        channels: plan.channels.len(),
        playlist_tracks: plan.playlist_tracks,
        bytes: 22 + fltd_len,
    })
}

fn build_note_index(
    model: &YinModel,
    progress: &mut impl FnMut(FlpExportProgress),
) -> Result<NoteIndex, FlpError> {
    let total_tracks = model.tracks.len();
    let notes_total = model.view_note_count().max(1);
    let mut per_track: Vec<Vec<NoteRef>> = (0..total_tracks)
        .map(|i| {
            let midi = model
                .tracks
                .get(i)
                .is_some_and(|track| track.kind == TrackKind::Midi);
            let capacity = if midi {
                model.track_note_count.get(i).copied().unwrap_or(0) as usize
            } else {
                0
            };
            Vec::with_capacity(capacity)
        })
        .collect();
    let mut scanned = 0u64;
    let mut next_report = PROGRESS_NOTE_INTERVAL;
    let mut max_tick = 0u32;
    progress(FlpExportProgress {
        stage: FlpExportStage::Indexing,
        fraction: 0.0,
        notes_done: 0,
        notes_total: notes_total.max(1),
    });
    for key in 0..model.notes.len() {
        for note in model.key_notes_all(key as u8) {
            scanned += 1;
            if let Some(track_notes) = per_track.get_mut(note.track as usize) {
                track_notes.push(NoteRef {
                    start: note.start_tick,
                    end: note.end_tick,
                    key: key as u8,
                    velocity: note.velocity,
                });
                max_tick = max_tick.max(note.end_tick.max(note.start_tick));
            }
            if scanned >= next_report {
                next_report = scanned + PROGRESS_NOTE_INTERVAL;
                progress(FlpExportProgress {
                    stage: FlpExportStage::Indexing,
                    fraction: 0.25 * (scanned as f32 / notes_total as f32).min(1.0),
                    notes_done: scanned,
                    notes_total: notes_total.max(scanned),
                });
            }
        }
    }
    let total_notes = scanned.max(notes_total);
    progress(FlpExportProgress {
        stage: FlpExportStage::Indexing,
        fraction: 0.25,
        notes_done: scanned,
        notes_total: total_notes,
    });

    // 进入排序阶段先报一次，进度与阶段耗时口径才能把排序本身计入 Sorting。
    progress(FlpExportProgress {
        stage: FlpExportStage::Sorting,
        fraction: 0.25,
        notes_done: scanned,
        notes_total: total_notes,
    });
    let mut sort_done = 0u64;
    let sort_total = total_tracks.max(1) as u64;
    for track_notes in &mut per_track {
        if track_notes.len() > 1 {
            track_notes.par_sort_unstable_by_key(|note| note.start);
        }
        sort_done += 1;
        progress(FlpExportProgress {
            stage: FlpExportStage::Sorting,
            fraction: 0.25 + 0.15 * (sort_done as f32 / sort_total as f32).min(1.0),
            notes_done: scanned,
            notes_total: total_notes,
        });
    }
    Ok(NoteIndex {
        per_track,
        max_tick,
    })
}
