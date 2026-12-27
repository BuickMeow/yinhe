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
    /// 后台线程发布完成状态后唤醒 UI；未安装时为空操作。
    wake: yinhe_core::WakeNotifier,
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
            wake: yinhe_core::WakeNotifier::new(),
        }
    }

    /// 安装加载完成后的 UI 唤醒回调。
    pub fn set_wake(&mut self, wake: yinhe_core::WakeNotifier) {
        self.wake = wake;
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
        let wake = self.wake.clone();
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
            wake.notify();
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
        let wake = self.wake.clone();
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
            wake.notify();
        });
        self.archive_loader = Some(ArchiveLoader { path: path_str, rx });
    }

    fn start_midi(&mut self, path_str: String, encoding: MidiImportEncoding) {
        let (tx, rx) = mpsc::channel();
        let path_for_thread = path_str.clone();
        let progress = self.load_progress.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_for_thread = cancel.clone();
        let pause = self.pause.clone();
        let wake = self.wake.clone();
        std::thread::spawn(move || {
            Self::parse_midi_file_and_report(
                &path_for_thread,
                encoding,
                tx,
                progress,
                cancel_for_thread,
                pause,
                wake,
            );
        });
        self.midi_loader = Some(MidiLoader {
            path: path_str,
            archive_path: None,
            rx,
            current_progress: None,
            cancel,
        });
    }

    /// Parse a MIDI file from disk (mmap) in the current thread and report progress/result.
    #[allow(clippy::too_many_arguments)]
    fn parse_midi_file_and_report(
        path: &str,
        encoding: MidiImportEncoding,
        tx: mpsc::Sender<MidiLoadEvent>,
        progress: SharedProgress,
        cancel: Arc<AtomicBool>,
        pause: Arc<AtomicBool>,
        wake: yinhe_core::WakeNotifier,
    ) {
        progress::set_stage(&progress, 0, StageStatus::Active);
        let tx_inner = tx.clone();
        #[cfg(feature = "tracy")]
        let _parse_span = tracy_client::span!("Load::ParseMidi");
        let result = yinhe_midi::parse_file_with_encoding(path, encoding, |p| {
            while pause.load(Ordering::Relaxed) {
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            let _ = tx_inner.send(MidiLoadEvent::Progress(p));
        });
        Self::report_midi_result(result, tx, progress, wake);
    }

    /// Parse MIDI bytes in the current thread and report progress/result via channel.
    #[allow(clippy::too_many_arguments)]
    fn parse_midi_and_report(
        data: Vec<u8>,
        encoding: MidiImportEncoding,
        tx: mpsc::Sender<MidiLoadEvent>,
        progress: SharedProgress,
        cancel: Arc<AtomicBool>,
        pause: Arc<AtomicBool>,
        wake: yinhe_core::WakeNotifier,
    ) {
        progress::set_stage(&progress, 0, StageStatus::Active);
        let tx_inner = tx.clone();
        #[cfg(feature = "tracy")]
        let _parse_span = tracy_client::span!("Load::ParseMidi");
        let result = yinhe_memtrace::with_tag(yinhe_memtrace::AllocTag::Midi, || {
            yinhe_midi::parse_bytes_with_encoding(&data, encoding, |p| {
                while pause.load(Ordering::Relaxed) {
                    if cancel.load(Ordering::Relaxed) {
                        return;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
                let _ = tx_inner.send(MidiLoadEvent::Progress(p));
            })
        });
        Self::report_midi_result(result, tx, progress, wake);
    }

    /// stage 0 覆盖整个解析（音轨并行解析 + 模型构建），完成才标 Done。
    fn report_midi_result(
        result: Result<YinModel, yinhe_midi::MidiError>,
        tx: mpsc::Sender<MidiLoadEvent>,
        progress: SharedProgress,
        wake: yinhe_core::WakeNotifier,
    ) {
        progress::set_stage(&progress, 0, StageStatus::Done);
        progress::set_visible(&progress, false);
        let _ = tx.send(MidiLoadEvent::Complete(Box::new(result)));
        wake.notify();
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
                    MidiLoadEvent::Complete(result) => {
                        match *result {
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
                            Err(e) => {
                                tracing::error!("Failed to load MIDI: {}", e);
                            }
                        }
                        return LoadResult::NotReady;
                    }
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

    /// Start loading a MIDI file from an archive entry.
    pub fn start_load_from_archive(
        &mut self,
        archive: yinhe_archive::Archive,
        entry: yinhe_archive::ArchiveEntry,
    ) {
        let (tx, rx) = mpsc::channel();
        let progress = self.load_progress.clone();
        let archive_path_str = archive.path().to_string_lossy().to_string();
        let entry_name = entry.name.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_for_thread = cancel.clone();
        let pause = self.pause.clone();
        let encoding = self.import_encoding;
        let wake = self.wake.clone();
        progress::set_visible(&self.load_progress, true);
        self.pause.store(false, Ordering::Relaxed);
        self.started_at = Some(Instant::now());
        std::thread::spawn(move || {
            let data = match archive.read_file(&entry_name) {
                Ok(d) => d,
                Err(e) => {
                    let _ = tx.send(MidiLoadEvent::Complete(Box::new(Err(
                        yinhe_midi::MidiError::Io(std::io::Error::other(e.to_string())),
                    ))));
                    wake.notify();
                    return;
                }
            };
            Self::parse_midi_and_report(
                data,
                encoding,
                tx,
                progress,
                cancel_for_thread,
                pause,
                wake,
            );
        });
        self.midi_loader = Some(MidiLoader {
            path: entry.name,
            archive_path: Some(archive_path_str),
            rx,
            current_progress: None,
            cancel,
        });
    }
}
