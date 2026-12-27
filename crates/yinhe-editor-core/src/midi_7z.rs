//! 导出单个 MIDI 到 7z（LZMA2），供桌面/移动共用。
//!
//! 流程：先把 MIDI 流式写到目标同目录的临时 `.mid.part`，再用
//! `sevenz-rust2` 的 LZMA2 写入器压缩成 `.7z`。MIDI 本身不再整体进内存；
//! 临时文件在成功/失败后都会删除。

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use sevenz_rust2::encoder_options::Lzma2Options;
use sevenz_rust2::{ArchiveEntry, ArchiveWriter, EncoderConfiguration};
use yinhe_core::YinModel;
use yinhe_midi::MidiExportOptions;

/// 7z 内条目名：`song.7z` → `song.mid`；已经是 `.mid.7z` 时保留原 stem。
pub fn midi_entry_name(out_path: &Path) -> String {
    let stem = out_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("export");
    if stem.to_ascii_lowercase().ends_with(".mid") || stem.to_ascii_lowercase().ends_with(".midi") {
        stem.to_string()
    } else {
        format!("{stem}.mid")
    }
}

static NEXT_ARCHIVE_TMP: AtomicU64 = AtomicU64::new(0);

struct TempGuard(PathBuf);

impl Drop for TempGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn temp_archive_path(out_path: &Path, format: MidiArchiveFormat) -> Result<PathBuf, String> {
    let name = out_path
        .file_name()
        .ok_or_else(|| "导出路径缺少文件名".to_string())?;
    let parent = out_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    Ok(parent.join(format!(
        ".{}.{}.{}.{}.part",
        name.to_string_lossy(),
        std::process::id(),
        NEXT_ARCHIVE_TMP.fetch_add(1, Ordering::Relaxed),
        format.extension()
    )))
}

/// 成功关闭并落盘临时压缩包后，再替换目标文件。
///
/// 目标路径在压缩期间完全不被触碰：取消、磁盘写满或压缩失败时，
/// 原文件保持原样，临时文件由 `TempGuard` 清理。
fn replace_archive(tmp: &Path, out_path: &Path) -> Result<(), String> {
    OpenOptions::new()
        .write(true)
        .open(tmp)
        .and_then(|file| file.sync_all())
        .map_err(|e| format!("同步压缩包失败: {e}"))?;
    yinhe_core::io_util::replace_file(tmp, out_path).map_err(|e| format!("替换目标文件失败: {e}"))
}

struct ProgressReader<'a, R: Read> {
    inner: R,
    total: u64,
    done: u64,
    last_report: u64,
    pause: &'a AtomicBool,
    cancel: &'a AtomicBool,
    progress: &'a mut dyn FnMut(f32),
}

/// 暂停等待；取消返回 interrupted。
fn wait_if_paused(pause: &AtomicBool, cancel: &AtomicBool) -> Result<(), String> {
    while pause.load(Ordering::Relaxed) {
        if cancel.load(Ordering::Relaxed) {
            return Err("已取消".to_string());
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    if cancel.load(Ordering::Relaxed) {
        return Err("已取消".to_string());
    }
    Ok(())
}

impl<R: Read> Read for ProgressReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while self.pause.load(Ordering::Relaxed) {
            if self.cancel.load(Ordering::Relaxed) {
                // 不能用 Interrupted：std::io::copy 会自动重试 Interrupted，
                // 取消标志保持置位时会陷入死循环。
                return Err(io::Error::other("cancelled"));
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        if self.cancel.load(Ordering::Relaxed) {
            return Err(io::Error::other("cancelled"));
        }
        let n = self.inner.read(buf)?;
        self.done = self.done.saturating_add(n as u64);
        // 1MB 粒度上报，避免 4KB 读循环频繁抢进度锁。
        if self.done.saturating_sub(self.last_report) >= (1 << 20) || self.done >= self.total {
            self.last_report = self.done;
            let frac = if self.total == 0 {
                1.0
            } else {
                (self.done as f32 / self.total as f32).clamp(0.0, 1.0)
            };
            (self.progress)(0.5 + frac * 0.5);
        }
        Ok(n)
    }
}

/// 压缩 MIDI 的容器格式。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MidiArchiveFormat {
    /// 7z + LZMA2，体积最小，推荐。
    #[default]
    SevenZ,
    /// zip + Deflate，兼容性最好，但对 MIDI 压缩率差。
    Zip,
}

impl MidiArchiveFormat {
    pub fn extension(self) -> &'static str {
        match self {
            Self::SevenZ => "7z",
            Self::Zip => "zip",
        }
    }
    pub fn from_extension(ext: &str) -> Self {
        if ext.eq_ignore_ascii_case("zip") {
            Self::Zip
        } else {
            Self::SevenZ
        }
    }
}

