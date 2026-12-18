//! 平台无关的文件加载逻辑。
//!
//! 负责后台线程加载（MIDI / .yin 工程 / 压缩包）、进度上报与结果轮询。
//! UI 层负责文件对话框（如 rfd）、i18n 文案，以及压缩包选择器 / 密码框等
//! 交互状态——压缩包多文件与密码缺失/错误的情况通过 [`LoadResult`] 的
//! `ArchivePickerNeeded` / `PasswordNeeded` 变体抛回给 UI 层处理。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use yinhe_core::YinModel;
use yinhe_midi::{LoadProgress, MidiImportEncoding};
use yinhe_mixer::MixerParams;
use yinhe_yin::{MappingFile, ProjectSoundFonts};

use crate::progress::{self, SharedProgress, StageStatus};

/// 后台 `.yin` 加载线程回传的数据（模型/音色库/映射/混音/文件名/封面）。
type YinLoadData = (
    YinModel,
    ProjectSoundFonts,
    MappingFile,
    Option<MixerParams>,
    String,
    Option<yinhe_core::CoverArt>,
);

/// Events sent from the background loading thread to the UI thread.
pub enum MidiLoadEvent {
    Progress(LoadProgress),
    /// 预检扫描完成：只回传原始轨目录与指挥数据，不构建全曲模型。
    Catalog(Box<Result<yinhe_midi::MidiTrackCatalog, yinhe_midi::MidiError>>),
    Complete(Box<Result<YinModel, yinhe_midi::MidiError>>),
}

/// Events for .yin project loading.
pub enum YinLoadEvent {
    Complete(Result<YinLoadData, String>),
}

/// Events for archive opening.
pub enum ArchiveLoadEvent {
    Complete(
        Result<
            (yinhe_archive::Archive, Vec<yinhe_archive::ArchiveEntry>),
            yinhe_archive::ArchiveError,
        >,
    ),
}

pub struct MidiLoader {
    pub path: String,
    /// 压缩包内文件时为外层压缩包路径（用于「最近文件」记录外层路径而非内部 entry 名）。
    pub archive_path: Option<String>,
    pub rx: mpsc::Receiver<MidiLoadEvent>,
    pub current_progress: Option<LoadProgress>,
    pub cancel: Arc<AtomicBool>,
    /// 压缩包内 MIDI 时保留已打开的压缩包句柄（含密码），选中轨后再次读取。
    pub archive: Option<yinhe_archive::Archive>,
}

/// File->Open / 压缩包内 `.mid` 预检扫描完成后，等待用户选轨再转换的请求。
pub struct MidiSelectionRequest {
    /// 文件路径，或压缩包内 entry 名。
    pub path: String,
    pub archive_path: Option<String>,
    /// 压缩包内文件时保留句柄（含密码），确认选轨后重新读取该 entry。
    pub archive: Option<yinhe_archive::Archive>,
    pub catalog: Box<yinhe_midi::MidiTrackCatalog>,
    pub encoding: MidiImportEncoding,
}

pub struct YinLoader {
    pub path: String,
    pub rx: mpsc::Receiver<YinLoadEvent>,
}

pub struct ArchiveLoader {
    pub path: String,
    pub rx: mpsc::Receiver<ArchiveLoadEvent>,
}

/// Result of polling the async loader.
///
/// `model` 用 `Box` 装：`YinModel` 是大结构体（十几 KB 的派生索引数组），
/// 直接内联在枚举里会让整个枚举取最大变体尺寸，每次返回都要搬运全部字节。
pub enum LoadResult {
    ModelLoaded {
        path: String,
        /// 压缩包内文件时为外层压缩包路径（用于「最近文件」），普通 MIDI 为 None 时与 `path` 相同。
        archive_path: Option<String>,
        model: Box<YinModel>,
    },
    /// 直接打开或压缩包内打开的 MIDI 已完成轨目录预检，等待 UI 确认要转换的原始轨。
    MidiSelectionNeeded(Box<MidiSelectionRequest>),
    /// MIDI 扫描或选中轨转换失败（由 UI 展示错误卡片）。
    MidiLoadError(String),
    ModelFromYin {
        path: String,
        model: Box<YinModel>,
        file_name: String,
        sf: ProjectSoundFonts,
        mapping: MappingFile,
        /// Box：`MixerParams` 内含多条 Vec（~170 字节），内联会把
        /// 本变体撑到与最小变体差 200 字节以上。
        mixer: Option<Box<MixerParams>>,
        cover: Option<yinhe_core::CoverArt>,
    },
    /// 压缩包含多个 MIDI 文件，需要 UI 层弹选择器。rx 已就绪
    /// （channel 中已 send `Ok((archive, entries))`）。
    ArchivePickerNeeded {
        path: String,
        rx: mpsc::Receiver<
            Result<
                (yinhe_archive::Archive, Vec<yinhe_archive::ArchiveEntry>),
                yinhe_archive::ArchiveError,
            >,
        >,
    },
    /// 压缩包需要密码（`wrong_password == false`）或密码错误
    /// （`wrong_password == true`），需要 UI 层弹密码输入框。
    PasswordNeeded {
        path: String,
        wrong_password: bool,
    },
    ArchiveError(String),
    NotReady,
}

