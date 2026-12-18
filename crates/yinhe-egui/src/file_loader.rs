use std::sync::{Arc, atomic::AtomicBool};

use rust_i18n::t;
// re-export，让 app/poll.rs 的 use 不变
use yinhe_editor_core::audio_settings::FileDialogKind;
pub(crate) use yinhe_editor_core::file_loading::LoadResult;
use yinhe_editor_core::progress::{SharedProgress, StageInfo, StageStatus};
use yinhe_midi::MidiImportEncoding;

use crate::audio_settings::AudioSettings;
use crate::dialogs::archive_picker::{ArchivePickerState, PasswordPrompt};
use crate::widgets::toast::model::ProgressSource;

/// UI 层薄封装：文件对话框（rfd）与 i18n 文案在这里，
/// 加载逻辑在 yinhe-editor-core 的 `file_loading` 模块（平台无关）。
pub(crate) struct FileLoader {
    core: yinhe_editor_core::file_loading::FileLoader,
    pub archive_picker: Option<ArchivePickerState>,
    pub password_prompt: Option<PasswordPrompt>,
}

impl FileLoader {
    pub fn new(load_progress: SharedProgress) -> Self {
        Self {
            core: yinhe_editor_core::file_loading::FileLoader::new(
                load_progress,
                yinhe_editor_core::file_loading::LoadStageLabels {
                    yin: t!("dialog.loading.yin_stage").to_string(),
                    archive: t!("dialog.loading.archive_stage").to_string(),
                    yin_decompress: t!("dialog.loading.yin_decompress").to_string(),
                    yin_rebuild: t!("dialog.loading.yin_rebuild").to_string(),
                    yin_resort: t!("dialog.loading.yin_resort").to_string(),
                },
            ),
            archive_picker: None,
            password_prompt: None,
        }
    }

    pub fn is_loading(&self) -> bool {
        self.core.is_loading() || self.archive_picker.is_some() || self.password_prompt.is_some()
    }

    pub fn load_progress(&self) -> &SharedProgress {
        self.core.load_progress()
    }

    /// 本次加载已用时（加载完成 toast 显示“加载时间”用）。
    pub fn load_elapsed(&self) -> Option<std::time::Duration> {
        self.core.load_elapsed()
    }

    /// toast 进度数据源（pull）：渲染时实时读共享进度。
    pub fn toast_source(&self) -> LoadToastSource {
        LoadToastSource {
            progress: self.load_progress().clone(),
            cancel: self.cancel_flag(),
            pause: self.core.pause_flag(),
            title_key: "toast.loading",
            stage: StagePick::FirstActive,
        }
    }

    /// 加载进度是否可见（建卡前轻量检查，无文案拷贝）。
    pub fn progress_visible(&self) -> bool {
        self.load_progress()
            .lock()
            .map(|p| p.visible)
            .unwrap_or(false)
    }

    /// Cancel any in-progress loading. Clears UI dialog state along with core loaders.
    pub fn cancel_loading(&mut self) {
        self.core.cancel_loading();
        self.password_prompt = None;
    }

    pub fn cancel_flag(&self) -> Option<Arc<AtomicBool>> {
        self.core.cancel_flag()
    }

    /// Show file dialog and start loading in a background thread.
    pub fn pick_file(&mut self, encoding: MidiImportEncoding, settings: &AudioSettings) {
        if self.is_loading() {
            return;
        }

        if let Some(path) = crate::file_dialog::dialog(settings, FileDialogKind::Open)
            .add_filter(
                t!("file_dialog.all_supported").as_ref(),
                &[
                    "mid", "midi", "yin", "zip", "7z", "rar", "lzh", "lha", "tar", "gz", "xz",
                    "tgz", "txz", "tbz", "bz2",
                ],
            )
            .add_filter(t!("file_dialog.midi").as_ref(), &["mid", "midi"])
            .add_filter(
                t!("file_dialog.yinhe_project").as_ref(),
                yinhe_yin::PROJECT_EXTENSIONS,
            )
            .add_filter(
                t!("file_dialog.archive").as_ref(),
                &[
                    "zip", "7z", "rar", "lzh", "lha", "tar", "gz", "xz", "tgz", "txz", "tbz", "bz2",
                ],
            )
            .pick_file()
        {
            let path_str = path.to_string_lossy().to_string();
            self.load_path(path_str, encoding);
        }
    }

    /// 加载指定路径的文件（文件对话框 / Finder 打开方式共用）。
    pub fn load_path(&mut self, path_str: String, encoding: MidiImportEncoding) {
        yinhe_memtrace::perf_probe::begin_episode("load");
        self.core.load_path(path_str, encoding);
    }

    pub fn start_archive(
        &mut self,
        path_str: String,
        password: Option<String>,
        encoding: MidiImportEncoding,
    ) {
        yinhe_memtrace::perf_probe::begin_episode("load");
        self.core.start_archive(path_str, password, encoding);
    }

    pub fn start_load_from_archive(
        &mut self,
        archive: yinhe_archive::Archive,
        entry: yinhe_archive::ArchiveEntry,
    ) {
        yinhe_memtrace::perf_probe::begin_episode("load");
        self.core.start_load_from_archive(archive, entry);
    }

