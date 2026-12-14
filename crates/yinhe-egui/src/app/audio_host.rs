//! 音频引擎、素材库、录音与 MIDI 输入状态。
//!
//! 从 `App` 归拢而来。设置结构 `AudioSettings` 暂不并入：它是全局配置上帝体，
//! 被自动保存/导入/任务侧反向依赖，需要先拆出配置子结构（后续步骤）。
//!
//! 这些字段共同描述「声音从哪来、录到哪去」：引擎句柄、解码素材、音频录音、
//! 插件参数录制、MIDI 输入流与直通按键、MIDI 录音与步进输入。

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
            chord_readout: Default::default(),
            chord_source: None,
            midi_recording: None,
            step_input: false,
        }
    }
}
