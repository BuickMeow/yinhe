//! Yinhe Synth 独立软音源配置（应用级，跨工程持久化，不写入工程文件）。

use serde::{Deserialize, Serialize};

/// 默认虚拟 MIDI 端口名。
pub const DEFAULT_SOFT_SYNTH_PORT_NAME: &str = "Yinhe Synth";
/// 默认主音量（线性）。
pub const DEFAULT_SOFT_SYNTH_VOLUME: f32 = 0.5;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SoftSynthSettings {
    /// 启用 Yinhe Synth（默认关闭）。
    pub enabled: bool,
    /// CoreMIDI 虚拟目的端名称。
    pub port_name: String,
    /// 独立主音量（线性 0..=1）。
    pub master_volume: f32,
    /// 全局最大复音数（0 = 自动，使用平台默认上限）。
    pub max_voices: u32,
    /// 每键复音限制（0 = 无限制）。
    pub key_voice_limit: u32,
    /// 实时自适应复音预算开关。
    pub adaptive_budget: bool,
}

impl Default for SoftSynthSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            port_name: DEFAULT_SOFT_SYNTH_PORT_NAME.to_string(),
            master_volume: DEFAULT_SOFT_SYNTH_VOLUME,
            max_voices: 0,
            key_voice_limit: yinhe_types::DEFAULT_KEY_VOICE_LIMIT as u32,
            adaptive_budget: true,
        }
    }
}

impl SoftSynthSettings {
    /// 统一复音配置（复用工程相同解析语义）。
    pub fn polyphony_config(&self) -> yinhe_types::PolyphonyConfig {
        yinhe_types::PolyphonyConfig::from_raw(self.key_voice_limit, self.max_voices)
    }

    pub fn polyphony_limits(&self) -> yinhe_types::PolyphonyLimits {
        self.polyphony_config()
            .resolve(yinhe_types::DEFAULT_MAX_VOICES)
    }

    /// 去空白后的端口名；空字符串回退默认名，避免创建空名 CoreMIDI 端口。
    pub fn effective_port_name(&self) -> String {
        let trimmed = self.port_name.trim();
        if trimmed.is_empty() {
            DEFAULT_SOFT_SYNTH_PORT_NAME.to_string()
        } else {
            trimmed.to_string()
        }
    }

    /// 归一化主音量（0..=1）。
    pub fn effective_volume(&self) -> f32 {
        if self.master_volume.is_finite() {
            self.master_volume.clamp(0.0, 1.0)
        } else {
            DEFAULT_SOFT_SYNTH_VOLUME
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_settings_without_soft_synth_default_to_disabled() {
        let mut v = serde_json::to_value(crate::audio_settings::AudioSettings::default())
            .expect("serialize");
        v.as_object_mut().expect("object").remove("soft_synth");
        let s: crate::audio_settings::AudioSettings =
            serde_json::from_value(v).expect("old settings loads");
        assert!(!s.soft_synth.enabled, "默认关闭");
        assert_eq!(s.soft_synth.effective_port_name(), "Yinhe Synth");
        assert_eq!(s.soft_synth.master_volume, DEFAULT_SOFT_SYNTH_VOLUME);
        assert!(s.soft_synth.adaptive_budget);
    }

    #[test]
    fn empty_port_and_invalid_volume_are_normalized() {
        let mut s = SoftSynthSettings {
            port_name: "   ".into(),
            master_volume: f32::NAN,
            ..Default::default()
        };
        assert_eq!(s.effective_port_name(), DEFAULT_SOFT_SYNTH_PORT_NAME);
        assert_eq!(s.effective_volume(), DEFAULT_SOFT_SYNTH_VOLUME);
        s.port_name = " My Synth ".into();
        assert_eq!(s.effective_port_name(), "My Synth");
        s.master_volume = 3.0;
        assert_eq!(s.effective_volume(), 1.0);
    }

    #[test]
    fn soft_synth_settings_roundtrip() {
        let s = SoftSynthSettings {
            enabled: true,
            port_name: "My Synth".into(),
            master_volume: 0.42,
            max_voices: 4096,
            key_voice_limit: 8,
            adaptive_budget: false,
        };
        let json = serde_json::to_string(&s).expect("serialize");
        let back: SoftSynthSettings = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(back.enabled, s.enabled);
        assert_eq!(back.port_name, s.port_name);
        assert_eq!(back.master_volume, s.master_volume);
        assert_eq!(back.max_voices, s.max_voices);
        assert_eq!(back.key_voice_limit, s.key_voice_limit);
        assert_eq!(back.adaptive_budget, s.adaptive_budget);
    }

    #[test]
    fn old_independent_soundfont_path_is_ignored_and_never_overrides_global() {
        use crate::config::{GlobalSfConfig, SfEntry};
        let settings = crate::audio_settings::AudioSettings {
            global_sf_config: GlobalSfConfig {
                entries: vec![SfEntry {
                    path: "/global/a.sfz".into(),
                    name: "Global A".into(),
                    enabled: true,
                }],
            },
            ..Default::default()
        };
        let mut v = serde_json::to_value(&settings).expect("serialize");
        v["soft_synth"]["soundfont_path"] = serde_json::json!("/old/independent.sf2");
        let back: crate::audio_settings::AudioSettings =
            serde_json::from_value(v).expect("old settings loads");
        assert_eq!(
            back.global_sf_config.resolved_paths(),
            vec!["/global/a.sfz".to_string()],
            "旧独立音色库路径不得覆盖全局音色库"
        );
        assert!(back.soft_synth.enabled == settings.soft_synth.enabled);
    }

    #[test]
    fn polyphony_limits_match_project_semantics() {
        let s = SoftSynthSettings {
            key_voice_limit: 4,
            max_voices: 512,
            ..Default::default()
        };
        assert_eq!(
            s.polyphony_limits(),
            yinhe_types::PolyphonyLimits::new(Some(4), 512)
        );
        let unlimited = SoftSynthSettings {
            key_voice_limit: 0,
            max_voices: 0,
            ..Default::default()
        };
        assert_eq!(
            unlimited.polyphony_limits(),
            yinhe_types::PolyphonyLimits::new(None, yinhe_types::DEFAULT_MAX_VOICES)
        );
    }
}
