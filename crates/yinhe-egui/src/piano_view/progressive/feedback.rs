//! 提交在途跟踪与 GPU 耗时/完成窗口预算反馈。

use std::sync::atomic::Ordering;
use std::time::Duration;

use yinhe_wgpu::GpuTimingPoll;

use super::*;

impl ProgressiveState {
    pub(super) fn finish_in_flight(&mut self, frame_gap: Option<Duration>) {
        let gap_ns = frame_gap
            .map(|g| g.as_nanos().min(u64::MAX as u128) as u64)
            .unwrap_or(FRAME_BUDGET_NS);
        let Some(f) = self.in_flight.as_mut() else {
            return;
        };
        let observed_ms = f.started.elapsed().as_secs_f64() * 1000.0;
        self.diag_last_observed_ms = observed_ms;
        if !f.done.load(Ordering::Acquire) {
            if f.update_budget && f.chunks > 0 && !f.gpu_timed {
                let chunks = f.chunks;
                let waited = f.waited_frames;
                self.budget.on_batch_still_busy(chunks, waited);
            }
            f.waited_frames = f.waited_frames.saturating_add(1);
            self.diag_last_waited = f.waited_frames;
            self.perf_in_flight_waits = self.perf_in_flight_waits.saturating_add(1);
            return;
        }
        let chunks = f.chunks;
        let update = f.update_budget;
        let waited_frames = f.waited_frames;
        let gpu_timed = f.gpu_timed;
        let timing_applied = f.timing_applied;
        let full_frame = f.full_frame;
        let done_at = f.done_at.lock().ok().and_then(|mut guard| guard.take());
        if let Some(at) = done_at {
            self.last_gpu_done_at = Some(at);
        }
        self.diag_last_waited = waited_frames;
        self.in_flight = None;
        if !update || chunks == 0 {
            return;
        }
        if gpu_timed {
            if !timing_applied {
                // 等真实 GPU 耗时读回；期间不再用 UI 帧间隔猜测。
                self.timed_fallbacks.push(TimedFallback {
                    chunks,
                    gap_ns,
                    waited_frames,
                    update_budget: update,
                    full_frame,
                });
            }
            return;
        }
        if waited_frames == 0 {
            self.budget.on_batch_completed(chunks, gap_ns, 0);
        }
        // waited_frames > 0 时在仍忙碌的首帧已按本提交减半过一次，不重复反馈。
    }

    /// 处理提交粒度的 GPU 时间戳结果，并在读回失效时退回完成窗口反馈。
    pub(super) fn poll_gpu_feedback(
        &mut self,
        renderer: &mut yinhe_wgpu::InstanceRenderer,
        paint_budget: &mut crate::paint_budget::SharedFrameBudget,
    ) {
        let supported = renderer.supports_gpu_timestamps();
        let mut full_gpu_ms: Option<(f64, u64)> = None;
        match renderer.poll_gpu_timing() {
            GpuTimingPoll::Ready(timing) => {
                self.gpu_timing_confirmed = true;
                self.gpu_timing_enabled = true;
                self.diag_last_gpu_ms = Some(timing.total_ms);
                self.perf_gpu_ready = self.perf_gpu_ready.saturating_add(1);
                self.perf_gpu_total_ms_sum += timing.total_ms;
                self.perf_gpu_compute_ms_sum += timing.compute_ms;
                self.perf_gpu_render_ms_sum += timing.render_ms;
                let matched_inflight = self
                    .in_flight
                    .as_mut()
                    .filter(|f| f.gpu_timed && !f.timing_applied);
                if let Some(f) = matched_inflight {
                    f.timing_applied = true;
                    let chunks = f.chunks.max(timing.chunks);
                    if f.full_frame {
                        full_gpu_ms = Some((timing.total_ms, chunks));
                    }
                    if f.update_budget && chunks > 0 {
                        self.budget.on_gpu_batch_time(chunks, timing.total_ms);
                    }
                    if chunks > 0 {
                        self.record_gpu_ms_per_chunk(timing.total_ms, chunks);
                    }
                    paint_budget.record_gpu(crate::paint_budget::CanvasKind::Pr, timing.total_ms);
                } else if let Some(fb) = self.timed_fallbacks.first().copied() {
                    self.timed_fallbacks.remove(0);
                    let chunks = fb.chunks.max(timing.chunks);
                    if fb.full_frame {
                        full_gpu_ms = Some((timing.total_ms, chunks));
                    }
                    if fb.update_budget && chunks > 0 {
                        self.budget.on_gpu_batch_time(chunks, timing.total_ms);
                    }
                    if chunks > 0 {
                        self.record_gpu_ms_per_chunk(timing.total_ms, chunks);
                    }
                    paint_budget.record_gpu(crate::paint_budget::CanvasKind::Pr, timing.total_ms);
                }
            }
            GpuTimingPoll::Invalid => {
                self.perf_gpu_invalid = self.perf_gpu_invalid.saturating_add(1);
                // 时间戳无效（如 Metal 偶发 0 槽位）：立即恢复完成窗口兜底，
                // 不能因历史成功过就永久关闭反馈。
                self.gpu_timing_enabled = false;
                self.gpu_timing_confirmed = false;
                let waited_timed = self
                    .in_flight
                    .as_ref()
                    .filter(|f| f.gpu_timed)
                    .map(|f| (f.chunks, f.waited_frames, f.update_budget));
                if let Some((chunks, waited_frames, update_budget)) = waited_timed {
                    // 转回未计时提交，后续忙碌/完成路径走完成窗口反馈；
                    // 已等待多帧的提交此前跳过了完成窗口惩罚，这里补一次收缩。
                    if let Some(f) = self.in_flight.as_mut() {
                        f.gpu_timed = false;
                        if waited_frames > 0 && chunks > 0 && update_budget {
                            self.budget.on_batch_still_busy(chunks, 0);
                            f.timing_applied = true;
                        }
                    }
                } else if let Some(fb) = self.timed_fallbacks.first().copied() {
                    self.timed_fallbacks.remove(0);
                    self.apply_completion_feedback(fb);
                }
            }
            GpuTimingPoll::Pending | GpuTimingPoll::Idle => {
                self.gpu_timing_enabled = supported && self.gpu_timing_confirmed;
            }
        }
        if let Some((ms, chunks)) = full_gpu_ms {
            self.record_full_gpu_ms(ms, chunks);
        }
    }

