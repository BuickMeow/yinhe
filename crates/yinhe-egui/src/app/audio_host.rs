//! 音频引擎、素材库、录音与 MIDI 输入状态。
//!
//! 从 `App` 归拢而来。设置结构 `AudioSettings` 暂不并入：它是全局配置上帝体，
//! 被自动保存/导入/任务侧反向依赖，需要先拆出配置子结构（后续步骤）。
//!
//! 这些字段共同描述「声音从哪来、录到哪去」：引擎句柄、解码素材、音频录音、
//! 插件参数录制、MIDI 输入流与直通按键、MIDI 录音与步进输入。

/// PR 手势试听会话分配：每次连续手势持有独立会话号。
///
/// 会话号仅用于临时试听隔离，不复用、不落盘，与工程音符 ID 无关。
#[derive(Default)]
pub(crate) struct PreviewSessions {
    next: u64,
    pr: Option<u64>,
}

impl PreviewSessions {
    fn allocate(&mut self) -> u64 {
        self.next = self.next.wrapping_add(1);
        if self.next == 0 {
            self.next = 1;
        }
        self.next
    }

    /// 取当前 PR 手势会话；没有则开始新会话。
    pub(crate) fn pr_session(&mut self) -> u64 {
        if let Some(session) = self.pr {
            session
        } else {
            let session = self.allocate();
            self.pr = Some(session);
            session
        }
    }

    /// 结束当前 PR 手势会话，返回被结束的会话号。
    pub(crate) fn end_pr(&mut self) -> Option<u64> {
        self.pr.take()
    }

    /// 引擎重建/切文档：清空全部会话归属（新引擎从零开始）。
    pub(crate) fn reset(&mut self) {
        self.next = 0;
        self.pr = None;
    }
}

pub(crate) struct AudioHost {
    pub state: crate::app::audio_state::AudioState,
    /// 音频素材库（后台解码 + 峰值；引擎重建后重推素材）。
    pub library: crate::audio_library::AudioLibrary,
    /// 进行中的音频录音（None = 未录音）。
    pub recorder: Option<crate::app::audio_recording::AudioRecording>,
    /// 进行中的插件参数 GUI 录制拖动（一次拖动 = 一条 undo）。
    pub plugin_param_drag: Option<crate::app::plugin_automation::PluginParamDrag>,

    /// 当前打开的 MIDI 输入流（设置里选中设备时存活）。
    pub midi_input: Option<yinhe_midi_io::MidiInputStream>,
    /// 当前连接的设备名（检测设备切换/重连）。
    pub midi_connected_device: Option<String>,
    /// 已按住的音高 → 按住计数（跨通道同键取并集，供电和声显示/断开清理）。
    pub midi_thru_keys: std::collections::HashMap<u8, u8>,
    /// 已发给音频引擎的实时直通目标 `(track, channel)`；引擎重建/设备切换时清空。
    pub midi_live_target_sent: Option<(u16, u8)>,
    /// PR 手势试听会话状态。
    pub previews: PreviewSessions,
    /// 播放和弦指示器，切换文档或主轨时丢弃旧读数。
    pub chord_readout: yinhe_editor_core::chord::ChordReadout,
    pub chord_source: Option<(u64, Option<u16>)>,
    /// MIDI 录音状态（None = 未录音）。
    pub midi_recording: Option<crate::app::midi_input::RecordingState>,
    /// 步进输入：每按一键在光标处写入一个默认长度音符并前进一步。
    pub step_input: bool,
    /// 音源预设目录后台枚举状态（按音源配置签名刷新，不持久化）。
    pub preset_catalogs: crate::soundfont_presets::PresetCatalogManager,
}

impl Default for AudioHost {
    fn default() -> Self {
        Self {
            state: crate::app::audio_state::AudioState::new(),
            library: crate::audio_library::AudioLibrary::new(),
            recorder: None,
            plugin_param_drag: None,
            midi_input: None,
            midi_connected_device: None,
            midi_thru_keys: std::collections::HashMap::new(),
            midi_live_target_sent: None,
            previews: PreviewSessions::default(),
            chord_readout: Default::default(),
            chord_source: None,
            midi_recording: None,
            step_input: false,
            preset_catalogs: Default::default(),
        }
    }
}

#[cfg(test)]
mod preview_session_tests {
    use super::PreviewSessions;

    #[test]
    fn pr_sessions_are_stable_within_gesture_and_reset_on_new_one() {
        let mut s = PreviewSessions::default();
        let pr = s.pr_session();
        assert_eq!(s.pr_session(), pr, "同一 PR 手势复用会话号");
        assert_eq!(s.end_pr(), Some(pr));
        assert_eq!(s.end_pr(), None, "重复结束不得误伤");
        let next_pr = s.pr_session();
        assert_ne!(next_pr, pr, "新 PR 手势必须分配新会话号");
        s.reset();
        assert_eq!(s.end_pr(), None);
        let after = s.pr_session();
        assert_ne!(after, 0);
    }
}
