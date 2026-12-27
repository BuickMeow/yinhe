use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::FlpExportStats;
use crate::error::FlpError;
use crate::progress::{FlpExportProgress, FlpExportStage};
use crate::writer::write_stream;

static NEXT_ARCHIVE_TMP: AtomicU64 = AtomicU64::new(0);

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
    let zip_tmp = temp_zip_path(path)?;
    let zip_guard = TempGuard(zip_tmp.clone());

    // 直接把 FLP 流写进 ZIP Deflate 入口，不再落一份完整 raw FLP 再读回压缩。
    let entry_name = flp_entry_name(path);
    let zip_file = File::create(&zip_tmp)?;
    let mut zip = zip::ZipWriter::new(zip_file);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    zip.start_file(entry_name, options)?;
    let mut last_fraction = 0.0f32;
    let mut stats = write_stream(model, &mut zip, &mut |p: FlpExportProgress| {
        // 压缩随写入同步发生，进度按写入推进到 0.98，收尾再置 1.0。
        let fraction = (p.fraction() * 0.98).max(last_fraction);
        last_fraction = fraction;
        progress(FlpExportProgress { fraction, ..p });
    })?;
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
    drop(zip_guard);
    stats.bytes = fs::metadata(path).map(|m| m.len()).unwrap_or(stats.bytes);
    progress(FlpExportProgress {
        stage: FlpExportStage::Compressing,
        fraction: 1.0,
        notes_done: stats.notes,
        notes_total: stats.notes,
    });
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

fn temp_zip_path(path: &Path) -> Result<PathBuf, FlpError> {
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
    Ok(parent.join(format!(
        ".{}.{}.{}.zip.part",
        name.to_string_lossy(),
        std::process::id(),
        nonce
    )))
}
