//! 实时播放的复音预算反馈控制。
//!
//! 复音上限由用户设置（`SetMaxVoices`）；本控制器只在这个上限**以下**临时
//! 收缩预算，给实时渲染留出 CPU 余量。输入是每个实时块的实际渲染耗时、
//! 块时长和 ring 缓冲余量：耗时相对块时长越高、缓冲越薄，收缩越快；负载
//! 持续回落后再平滑恢复。离线导出/冻结不调用本控制器（预算固定为用户值），
//! 试听预览使用独立合成器，也不受影响。
//!
//! 收缩时只把预算降到当前活跃 voice 数以下，避免稀疏段落里"没声可限却把
//! 上限压低"；真正淘汰哪些 voice 仍由 CpuSynth 的优先级规则决定（先释音、
//! 再弱音、关键音/持续音最后），本模块不改变该语义。

use std::time::Duration;

/// 自适应预算的下限（用户上限更低时以用户值为准）。
const MIN_VOICES: usize = 64;
/// 实时块的目标占用：留出约 35% 的调度余量。
const SAFE_LOAD: f32 = 0.65;
/// 缓冲余量对负载压力的权重：ring 越薄，等价负载越高。
const BUFFER_WEIGHT: f32 = 0.35;
/// 压力超过该值才考虑收缩（与恢复阈值之间留滞回）。
const ATTACK_PRESSURE: f32 = 0.95;
/// 压力低于该值并持续一段时间才恢复。
const RECOVER_PRESSURE: f32 = 0.55;
/// 收缩前需要连续确认的块数（约 20ms），避免单块调度抖动误杀。
const ATTACK_CONFIRM_BLOCKS: u32 = 2;
/// seek / 循环回绕后的静默观察块数（约 85ms）：冷启动块不计入反馈。
const SETTLE_BLOCKS: u32 = 8;
/// 恢复前需要连续低负载的块数（约 0.25s）。
const RECOVER_CONFIRM_BLOCKS: u32 = 24;
/// 恢复速率：每块补 `(用户上限 - 当前预算) / 48`，指数式平滑回升。
const RECOVER_DIVISOR: f32 = 48.0;
/// 单块最多砍掉当前预算的一半，避免一次抖动把声音全部掐掉。
const ATTACK_MAX_RATIO: f32 = 0.5;

/// 实时复音预算控制器（渲染线程独占，无锁、无分配）。
#[derive(Clone, Copy, Debug)]
pub(crate) struct AdaptiveVoiceBudget {
    user_max: usize,
    budget: usize,
    settle_blocks: u32,
    overload_blocks: u32,
    recover_blocks: u32,
}

impl AdaptiveVoiceBudget {
    pub(crate) fn new(user_max: usize) -> Self {
        Self {
            user_max,
            budget: user_max,
            settle_blocks: 0,
            overload_blocks: 0,
            recover_blocks: 0,
        }
    }

    /// 用户改了上限：预算跟随回到新上限，清掉反馈状态。
    pub(crate) fn reset(&mut self, user_max: usize) {
        self.user_max = user_max;
        self.budget = user_max;
        self.settle_blocks = 0;
        self.overload_blocks = 0;
        self.recover_blocks = 0;
    }

    /// seek / stop / 循环回绕：保留当前预算，只跳过冷启动后的若干块。
    ///
    /// 不能把预算重置回用户上限，否则每次 seek 都会先冲高再被冷启动块砍
    /// 下来，表现为反复限声和音量/声部抖动。
    pub(crate) fn on_discontinuity(&mut self) {
        self.settle_blocks = SETTLE_BLOCKS;
        self.overload_blocks = 0;
        self.recover_blocks = 0;
    }

    /// 用上一块的实时数据更新预算，返回本块应下发给 CpuSynth 的上限。
    ///
    /// - `block_elapsed`：该块实际处理耗时（含混音/限幅）；
    /// - `block_duration`：该块对应的音频时长（帧数 / 采样率）；
    /// - `buffer_headroom`：渲染前 ring 中还剩多少预缓冲（0..1）；
    /// - `active_voices`：本块结束时的活跃 voice 数。
    pub(crate) fn update(
        &mut self,
        block_elapsed: Duration,
        block_duration: Duration,
        buffer_headroom: f32,
        active_voices: usize,
    ) -> usize {
        let block_seconds = block_duration.as_secs_f64();
        if block_seconds <= 0.0 {
            return self.budget;
        }
        if self.settle_blocks > 0 {
            self.settle_blocks -= 1;
            return self.budget;
        }

        let headroom = buffer_headroom.clamp(0.0, 1.0);
        let load = (block_elapsed.as_secs_f64() / block_seconds) as f32;
        // 负载压力：块耗时占比，叠加缓冲余量不足的惩罚。
        let pressure = load * (1.0 + BUFFER_WEIGHT * (1.0 - headroom));
        let floor = MIN_VOICES.min(self.user_max);

        if pressure > ATTACK_PRESSURE {
            self.overload_blocks = self.overload_blocks.saturating_add(1);
            self.recover_blocks = 0;
            if self.overload_blocks >= ATTACK_CONFIRM_BLOCKS {
                // 目标预算按当前活跃 voice 数和压力反推；低于声音实际占用才
                // 有意义（预算不绑定时降它不会减少任何 voice 的渲染成本）。
                let target = (active_voices as f32 * (SAFE_LOAD / pressure)).floor() as usize;
                let target = target.clamp(floor, self.budget);
                if target < active_voices && target < self.budget {
                    let max_step = ((self.budget as f32 * ATTACK_MAX_RATIO).ceil() as usize)
                        .max(1)
                        .min(self.budget);
                    self.budget = self.budget.saturating_sub(max_step).max(target);
                }
            }
        } else if pressure < RECOVER_PRESSURE {
            self.overload_blocks = 0;
            self.recover_blocks = self.recover_blocks.saturating_add(1);
            if self.recover_blocks >= RECOVER_CONFIRM_BLOCKS && self.budget < self.user_max {
                let deficit = self.user_max - self.budget;
                let step = ((deficit as f32 / RECOVER_DIVISOR).ceil() as usize).max(1);
                self.budget = (self.budget + step).min(self.user_max);
            }
        } else {
            // 滞回区：既不砍也不恢复，避免在阈值附近来回震荡。
            self.overload_blocks = 0;
            self.recover_blocks = 0;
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
        // 块耗时只有 0.7，但 ring 几乎见底 → 压力超过阈值，仍要收缩。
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
    fn seek_preserves_budget_and_ignores_cold_blocks() {
        let mut ctl = AdaptiveVoiceBudget::new(1024);
        let mut budget = 1024;
        for _ in 0..8 {
            budget = update(&mut ctl, 30.0, 0.8, budget);
        }
        assert!(budget < 1024);
        let reduced = budget;

        // seek：预算保持，冷启动的几块（甚至极慢）不参与反馈。
        ctl.on_discontinuity();
        for _ in 0..SETTLE_BLOCKS {
            assert_eq!(
                update(&mut ctl, 80.0, 0.0, reduced),
                reduced,
                "冷启动块不能改变预算"
            );
        }
        // 观察期结束后仍会正常收缩。
        let after = update(&mut ctl, 30.0, 0.8, reduced);
        assert!(after <= reduced);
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
    fn hysteresis_prevents_flapping() {
        let mut ctl = AdaptiveVoiceBudget::new(512);
        let mut budget = 512;
        // 压力在 0.55..0.95 的滞回区：既不砍也不恢复。
        for _ in 0..100 {
            let next = update(&mut ctl, 8.0, 0.9, budget);
            assert_eq!(next, 512);
            budget = next;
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
