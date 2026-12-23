//! 音频引擎、素材库、录音与 MIDI 输入状态。
//!
//! 从 `App` 归拢而来。设置结构 `AudioSettings` 暂不并入：它是全局配置上帝体，
//! 被自动保存/导入/任务侧反向依赖，需要先拆出配置子结构（后续步骤）。
//!
//! 这些字段共同描述「声音从哪来、录到哪去」：引擎句柄、解码素材、音频录音、
//! 插件参数录制、MIDI 输入流与直通按键、MIDI 录音与步进输入。

/// 试听会话分配与归属：每次连续手势或 MIDI 按键持有独立会话号。
///
/// 会话号仅用于临时试听隔离，不复用、不落盘，与工程音符 ID 无关。
#[derive(Default)]
pub(crate) struct PreviewSessions {
    next: u64,
    pr: Option<u64>,
    midi: std::collections::HashMap<u8, u64>,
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

    /// MIDI 直通单键 NoteOn：该键独占一个会话（和弦互不影响）。
    pub(crate) fn begin_midi(&mut self, key: u8) -> u64 {
        let session = self.allocate();
        self.midi.insert(key, session);
        session
    }

    /// MIDI 直通单键 NoteOff：结束该键会话。
    pub(crate) fn end_midi(&mut self, key: u8) -> Option<u64> {
        self.midi.remove(&key)
    }

    /// 设备断开/切换：结束全部 MIDI 直通会话。
    pub(crate) fn end_all_midi(&mut self) -> Vec<u64> {
        self.midi.drain().map(|(_, session)| session).collect()
    }

    /// 引擎重建/切文档：清空全部会话归属（新引擎从零开始）。
    pub(crate) fn reset(&mut self) {
        self.next = 0;
        self.pr = None;
        self.midi.clear();
    }
}

pub(crate) struct AudioHost {
    pub state: crate::app::audio_state::AudioState,
    /// 音频素材库（后台解码 + 峰值；引擎重建后重推素材）。
    pub library: crate::app::audio_library::AudioLibrary,
    /// 进行中的音频录音（None = 未录音）。
    pub recorder: Option<crate::app::audio_recording::AudioRecording>,
    /// 进行中的插件参数 GUI 录制拖动（一次拖动 = 一条 undo）。
    pub plugin_param_drag: Option<crate::app::plugin_automation::PluginParamDrag>,

    /// 当前打开的 MIDI 输入流（设置里选中设备且直通开启时存活）。
    pub midi_input: Option<yinhe_midi_io::MidiInputStream>,
    /// 当前连接的设备名（检测设备切换/重连）。
    pub midi_connected_device: Option<String>,
    /// 直通模式按住的键 → 力度（NoteOff 后重发仍按住的键用）。
    pub midi_thru_keys: std::collections::HashMap<u8, u8>,
    /// PR / MIDI 试听会话状态。
    pub previews: PreviewSessions,
    /// 播放和弦指示器，切换文档或主轨时丢弃旧读数。
    pub chord_readout: yinhe_editor_core::chord::ChordReadout,
    pub chord_source: Option<(u64, Option<u16>)>,
    /// MIDI 录音状态（None = 未录音）。
    pub midi_recording: Option<crate::app::midi_input::RecordingState>,
    /// 步进输入：每按一键在光标处写入一个默认长度音符并前进一步。
    pub step_input: bool,
}

impl Default for AudioHost {
    fn default() -> Self {
        Self {
            state: crate::app::audio_state::AudioState::new(),
            library: crate::app::audio_library::AudioLibrary::new(),
            recorder: None,
            plugin_param_drag: None,
            midi_input: None,
            midi_connected_device: None,
            midi_thru_keys: std::collections::HashMap::new(),
            previews: PreviewSessions::default(),
            chord_readout: Default::default(),
            chord_source: None,
            midi_recording: None,
            step_input: false,
        }
    }
}

#[cfg(test)]
mod preview_session_tests {
    use super::PreviewSessions;

    #[test]
    fn pr_and_midi_sessions_are_isolated_and_unique() {
        let mut s = PreviewSessions::default();
        let pr = s.pr_session();
        assert_eq!(s.pr_session(), pr, "同一 PR 手势复用会话号");
        let midi_a = s.begin_midi(60);
        let midi_b = s.begin_midi(64);
        assert_ne!(pr, midi_a);
        assert_ne!(midi_a, midi_b);
        assert_eq!(s.end_pr(), Some(pr));
        assert_eq!(s.end_midi(60), Some(midi_a));
        assert_eq!(s.end_midi(60), None, "重复 NoteOff 不得误伤");
        assert_eq!(s.end_midi(64), Some(midi_b));
        let next_pr = s.pr_session();
        assert_ne!(next_pr, pr, "新 PR 手势必须分配新会话号");
    }

    #[test]
    fn end_all_midi_and_reset_clear_only_intended_sessions() {
        let mut s = PreviewSessions::default();
        let pr = s.pr_session();
        let a = s.begin_midi(60);
        let b = s.begin_midi(62);
        let ended = s.end_all_midi();
        assert_eq!(ended.len(), 2);
        assert!(ended.contains(&a) && ended.contains(&b));
        assert!(s.end_all_midi().is_empty());
        assert_eq!(s.end_pr(), Some(pr), "设备切换不得结束 PR 试听");
        s.reset();
        assert!(s.end_pr().is_none());
        assert!(s.end_midi(60).is_none());
        let after = s.pr_session();
        assert_ne!(after, 0);
    }
}
