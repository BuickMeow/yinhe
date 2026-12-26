//! PR 渐进绘制的单一时间片预算：只由 GPU Timestamp Query 的实测每 chunk
//! 耗时决定本帧可提交的工作量，不再叠加完整帧预测或 UI 帧间隔估计。
//!
//! - 尚无实测样本时给保守默认值，运行一帧后按真实 GPU 耗时自校准；
//! - `ms_per_chunk` 用 EWMA 平滑，单个抖动样本不会把预算打崩；
//! - 预算至少 1 chunk，避免极端样本把渲染冻结。

/// 60 Hz 整帧预算（纳秒）。
pub(super) const FRAME_BUDGET_NS: u64 = 16_667_000;
/// 预留给 egui 合成与呈现的安全时间（纳秒）。
pub(super) const PRESENT_RESERVE_NS: u64 = 4_000_000;
/// 本帧音符渲染目标时间片（毫秒）。
pub(super) const TARGET_BATCH_MS: f64 = (FRAME_BUDGET_NS - PRESENT_RESERVE_NS) as f64 / 1_000_000.0;
/// 无 GPU 时间戳样本时的单帧默认 chunk 预算。
pub(super) const DEFAULT_BUDGET_CHUNKS: u64 = 256;
const MAX_BUDGET_CHUNKS: u64 = 1_000_000;

/// 由实测每 chunk 耗时折算本帧可提交的 chunk 数。
pub(super) fn budget_chunks(ms_per_chunk: f64) -> u64 {
    if !ms_per_chunk.is_finite() || ms_per_chunk <= 0.0 {
        return DEFAULT_BUDGET_CHUNKS;
    }
    let chunks = (TARGET_BATCH_MS / ms_per_chunk).floor();
    if !chunks.is_finite() || chunks <= 0.0 {
        1
    } else {
        (chunks as u64).min(MAX_BUDGET_CHUNKS)
    }
}

/// 在给定毫秒窗口内能提交的 chunk 数；无样本时返回 None。
pub(super) fn chunks_for_ms(ms_per_chunk: f64, ms: f64) -> Option<u64> {
    if !ms_per_chunk.is_finite() || ms_per_chunk <= 0.0 || !ms.is_finite() || ms <= 0.0 {
        return None;
    }
    let chunks = (ms / ms_per_chunk).floor();
    if !chunks.is_finite() || chunks < 1.0 {
        Some(1)
    } else {
        Some((chunks as u64).min(MAX_BUDGET_CHUNKS))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_sample_uses_default_budget() {
        assert_eq!(budget_chunks(0.0), DEFAULT_BUDGET_CHUNKS);
        assert_eq!(budget_chunks(f64::NAN), DEFAULT_BUDGET_CHUNKS);
    }

    #[test]
    fn budget_scales_inversely_with_measured_time() {
        let target = TARGET_BATCH_MS;
        assert_eq!(budget_chunks(target / 100.0), 100);
        assert_eq!(budget_chunks(target / 1000.0), 1000);
        // 单个 chunk 超过整个时间片也至少保留 1。
        assert_eq!(budget_chunks(target * 10.0), 1);
    }

    #[test]
    fn chunks_for_partial_window() {
        let per = TARGET_BATCH_MS / 100.0;
        assert_eq!(chunks_for_ms(per, TARGET_BATCH_MS / 2.0), Some(50));
        assert_eq!(chunks_for_ms(per, 0.0), None);
        assert_eq!(chunks_for_ms(0.0, 5.0), None);
        // 极小窗口至少返回 1，避免机制性不出帧。
        assert_eq!(chunks_for_ms(per, per / 10.0), Some(1));
    }
}
