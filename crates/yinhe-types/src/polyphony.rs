//! 复音配置：把持久化里的 `0 = 默认/无限制` 编码统一解析一次。
//!
//! 持久化字段保持原语义：
//! - `key_voice_limit == 0` → 每键无限制（`per_key = None`）；
//! - `max_voices == 0` → 使用各平台默认全局上限（桌面 14336，移动端 512）。
//!
//! 业务侧只传 [`PolyphonyConfig`]，在进入音频引擎前解析为无歧义的
//! [`PolyphonyLimits`]，避免启动、设置、试听、导出各自重复换算。

use core::num::NonZeroUsize;

/// 默认全局 voice 上限（桌面“默认/自动”档）。基于桌面 CPU 合成器基准，
/// 实时播放另有 `AdaptiveVoiceBudget` 在该上限以下动态收缩。
pub const DEFAULT_MAX_VOICES: usize = 14336;

/// 默认每键（每 channel + key）活跃 voice 上限（含 release 层）。
pub const DEFAULT_KEY_VOICE_LIMIT: usize = 4;

/// 持久化编码的全局复音上限；`Default` 由调用方按平台解析。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlobalVoiceLimit {
    Default,
    Fixed(NonZeroUsize),
}

impl GlobalVoiceLimit {
    pub const fn from_raw(raw: u32) -> Self {
        match NonZeroUsize::new(raw as usize) {
            Some(limit) => Self::Fixed(limit),
            None => Self::Default,
        }
    }

    pub const fn resolve(self, default_max: usize) -> usize {
        match self {
            Self::Default => default_max,
            Self::Fixed(limit) => limit.get(),
        }
    }
}

/// 用户复音配置（未解析默认上限）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PolyphonyConfig {
    pub per_key: Option<NonZeroUsize>,
    pub global: GlobalVoiceLimit,
}

impl Default for PolyphonyConfig {
    fn default() -> Self {
        Self {
            per_key: NonZeroUsize::new(DEFAULT_KEY_VOICE_LIMIT),
            global: GlobalVoiceLimit::Default,
        }
    }
}

impl PolyphonyConfig {
    pub const fn from_raw(key_voice_limit: u32, max_voices: u32) -> Self {
        Self {
            per_key: match NonZeroUsize::new(key_voice_limit as usize) {
                Some(limit) => Some(limit),
                None => None,
            },
            global: GlobalVoiceLimit::from_raw(max_voices),
        }
    }

    pub const fn per_key_limit(self) -> Option<usize> {
        match self.per_key {
            Some(limit) => Some(limit.get()),
            None => None,
        }
    }

    /// 解析为实际生效的全局上限。
    pub const fn resolve_global(self, default_max: usize) -> usize {
        self.global.resolve(default_max)
    }

    /// 解析为引擎/预览使用的无歧义上限。
    pub const fn resolve(self, default_max: usize) -> PolyphonyLimits {
        let global = match NonZeroUsize::new(self.resolve_global(default_max)) {
            Some(limit) => limit,
            None => NonZeroUsize::MIN,
        };
        PolyphonyLimits {
            per_key: self.per_key,
            global,
        }
    }
}

/// 已解析、无歧义的复音上限；引擎与预览只消费这个类型。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PolyphonyLimits {
    pub per_key: Option<NonZeroUsize>,
    pub global: NonZeroUsize,
}

impl PolyphonyLimits {
    pub const fn new(per_key: Option<usize>, global: usize) -> Self {
        Self {
            per_key: match NonZeroUsize::new(match per_key {
                Some(limit) => limit,
                None => 0,
            }) {
                Some(limit) => Some(limit),
                None => None,
            },
            global: match NonZeroUsize::new(global) {
                Some(limit) => limit,
                None => NonZeroUsize::MIN,
            },
        }
    }

    pub const fn per_key_limit(self) -> Option<usize> {
        match self.per_key {
            Some(limit) => Some(limit.get()),
            None => None,
        }
    }

    pub const fn global_limit(self) -> usize {
        self.global.get()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_zero_keeps_persisted_meanings() {
        // max_voices = 0 使用默认上限；key_voice_limit = 0 为无限制。
        let config = PolyphonyConfig::from_raw(0, 0);
        assert_eq!(config.per_key_limit(), None);
        let limits = config.resolve(512);
        assert_eq!(limits.per_key_limit(), None);
        assert_eq!(limits.global_limit(), 512);
        assert_eq!(
            PolyphonyConfig::from_raw(4, 0).resolve_global(DEFAULT_MAX_VOICES),
            DEFAULT_MAX_VOICES
        );
        assert_eq!(
            PolyphonyConfig::from_raw(4, 4096).resolve(DEFAULT_MAX_VOICES),
            PolyphonyLimits::new(Some(4), 4096)
        );
    }

    #[test]
    fn zero_global_resolves_to_nonzero_minimum() {
        let limits = PolyphonyLimits::new(None, 0);
        assert_eq!(limits.per_key_limit(), None);
        assert_eq!(limits.global_limit(), 1);
    }
}
