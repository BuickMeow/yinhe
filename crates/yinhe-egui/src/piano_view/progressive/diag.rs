//! YIN_PERF=1 运行时调度诊断输出。

use super::*;

impl ProgressiveState {
    pub(super) fn record_diag(&mut self) {
        if !yinhe_memtrace::perf_probe::enabled() {
            return;
        }
        let budget = self.budget.chunk_budget();
        self.diag_frames += 1;
        self.diag_budget_sum += budget;
        self.diag_budget_min = self.diag_budget_min.min(budget);
        if self.diag_frames < 60 {
            return;
        }
        let (total, remaining, layer, phase) = self
            .detail
            .as_ref()
            .map(|d| {
                (
                    d.work.total_chunks,
                    d.work.remaining_chunks(&d.cursor),
                    format!("{:?}", d.layer),
                    format!("{:?}", d.phase),
                )
            })
            .unwrap_or((0, 0, "-".to_string(), "-".to_string()));
        let gpu_ms = self
            .diag_last_gpu_ms
            .map(|v| format!("{v:.2}"))
            .unwrap_or_else(|| "-".to_string());
        let gpu_idle_avg = if self.diag_gpu_idle_count > 0 {
            self.diag_gpu_idle_ms_sum / f64::from(self.diag_gpu_idle_count)
        } else {
            0.0
        };
        let preview_age_avg = if self.diag_preview_age_count > 0 {
            self.diag_preview_age_ms_sum / self.diag_preview_age_count as f64
        } else {
            0.0
        };
        let full_gpu_avg = if self.diag_full_gpu_ms_count > 0 {
            self.diag_full_gpu_ms_sum / self.diag_full_gpu_ms_count as f64
        } else {
            0.0
        };
        let estimated_gpu_avg = if self.diag_estimated_gpu_count > 0 {
            self.diag_estimated_gpu_ms_sum / self.diag_estimated_gpu_count as f64
        } else {
            0.0
        };
        eprintln!(
            "[yin_perf][pr_sched] budget_avg={:.1} budget_min={:.1} target_batch_ms={:.2} submitted_chunks={} total_chunks={} remaining_chunks={} frame_gap_ms={:.2} observed_ms={:.2} gpu_ms={} gpu_timed={} waited_frames={} layer={} phase={} full_redraws={} gpu_idle_avg_ms={:.2}(n={}) starts={} clear_only={} partial={} preview_age_avg_ms={:.2} max_ms={:.2}(n={}) full_gpu_avg_ms={:.2} max_ms={:.2}(n={}) estimated_gpu_avg_ms={:.2}(n={}) idle_with_pending_ms={:.2} deferred_by_budget={} deferred_by_center={} clamp_left_px={:.1} clamp_right_px={:.1} clamp_ratio={:.3} content_age_ms={:.2} active_canvas_mask={:#x} gpu_submit_interval_ms={:.2}",
            self.diag_budget_sum / f64::from(self.diag_frames),
            self.diag_budget_min,
            BudgetController::target_batch_ns() as f64 / 1_000_000.0,
            self.diag_last_submitted,
            total,
            remaining,
            self.diag_last_gap_ms,
            self.diag_last_observed_ms,
            gpu_ms,
            self.gpu_timing_enabled,
            self.diag_last_waited,
            layer,
            phase,
            self.diag_full_redraws,
            gpu_idle_avg,
            self.diag_gpu_idle_count,
            self.diag_progressive_starts,
            self.diag_clear_only_frames,
            self.diag_partial_frames,
            preview_age_avg,
            self.diag_preview_age_ms_max,
            self.diag_preview_age_count,
            full_gpu_avg,
            self.diag_full_gpu_ms_max,
            self.diag_full_gpu_ms_count,
            estimated_gpu_avg,
            self.diag_estimated_gpu_count,
            self.diag_idle_with_pending_ms,
            0u64,
            0u64,
            self.diag_clamp_left_px,
            self.diag_clamp_right_px,
            self.diag_clamp_ratio,
            self.perf_content_age_ms,
            self.perf_active_canvas_mask,
            self.diag_gpu_submit_interval_ms,
        );
        self.diag_full_redraws = 0;
        self.diag_gpu_idle_ms_sum = 0.0;
        self.diag_gpu_idle_count = 0;
        self.diag_progressive_starts = 0;
        self.diag_clear_only_frames = 0;
        self.diag_partial_frames = 0;
        self.diag_preview_age_ms_sum = 0.0;
        self.diag_preview_age_ms_max = 0.0;
        self.diag_preview_age_count = 0;
        self.diag_full_gpu_ms_sum = 0.0;
        self.diag_full_gpu_ms_max = 0.0;
        self.diag_full_gpu_ms_count = 0;
        self.diag_estimated_gpu_ms_sum = 0.0;
        self.diag_estimated_gpu_count = 0;
        self.diag_idle_with_pending_ms = 0.0;
        self.diag_clamp_left_px = 0.0;
        self.diag_clamp_right_px = 0.0;
        self.diag_clamp_ratio = 0.0;
        self.diag_content_age_ms_max = 0.0;
        self.diag_gpu_submit_interval_ms = 0.0;
        self.diag_frames = 0;
        self.diag_budget_sum = 0.0;
        self.diag_budget_min = f64::INFINITY;
    }
}
