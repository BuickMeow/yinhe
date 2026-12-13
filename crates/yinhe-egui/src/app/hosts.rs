//! App 的领域宿主：文档栈与设置。
//!
//! `DocsHost` 持有 `Workspace`（多文档、选区、历史、保存版本），
//! `SettingsHost` 持有全局 `AudioSettings`。App 只保留这两个宿主字段，
//! 新增的文档/设置相关状态优先放进对应宿主，而不是继续堆到 App 上。

pub(crate) struct DocsHost {
    workspace: yinhe_editor_core::workspace::Workspace,
}

impl DocsHost {
    pub fn workspace(&self) -> &yinhe_editor_core::workspace::Workspace {
        &self.workspace
    }

    pub fn workspace_mut(&mut self) -> &mut yinhe_editor_core::workspace::Workspace {
        &mut self.workspace
    }

    pub fn new(workspace: yinhe_editor_core::workspace::Workspace) -> Self {
        Self { workspace }
    }
}

pub(crate) struct SettingsHost {
    audio: crate::audio_settings::AudioSettings,
}

impl SettingsHost {
    pub fn audio(&self) -> &crate::audio_settings::AudioSettings {
        &self.audio
    }

    pub fn audio_mut(&mut self) -> &mut crate::audio_settings::AudioSettings {
        &mut self.audio
    }

    pub fn new(audio: crate::audio_settings::AudioSettings) -> Self {
        Self { audio }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use yinhe_editor_core::workspace::Workspace;

    /// DocsHost 持有完整 workspace 生命周期：新建文档后仍可按 doc_id 找回。
    #[test]
    fn docs_host_owns_workspace_lifecycle() {
        let mut ws = Workspace::empty();
        ws.new_project();
        let doc_id = ws.documents[0].doc_id;
        let mut host = DocsHost::new(ws);
        assert_eq!(host.workspace().documents.len(), 1);
        assert_eq!(host.workspace().index_of_doc(doc_id), Some(0));
        // 写入也走访问器：字段私有后仍能新建文档。
        host.workspace_mut().new_project();
        assert_eq!(host.workspace().documents.len(), 2);
    }

    /// SettingsHost 原样持有全局设置（读写不经过 App 的其他字段）。
    #[test]
    fn settings_host_keeps_audio_settings() {
        let mut audio = crate::audio_settings::AudioSettings::default();
        audio.file_tasks.auto_save_interval_secs = 77;
        let mut host = SettingsHost::new(audio);
        assert_eq!(host.audio().file_tasks.auto_save_interval_secs, 77);
        host.audio_mut().file_tasks.auto_save_interval_secs = 88;
        assert_eq!(host.audio().file_tasks.auto_save_interval_secs, 88);
    }
}
