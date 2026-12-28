//! PR 渐进调度的唯一指标存储：累计窗口与 YIN_PERF 诊断窗口共用一份事实。
//!
//! 这里不再维护 `perf_*` / `diag_*` 两套并行计数器：所有事件只记录到
//! [`PrMetrics`]，诊断窗口通过相对 `DiagState::base` 的差值得到，窗口最大值
//! 则在窗口状态里单独记录（累计最大值无法相减）。

use super::horizontal;

/// 生产调度器累计性能快照（基准/诊断读取；不依赖 UI 帧间隔估算 GPU 耗时）。
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ProgressivePerfSnapshot {
    pub gpu_ready: u64,
    pub gpu_invalid: u64,
    pub gpu_total_ms_sum: f64,
    pub gpu_compute_ms_sum: f64,
    pub gpu_render_ms_sum: f64,
    pub full_redraws: u32,
    pub texture_updates: u64,
    pub gpu_idle_ms_sum: f64,
    pub gpu_idle_count: u32,
    pub in_flight_waits: u32,
    pub progressive_starts: u64,
    pub clear_only_frames: u64,
    pub partial_frames: u64,
    pub preview_age_ms_sum: f64,
    pub preview_age_ms_max: f64,
    pub preview_age_count: u64,
    pub full_gpu_ms_sum: f64,
    pub full_gpu_ms_count: u64,
    pub full_gpu_ms_p50: f32,
    pub full_gpu_ms_p95: f32,
    pub full_gpu_ms_p99: f32,
    pub full_gpu_ms_max: f32,
    /// 已废弃的整帧预测统计（保留字段以兼容基准输出）。
    pub estimated_gpu_ms_sum: f64,
    pub estimated_gpu_count: u64,
    pub idle_with_pending_ms: f64,
    pub deferred_by_budget: u64,
    pub deferred_by_center: u64,
    pub clamp_left_px: f32,
    pub clamp_right_px: f32,
    pub clamp_ratio: f32,
    pub content_age_ms: f32,
    pub content_age_ms_max: f32,
    pub active_canvas_mask: u32,
    pub gpu_submit_interval_ms: f32,
    pub gpu_submit_interval_avg_ms: f32,
}

/// 唯一累计指标存储（从 reset_perf_window 起累计）。
#[derive(Clone, Debug, Default)]
pub(super) struct PrMetrics {
    pub gpu_ready: u64,
    pub gpu_invalid: u64,
    pub gpu_total_ms_sum: f64,
    pub gpu_compute_ms_sum: f64,
    pub gpu_render_ms_sum: f64,
    pub full_redraws: u32,
    pub texture_updates: u64,
    pub gpu_idle_ms_sum: f64,
    pub gpu_idle_count: u32,
    pub in_flight_waits: u32,
    pub progressive_starts: u64,
    pub clear_only_frames: u64,
    pub partial_frames: u64,
    pub preview_age_ms_sum: f64,
    pub preview_age_ms_max: f64,
    pub preview_age_count: u64,
    pub full_gpu_ms_sum: f64,
    pub full_gpu_samples: Vec<f32>,
    pub full_gpu_next: usize,
    pub full_gpu_count: u64,
    pub idle_with_pending_ms: f64,
    pub clamp_left_px: f32,
    pub clamp_right_px: f32,
    pub clamp_ratio: f32,
    pub content_age_ms: f32,
    pub content_age_ms_max: f32,
    pub active_canvas_mask: u32,
    pub gpu_submit_interval_ms: f32,
    pub gpu_submit_interval_sum: f64,
    pub gpu_submit_interval_count: u64,
    pub partial_refreshes: u64,
    pub partial_refresh_rects: u64,
    pub partial_refresh_chunks: u64,
    pub partial_refresh_skipped: u64,
    pub horizontal_seed_ok: u64,
    pub horizontal_seed_rejects: [u64; horizontal::SEED_REJECT_COUNT],
    pub horizontal_invalidations: [u64; horizontal::INVALIDATE_REASON_COUNT],
}