/// 进度条的 stage 文案由 UI 层提供（i18n）。
#[derive(Clone)]
pub struct LoadStageLabels {
    pub yin: String,
    pub archive: String,
    /// .yin 加载过程中“解压”阶段的 detail 文案。
    pub yin_decompress: String,
    /// .yin 加载过程中“重建”阶段的 detail 文案。
    pub yin_rebuild: String,
    /// .yin 加载过程中“重排”阶段的 detail 文案。
    pub yin_resort: String,
}

/// Manages async file loading (background thread + progress reporting).
pub struct FileLoader {
    midi_loader: Option<MidiLoader>,
    yin_loader: Option<YinLoader>,
    archive_loader: Option<ArchiveLoader>,
    load_progress: SharedProgress,
    labels: LoadStageLabels,
    /// 暂停标志：后台解析/加载线程在进度回调处等待。
    pause: Arc<AtomicBool>,
    /// 本次加载的起始时刻（加载完成 toast 显示“加载时间”用）。
    /// 压缩包选条目/密码重试会重新打点，只统计实际加载耗时。
    started_at: Option<Instant>,
    /// 本次加载用的 MIDI 文本编码。压缩包打开与真正解析 MIDI 分两步
    /// （单条目自动加载 / 多条目选完再加载），编码需在此留存。
    import_encoding: MidiImportEncoding,
}

impl FileLoader {
    pub fn new(load_progress: SharedProgress, labels: LoadStageLabels) -> Self {
        Self {
            midi_loader: None,
            yin_loader: None,
            archive_loader: None,
            load_progress,
            labels,
            pause: Arc::new(AtomicBool::new(false)),
            started_at: None,
            import_encoding: MidiImportEncoding::Utf8,
        }
    }

    /// 本次加载已用时（未开始返回 None）。
    pub fn load_elapsed(&self) -> Option<Duration> {
        self.started_at.map(|t| t.elapsed())
    }

    /// 是否正在加载（只检查三个 loader，不含 UI 层的选择器/密码框）。
    pub fn is_loading(&self) -> bool {
        self.midi_loader.is_some() || self.yin_loader.is_some() || self.archive_loader.is_some()
    }

    pub fn load_progress(&self) -> &SharedProgress {
        &self.load_progress
    }

    pub fn cancel_flag(&self) -> Option<Arc<AtomicBool>> {
        self.midi_loader.as_ref().map(|l| l.cancel.clone())
    }

    /// 只有 MIDI / .yin 解析线程会在进度回调处响应暂停；
    /// 归档打开没有回调，不提供暂停句柄（避免假暂停）。
    pub fn pause_flag(&self) -> Option<Arc<AtomicBool>> {
        (self.midi_loader.is_some() || self.yin_loader.is_some()).then(|| self.pause.clone())
    }

    /// Cancel any in-progress loading. Sets the cancel flag so background
    /// threads stop reporting progress, and clears the loader state.
    pub fn cancel_loading(&mut self) {
        if let Some(ref loader) = self.midi_loader {
            loader.cancel.store(true, Ordering::Relaxed);
        }
        self.pause.store(false, Ordering::Relaxed);
        self.midi_loader = None;
        self.yin_loader = None;
        self.archive_loader = None;
        self.started_at = None;
        progress::set_visible(&self.load_progress, false);
    }