    /// 用真实 GPU 样本更新每 chunk 耗时估计；EWMA 避免单个慢样本把整帧
    /// 预测推过预算后、又因持续复用旧画面而再也收不到新样本。
    pub(super) fn record_gpu_ms_per_chunk(&mut self, total_ms: f64, chunks: u64) {
        if chunks == 0 || !total_ms.is_finite() || total_ms < 0.0 {
            return;
        }
        let sample = total_ms / chunks as f64;
        self.gpu_ms_per_chunk = if self.gpu_ms_per_chunk > 0.0 {
            self.gpu_ms_per_chunk * 0.7 + sample * 0.3
        } else {
            sample
        };
    }

    pub(super) fn apply_completion_feedback(&mut self, fb: TimedFallback) {
        if !fb.update_budget || fb.chunks == 0 {
            return;
        }
        if fb.waited_frames > 0 {
            self.budget.on_batch_still_busy(fb.chunks, 0);
        } else {
            self.budget.on_batch_completed(fb.chunks, fb.gap_ns, 0);
        }
    }

    pub(super) fn watch_submit(
        &mut self,
        render_ctx: &RenderContext,
        chunks: u64,
        update_budget: bool,
        gpu_timed: bool,
        full_frame: bool,
    ) {
        let now = Instant::now();
        if let Some(last) = self.last_submit_at {
            let interval_ms = now.saturating_duration_since(last).as_secs_f64() * 1000.0;
            if interval_ms.is_finite() {
                self.perf_gpu_submit_interval_ms = interval_ms as f32;
                self.diag_gpu_submit_interval_ms = interval_ms as f32;
                self.perf_gpu_submit_interval_sum += interval_ms;
                self.perf_gpu_submit_interval_count =
                    self.perf_gpu_submit_interval_count.saturating_add(1);
            }
        }
        self.last_submit_at = Some(now);
        if let Some(done) = self.last_gpu_done_at.take() {
            let idle_ms = Instant::now().saturating_duration_since(done).as_secs_f64() * 1000.0;
            self.diag_gpu_idle_ms_sum += idle_ms;
            self.diag_gpu_idle_count = self.diag_gpu_idle_count.saturating_add(1);
        }
        let done = Arc::new(AtomicBool::new(false));
        let done2 = Arc::clone(&done);
        let done_at = Arc::new(std::sync::Mutex::new(None::<Instant>));
        let done_at2 = Arc::clone(&done_at);
        render_ctx.queue().on_submitted_work_done(move || {
            if let Ok(mut guard) = done_at2.lock() {
                *guard = Some(Instant::now());
            }
            done2.store(true, Ordering::Release);
        });
        self.diag_last_submitted = chunks;
        self.in_flight = Some(InFlight {
            done,
            done_at,
            started: Instant::now(),
            chunks,
            update_budget,
            gpu_timed,
            timing_applied: false,
            full_frame,
            waited_frames: 0,
        });
    }
}
