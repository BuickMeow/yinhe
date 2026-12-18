//! 曲目会话的 UI 宿主状态：当前会话、待加载来源、待确认卸载与历史对话框状态。

use yinhe_editor_core::song_session::SongSession;

#[derive(Default)]
pub(crate) struct SongSessionHost {
    /// 当前打开的曲目会话；`None` = 只浏览历史或没有会话。
    pub session: Option<SongSession>,
    /// 曲目会话管理窗口是否显示。
    pub dialog_open: bool,
    /// 正在等待后台 `.yin` 加载完成并挂接到会话的来源。
    pub pending_load: Option<PendingSessionLoad>,
    /// 等待用户确认卸载的来源（清理或脏文档）。
    pub pending_unload: Option<PendingSessionUnload>,
    /// 对话框里尚未提交的会话名称草稿。
    pub name_draft: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PendingSessionLoad {
    pub session_id: String,
    pub instance_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PendingSessionUnload {
    pub session_id: String,
    pub instance_id: String,
    pub doc_id: u64,
    pub dirty: bool,
}