/// 7z 压缩线程数：桌面最多 8 线程，移动端最多 2（LZMA2 每线程约百 MB 级内存）。
fn compression_threads() -> u32 {
    let available = std::thread::available_parallelism()
        .map(|n| n.get() as u32)
        .unwrap_or(4);
    if cfg!(any(target_os = "android", target_env = "ohos")) {
        available.min(2)
    } else {
        available.min(8)
    }
}

fn write_7z(
    file: File,
    out_path: &Path,
    entry_name: &str,
    total: u64,
    pause: &AtomicBool,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(f32),
) -> Result<(), String> {
    let mut writer = ArchiveWriter::create(out_path).map_err(|e| format!("创建 7z 失败: {e}"))?;
    // 不加密头：目标只是压缩分享，加密会让兼容性变差。
    writer.set_encrypt_header(false);
    // LZMA2 多线程：单线程 LZMA2 在几千 MB 的 MIDI 上要跑很久。
    // 8MB chunk = preset 6 的字典大小，保证每个 worker 都能吃满一个块；
    // 移动端限制 2 线程，避免峰值内存过高。
    writer.set_content_methods(vec![EncoderConfiguration::from(
        Lzma2Options::from_level_mt(6, compression_threads(), 8 << 20),
    )]);
    let reader = ProgressReader {
        inner: file,
        total,
        done: 0,
        last_report: 0,
        pause,
        cancel,
        progress,
    };
    writer
        .push_archive_entry(ArchiveEntry::new_file(entry_name), Some(reader))
        .map_err(|e| format!("写入 7z 失败: {e}"))?;
    writer.finish().map_err(|e| format!("完成 7z 失败: {e}"))?;
    Ok(())
}

fn map_midi_export_error(e: yinhe_midi::MidiError) -> String {
    match e {
        yinhe_midi::MidiError::Cancelled => "已取消".to_string(),
        other => format!("生成 MIDI 失败: {other}"),
    }
}

fn write_zip_streaming(
    model: &YinModel,
    out_path: &Path,
    entry_name: &str,
    opts: &MidiExportOptions,
    pause: &AtomicBool,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(f32),
) -> Result<(), String> {
    let out = File::create(out_path).map_err(|e| format!("创建 zip 失败: {e}"))?;
    let mut zip = zip::ZipWriter::new(out);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    zip.start_file(entry_name, options)
        .map_err(|e| format!("写入 zip 失败: {e}"))?;
    let mut last_reported = 0.0f32;
    let control = yinhe_midi::MidiExportControl {
        cancel: Some(cancel),
        pause: Some(pause),
    };
    yinhe_midi::write_to_writer_with_progress_and_control(model, opts, &mut zip, control, |p| {
        // 生成与 Deflate 压缩在写入过程中同步发生，进度合并到 0.02..0.98。
        let f = 0.02 + p.fraction().clamp(0.0, 1.0) * 0.96;
        if f > last_reported {
            last_reported = f;
            progress(f);
        }
    })
    .map_err(|e| {
        if cancel.load(Ordering::Relaxed) {
            "已取消".to_string()
        } else {
            map_midi_export_error(e)
        }
    })?;
    wait_if_paused(pause, cancel)?;
    zip.finish().map_err(|e| format!("完成 zip 失败: {e}"))?;
    Ok(())
}

