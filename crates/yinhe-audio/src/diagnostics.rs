//! 音频线程 → UI 线程的复音诊断快照。
//!
//! 渲染线程每块把已有的 `VoiceStats` 与预算写入原子量；UI 读取只做几次
//! relaxed load，不接触音频线程内部结构，也不扫描声部。

use std::sync::atomic::{AtomicU64, Ordering};

use yinhe_synth::VoiceStats;

/// 对外公开的复音诊断快照（单位：声部 / 音符 / 配置值）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VoiceDiagnostics {
    /// 未被淘汰的活跃声部数。
    pub active: usize,
    /// 已被淘汰、仍在淡出的声部数。
    pub fading: usize,
    /// 历史峰值活跃声部数。
    pub peak_active: usize,
    /// 每键复音上限淘汰的声部数（累计）。
    pub evicted_per_key: u64,
    /// 全局复音上限 / 实时预算淘汰的声部数（累计）。
    pub evicted_global: u64,
    /// 过载起音筛选提前丢掉的起音音符数（累计）。
    pub rejected_onsets: u64,
    /// 用户配置的全局上限（解析后的值）。
    pub configured_max_voices: usize,
    /// 自适应预算当前生效值（≤ configured_max_voices）。
    pub effective_voice_budget: usize,
}

impl VoiceDiagnostics {
    /// 存活声部（活跃 + 淡出）。
    pub const fn alive(&self) -> usize {
        self.active + self.fading
    }

    /// 真实限声淘汰声部总数。
    pub const fn evicted_total(&self) -> u64 {
        self.evicted_per_key + self.evicted_global
    }

    /// 是否存在任意限声（淘汰声部或提前过滤起音）。
    pub const fn has_any_limiting(&self) -> bool {
        self.evicted_per_key > 0 || self.evicted_global > 0 || self.rejected_onsets > 0
    }
}

#[derive(Default)]
pub(crate) struct VoiceDiagnosticsShared {
    active: AtomicU64,
    fading: AtomicU64,
    peak_active: AtomicU64,
    evicted_per_key: AtomicU64,
    evicted_global: AtomicU64,
    rejected_onsets: AtomicU64,
    configured_max_voices: AtomicU64,
    effective_voice_budget: AtomicU64,
}

impl VoiceDiagnosticsShared {
    pub(crate) fn store(
        &self,
        stats: VoiceStats,
        configured_max_voices: usize,
        effective_voice_budget: usize,
    ) {
        self.active.store(stats.active as u64, Ordering::Relaxed);
        self.fading.store(stats.fading as u64, Ordering::Relaxed);
        self.peak_active
            .store(stats.peak_active as u64, Ordering::Relaxed);
        self.evicted_per_key
            .store(stats.evicted_per_key, Ordering::Relaxed);
        self.evicted_global
            .store(stats.evicted_global, Ordering::Relaxed);
        self.rejected_onsets
            .store(stats.rejected_onsets, Ordering::Relaxed);
        self.configured_max_voices
            .store(configured_max_voices as u64, Ordering::Relaxed);
        self.effective_voice_budget
            .store(effective_voice_budget as u64, Ordering::Relaxed);
    }

    pub(crate) fn load(&self) -> VoiceDiagnostics {
        VoiceDiagnostics {
            active: self.active.load(Ordering::Relaxed) as usize,
            fading: self.fading.load(Ordering::Relaxed) as usize,
            peak_active: self.peak_active.load(Ordering::Relaxed) as usize,
            evicted_per_key: self.evicted_per_key.load(Ordering::Relaxed),
            evicted_global: self.evicted_global.load(Ordering::Relaxed),
            rejected_onsets: self.rejected_onsets.load(Ordering::Relaxed),
            configured_max_voices: self.configured_max_voices.load(Ordering::Relaxed) as usize,
            effective_voice_budget: self.effective_voice_budget.load(Ordering::Relaxed) as usize,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_snapshot_roundtrips_and_separates_reasons() {
        let shared = VoiceDiagnosticsShared::default();
        shared.store(
            VoiceStats {
                active: 12,
                fading: 3,
                peak_active: 20,
                evicted_per_key: 5,
                evicted_global: 7,
                rejected_onsets: 11,
            },
            1024,
            512,
        );
        let d = shared.load();
        assert_eq!(d.alive(), 15);
        assert_eq!(d.evicted_total(), 12);
        assert_eq!(
            (d.evicted_per_key, d.evicted_global, d.rejected_onsets),
            (5, 7, 11)
        );
        assert_eq!(
            (d.configured_max_voices, d.effective_voice_budget),
            (1024, 512)
        );
        assert!(d.has_any_limiting());
        assert!(!VoiceDiagnostics::default().has_any_limiting());
    }
}
