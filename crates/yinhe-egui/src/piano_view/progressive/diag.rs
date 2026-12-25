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
        let (total, remaining, layer, phase, visible) = self
            .detail
            .as_ref()
            .map(|d| {
                (
                    d.work.total_chunks,
                    d.work.remaining_chunks(&d.cursor),
                    format!("{:?}", d.layer),
                    format!("{:?}", d.phase),
                    d.visible,
                )
            })
            .unwrap_or((0, 0, "-".to_string(), "-".to_string(), false));
        let gpu_ms = self
            .diag_last_gpu_ms
            .map(|v| format!("{v:.2}"))
            .unwrap_or_else(|| "-".to_string());
        let ring_total = self.diag_ring_hits
            + self.diag_ring_miss_content
            + self.diag_ring_miss_layout
            + self.diag_ring_miss_busy
            + self.diag_ring_miss_correct
            + self.diag_ring_miss_fail;
        let ring_hit_pct = if ring_total > 0 {
            f64::from(self.diag_ring_hits) / f64::from(ring_total) * 100.0
        } else {
            0.0
        };
        let gpu_idle_avg = if self.diag_gpu_idle_count > 0 {
            self.diag_gpu_idle_ms_sum / f64::from(self.diag_gpu_idle_count)
        } else {
            0.0
        };
        eprintln!(
            "[yin_perf][pr_sched] budget_avg={:.1} budget_min={:.1} target_batch_ms={:.2} submitted_chunks={} total_chunks={} remaining_chunks={} frame_gap_ms={:.2} observed_ms={:.2} gpu_ms={} gpu_timed={} waited_frames={} layer={} phase={} visible={} ring_frames={} ring_seeds={} ring_groups={} ring_chunks={} ring_hit={:.1}% ring_hits={} miss(content={},layout={},busy={},correct={},fail={}) full_redraws={} gpu_idle_avg_ms={:.2}(n={})",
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
            visible,
            self.diag_ring_frames,
            self.diag_ring_seeds,
            self.diag_ring_groups,
            self.diag_ring_chunks,
            ring_hit_pct,
            self.diag_ring_hits,
            self.diag_ring_miss_content,
            self.diag_ring_miss_layout,
            self.diag_ring_miss_busy,
            self.diag_ring_miss_correct,
            self.diag_ring_miss_fail,
            self.diag_full_redraws,
            gpu_idle_avg,
            self.diag_gpu_idle_count,
        );
        self.diag_ring_frames = 0;
        self.diag_ring_seeds = 0;
        self.diag_ring_groups = 0;
        self.diag_ring_chunks = 0;
        self.diag_ring_hits = 0;
        self.diag_ring_miss_content = 0;
        self.diag_ring_miss_layout = 0;
        self.diag_ring_miss_busy = 0;
        self.diag_ring_miss_correct = 0;
        self.diag_ring_miss_fail = 0;
        self.diag_full_redraws = 0;
        self.diag_gpu_idle_ms_sum = 0.0;
        self.diag_gpu_idle_count = 0;
        self.diag_frames = 0;
        self.diag_budget_sum = 0.0;
        self.diag_budget_min = f64::INFINITY;
    }
}
