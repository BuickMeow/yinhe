//! 合成器声部统计快照。
//!
//! 所有计数都在渲染/淘汰热路径上顺手累计，读取端只拿一份 Copy 快照，
//! 不再为了诊断重新扫描 `voices`。

/// 当前块末的声部与限声统计。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VoiceStats {
    /// 仍参与发声、未被限声淘汰的声部数。
    pub active: usize,
    /// 已被限声淘汰但仍处于淡出尾音的声部数（仍占用渲染成本）。
    pub fading: usize,
    /// 历史峰值活跃声部数。
    pub peak_active: usize,
    /// 每键复音上限触发的淘汰声部数。
    pub evicted_per_key: u64,
    /// 全局复音上限（含实时预算收缩）触发的淘汰声部数。
    pub evicted_global: u64,
    /// 过载起音筛选提前丢掉的起音音符数（单位是音符，不是声部）。
    pub rejected_onsets: u64,
}

impl VoiceStats {
    /// 仍存活（活跃 + 淡出）的声部总数。
    pub const fn alive(&self) -> usize {
        self.active + self.fading
    }

    /// 真实限声淘汰声部总数。
    pub const fn evicted_total(&self) -> u64 {
        self.evicted_per_key + self.evicted_global
    }
}