impl PrMetrics {
    pub(super) fn snapshot(&self) -> ProgressivePerfSnapshot {
        let mut samples: Vec<f32> = self.full_gpu_samples.clone();
        samples.sort_by(|a, b| a.total_cmp(b));
        let q = |q: f64| -> f32 {
            if samples.is_empty() {
                0.0
            } else {
                let idx = ((samples.len() - 1) as f64 * q).round() as usize;
                samples[idx.min(samples.len() - 1)]
            }
        };
        ProgressivePerfSnapshot {
            gpu_ready: self.gpu_ready,
            gpu_invalid: self.gpu_invalid,
            gpu_total_ms_sum: self.gpu_total_ms_sum,
            gpu_compute_ms_sum: self.gpu_compute_ms_sum,
            gpu_render_ms_sum: self.gpu_render_ms_sum,
            full_redraws: self.full_redraws,
            texture_updates: self.texture_updates,
            gpu_idle_ms_sum: self.gpu_idle_ms_sum,
            gpu_idle_count: self.gpu_idle_count,
            in_flight_waits: self.in_flight_waits,
            progressive_starts: self.progressive_starts,
            clear_only_frames: self.clear_only_frames,
            partial_frames: self.partial_frames,
            preview_age_ms_sum: self.preview_age_ms_sum,
            preview_age_ms_max: self.preview_age_ms_max,
            preview_age_count: self.preview_age_count,
            full_gpu_ms_sum: self.full_gpu_ms_sum,
            full_gpu_ms_count: self.full_gpu_count,
            full_gpu_ms_p50: q(0.50),
            full_gpu_ms_p95: q(0.95),
            full_gpu_ms_p99: q(0.99),
            full_gpu_ms_max: q(1.0),
            estimated_gpu_ms_sum: 0.0,
            estimated_gpu_count: 0,
            idle_with_pending_ms: self.idle_with_pending_ms,
            deferred_by_budget: 0,
            deferred_by_center: 0,
            clamp_left_px: self.clamp_left_px,
            clamp_right_px: self.clamp_right_px,
            clamp_ratio: self.clamp_ratio,
            content_age_ms: self.content_age_ms,
            content_age_ms_max: self.content_age_ms_max,
            active_canvas_mask: self.active_canvas_mask,
            gpu_submit_interval_ms: self.gpu_submit_interval_ms,
            gpu_submit_interval_avg_ms: if self.gpu_submit_interval_count > 0 {
                (self.gpu_submit_interval_sum / self.gpu_submit_interval_count as f64) as f32
            } else {
                0.0
            },
        }
    }

    pub(super) fn record_preview_age(&mut self, age_ms: f64) {
        if !age_ms.is_finite() || age_ms < 0.0 {
            return;
        }
        self.preview_age_ms_sum += age_ms;
        self.preview_age_ms_max = self.preview_age_ms_max.max(age_ms);
        self.preview_age_count = self.preview_age_count.saturating_add(1);
    }

    pub(super) fn record_full_gpu_ms(&mut self, ms: f64) {
        if !ms.is_finite() || ms < 0.0 {
            return;
        }
        const CAP: usize = 64;
        if self.full_gpu_samples.len() < CAP {
            self.full_gpu_samples.push(ms as f32);
        } else {
            self.full_gpu_samples[self.full_gpu_next % CAP] = ms as f32;
        }
        self.full_gpu_next = (self.full_gpu_next + 1) % CAP;
        self.full_gpu_ms_sum += ms;
        self.full_gpu_count = self.full_gpu_count.saturating_add(1);
    }

    pub(super) fn record_clamp_metrics(&mut self, left: f32, right: f32, ratio: f32) {
        self.clamp_left_px = self.clamp_left_px.max(left);
        self.clamp_right_px = self.clamp_right_px.max(right);
        self.clamp_ratio = self.clamp_ratio.max(ratio);
    }

    pub(super) fn record_content_age(&mut self, age: f32) {
        self.content_age_ms = age;
        self.content_age_ms_max = self.content_age_ms_max.max(age);
    }
}

/// YIN_PERF 诊断窗口状态：累计指标的基线 + 需要窗口最大值的少量标量。
pub(super) struct DiagState {
    pub frames: u32,
    pub budget_sum: f64,
    pub budget_min: f64,
    pub base: PrMetrics,
    pub preview_age_ms_max: f64,
    pub clamp_left_px: f32,
    pub clamp_right_px: f32,
    pub clamp_ratio: f32,
    pub content_age_ms_max: f32,
    pub last_gap_ms: f64,
    pub last_submitted: u64,
    pub last_observed_ms: f64,
    pub last_gpu_ms: Option<f64>,
    pub last_waited: u32,
}

impl Default for DiagState {
    fn default() -> Self {
        Self {
            frames: 0,
            budget_sum: 0.0,
            budget_min: f64::INFINITY,
            base: PrMetrics::default(),
            preview_age_ms_max: 0.0,
            clamp_left_px: 0.0,
            clamp_right_px: 0.0,
            clamp_ratio: 0.0,
            content_age_ms_max: 0.0,
            last_gap_ms: 0.0,
            last_submitted: 0,
            last_observed_ms: 0.0,
            last_gpu_ms: None,
            last_waited: 0,
        }
    }
}

impl DiagState {
    pub(super) fn reset_window(&mut self, metrics: &PrMetrics) {
        self.frames = 0;
        self.budget_sum = 0.0;
        self.budget_min = f64::INFINITY;
        self.base = metrics.clone();
        self.preview_age_ms_max = 0.0;
        self.clamp_left_px = 0.0;
        self.clamp_right_px = 0.0;
        self.clamp_ratio = 0.0;
        self.content_age_ms_max = 0.0;
        self.last_gap_ms = 0.0;
        self.last_submitted = 0;
        self.last_observed_ms = 0.0;
        self.last_gpu_ms = None;
        self.last_waited = 0;
    }
}
