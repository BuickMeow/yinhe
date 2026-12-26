//! 提交在途跟踪与 GPU 耗时反馈。
//!
//! 只保留两件事：
//! - 单在途提交的完成跟踪（供 UI 帧与后台推进器等待/续提交）；
//! - 用 GPU Timestamp Query 实测耗时更新 `gpu_ms_per_chunk` EWMA，驱动统一预算。

use std::sync::atomic::Ordering;
use std::time::Duration;

use yinhe_wgpu::GpuTimingPoll;

use super::*;

impl ProgressiveState {
    pub(super) fn has_in_flight(&self) -> bool {
        self.in_flight.is_some()
    }

    /// 后台推进器等待当前提交完成所需的句柄（设备 + 完成标志）。
    pub(super) fn submission_wait(&self) -> Option<(wgpu::Device, Arc<AtomicBool>)> {
        let ctx = self.ctx.as_ref()?;
        let f = self.in_flight.as_ref()?;
        Some((ctx.device.clone(), Arc::clone(&f.done)))
    }

    /// 后台推进器轮询提交状态：处理映射/时间戳并清理已完成的在途提交。
    pub(super) fn poll_submission(&mut self, renderer: &mut yinhe_wgpu::InstanceRenderer) {
        if let Some(ctx) = self.ctx.as_ref() {
            let _ = ctx.device.poll(wgpu::PollType::Poll);
        }
        self.poll_gpu_feedback(renderer);
        self.finish_in_flight(None);
    }

    pub(super) fn finish_in_flight(&mut self, frame_gap: Option<Duration>) {
        let gap_ns = frame_gap
            .map(|g| g.as_nanos().min(u64::MAX as u128) as u64)
            .unwrap_or(0);
        let _ = gap_ns;
        let Some(f) = self.in_flight.as_mut() else {
            return;
        };
        let observed_ms = f.started.elapsed().as_secs_f64() * 1000.0;
        self.diag_last_observed_ms = observed_ms;
        if !f.done.load(Ordering::Acquire) {
            f.waited_frames = f.waited_frames.saturating_add(1);
            self.diag_last_waited = f.waited_frames;
            self.perf_in_flight_waits = self.perf_in_flight_waits.saturating_add(1);
            return;
        }
        let chunks = f.chunks;
        let update_budget = f.update_budget;
        let gpu_timed = f.gpu_timed;
        let timing_applied = f.timing_applied;
        let full_frame = f.full_frame;
        let waited = f.waited_frames;
        let done_at = f.done_at.lock().ok().and_then(|mut guard| guard.take());
        if let Some(at) = done_at {
            self.last_gpu_done_at = Some(at);
        }
        self.diag_last_waited = waited;
        self.in_flight = None;
        if !update_budget || chunks == 0 {
            return;
        }
        if gpu_timed && !timing_applied {
            // 时间戳异步读回稍后才到：排队等待，避免丢失这次真实耗时反馈。
            self.pending_timing
                .push_back(PendingTiming { chunks, full_frame });
        }
    }

    /// 处理提交粒度的 GPU 时间戳结果并更新统一预算。
    pub(super) fn poll_gpu_feedback(&mut self, renderer: &mut yinhe_wgpu::InstanceRenderer) {
        match renderer.poll_gpu_timing() {
            GpuTimingPoll::Ready(timing) => {
                self.perf_gpu_ready = self.perf_gpu_ready.saturating_add(1);
                self.perf_gpu_total_ms_sum += timing.total_ms;
                self.perf_gpu_compute_ms_sum += timing.compute_ms;
                self.perf_gpu_render_ms_sum += timing.render_ms;
                self.diag_last_gpu_ms = Some(timing.total_ms);
                let matched_inflight = self
                    .in_flight
                    .as_mut()
                    .filter(|f| f.gpu_timed && !f.timing_applied);
                let meta = if let Some(f) = matched_inflight {
                    f.timing_applied = true;
                    Some((f.chunks.max(timing.chunks), f.update_budget, f.full_frame))
                } else {
                    self.pending_timing
                        .pop_front()
                        .map(|p| (p.chunks.max(timing.chunks), true, p.full_frame))
                };
                if let Some((chunks, update_budget, full_frame)) = meta {
                    if full_frame {
                        self.record_full_gpu_ms(timing.total_ms);
                    }
                    if update_budget && chunks > 0 {
                        self.record_gpu_ms_per_chunk(timing.total_ms, chunks);
                    }
                }
            }
            GpuTimingPoll::Invalid => {
                self.perf_gpu_invalid = self.perf_gpu_invalid.saturating_add(1);
                if let Some(f) = self
                    .in_flight
                    .as_mut()
                    .filter(|f| f.gpu_timed && !f.timing_applied)
                {
                    f.timing_applied = true;
                } else {
                    self.pending_timing.pop_front();
                }
            }
            GpuTimingPoll::Pending | GpuTimingPoll::Idle => {}
        }
    }

    /// 用真实 GPU 样本更新每 chunk 耗时估计；EWMA 避免单个抖动样本打崩预算。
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

    pub(super) fn watch_submit(
        &mut self,
        ctx: &FrameCtx,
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
        ctx.queue.on_submitted_work_done(move || {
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