    /// 加载指定路径的文件（文件对话框 / Finder 打开方式共用）。
    /// 按扩展名分发到 MIDI / yin 工程 / 压缩包加载器。
    pub fn load_path(&mut self, path_str: String, encoding: MidiImportEncoding) {
        if self.is_loading() {
            return;
        }

        let ext = std::path::Path::new(&path_str)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_lowercase())
            .unwrap_or_default();

        progress::set_visible(&self.load_progress, true);
        self.pause.store(false, Ordering::Relaxed);
        self.started_at = Some(Instant::now());

        match ext.as_str() {
            "yin" => self.start_yin(path_str),
            "zip" | "7z" | "rar" | "lzh" | "lha" | "tar" | "gz" | "xz" | "tgz" | "txz" | "tbz"
            | "bz2" => self.start_archive(path_str, None, encoding),
            _ => self.start_midi(path_str, encoding),
        }
    }

    fn start_yin(&mut self, path_str: String) {
        let (tx, rx) = mpsc::channel();
        let path_for_thread = path_str.clone();
        let progress = self.load_progress.clone();
        let pause = self.pause.clone();
        let LoadStageLabels {
            yin,
            yin_decompress,
            yin_rebuild,
            yin_resort,
            ..
        } = self.labels.clone();
        std::thread::spawn(move || {
            progress::set_stage_label(&progress, 0, yin);
            progress::set_stage(&progress, 0, StageStatus::Active);
            let result = yinhe_yin::load_yin_with_sf_progress(&path_for_thread, |p| {
                while pause.load(Ordering::Relaxed) {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                let detail = match p.stage {
                    yinhe_yin::YinProgressStage::Decompress => yin_decompress.clone(),
                    yinhe_yin::YinProgressStage::Rebuild => yin_rebuild.clone(),
                    yinhe_yin::YinProgressStage::Resort => yin_resort.clone(),
                    _ => String::new(),
                };
                progress::set_stage_progress(&progress, 0, p.fraction, detail);
            });
            match result {
                Ok((model, sf, mapping, mixer, cover)) => {
                    let file_name = std::path::Path::new(&path_for_thread)
                        .file_stem()
                        .and_then(|n| n.to_str())
                        .map(|s| s.to_string())
                        .unwrap_or_default();
                    progress::set_stage(&progress, 0, StageStatus::Done);
                    progress::set_visible(&progress, false);
                    let _ = tx.send(YinLoadEvent::Complete(Ok((
                        model, sf, mapping, mixer, file_name, cover,
                    ))));
                }
                Err(e) => {
                    progress::set_visible(&progress, false);
                    let _ = tx.send(YinLoadEvent::Complete(Err(e.to_string())));
                }
            }
        });
        self.yin_loader = Some(YinLoader { path: path_str, rx });
    }

    /// Start loading an archive with optional password.
    /// `password == None` means no password; `Some("")` is treated as no password.
    /// `encoding` 供压缩包内 MIDI 解析使用（打开与解析分两步，先存起来）。
    pub fn start_archive(
        &mut self,
        path_str: String,
        password: Option<String>,
        encoding: MidiImportEncoding,
    ) {
        self.import_encoding = encoding;
        self.started_at = Some(Instant::now());
        let (tx, rx) = mpsc::channel();
        let path_for_thread = path_str.clone();
        let progress = self.load_progress.clone();
        let LoadStageLabels { archive, .. } = self.labels.clone();
        std::thread::spawn(move || {
            progress::set_stage_label(&progress, 0, archive);
            progress::set_stage(&progress, 0, StageStatus::Active);
            let result =
                yinhe_archive::Archive::open_with_password(&path_for_thread, password.as_deref())
                    .map(|archive| {
                        let entries = archive.list_midi_files();
                        (archive, entries)
                    });
            progress::set_stage(&progress, 0, StageStatus::Done);
            let _ = tx.send(ArchiveLoadEvent::Complete(result));
        });
        self.archive_loader = Some(ArchiveLoader { path: path_str, rx });
    }

    fn start_midi(&mut self, path_str: String, encoding: MidiImportEncoding) {
        self.import_encoding = encoding;
        let (tx, rx) = mpsc::channel();
        let path_for_thread = path_str.clone();
        let progress = self.load_progress.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_for_thread = cancel.clone();
        let pause = self.pause.clone();
        std::thread::spawn(move || {
            progress::set_stage(&progress, 0, StageStatus::Active);
            let cb =
                Self::midi_progress_callback(tx.clone(), Arc::clone(&cancel_for_thread), pause);
            let result = yinhe_midi::scan_file_with_encoding_cancel(
                &path_for_thread,
                encoding,
                cancel_for_thread.as_ref(),
                cb,
            );
            Self::report_midi_catalog_result(result, tx, progress);
        });
        self.midi_loader = Some(MidiLoader {
            path: path_str,
            archive_path: None,
            rx,
            current_progress: None,
            cancel,
            archive: None,
        });
    }

    /// 预检扫描完成后由 UI 确认选轨，再在后台只转换选中的原始轨。
    ///
    /// `archive == Some` 时重新读取压缩包内 `path`（entry 名）并解析字节；
    /// 否则按文件路径 mmap 解析。返回 `false` 表示当前已有加载任务。
    pub fn start_midi_selection(
        &mut self,
        path: String,
        archive_path: Option<String>,
        archive: Option<yinhe_archive::Archive>,
        encoding: MidiImportEncoding,
        selected: &[bool],
    ) -> bool {
        if self.is_loading() {
            return false;
        }
        self.import_encoding = encoding;
        let selected = selected.to_vec();
        progress::set_visible(&self.load_progress, true);
        self.pause.store(false, Ordering::Relaxed);
        self.started_at = Some(Instant::now());
        let (tx, rx) = mpsc::channel();
        let path_for_thread = path.clone();
        let progress = self.load_progress.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_for_thread = cancel.clone();
        let pause = self.pause.clone();
        std::thread::spawn(move || {
            progress::set_stage(&progress, 0, StageStatus::Active);
            let result = match archive {
                Some(archive) => match archive.read_file(&path_for_thread) {
                    Ok(data) => {
                        let cb = Self::midi_progress_callback(
                            tx.clone(),
                            Arc::clone(&cancel_for_thread),
                            pause,
                        );
                        yinhe_memtrace::with_tag(yinhe_memtrace::AllocTag::Midi, || {
                            yinhe_midi::parse_bytes_with_track_selection_cancel(
                                &data,
                                encoding,
                                &selected,
                                cancel_for_thread.as_ref(),
                                cb,
                            )
                        })
                    }
                    Err(e) => Err(yinhe_midi::MidiError::Io(std::io::Error::other(
                        e.to_string(),
                    ))),
                },
                None => {
                    let cb = Self::midi_progress_callback(
                        tx.clone(),
                        Arc::clone(&cancel_for_thread),
                        pause,
                    );
                    yinhe_midi::parse_file_with_track_selection_cancel(
                        &path_for_thread,
                        encoding,
                        &selected,
                        cancel_for_thread.as_ref(),
                        cb,
                    )
                }
            };
            Self::report_midi_result(result, tx, progress);
        });
        self.midi_loader = Some(MidiLoader {
            path,
            archive_path,
            rx,
            current_progress: None,
            cancel,
            archive: None,
        });
        true
    }

    fn midi_progress_callback(
        tx: mpsc::Sender<MidiLoadEvent>,
        cancel: Arc<AtomicBool>,
        pause: Arc<AtomicBool>,
    ) -> impl FnMut(LoadProgress) + Send {
        move |p| {
            while pause.load(Ordering::Relaxed) {
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            let _ = tx.send(MidiLoadEvent::Progress(p));
        }
    }

    /// stage 0 覆盖整个扫描/解析/转换，完成才标 Done。
    fn report_midi_catalog_result(
        result: Result<yinhe_midi::MidiTrackCatalog, yinhe_midi::MidiError>,
        tx: mpsc::Sender<MidiLoadEvent>,
        progress: SharedProgress,
    ) {
        progress::set_stage(&progress, 0, StageStatus::Done);
        progress::set_visible(&progress, false);
        let _ = tx.send(MidiLoadEvent::Catalog(Box::new(result)));
    }

    /// stage 0 覆盖整个解析/转换，完成才标 Done。
    fn report_midi_result(
        result: Result<YinModel, yinhe_midi::MidiError>,
        tx: mpsc::Sender<MidiLoadEvent>,
        progress: SharedProgress,
    ) {
        progress::set_stage(&progress, 0, StageStatus::Done);
        progress::set_visible(&progress, false);
        let _ = tx.send(MidiLoadEvent::Complete(Box::new(result)));
    }

    /// Poll the background thread for loading progress/completion.
    pub fn poll_loading(&mut self) -> LoadResult {
        // Poll MIDI loader
        if let Some(mut loader) = self.midi_loader.take() {
            while let Ok(event) = loader.rx.try_recv() {
                match event {
                    MidiLoadEvent::Progress(p) => {
                        loader.current_progress = Some(p);
                        let ratio = p.fraction.clamp(0.0, 1.0);
                        progress::set_stage_progress(
                            &self.load_progress,
                            0,
                            ratio,
                            format!("{}/{}", p.current_track, p.total_tracks),
                        );
                    }
                    MidiLoadEvent::Catalog(result) => {
                        let path = loader.path.clone();
                        let archive_path = loader.archive_path.clone();
                        progress::set_visible(&self.load_progress, false);
                        match *result {
                            Ok(catalog) => {
                                return LoadResult::MidiSelectionNeeded(Box::new(
                                    MidiSelectionRequest {
                                        path,
                                        archive_path,
                                        archive: loader.archive.take(),
                                        catalog: Box::new(catalog),
                                        encoding: self.import_encoding,
                                    },
                                ));
                            }
                            Err(yinhe_midi::MidiError::Cancelled) => {
                                progress::set_visible(&self.load_progress, false);
                                tracing::info!("MIDI scan cancelled");
                                return LoadResult::NotReady;
                            }
                            Err(e) => {
                                tracing::error!("Failed to scan MIDI: {}", e);
                                return LoadResult::MidiLoadError(e.to_string());
                            }
                        }
                    }
                    MidiLoadEvent::Complete(result) => match *result {
                        Ok(model) => {
                            let path = loader.path.clone();
                            let archive_path = loader.archive_path.clone();
                            progress::set_visible(&self.load_progress, false);
                            return LoadResult::ModelLoaded {
                                path,
                                archive_path,
                                model: Box::new(model),
                            };
                        }
                        Err(yinhe_midi::MidiError::Cancelled) => {
                            progress::set_visible(&self.load_progress, false);
                            tracing::info!("MIDI conversion cancelled");
                            return LoadResult::NotReady;
                        }
                        Err(e) => {
                            tracing::error!("Failed to load MIDI: {}", e);
                            return LoadResult::MidiLoadError(e.to_string());
                        }
                    },
                }
            }
            self.midi_loader = Some(loader);
        }

        // Poll Yin loader
        if let Some(loader) = self.yin_loader.take() {
            if let Ok(event) = loader.rx.try_recv() {
                match event {
                    YinLoadEvent::Complete(result) => match result {
                        Ok((model, sf, mapping, mixer, file_name, cover)) => {
                            let path = loader.path.clone();
                            progress::set_visible(&self.load_progress, false);
                            return LoadResult::ModelFromYin {
                                path,
                                model: Box::new(model),
                                file_name,
                                sf,
                                mapping,
                                mixer: mixer.map(Box::new),
                                cover,
                            };
                        }
                        Err(e) => {
                            tracing::error!("Failed to load .yin project: {}", e);
                        }
                    },
                }
                return LoadResult::NotReady;
            }
            self.yin_loader = Some(loader);
        }

        // Poll Archive loader
        if let Some(loader) = self.archive_loader.take() {
            if let Ok(event) = loader.rx.try_recv() {
                match event {
                    ArchiveLoadEvent::Complete(result) => match result {
                        Ok((archive, entries)) => {
                            progress::set_visible(&self.load_progress, false);
                            if entries.is_empty() {
                                tracing::warn!("压缩包中没有找到 MIDI 文件: {}", loader.path);
                                return LoadResult::ArchiveError(
                                    "压缩包中没有找到 MIDI 文件".to_string(),
                                );
                            }
                            if entries.len() == 1 {
                                let entry = entries[0].clone();
                                tracing::info!(
                                    "压缩包中只有一个 MIDI 文件，直接加载: {}",
                                    entry.name
                                );
                                self.start_load_from_archive(archive, entry);
                                return LoadResult::NotReady;
                            }
                            // 多个 MIDI 文件：构造已就绪的 channel，交给 UI 层弹选择器
                            let (tx, rx) = mpsc::channel();
                            let _ = tx.send(Ok((archive, entries)));
                            return LoadResult::ArchivePickerNeeded {
                                path: loader.path.clone(),
                                rx,
                            };
                        }
                        Err(e) => {
                            tracing::error!("打开压缩包失败: {}", e);
                            // 密码错误/缺失：抛回 UI 层弹密码输入框而非直接报错
                            match &e {
                                yinhe_archive::ArchiveError::PasswordRequired => {
                                    progress::set_visible(&self.load_progress, false);
                                    return LoadResult::PasswordNeeded {
                                        path: loader.path.clone(),
                                        wrong_password: false,
                                    };
                                }
                                yinhe_archive::ArchiveError::WrongPassword => {
                                    progress::set_visible(&self.load_progress, false);
                                    return LoadResult::PasswordNeeded {
                                        path: loader.path.clone(),
                                        wrong_password: true,
                                    };
                                }
                                _ => {
                                    return LoadResult::ArchiveError(format!(
                                        "打开压缩包失败: {}",
                                        e
                                    ));
                                }
                            }
                        }
                    },
                }
            }
            self.archive_loader = Some(loader);
        }

        LoadResult::NotReady
    }

    /// Start loading a MIDI file from an archive entry: 先只扫描轨目录预检。
    pub fn start_load_from_archive(
        &mut self,
        archive: yinhe_archive::Archive,
        entry: yinhe_archive::ArchiveEntry,
    ) {
        let (tx, rx) = mpsc::channel();
        let progress = self.load_progress.clone();
        let archive_path_str = archive.path().to_string_lossy().to_string();
        let entry_name = entry.name.clone();
        let archive_for_loader = archive.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_for_thread = cancel.clone();
        let pause = self.pause.clone();
        let encoding = self.import_encoding;
        progress::set_visible(&self.load_progress, true);
        self.pause.store(false, Ordering::Relaxed);
        self.started_at = Some(Instant::now());
        std::thread::spawn(move || {
            progress::set_stage(&progress, 0, StageStatus::Active);
            let result = match archive.read_file(&entry_name) {
                Ok(data) => {
                    let cb = Self::midi_progress_callback(
                        tx.clone(),
                        Arc::clone(&cancel_for_thread),
                        pause,
                    );
                    yinhe_memtrace::with_tag(yinhe_memtrace::AllocTag::Midi, || {
                        yinhe_midi::scan_bytes_with_encoding_cancel(
                            &data,
                            encoding,
                            cancel_for_thread.as_ref(),
                            cb,
                        )
                    })
                }
                Err(e) => Err(yinhe_midi::MidiError::Io(std::io::Error::other(
                    e.to_string(),
                ))),
            };
            Self::report_midi_catalog_result(result, tx, progress);
        });
        self.midi_loader = Some(MidiLoader {
            path: entry.name,
            archive_path: Some(archive_path_str),
            rx,
            current_progress: None,
            cancel,
            archive: Some(archive_for_loader),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::path::PathBuf;

    fn labels() -> LoadStageLabels {
        LoadStageLabels {
            yin: String::new(),
            archive: String::new(),
            yin_decompress: String::new(),
            yin_rebuild: String::new(),
            yin_resort: String::new(),
        }
    }

    fn var_len(mut value: u32) -> Vec<u8> {
        let mut bytes = vec![(value & 0x7F) as u8];
        value >>= 7;
        while value > 0 {
            bytes.push(((value & 0x7F) as u8) | 0x80);
            value >>= 7;
        }
        bytes.reverse();
        bytes
    }

    fn smf_with_two_note_tracks() -> Vec<u8> {
        fn track(events: &[(u32, &[u8])]) -> Vec<u8> {
            let mut body = Vec::new();
            for (delta, bytes) in events {
                body.extend_from_slice(&var_len(*delta));
                body.extend_from_slice(bytes);
            }
            let mut out = b"MTrk".to_vec();
            out.extend_from_slice(&(body.len() as u32).to_be_bytes());
            out.extend_from_slice(&body);
            out
        }
        let t0 = track(&[
            (0, &[0xFF, 0x03, 4, b'S', b'o', b'n', b'g']),
            (0, &[0xFF, 0x2F, 0x00]),
        ]);
        let note_on: [u8; 3] = [0x90, 60, 100];
        let t1 = track(&[
            (0, &[0xFF, 0x03, 1, b'A']),
            (0, &note_on),
            (480, &[0x80, 60, 0]),
            (0, &[0xFF, 0x2F, 0x00]),
        ]);
        let t2 = track(&[
            (0, &[0xFF, 0x03, 1, b'B']),
            (0, &[0x90, 64, 100]),
            (480, &[0x80, 64, 0]),
            (0, &[0xFF, 0x2F, 0x00]),
        ]);
        let mut data = b"MThd".to_vec();
        data.extend_from_slice(&6u32.to_be_bytes());
        data.extend_from_slice(&1u16.to_be_bytes());
        data.extend_from_slice(&3u16.to_be_bytes());
        data.extend_from_slice(&480u16.to_be_bytes());
        data.extend_from_slice(&t0);
        data.extend_from_slice(&t1);
        data.extend_from_slice(&t2);
        data
    }

    fn smf_with_many_note_pairs(note_count: u32) -> Vec<u8> {
        fn track(body: &[u8]) -> Vec<u8> {
            let mut out = b"MTrk".to_vec();
            out.extend_from_slice(&(body.len() as u32).to_be_bytes());
            out.extend_from_slice(body);
            out
        }
        let mut conductor = Vec::new();
        conductor.extend_from_slice(&var_len(0));
        conductor.extend_from_slice(&[0xFF, 0x03, 3, b'S', b'o', b'n']);
        conductor.extend_from_slice(&var_len(0));
        conductor.extend_from_slice(&[0xFF, 0x2F, 0x00]);

        let mut dense = Vec::new();
        dense.extend_from_slice(&var_len(0));
        dense.extend_from_slice(&[0xFF, 0x03, 5, b'D', b'e', b'n', b's', b'e']);
        for i in 0..note_count {
            let key = (i % 128) as u8;
            dense.extend_from_slice(&var_len(0));
            dense.extend_from_slice(&[0x90, key, 100]);
            dense.extend_from_slice(&var_len(1));
            dense.extend_from_slice(&[0x80, key, 0]);
        }
        dense.extend_from_slice(&var_len(0));
        dense.extend_from_slice(&[0xFF, 0x2F, 0x00]);

        let mut data = b"MThd".to_vec();
        data.extend_from_slice(&6u32.to_be_bytes());
        data.extend_from_slice(&1u16.to_be_bytes());
        data.extend_from_slice(&2u16.to_be_bytes());
        data.extend_from_slice(&480u16.to_be_bytes());
        data.extend_from_slice(&track(&conductor));
        data.extend_from_slice(&track(&dense));
        data
    }

    fn unique_temp_dir(name: &str) -> PathBuf {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "yinhe-file-loading-{name}-{}-{unique}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn wait_for(
        loader: &mut FileLoader,
        mut pick: impl FnMut(LoadResult) -> Option<LoadResult>,
    ) -> LoadResult {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let result = loader.poll_loading();
            if let Some(ready) = pick(result) {
                return ready;
            }
            if Instant::now() >= deadline {
                panic!("等待文件加载结果超时");
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn file_open_scans_catalog_before_converting_selected_track() {
        let dir = unique_temp_dir("open");
        let path = dir.join("song.mid");
        std::fs::write(&path, smf_with_two_note_tracks()).unwrap();
        let mut loader = FileLoader::new(progress::new_shared(), labels());
        loader.load_path(path.to_string_lossy().to_string(), MidiImportEncoding::Utf8);
        let request = match wait_for(&mut loader, |r| match r {
            LoadResult::MidiSelectionNeeded(req) => Some(LoadResult::MidiSelectionNeeded(req)),
            LoadResult::NotReady => None,
            _ => panic!("扫描后应先返回 MidiSelectionNeeded，不能直接返回模型"),
        }) {
            LoadResult::MidiSelectionNeeded(req) => *req,
            _ => unreachable!(),
        };
        assert_eq!(request.path, path.to_string_lossy());
        assert!(request.archive.is_none());
        assert_eq!(request.catalog.tracks.len(), 3);
        assert_eq!(request.catalog.tracks[1].name, "A");
        assert_eq!(request.catalog.tracks[1].note_count, 1);
        assert_eq!(request.catalog.tracks[2].name, "B");

        assert!(loader.start_midi_selection(
            request.path,
            request.archive_path,
            request.archive,
            request.encoding,
            &[false, true, false],
        ));
        let model = match wait_for(&mut loader, |r| match r {
            LoadResult::ModelLoaded { .. } => Some(r),
            LoadResult::NotReady => None,
            _ => panic!("选轨转换应返回 ModelLoaded"),
        }) {
            LoadResult::ModelLoaded { model, .. } => model,
            _ => unreachable!(),
        };
        assert_eq!(model.tracks.len(), 2, "Master + 仅选中的 A");
        assert_eq!(model.tracks[1].name, "A");
        assert_eq!(model.notes[60].len(), 1);
        assert_eq!(model.notes[64].len(), 0, "未选中的 B 不能进入模型");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn archive_midi_scans_catalog_then_converts_selected_entry_tracks() {
        let dir = unique_temp_dir("archive");
        let zip_path = dir.join("pack.zip");
        let midi = smf_with_two_note_tracks();
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&zip_path).unwrap());
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        zip.start_file("sub/song.mid", options).unwrap();
        zip.write_all(&midi).unwrap();
        zip.finish().unwrap();

        let mut loader = FileLoader::new(progress::new_shared(), labels());
        loader.load_path(
            zip_path.to_string_lossy().to_string(),
            MidiImportEncoding::Utf8,
        );
        let request = match wait_for(&mut loader, |r| match r {
            LoadResult::MidiSelectionNeeded(req) => Some(LoadResult::MidiSelectionNeeded(req)),
            LoadResult::NotReady => None,
            _ => panic!("压缩包内 MIDI 扫描后应先返回 MidiSelectionNeeded"),
        }) {
            LoadResult::MidiSelectionNeeded(req) => *req,
            _ => unreachable!(),
        };
        assert_eq!(request.path, "sub/song.mid");
        assert_eq!(
            request.archive_path.as_deref(),
            Some(zip_path.to_string_lossy().as_ref())
        );
        assert!(request.archive.is_some());
        assert_eq!(request.catalog.tracks.len(), 3);

        assert!(loader.start_midi_selection(
            request.path,
            request.archive_path,
            request.archive,
            request.encoding,
            &[false, false, true],
        ));
        let (path, archive_path, model) = match wait_for(&mut loader, |r| match r {
            LoadResult::ModelLoaded { .. } => Some(r),
            LoadResult::NotReady => None,
            _ => panic!("压缩包选轨转换应返回 ModelLoaded"),
        }) {
            LoadResult::ModelLoaded {
                path,
                archive_path,
                model,
            } => (path, archive_path, model),
            _ => unreachable!(),
        };
        assert_eq!(path, "sub/song.mid");
        assert_eq!(
            archive_path.as_deref(),
            Some(zip_path.to_string_lossy().as_ref())
        );
        assert_eq!(model.tracks.len(), 2, "Master + 仅选中的 B");
        assert_eq!(model.tracks[1].name, "B");
        assert_eq!(model.notes[64].len(), 1);
        assert_eq!(model.notes[60].len(), 0, "未选中的 A 不能进入模型");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cancelling_selected_track_conversion_clears_loader_without_model_or_error() {
        let dir = unique_temp_dir("selection-cancel");
        let path = dir.join("dense.mid");
        std::fs::write(&path, smf_with_many_note_pairs(120_000)).unwrap();
        let mut loader = FileLoader::new(progress::new_shared(), labels());
        assert!(loader.start_midi_selection(
            path.to_string_lossy().to_string(),
            None,
            None,
            MidiImportEncoding::Utf8,
            &[false, true],
        ));
        let flag = loader.cancel_flag().expect("选轨转换应暴露取消标志");
        flag.store(true, Ordering::Relaxed);

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match loader.poll_loading() {
                LoadResult::NotReady => {
                    if !loader.is_loading() {
                        break;
                    }
                }
                LoadResult::ModelLoaded { .. } => {
                    panic!("选轨转换取消后不能发布半成品模型");
                }
                LoadResult::MidiLoadError(msg) => {
                    panic!("取消应静默收尾，不应报加载错误：{msg}");
                }
                _ => panic!("选轨转换取消不应产生其他加载结果"),
            }
            assert!(Instant::now() < deadline, "取消后后台转换未及时退出");
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(
            !loader.load_progress().lock().unwrap().visible,
            "取消后加载进度应隐藏"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
