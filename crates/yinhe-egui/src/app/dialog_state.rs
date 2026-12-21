//! 各类编辑对话框的临时状态。
//!
//! 从 `App` 归拢而来：这些字段只在「打开对话框 → 用户操作 → 确认/取消」
//! 之间存活，与文档、音频、渲染互不相干。归组后 `App` 不再逐个持有它们，
//! 后续新增对话框只改这里。

/// 新建音轨 / 自动化选择器 / 敲击测速 / 筛选 / 音阶 / 插入事件窗口。
#[derive(Default)]
pub(crate) struct DialogState {
    /// 新建音轨（AR「+」按钮触发）。
    pub new_track: crate::dialogs::new_track::NewTrackDialogState,
    /// 「添加自动化」窗口（自动属于设备：XSynth / 插件）。
    pub automation_picker: crate::dialogs::automation_picker::AutomationPickerState,
    /// 「添加自动化」的待办请求（轨道索引）：快捷键触发时由主循环带 `ui.ctx()`
    /// 打开选择器——深层动作层拿不到 egui 上下文。
    pub pending_automation_picker: Option<usize>,
    /// 敲击测速（播放菜单触发）。
    pub tap_tempo: crate::dialogs::tap_tempo::TapTempoDialogState,
    /// 选择筛选（编辑菜单触发）。
    pub filter: crate::dialogs::filter::FilterDialogState,
    /// 音阶（编辑菜单触发）。
    pub scale: crate::dialogs::scale::ScaleDialogState,
    /// 插入 BPM / 拍号 / 音色切换。
    pub insert_bpm: crate::dialogs::insert_event::InsertBpmState,
    pub insert_timesig: crate::dialogs::insert_event::InsertTimeSigState,
    pub insert_pc: crate::dialogs::insert_event::InsertPcState,
    /// 批处理弹窗是否打开。
    pub batch_open: bool,
    /// 跨 PPQ 粘贴待确认。
    pub pending_ppq_paste: Option<crate::dialogs::ppq_paste::PendingPpqPaste>,
}
