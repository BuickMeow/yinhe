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
    /// 编辑已有时间线 PC（事件浏览器双击入口）。
    pub edit_pc: crate::dialogs::insert_event::EditPcState,
    /// SysEx 原始编辑/新增窗口（事件浏览器入口）。
    pub sysex_editor: crate::dialogs::sysex_editor::SysexEditorState,
    /// 类人化参数弹窗。
    pub humanize: crate::dialogs::humanize::HumanizeDialogState,
    /// 音符去重（OR）弹窗。
    pub overlap_remover: crate::dialogs::overlap_remover::OverlapRemoverDialogState,
    /// 工程设置内部模态。
    pub project_settings: crate::dialogs::prop_panels::ProjectSettingsState,
    /// 批处理弹窗是否打开。
    pub batch_open: bool,
    /// 跨 PPQ 粘贴待确认。
    pub pending_ppq_paste: Option<crate::dialogs::ppq_paste::PendingPpqPaste>,
    /// 损坏的 MIRINAE 区域段恢复提示（绑定文档身份）。
    pub mirinae_recovery: Option<crate::dialogs::mirinae_recovery::MirinaeRecoveryNotice>,
}

impl DialogState {
    /// 所属窗口关闭/收回：普通编辑弹窗安全取消（不写工程/不写历史）。
    pub(crate) fn cancel_owned_by(&mut self, owner: egui::ViewportId) {
        if self.new_track.open && self.new_track.owner() == owner {
            self.new_track.open = false;
        }
        if self.insert_bpm.open && self.insert_bpm.owner() == owner {
            self.insert_bpm.open = false;
        }
        if self.insert_timesig.open && self.insert_timesig.owner() == owner {
            self.insert_timesig.open = false;
        }
        if self.insert_pc.open && self.insert_pc.owner() == owner {
            self.insert_pc.open = false;
        }
        if self.edit_pc.open && self.edit_pc.owner() == owner {
            self.edit_pc.open = false;
        }
        if self.sysex_editor.open && self.sysex_editor.owner() == owner {
            self.sysex_editor.open = false;
        }
        if self.humanize.open && self.humanize.owner() == owner {
            self.humanize.close();
        }
        if self.overlap_remover.open && self.overlap_remover.owner() == owner {
            self.overlap_remover.close();
        }
        if self.automation_picker.open && self.automation_picker.owner() == owner {
            self.automation_picker.open = false;
        }
        if self.scale.open && self.scale.owner() == owner {
            self.scale.close();
        }
        if self.project_settings.open && self.project_settings.owner() == owner {
            self.project_settings.cancel();
        }
    }

    /// 绑定指定文档的编辑弹窗全部取消。
    pub(crate) fn cancel_for_doc(&mut self, doc_id: u64) {
        if self.new_track.open && self.new_track.doc_id() == doc_id {
            self.new_track.open = false;
        }
        if self.insert_bpm.open && self.insert_bpm.doc_id() == doc_id {
            self.insert_bpm.open = false;
        }
        if self.insert_timesig.open && self.insert_timesig.doc_id() == doc_id {
            self.insert_timesig.open = false;
        }
        if self.insert_pc.open && self.insert_pc.doc_id() == doc_id {
            self.insert_pc.open = false;
        }
        if self.edit_pc.open && self.edit_pc.doc_id() == doc_id {
            self.edit_pc.open = false;
        }
        if self.sysex_editor.open && self.sysex_editor.doc_id() == doc_id {
            self.sysex_editor.open = false;
        }
        if self.humanize.open && self.humanize.doc_id() == doc_id {
            self.humanize.close();
        }
        if self.overlap_remover.open && self.overlap_remover.doc_id() == doc_id {
            self.overlap_remover.close();
        }
        if self.automation_picker.open && self.automation_picker.doc_id() == doc_id {
            self.automation_picker.open = false;
        }
        if self.scale.open && self.scale.doc_id() == doc_id {
            self.scale.close();
        }
        if self.project_settings.open && self.project_settings.doc_id() == doc_id {
            self.project_settings.cancel();
        }
        if self
            .mirinae_recovery
            .as_ref()
            .is_some_and(|notice| notice.doc_id == doc_id)
        {
            self.mirinae_recovery = None;
        }
    }

    /// 活动文档切换：旧文档上的编辑弹窗自动取消，禁止写入新文档。
    pub(crate) fn cancel_doc_bound(&mut self) {
        self.new_track.open = false;
        self.insert_bpm.open = false;
        self.insert_timesig.open = false;
        self.insert_pc.open = false;
        self.edit_pc.open = false;
        self.sysex_editor.open = false;
        self.humanize.close();
        self.overlap_remover.close();
        self.automation_picker.open = false;
        if self.scale.open {
            self.scale.close();
        }
        self.project_settings.cancel();
    }
}