    /// File->Open / 压缩包内 `.mid` 预检后按选中轨开始后台转换。
    pub fn start_midi_selection(
        &mut self,
        path: String,
        archive_path: Option<String>,
        archive: Option<yinhe_archive::Archive>,
        encoding: MidiImportEncoding,
        selected: &[bool],
    ) -> bool {
        yinhe_memtrace::perf_probe::begin_episode("load");
        self.core
            .start_midi_selection(path, archive_path, archive, encoding, selected)
    }

    pub fn poll_loading(&mut self) -> LoadResult {
        use yinhe_editor_core::file_loading::LoadResult as Core;
        match self.core.poll_loading() {
            Core::ModelLoaded {
                path,
                archive_path,
                model,
            } => LoadResult::ModelLoaded {
                path,
                archive_path,
                model,
            },
            Core::ModelFromYin {
                path,
                model,
                file_name,
                sf,
                mapping,
                mixer,
                cover,
            } => LoadResult::ModelFromYin {
                path,
                model,
                file_name,
                sf,
                mapping,
                mixer,
                cover,
            },
            Core::ArchivePickerNeeded { path, rx } => {
                self.archive_picker = Some(ArchivePickerState::Opening { path, rx });
                LoadResult::NotReady
            }
            Core::PasswordNeeded {
                path,
                wrong_password,
            } => {
                self.password_prompt = Some(PasswordPrompt::new(path, wrong_password));
                LoadResult::NotReady
            }
            Core::MidiSelectionNeeded(request) => LoadResult::MidiSelectionNeeded(request),
            Core::MidiLoadError(msg) => LoadResult::MidiLoadError(msg),
            Core::ArchiveError(msg) => LoadResult::ArchiveError(msg),
            Core::NotReady => LoadResult::NotReady,
        }
    }
}

/// 进度卡显示哪一阶段。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StagePick {
    /// 文件加载：第一个活动阶段（解析/解压工程）。
    FirstActive,
    /// 引擎切换：最后一个活动阶段（音色库优先于初始化；忽略可能残留的
    /// 文件加载阶段，否则旧阶段会把引擎卡片的百分比永久钉在旧值上）。
    LastActive,
}

/// 加载进度数据源：toast 渲染时 pull，不再每帧拷贝文案。
pub(crate) struct LoadToastSource {
    pub progress: SharedProgress,
    pub cancel: Option<Arc<AtomicBool>>,
    pub pause: Option<Arc<AtomicBool>>,
    /// 卡片标题的 i18n key（加载流程与引擎切换流程共用同一数据源，标题不同）。
    pub title_key: &'static str,
    pub stage: StagePick,
}

impl LoadToastSource {
    fn active_stage(&self) -> Option<StageInfo> {
        self.progress.lock().ok().and_then(|p| {
            let mut active = p.stages.iter().filter(|s| s.status == StageStatus::Active);
            let picked = match self.stage {
                StagePick::FirstActive => active.next(),
                StagePick::LastActive => active.next_back(),
            };
            picked.or_else(|| p.stages.first()).cloned()
        })
    }
}

impl ProgressSource for LoadToastSource {
    fn title(&self) -> String {
        t!(self.title_key).to_string()
    }
    fn fraction(&self) -> f32 {
        self.active_stage().map(|s| s.progress).unwrap_or(0.0)
    }
    fn cancel(&self) -> Option<Arc<AtomicBool>> {
        self.cancel.clone()
    }
    fn pause(&self) -> Option<Arc<AtomicBool>> {
        self.pause.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use yinhe_editor_core::progress;

    fn staged(statuses: [(StageStatus, f32); 3]) -> SharedProgress {
        let p = progress::new_shared();
        {
            let mut g = p.lock().unwrap();
            for (stage, (status, value)) in g.stages.iter_mut().zip(statuses) {
                stage.status = status;
                stage.progress = value;
            }
        }
        p
    }

    fn source(p: SharedProgress, stage: StagePick) -> LoadToastSource {
        LoadToastSource {
            progress: p,
            cancel: None,
            pause: None,
            title_key: "toast.loading",
            stage,
        }
    }

    /// 引擎切换卡片必须跟随最后一个活动阶段：残留的文件加载阶段（例如
    /// 上次取消后停在 50%）不能把引擎进度钉死在旧值。
    #[test]
    fn engine_toast_prefers_last_active_stage() {
        let p = staged([
            (StageStatus::Active, 0.5),
            (StageStatus::Done, 1.0),
            (StageStatus::Active, 0.25),
        ]);
        assert!((source(p.clone(), StagePick::LastActive).fraction() - 0.25).abs() < 1e-6);
        assert!((source(p, StagePick::FirstActive).fraction() - 0.5).abs() < 1e-6);
    }

    /// 文件加载卡片仍取第一个活动阶段（解析/解压工程）。
    #[test]
    fn file_toast_uses_first_active_stage() {
        let p = staged([
            (StageStatus::Active, 0.5),
            (StageStatus::Pending, 0.0),
            (StageStatus::Pending, 0.0),
        ]);
        assert!((source(p, StagePick::FirstActive).fraction() - 0.5).abs() < 1e-6);
    }

    /// 没有活动阶段时回退到第一阶段，保持原行为。
    #[test]
    fn toast_falls_back_to_first_stage() {
        let p = staged([
            (StageStatus::Pending, 0.0),
            (StageStatus::Done, 1.0),
            (StageStatus::Done, 1.0),
        ]);
        assert_eq!(source(p, StagePick::LastActive).fraction(), 0.0);
    }
}
