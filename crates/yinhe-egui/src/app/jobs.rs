//! 异步任务中心：保存 / 加载 / 导出 / 重采样 / 自动保存的运行时状态聚合。
//!
//! 从 `App` 聚合而来，减少 God Object 字段数；行为与拆分前完全一致。
//! 任务的具体轮询逻辑仍在各自的 `app/*.rs` 中（`poll.rs`、`autosave.rs`、
//! `rescale_state.rs`），本结构体只持有状态并提供查询方法。

use std::sync::mpsc;

use yinhe_editor_core::progress::SharedProgress;

use crate::app::autosave::AutoSaveState;
use crate::app::export_state::ExportState;
use crate::app::rescale_state::RescaleState;
use crate::dialogs::save_overlay::SharedSaveProgress;

/// 异步保存结果通道：`(目标文档 doc_id, 发起时撤销状态标记, 混音计数, 路径, 结果)`。
///
/// 用 `doc_id` 而不是下标：保存期间关闭/新建/重排文档会让下标指向另一页。
pub(crate) type SaveResultRx = mpsc::Receiver<(u64, Option<u64>, u64, String, Result<(), String>)>;

/// 所有异步任务的运行时状态。
pub(crate) struct JobCenter {
    // ── 文件加载 / 导入 / 归档导出 ──
    pub file_loader: crate::file_loader::FileLoader,
    /// 导入 MIDI：解析 / 确认框 / 合并三段状态。
    pub midi_import: crate::app::midi_import::MidiImportState,
    /// 导出压缩 MIDI（.7z）的后台任务。
    pub midi7z: crate::app::midi7z::Midi7zState,

    // ── 未保存确认 ──
    /// 等待用户选择保存/丢弃/取消的文件动作。
    pub pending_unsaved: Option<crate::app::PendingFileAction>,
    /// 用户选择「不保存直接退出」。
    pub should_exit: bool,

    // ── 异步保存 ──
    /// 异步保存结果：`Some` 表示保存进行中。
    pub save_rx: Option<SaveResultRx>,
    /// 保存进度（阶段 + 阶段内 0.0~1.0），由保存线程经 channel 推送、
    /// poll 写入共享状态，toast 渲染时 pull 读取。
    pub save_progress: SharedSaveProgress,
    /// 保存线程进度推送端。
    pub save_progress_rx: Option<mpsc::Receiver<yinhe_yin::YinProgress>>,
    /// 保存暂停标志：线程在进度回调处等待。
    pub save_pause: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// 本次保存发起时刻：用于判断自动保存备份是否比保存快照更新。
    pub save_started_at: Option<std::time::SystemTime>,

    // ── 多阶段加载进度（文件 / 音频 / 插件共用）──
    pub load_progress: SharedProgress,

    // ── 自动保存（定时备份 + 崩溃恢复）──
    pub autosave: AutoSaveState,

    // ── 异步音频导出 ──
    pub export: ExportState,

    // ── LC 冻结 ──
    pub freeze: crate::app::export_state::FreezeState,

    // ── 后台 MIDI 导出（独立于音频引擎）──
    pub midi_export: crate::app::export_state::MidiExportState,
    /// 分卷导出预检确认（等待用户确认/取消）。
    pub midi_split_pending: Option<crate::app::export_state::PendingMidiSplitExport>,
    /// 从会话来源合成导出的后台读取/合并任务。
    pub compose_export: crate::app::export_state::ComposeExportState,

    /// 当前分区按需轨道深度分析。
    pub track_analysis: crate::app::track_analysis::TrackAnalysisState,

    // ── 异步 PPQ 重采样 ──
    pub rescale: RescaleState,
}

impl JobCenter {
    pub fn new() -> Self {
        let load_progress = yinhe_editor_core::progress::new_shared();
        Self {
            file_loader: crate::file_loader::FileLoader::new(load_progress.clone()),
            midi_import: Default::default(),
            midi7z: Default::default(),
            pending_unsaved: None,
            should_exit: false,
            save_rx: None,
            save_progress: Default::default(),
            save_progress_rx: None,
            save_pause: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            save_started_at: None,
            load_progress,
            autosave: AutoSaveState::new(),
            export: ExportState::new(),
            freeze: crate::app::export_state::FreezeState::new(),
            midi_export: crate::app::export_state::MidiExportState::new(),
            midi_split_pending: None,
            compose_export: crate::app::export_state::ComposeExportState::new(),
            track_analysis: crate::app::track_analysis::TrackAnalysisState::new(),
            rescale: RescaleState::new(),
        }
    }

    /// 是否有异步保存进行中。
    pub fn is_saving(&self) -> bool {
        self.save_rx.is_some()
    }

    /// 是否有音频导出进行中。
    pub fn is_exporting(&self) -> bool {
        self.export.running
    }

    /// 是否有 LC 冻结进行中。
    pub fn is_freezing(&self) -> bool {
        self.freeze.running
    }

    /// 是否有后台 MIDI 导出进行中。
    pub fn is_midi_exporting(&self) -> bool {
        self.midi_export.running
    }

    /// 是否有 PPQ 重采样进行中。
    pub fn is_rescaling(&self) -> bool {
        self.rescale.is_running()
    }
}
