//! 实时播放的复音预算反馈控制。
//!
//! 复音上限由用户设置（`SetPolyphony`）；本控制器只在这个上限**以下**临时
//! 收缩预算，给实时渲染留出 CPU 余量。输入是每个实时块的实际渲染耗时、
//! 块时长和 ring 缓冲余量：耗时相对块时长越高、缓冲越薄，收缩越快；负载
//! 持续回落后再平滑恢复。离线导出/冻结不调用本控制器（预算固定为用户值），
//! 试听预览使用独立合成器，也不受影响。
//!
//! 收缩时只把预算降到当前活跃 voice 数以下，避免稀疏段落里"没声可限却把
//! 上限压低"。新起音按 onsets 模块筛选，存量声部由 CpuSynth 按组淘汰。

use std::time::Duration;

/// 自适应预算的下限（用户上限更低时以用户值为准）。
const MIN_VOICES: usize = 64;
/// 满缓冲时也为混音和系统调度保留两成时间，空缓冲时额外留出追赶时间。
const TARGET_LOAD: f64 = 0.8;

#[derive(Clone, Copy, Debug)]
pub(crate) struct AdaptiveVoiceBudget {
    user_max: usize,
    budget: usize,
}

impl AdaptiveVoiceBudget {
    /// 当前生效的实时复音预算（≤ 用户配置的全局上限）。
    pub(crate) fn effective(&self) -> usize {
        self.budget
    }

    pub(crate) fn onset_limit(&self) -> Option<usize> {
        (self.budget < self.user_max).then_some(self.budget)
    }

    pub(crate) fn new(user_max: usize) -> Self {
        Self {
            user_max,
            budget: user_max,
        }
    }

    pub(crate) fn reset(&mut self, user_max: usize) {
        *self = Self::new(user_max);
    }

    /// 直接按本块实测成本推算下块可承受的声部数。跳转和回绕保留上次
    /// 预算，不跳过首批块，避免短循环永远无法反馈。淡出尾音也占用 CPU，
    /// 但不能把它们当成可再次淘汰的余量。
    pub(crate) fn update(
        &mut self,
        block_elapsed: Duration,
        block_duration: Duration,
        buffer_headroom: f32,
        active_voices: usize,
    ) -> usize {
        let seconds = block_duration.as_secs_f64();
        if seconds == 0.0 {
            return self.budget;
        }
        let headroom = f64::from(buffer_headroom.clamp(0., 1.));
        let load = block_elapsed.as_secs_f64() / seconds;
        let target = TARGET_LOAD * (1. + headroom) * 0.5;
        let floor = MIN_VOICES.min(self.user_max);
        if load > target {
            let usable = self.budget.min(active_voices);
            if usable > floor {
                self.budget = ((usable as f64 * target / load) as usize).max(floor);
            }
        } else {
            // 按真实秒数和剩余算力恢复，缓冲为空时优先补音频。
            let spare = headroom * (1. - load / target);
            let step = ((self.user_max - self.budget) as f64 * seconds * spare).ceil() as usize;
            self.budget = self.budget.saturating_add(step).min(self.user_max);
        }
        self.budget
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BLOCK: Duration = Duration::from_millis(10);

    fn update(
        ctl: &mut AdaptiveVoiceBudget,
        elapsed_ms: f64,
        headroom: f32,
        active: usize,
    ) -> usize {
        ctl.update(
            Duration::from_secs_f64(elapsed_ms / 1000.0),
            BLOCK,
            headroom,
            active,
        )
    }

    #[test]
    fn overload_reduces_but_never_above_user_max() {
        let mut ctl = AdaptiveVoiceBudget::new(1024);
        // 连续重载：预算必须下降且不超过用户上限。
        let mut budget = 1024;
        for _ in 0..8 {
            let next = update(&mut ctl, 25.0, 0.9, budget);
            assert!(next <= budget, "预算只能收缩或保持：{next} > {budget}");
            assert!(next <= 1024, "不能超过用户上限");
            assert!(next >= MIN_VOICES, "不能低于自适应下限");
            budget = next;
        }
        assert!(budget < 1024, "持续重载后预算必须下降");
    }

    #[test]
    fn sparse_voices_are_not_limited() {
        let mut ctl = AdaptiveVoiceBudget::new(1024);
        // 只有 8 个 voice：降预算不会减少任何渲染成本，保持用户上限。
        for _ in 0..32 {
            assert_eq!(update(&mut ctl, 50.0, 0.1, 8), 1024);
        }
    }

    #[test]
    fn low_buffer_headroom_adds_pressure() {
        let mut ctl = AdaptiveVoiceBudget::new(1024);
        // 块耗时占 72%，ring 几乎见底，需留出追赶时间。
        let mut budget = 1024;
        for _ in 0..4 {
            budget = update(&mut ctl, 7.2, 0.05, budget);
        }
        assert!(budget < 1024, "缓冲不足时即使块耗时未超也要降压");
    }

    #[test]
    fn moderate_load_keeps_budget() {
        let mut ctl = AdaptiveVoiceBudget::new(1024);
        for _ in 0..64 {
            assert_eq!(update(&mut ctl, 6.0, 0.9, 1024), 1024);
        }
    }

    #[test]
    fn first_overloaded_block_reacts_even_with_fading_tails() {
        let mut ctl = AdaptiveVoiceBudget::new(14336);
        let first = update(&mut ctl, 40., 0., 4000);
        assert_eq!(first, 400);
        assert_eq!(update(&mut ctl, 40., 0., 3000), MIN_VOICES);
        ctl.reset(14336);
        assert_eq!(ctl.onset_limit(), None);
    }

    #[test]
    fn recovery_is_smooth_and_capped_at_user_max() {
        let mut ctl = AdaptiveVoiceBudget::new(1024);
        let mut budget = 1024;
        for _ in 0..16 {
            budget = update(&mut ctl, 30.0, 0.8, budget);
        }
        assert!(budget < 1024);

        let mut prev = budget;
        let mut grew = false;
        for _ in 0..1000 {
            let next = update(&mut ctl, 1.0, 0.95, prev);
            assert!(next >= prev, "恢复阶段预算不能下降");
            assert!(next <= 1024, "恢复不能超过用户上限");
            assert!(next - prev <= 1024 / 8, "单块恢复步长必须平滑");
            if next > prev {
                grew = true;
            }
            prev = next;
            if next == 1024 {
                break;
            }
        }
        assert!(grew, "持续低负载后必须恢复");
        assert_eq!(prev, 1024, "最终回到用户上限");
    }

    #[test]
    fn stable_target_does_not_oscillate() {
        let mut ctl = AdaptiveVoiceBudget::new(512);
        for _ in 0..100 {
            assert_eq!(update(&mut ctl, 8., 1., 512), 512);
        }
    }

    #[test]
    fn user_max_below_floor_is_respected() {
        let mut ctl = AdaptiveVoiceBudget::new(32);
        for _ in 0..32 {
            assert_eq!(update(&mut ctl, 50.0, 0.0, 32), 32);
        }
    }
}
