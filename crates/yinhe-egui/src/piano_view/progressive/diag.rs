//! YIN_PERF=1 运行时调度诊断输出（从唯一累计指标取窗口差值）。

use super::*;

impl ProgressiveState {
    pub(super) fn record_diag(&mut self) {
        if !yinhe_memtrace::perf_probe::enabled() {
            return;
        }
        let budget = self.budget_chunks() as f64;
        self.diag.frames += 1;
        self.diag.budget_sum += budget;
        self.diag.budget_min = self.diag.budget_min.min(budget);
        if self.diag.frames < 60 {
            return;
        }
        let (total, remaining, layer, phase) = self
            .detail
            .as_ref()
            .map(|d| {
                (
                    d.work.total_chunks,
                    d.work.remaining_chunks(&d.cursor),
                    format!("{:?}", d.job.layer),
                    format!("{:?}", d.phase),
                )
            })
            .unwrap_or((0, 0, "-".to_string(), "-".to_string()));
        let m = &self.metrics;
        let base = &self.diag.base;
        let gpu_ms = self
            .diag
            .last_gpu_ms
            .map(|v| format!("{v:.2}"))
            .unwrap_or_else(|| "-".to_string());
        let gpu_idle_count = m.gpu_idle_count.saturating_sub(base.gpu_idle_count);
        let gpu_idle_avg = if gpu_idle_count > 0 {
            (m.gpu_idle_ms_sum - base.gpu_idle_ms_sum) / f64::from(gpu_idle_count)
        } else {
            0.0
        };
        let preview_age_count = m.preview_age_count.saturating_sub(base.preview_age_count);
        let preview_age_avg = if preview_age_count > 0 {
            (m.preview_age_ms_sum - base.preview_age_ms_sum) / preview_age_count as f64
        } else {
            0.0
        };
        eprintln!(
            "[yin_perf][pr_sched] budget_avg={:.1} budget_min={:.1} target_batch_ms={:.2} submitted_chunks={} total_chunks={} remaining_chunks={} frame_gap_ms={:.2} observed_ms={:.2} gpu_ms={} waited_frames={} layer={} phase={} full_redraws={} gpu_idle_avg_ms={:.2}(n={}) starts={} clear_only={} partial={} preview_age_avg_ms={:.2} max_ms={:.2}(n={}) idle_with_pending_ms={:.2} clamp_left_px={:.1} clamp_right_px={:.1} clamp_ratio={:.3} content_age_ms={:.2} active_canvas_mask={:#x} gpu_submit_interval_ms={:.2}",
            self.diag.budget_sum / f64::from(self.diag.frames),
            self.diag.budget_min,
            TARGET_BATCH_MS,
            self.diag.last_submitted,
            total,
            remaining,
            self.diag.last_gap_ms,
            self.diag.last_observed_ms,
            gpu_ms,
            self.diag.last_waited,
            layer,
            phase,
            m.full_redraws.saturating_sub(base.full_redraws),
            gpu_idle_avg,
            gpu_idle_count,
            m.progressive_starts.saturating_sub(base.progressive_starts),
            m.clear_only_frames.saturating_sub(base.clear_only_frames),
            m.partial_frames.saturating_sub(base.partial_frames),
            preview_age_avg,
            self.diag.preview_age_ms_max,
            preview_age_count,
            m.idle_with_pending_ms - base.idle_with_pending_ms,
            self.diag.clamp_left_px,
            self.diag.clamp_right_px,
            self.diag.clamp_ratio,
            m.content_age_ms,
            m.active_canvas_mask,
            m.gpu_submit_interval_ms,
        );
        self.diag.reset_window(m);
    }
}