/// 导出一个 MIDI 到压缩包（7z 或 zip）。
///
/// `progress` 收到 0.0..1.0。7z 先写 MIDI（前 0.5）再压缩（后 0.5）；
/// ZIP 流式写压缩，进度合并推进。
pub fn export_midi_archive(
    model: &YinModel,
    out_path: &Path,
    format: MidiArchiveFormat,
    opts: &MidiExportOptions,
    pause: &AtomicBool,
    cancel: &AtomicBool,
    mut progress: impl FnMut(f32),
) -> Result<(), String> {
    progress(0.02);
    wait_if_paused(pause, cancel)?;
    let entry_name = midi_entry_name(out_path);
    let archive_tmp = temp_archive_path(out_path, format)?;
    let archive_guard = TempGuard(archive_tmp.clone());

    match format {
        MidiArchiveFormat::Zip => {
            // ZIP 支持流式写入：编码器直接接到 ZipWriter，不再落临时 MIDI。
            write_zip_streaming(
                model,
                &archive_tmp,
                &entry_name,
                opts,
                pause,
                cancel,
                &mut progress,
            )?;
        }
        MidiArchiveFormat::SevenZ => {
            let parent = out_path.parent().unwrap_or_else(|| Path::new("."));
            let nonce = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let tmp = parent.join(format!(".yinhe-{nonce}.mid.part"));
            let tmp_guard = TempGuard(tmp.clone());
            let control = yinhe_midi::MidiExportControl {
                cancel: Some(cancel),
                pause: Some(pause),
            };
            yinhe_midi::write_to_file_with_progress_and_control(model, &tmp, opts, control, |p| {
                progress(p.fraction() * 0.5)
            })
            .map_err(map_midi_export_error)?;
            wait_if_paused(pause, cancel)?;
            progress(0.5);

            let total = fs::metadata(&tmp)
                .map_err(|e| format!("读取临时 MIDI 失败: {e}"))?
                .len();
            let file = File::open(&tmp).map_err(|e| format!("打开临时 MIDI 失败: {e}"))?;
            write_7z(
                file,
                &archive_tmp,
                &entry_name,
                total,
                pause,
                cancel,
                &mut progress,
            )?;
            drop(tmp_guard);
        }
    }
    replace_archive(&archive_tmp, out_path)?;

    drop(archive_guard);
    progress(1.0);
    Ok(())
}
/// 兼容旧调用：导出 7z。
pub fn export_midi_7z(
    model: &YinModel,
    out_path: &Path,
    opts: &MidiExportOptions,
    pause: &AtomicBool,
    cancel: &AtomicBool,
    progress: impl FnMut(f32),
) -> Result<(), String> {
    export_midi_archive(
        model,
        out_path,
        MidiArchiveFormat::SevenZ,
        opts,
        pause,
        cancel,
        progress,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use yinhe_core::{NoteEvent, TrackData, YinModel};

    fn tiny_model() -> YinModel {
        let mut m = YinModel {
            tracks: vec![Arc::new(TrackData::new(0, 0))],
            ..Default::default()
        };
        m.load_track_notes(vec![vec![NoteEvent {
            id: 0,
            start_tick: 0,
            end_tick: 480,
            key: 60,
            velocity: 100,
        }]]);
        m.rebuild();
        m
    }

    #[test]
    fn exports_single_midi_into_7z() {
        let dir = std::env::temp_dir().join(format!(
            "yinhe-7z-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&dir).expect("temp dir");
        let archive = dir.join("song.7z");
        let mut last = 0.0;
        export_midi_7z(
            &tiny_model(),
            &archive,
            &MidiExportOptions::default(),
            &std::sync::atomic::AtomicBool::new(false),
            &std::sync::atomic::AtomicBool::new(false),
            |p| last = p,
        )
        .expect("export");
        assert!(archive.metadata().expect("archive").len() > 0);
        assert_eq!(last, 1.0);

        let out = dir.join("out");
        sevenz_rust2::decompress_file(&archive, &out).expect("decompress");
        let mid = out.join("song.mid");
        assert!(mid.exists(), "7z 内应有 song.mid");
        let bytes = fs::read(&mid).expect("read mid");
        assert!(bytes.starts_with(b"MThd"));
        let _ = fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod zip_tests {
    use super::*;
    use std::io::Read;
    use std::sync::Arc;
    use yinhe_core::{NoteEvent, TrackData, YinModel};

    #[test]
    fn exports_single_midi_into_zip() {
        let dir = std::env::temp_dir().join(format!(
            "yinhe-zip-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&dir).unwrap();
        let archive = dir.join("song.zip");
        let mut m = YinModel {
            tracks: vec![Arc::new(TrackData::new(0, 0))],
            ..Default::default()
        };
        m.load_track_notes(vec![vec![NoteEvent {
            id: 0,
            start_tick: 0,
            end_tick: 480,
            key: 60,
            velocity: 100,
        }]]);
        m.rebuild();
        export_midi_archive(
            &m,
            &archive,
            MidiArchiveFormat::Zip,
            &MidiExportOptions::default(),
            &std::sync::atomic::AtomicBool::new(false),
            &std::sync::atomic::AtomicBool::new(false),
            |_| {},
        )
        .expect("export");
        let file = File::open(&archive).unwrap();
        let mut zip = zip::ZipArchive::new(file).unwrap();
        let mut entry = zip.by_name("song.mid").expect("song.mid");
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes).unwrap();
        assert!(bytes.starts_with(b"MThd"));
        let _ = fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod safety_tests {
    use super::*;
    use std::sync::Arc;
    use yinhe_core::{NoteEvent, TrackData, YinModel};

    fn tiny_model() -> YinModel {
        let mut m = YinModel {
            tracks: vec![Arc::new(TrackData::new(0, 0))],
            ..Default::default()
        };
        m.load_track_notes(vec![vec![NoteEvent {
            id: 0,
            start_tick: 0,
            end_tick: 480,
            key: 60,
            velocity: 100,
        }]]);
        m.rebuild();
        m
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "yinhe-archive-safety-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn assert_no_temp_files(dir: &Path) {
        let leftovers: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name())
            .filter(|name| name.to_string_lossy().starts_with('.'))
            .collect();
        assert!(leftovers.is_empty(), "不应残留临时文件: {leftovers:?}");
    }

    #[test]
    fn cancel_during_compression_preserves_existing_archive_7z() {
        let dir = temp_dir("7z");
        let archive = dir.join("song.7z");
        fs::write(&archive, b"old-7z-content").unwrap();
        let cancel = AtomicBool::new(false);
        let result = export_midi_archive(
            &tiny_model(),
            &archive,
            MidiArchiveFormat::SevenZ,
            &MidiExportOptions::default(),
            &AtomicBool::new(false),
            &cancel,
            |p| {
                if p > 0.5 {
                    cancel.store(true, Ordering::Relaxed);
                }
            },
        );
        assert!(result.is_err(), "取消后应返回错误，而不是成功替换");
        assert_eq!(fs::read(&archive).unwrap(), b"old-7z-content");
        assert_no_temp_files(&dir);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cancel_during_compression_preserves_existing_archive_zip() {
        let dir = temp_dir("zip");
        let archive = dir.join("song.zip");
        fs::write(&archive, b"old-zip-content").unwrap();
        let cancel = AtomicBool::new(false);
        let result = export_midi_archive(
            &tiny_model(),
            &archive,
            MidiArchiveFormat::Zip,
            &MidiExportOptions::default(),
            &AtomicBool::new(false),
            &cancel,
            |p| {
                if p > 0.5 {
                    cancel.store(true, Ordering::Relaxed);
                }
            },
        );
        assert!(result.is_err(), "取消后应返回错误，而不是成功替换");
        assert_eq!(fs::read(&archive).unwrap(), b"old-zip-content");
        assert_no_temp_files(&dir);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn successful_export_replaces_existing_archive_without_temp_leftovers() {
        let dir = temp_dir("replace");
        let archive = dir.join("song.zip");
        fs::write(&archive, b"old").unwrap();
        export_midi_archive(
            &tiny_model(),
            &archive,
            MidiArchiveFormat::Zip,
            &MidiExportOptions::default(),
            &AtomicBool::new(false),
            &AtomicBool::new(false),
            |_| {},
        )
        .expect("export");
        let bytes = fs::read(&archive).unwrap();
        assert!(bytes.starts_with(b"PK"), "目标应被新的 zip 原子替换");
        assert_no_temp_files(&dir);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cancel_mid_zip_streaming_stops_early_and_preserves_target() {
        let mut m = YinModel {
            tracks: vec![Arc::new(TrackData::new(0, 0))],
            ..Default::default()
        };
        let notes: Vec<NoteEvent> = (0..300_000u32)
            .map(|i| NoteEvent {
                id: i,
                start_tick: i * 10,
                end_tick: i * 10 + 5,
                key: 48 + (i % 24) as u8,
                velocity: 100,
            })
            .collect();
        m.load_track_notes(vec![notes]);
        m.rebuild();
        let dir = temp_dir("cancel-zip-stream");
        let archive = dir.join("song.zip");
        fs::write(&archive, b"old-zip").unwrap();
        let cancel = AtomicBool::new(false);
        let mut last = 0.0f32;
        let start = std::time::Instant::now();
        let result = export_midi_archive(
            &m,
            &archive,
            MidiArchiveFormat::Zip,
            &MidiExportOptions::default(),
            &AtomicBool::new(false),
            &cancel,
            |p| {
                last = p;
                if p > 0.3 {
                    cancel.store(true, Ordering::Relaxed);
                }
            },
        );
        assert!(result.is_err(), "中途取消必须返回错误");
        assert!(
            last < 0.9,
            "取消应中断后续编码而不是跑完整个任务: last={last}"
        );
        assert!(
            start.elapsed() < std::time::Duration::from_secs(10),
            "取消响应过慢: {:?}",
            start.elapsed()
        );
        assert_eq!(fs::read(&archive).unwrap(), b"old-zip");
        assert_no_temp_files(&dir);
        let _ = fs::remove_dir_all(&dir);
    }
}
