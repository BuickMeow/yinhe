//! PR 渐进绘制的帧预算控制器。
//!
//! 关键原则：UI 帧间隔包含等待垂直同步、用户空闲、CPU 其他面板工作，
//! 不能当作 GPU 处理本批 chunk 的耗时来反推吞吐。本控制器只使用：
//! - 批次在下一次 UI 帧检查时是否仍**未完成**（明确的 GPU 跟不上证据）；
//! - 批次在帧预算内完成时的小步增长；
//! - 帧间隔超过 60Hz 预算且非空闲时只冻结增长，不把未知耗时当成 GPU 耗时。
//!
//! 连续 16.8ms 帧间隔（略低于 60Hz）或 500ms 用户空闲都不会把预算压崩；
//! 只有批次跨越 UI 帧仍未完成时才按实际提交量收缩。

/// 60 Hz 帧预算（纳秒）。
pub(super) const FRAME_BUDGET_NS: u64 = 16_667_000;
/// 预留给 egui 合成与呈现的安全时间（纳秒）。
const PRESENT_RESERVE_NS: u64 = 4_000_000;
/// 首次保守的候选 chunk 数（1 chunk = 256 个候选音符）。
const INITIAL_CHUNK_BUDGET: f64 = 256.0;
/// 预算上下限，避免极端样本把提交量压到 0 或无限增长。
const MIN_CHUNK_BUDGET: f64 = 1.0;
const MAX_CHUNK_BUDGET: f64 = 1_000_000.0;

/// 渐进批次预算状态（纯逻辑，便于模拟长序列回归）。
#[derive(Clone, Debug)]
pub(super) struct BudgetController {
    chunk_budget: f64,
}

impl Default for BudgetController {
    fn default() -> Self {
        Self {
            chunk_budget: INITIAL_CHUNK_BUDGET,
        }
    }
}

impl BudgetController {
    pub(super) fn budget_chunks(&self) -> u64 {
        self.chunk_budget
            .round()
            .clamp(MIN_CHUNK_BUDGET, MAX_CHUNK_BUDGET) as u64
    }

    pub(super) fn chunk_budget(&self) -> f64 {
        self.chunk_budget
    }

    #[cfg(test)]
    pub(super) fn set_chunk_budget(&mut self, chunks: u64) {
        self.chunk_budget = chunks.max(1) as f64;
    }

    /// 同一笔提交在下一帧检查时仍未完成：`waited_frames == 0` 表示首次发现，
    /// 按本批实际提交量减半；同一提交后续等待帧不重复惩罚。
    pub(super) fn on_batch_still_busy(&mut self, chunks: u64, waited_frames: u32) {
        if waited_frames != 0 {
            return;
        }
        let submitted = chunks.max(1) as f64;
        let next = submitted * 0.5;
        self.chunk_budget = next.clamp(MIN_CHUNK_BUDGET, MAX_CHUNK_BUDGET);
    }

    /// 批次在下一帧检查前已经完成。
    ///
    /// `waited_frames > 0` 说明等待期间已经收缩过，保持新预算不再放大。
    /// `frame_gap` 超过 60Hz 预算时无法区分 GPU 还是 UI/空闲等待，只冻结增长。
    pub(super) fn on_batch_completed(
        &mut self,
        chunks: u64,
        frame_gap_ns: u64,
        waited_frames: u32,
    ) {
        if waited_frames > 0 {
            return;
        }
        if frame_gap_ns <= FRAME_BUDGET_NS {
            // 只有实际提交量覆盖了当前预算时才放大；本次提交偏少（任务收尾）
            // 不能代表更大的下一批也能装进帧预算。
            let submitted = chunks.max(1) as f64;
            let grown = self.chunk_budget.max(submitted * 1.25);
            self.chunk_budget = grown.clamp(MIN_CHUNK_BUDGET, MAX_CHUNK_BUDGET);
        }
    }

    /// 使用 GPU Timestamp Query 测得的真实 GPU 耗时更新预算。
    ///
    /// 不再受 UI 等待、空闲或 vsync 影响；超预算时按本批 chunks 反推吞吐。
    pub(super) fn on_gpu_batch_time(&mut self, chunks: u64, gpu_ms: f64) {
        if !gpu_ms.is_finite() || gpu_ms <= 0.0 {
            return;
        }
        let target_ms = Self::target_batch_ns() as f64 / 1_000_000.0;
        let submitted = chunks.max(1) as f64;
        if gpu_ms <= target_ms {
            // 按实测吞吐直接放大到本帧时间片可容纳的 chunk 数；旧实现每批
            // 只放大 1.25 倍，足够轻的完整绘制也可能被预算误判拆成多帧。
            let affordable = submitted * (target_ms / gpu_ms);
            self.chunk_budget = self
                .chunk_budget
                .max(affordable)
                .clamp(MIN_CHUNK_BUDGET, MAX_CHUNK_BUDGET);
        } else {
            let fit = submitted * (target_ms / gpu_ms);
            self.chunk_budget = fit
                .min(self.chunk_budget)
                .clamp(MIN_CHUNK_BUDGET, MAX_CHUNK_BUDGET);
        }
    }

