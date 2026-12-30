//! 异步任务中心：保存 / 加载 / 导出 / 重采样 / 自动保存的运行时状态聚合。
//!
//! 从 `App` 聚合而来，减少 God Object 字段数；行为与拆分前完全一致。
//! 任务的具体轮询逻辑仍在各自的 `app/*.rs` 中（`poll.rs`、`autosave.rs`、
//! `rescale_state.rs`），本结构体只持有状态并提供查询方法。

use std::sync::Arc;
use std::sync::mpsc;
use std::task::{Context as TaskContext, Poll, Wake, Waker};

use eframe::egui;
use yinhe_editor_core::progress::SharedProgress;

use crate::app::App;
use crate::app::autosave::AutoSaveState;
use crate::app::export_state::ExportState;
use crate::app::rescale_state::RescaleState;
use crate::dialogs::save_overlay::SharedSaveProgress;
use crate::file_dialog::{DialogAnswer, DialogFuture};

/// 异步保存结果通道：`(目标文档 doc_id, 发起时撤销状态标记, 混音计数, 路径, 是否磁盘空间不足, 结果)`。
///
/// 用 `doc_id` 而不是下标：保存期间关闭/新建/重排文档会让下标指向另一页。
pub(crate) type SaveResultRx =
    mpsc::Receiver<(u64, Option<u64>, u64, String, bool, Result<(), String>)>;

/// 所有异步任务的运行时状态。
pub(crate) struct JobCenter {
    // ── 文件加载 / 导入 / 归档导出 ──
    pub file_loader: crate::file_loader::FileLoader,
    /// 导入 MIDI：解析 / 确认框 / 合并三段状态。
    pub midi_import: crate::app::midi_import::MidiImportState,
    /// 导出压缩 MIDI（.7z）的后台任务。
    pub midi7z: crate::app::midi7z::Midi7zState,
    /// 导出 FL Studio 工程（.flp / .zip）后台任务。
    pub flp_export: crate::app::flp_export::FlpExportState,

    // ── 未保存确认 ──
    /// 等待用户选择保存/丢弃/取消的文件动作。
    pub pending_unsaved: Option<crate::app::PendingFileAction>,
    /// 用户选择「不保存直接退出」。
    pub should_exit: bool,
    /// 本次退出已获用户授权（选择不保存）或全部文档已保存干净：
    /// 只有这种情况下 `on_exit` 才允许清理自动保存备份。
    pub exit_authorized: bool,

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

    // ── 异步 PPQ 重采样 ──
    pub rescale: RescaleState,

    // ── 异步文件对话框（rfd 非阻塞 sheet）──
    pub dialogs: DialogQueue,
}

impl JobCenter {
    pub fn new() -> Self {
        let load_progress = yinhe_editor_core::progress::new_shared();
        Self {
            file_loader: crate::file_loader::FileLoader::new(load_progress.clone()),
            midi_import: Default::default(),
            midi7z: Default::default(),
            flp_export: crate::app::flp_export::FlpExportState::new(),
            pending_unsaved: None,
            should_exit: false,
            exit_authorized: false,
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
            rescale: RescaleState::new(),
            dialogs: Default::default(),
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

/// 对话框完成回调（在主循环里执行）。
pub(crate) type DialogCallback = Box<dyn FnOnce(&mut App, DialogAnswer)>;

/// 唤醒主循环：对话框完成回调在主线程触发，请求重绘以尽快轮询结果。
struct RepaintWaker(egui::Context);

impl Wake for RepaintWaker {
    fn wake(self: Arc<Self>) {
        self.0.request_repaint();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.0.request_repaint();
    }
}

struct PendingDialog {
    future: DialogFuture,
    on_done: DialogCallback,
}

/// 主循环持有的异步文件对话框队列。
#[derive(Default)]
pub(crate) struct DialogQueue {
    entries: Vec<PendingDialog>,
}

impl DialogQueue {
    /// 是否有对话框仍在等待。
    pub(crate) fn is_busy(&self) -> bool {
        !self.entries.is_empty()
    }

    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(crate) fn push(&mut self, future: DialogFuture, on_done: DialogCallback) {
        self.entries.push(PendingDialog { future, on_done });
    }

    /// 轮询第 `index` 个对话框；完成时移出队列并返回回调与结果。
    fn poll_at(
        &mut self,
        index: usize,
        ctx: &egui::Context,
    ) -> Option<(DialogCallback, DialogAnswer)> {
        let waker = Waker::from(Arc::new(RepaintWaker(ctx.clone())));
        let mut cx = TaskContext::from_waker(&waker);
        match self.entries[index].future.as_mut().poll(&mut cx) {
            Poll::Ready(answer) => {
                let entry = self.entries.remove(index);
                Some((entry.on_done, answer))
            }
            Poll::Pending => None,
        }
    }
}

impl App {
    /// 发起一个非阻塞文件对话框；完成后在主循环里调用 `on_done`。
    ///
    /// `open` 在确认可以发起时才执行：rfd 的 future 一旦创建就会立刻把 sheet
    /// 挂到窗口上，所以必须在这之后才构造。已有对话框等待结果时直接忽略新请求，
    /// 避免连续点击叠出多个 sheet。
    pub(crate) fn begin_file_dialog<F, C>(&mut self, open: F, on_done: C)
    where
        F: FnOnce() -> DialogFuture,
        C: FnOnce(&mut App, DialogAnswer) + 'static,
    {
        if self.jobs.dialogs.is_busy() {
            return;
        }
        self.jobs.dialogs.push(open(), Box::new(on_done));
    }

    /// 每帧轮询异步文件对话框（先接收控件请求，再交付结果）。
    pub(crate) fn poll_file_dialogs(&mut self, ctx: &egui::Context) {
        for request in crate::file_dialog::take_ui_requests() {
            let crate::file_dialog::UiDialogRequest { id, future } = request;
            let ctx = ctx.clone();
            self.jobs.dialogs.push(
                future,
                Box::new(move |_app, answer| {
                    crate::file_dialog::complete_ui_request(&ctx, id, answer);
                }),
            );
        }

        // 回调可能追加下一个对话框（例如合并导出连开两次），因此每完成一个
        // 就从头重新扫一遍已排队的项。
        let mut index = 0;
        while index < self.jobs.dialogs.len() {
            if let Some((on_done, answer)) = self.jobs.dialogs.poll_at(index, ctx) {
                on_done(self, answer);
                index = 0;
            } else {
                index += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn queue_polls_future_to_ready() {
        let ctx = egui::Context::default();
        let mut queue = DialogQueue::default();
        queue.push(
            Box::pin(async { DialogAnswer::Multiple(Some(vec![PathBuf::from("/a")])) }),
            Box::new(|_, _| {}),
        );
        assert!(queue.is_busy());
        let (_, answer) = queue
            .poll_at(0, &ctx)
            .expect("已完成的 future 应立即可轮询");
        assert!(
            matches!(answer, DialogAnswer::Multiple(Some(paths)) if paths == [PathBuf::from("/a")])
        );
        assert!(!queue.is_busy());
    }
}
