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
    /// 等待用户确认“从会话来源合成导出”（不改变当前加载集合）。
    pub pending_compose: Option<PendingComposeExport>,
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ComposeSource {
    pub path: String,
    pub display_name: String,
    pub alignment_origin: u32,
}

/// 会话合成导出的目标类型。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ComposeTarget {
    Midi,
    Audio,
}

/// 合成导出确认时的来源快照：之后只读这些路径，不改会话加载状态。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PendingComposeExport {
    pub session_id: String,
    pub session_name: String,
    pub targets: ComposeTarget,
    pub sources: Vec<ComposeSource>,
    /// 音频目标：false = 整曲总混，true = 按来源分轨（不含最终限幅）。
    pub audio_stems: bool,
}