    /// 诊断用：当前预算相对 60Hz 目标预留后的理论每帧处理量说明。
    pub(super) fn target_batch_ns() -> u64 {
        FRAME_BUDGET_NS - PRESENT_RESERVE_NS
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_frames(
        controller: &mut BudgetController,
        gaps_ns: impl Iterator<Item = u64>,
        frames: usize,
    ) {
        let mut gaps = gaps_ns;
        for _ in 0..frames {
            let chunks = controller.budget_chunks();
            let gap = gaps.next().unwrap_or(FRAME_BUDGET_NS);
            // 模拟 GPU 实际 1ms 完成：下一 UI 帧检查时已经 done。
            controller.on_batch_completed(chunks, gap, 0);
        }
    }

    #[test]
    fn continuous_16_8ms_frame_gap_does_not_collapse_budget() {
        let mut c = BudgetController::default();
        let start = c.budget_chunks();
        run_frames(&mut c, std::iter::repeat_n(16_800_000, 120), 120);
        assert_eq!(
            c.budget_chunks(),
            start,
            "16.8ms 帧间隔不能把预算从 256 压到个位数"
        );
    }

    #[test]
    fn alternating_16_5_and_16_8ms_keeps_throughput() {
        let mut c = BudgetController::default();
        let start = c.budget_chunks();
        let gaps = (0..120).map(|i| if i % 2 == 0 { 16_500_000 } else { 16_800_000 });
        run_frames(&mut c, gaps, 120);
        assert!(
            c.budget_chunks() >= start,
            "平均超过 60 FPS 的交替帧间隔不应让吞吐趋零: {}",
            c.budget_chunks()
        );
    }

    #[test]
    fn long_idle_gap_after_completion_does_not_poison_budget() {
        let mut c = BudgetController::default();
        let start = c.budget_chunks();
        // 用户空闲 500ms 后回来：批次早已完成，帧间隔不能当 GPU 耗时。
        c.on_batch_completed(256, 500_000_000, 0);
        assert_eq!(c.budget_chunks(), start);
    }

    #[test]
    fn same_submission_only_penalized_once_and_next_batch_uses_submitted_work() {
        let mut c = BudgetController::default();
        // 第一笔提交连续等待 3 个 UI 帧：只在首次未完成时减半一次。
        c.on_batch_still_busy(256, 0);
        assert_eq!(c.budget_chunks(), 128);
        c.on_batch_still_busy(256, 1);
        c.on_batch_still_busy(256, 2);
        assert_eq!(c.budget_chunks(), 128, "同一提交不得反复减半");
        c.on_batch_completed(128, FRAME_BUDGET_NS, 3);
        assert_eq!(c.budget_chunks(), 128, "等待过的批次完成后不应立刻放大");

        // 下一笔提交再次未完成：才属于新的负反馈。
        c.on_batch_still_busy(128, 0);
        assert_eq!(c.budget_chunks(), 64);
        c.on_batch_completed(64, FRAME_BUDGET_NS, 1);

        // 预算内完成时按实际提交量增长；任务收尾的小批不会凭空放大预算。
        c.on_batch_completed(64, FRAME_BUDGET_NS, 0);
        assert_eq!(c.budget_chunks(), 80);
        c.on_batch_completed(8, FRAME_BUDGET_NS, 0);
        assert_eq!(c.budget_chunks(), 80, "小批完成不放大预算");
    }

    #[test]
    fn within_budget_growth_stays_bounded() {
        let mut c = BudgetController::default();
        for _ in 0..200 {
            c.on_batch_completed(256, FRAME_BUDGET_NS, 0);
        }
        assert!(c.chunk_budget() <= MAX_CHUNK_BUDGET);
    }

    #[test]
    fn target_batch_uses_present_reserve() {
        assert_eq!(
            BudgetController::target_batch_ns(),
            FRAME_BUDGET_NS - PRESENT_RESERVE_NS
        );
    }

    #[test]
    fn gpu_timestamp_feedback_is_independent_of_ui_gap() {
        let mut c = BudgetController::default();
        let target_ms = BudgetController::target_batch_ns() as f64 / 1_000_000.0;
        // 真实 GPU 只花 2ms：即使 UI 帧间隔很长也不该收缩，预算应增长。
        c.on_gpu_batch_time(256, 2.0);
        assert!(c.budget_chunks() > 256);
        // 真实 GPU 超预算：按实测每 chunk 耗时反推可承受量（320 chunks 用 2×
        // 时间片 → 本帧只能承担 160 chunks）。
        c.on_gpu_batch_time(320, target_ms * 2.0);
        assert!((c.chunk_budget() - 160.0).abs() < 1.0);
        // 非法/零耗时忽略，不破坏预算。
        let hold = c.chunk_budget();
        c.on_gpu_batch_time(100, 0.0);
        c.on_gpu_batch_time(100, f64::NAN);
        assert_eq!(c.chunk_budget(), hold);
    }
}
