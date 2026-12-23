use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::FlpExportStats;
use crate::error::FlpError;
use crate::progress::{FlpExportProgress, FlpExportStage, remap_fraction};
use crate::writer::write_to_file_with_progress;

static NEXT_ARCHIVE_TMP: AtomicU64 = AtomicU64::new(0);
const COPY_CHUNK: usize = 1 << 20;

struct TempGuard(PathBuf);

impl Drop for TempGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// Export a zipped FL Studio project (`.zip` containing one `.flp`).
pub fn write_zip_to_file(
    model: &yinhe_core::YinModel,
    path: impl AsRef<Path>,
) -> Result<FlpExportStats, FlpError> {
    write_zip_to_file_with_progress(model, path, |_| {})
}

/// Export a zipped FL Studio project, reporting combined raw-write and
/// Deflate compression progress.
pub fn write_zip_to_file_with_progress(
    model: &yinhe_core::YinModel,
    path: impl AsRef<Path>,
    mut progress: impl FnMut(FlpExportProgress),
) -> Result<FlpExportStats, FlpError> {
    let path = path.as_ref();
    let (raw_tmp, zip_tmp) = temp_paths(path)?;
    let raw_guard = TempGuard(raw_tmp.clone());
    let zip_guard = TempGuard(zip_tmp.clone());

    let mut stats = write_to_file_with_progress(model, &raw_tmp, |p| {
        progress(remap_fraction(p, 0.85));
    })?;
    let raw_len = stats.bytes.max(1);
    let entry_name = flp_entry_name(path);
    let mut raw_file = File::open(&raw_tmp)?;
    let zip_file = File::create(&zip_tmp)?;
    let mut zip = zip::ZipWriter::new(zip_file);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    zip.start_file(entry_name, options)?;
    let mut buf = vec![0u8; COPY_CHUNK];
    let mut done = 0u64;
    loop {
        let read = raw_file.read(&mut buf)?;
        if read == 0 {
            break;
        }
        zip.write_all(&buf[..read])?;
        done = done.saturating_add(read as u64);
        let ratio = (done as f32 / raw_len as f32).clamp(0.0, 1.0);
        progress(FlpExportProgress {
            stage: FlpExportStage::Compressing,
            fraction: 0.85 + 0.15 * ratio,
            notes_done: 0,
            notes_total: 0,
        });
    }
    let file = zip.finish()?;
    file.sync_all()?;
    drop(file);
    match fs::rename(&zip_tmp, path) {
        Ok(()) => {}
        #[cfg(windows)]
        Err(_) if path.is_file() => {
            fs::remove_file(path)?;
            fs::rename(&zip_tmp, path)?;
        }
        Err(err) => return Err(err.into()),
    }
    drop(raw_guard);
    drop(zip_guard);
    stats.bytes = fs::metadata(path).map(|m| m.len()).unwrap_or(stats.bytes);
    Ok(stats)
}

fn flp_entry_name(path: &Path) -> String {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("project");
    if stem.to_ascii_lowercase().ends_with(".flp") {
        stem.to_string()
    } else {
        format!("{stem}.flp")
    }
}

fn temp_paths(path: &Path) -> Result<(PathBuf, PathBuf), FlpError> {
    let name = path.file_name().ok_or_else(|| {
        FlpError::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            "导出路径缺少文件名",
        ))
    })?;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let nonce = NEXT_ARCHIVE_TMP.fetch_add(1, Ordering::Relaxed);
    let base = format!(
        ".{}.{}.{}",
        name.to_string_lossy(),
        std::process::id(),
        nonce
    );
    Ok((
        parent.join(format!("{base}.flp.part")),
        parent.join(format!("{base}.zip.part")),
    ))
}
