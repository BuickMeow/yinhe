//! 提交在途跟踪与 GPU 耗时反馈。
//!
//! 只保留两件事：
//! - 单在途提交的完成跟踪（供 UI 帧与后台推进器等待/续提交）；
//! - 优先用 GPU Timestamp Query 的纯执行耗时更新 `gpu_ms_per_chunk` EWMA；
//!   这样队列里先前的上传/其他提交不会混入本批次成本。设备不支持或偶发
//!   无效时退回提交完成延迟（仅在无法获得 GPU 时间戳时使用）。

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
        self.diag.last_observed_ms = observed_ms;
        if !f.done.load(Ordering::Acquire) {
            f.waited_frames = f.waited_frames.saturating_add(1);
            self.diag.last_waited = f.waited_frames;
            self.metrics.in_flight_waits = self.metrics.in_flight_waits.saturating_add(1);
            return;
        }
        let waited = f.waited_frames;
        let chunks = f.chunks;
        let update_budget = f.update_budget;
        let timing_id = f.timing_id;
        let done_at = f.done_at.lock().ok().and_then(|mut guard| guard.take());
        if let Some(at) = done_at {
            let exec_ms = at.saturating_duration_since(f.started).as_secs_f64() * 1000.0;
            #[cfg(feature = "tracy")]
            tracy_client::plot!("PR done exec ms", exec_ms);
            if let Some(id) = timing_id {
                // 若对应 GPU 时间戳结果还未来得及读回，先暂存完成耗时作为
                // 时间戳 Invalid 时的兜底；Ready 时只采用纯 GPU 执行耗时。
                if let Some(p) = self.pending_timing.iter_mut().find(|p| p.id == id) {
                    p.wall_sample = Some((exec_ms, chunks));
                }
            } else if update_budget && chunks > 0 {
                self.record_gpu_ms_per_chunk(exec_ms, chunks);
            }
            self.last_gpu_done_at = Some(at);
        }
        self.diag.last_waited = waited;
        #[cfg(feature = "tracy")]
        tracy_client::plot!("PR submit done ms", observed_ms);
        self.in_flight = None;
    }

    /// 处理提交粒度的 GPU 时间戳结果（按提交顺序 FIFO 配对，用于诊断/整帧统计）。
    pub(super) fn poll_gpu_feedback(&mut self, renderer: &mut yinhe_wgpu::InstanceRenderer) {
        match renderer.poll_gpu_timing() {
            GpuTimingPoll::Ready(timing) => {
                self.metrics.gpu_ready = self.metrics.gpu_ready.saturating_add(1);
                self.metrics.gpu_total_ms_sum += timing.total_ms;
                self.metrics.gpu_compute_ms_sum += timing.compute_ms;
                self.metrics.gpu_render_ms_sum += timing.render_ms;
                self.diag.last_gpu_ms = Some(timing.total_ms);
                if let Some(p) = self.pending_timing.pop_front() {
                    let chunks = p.chunks.max(timing.chunks);
                    if p.full_frame {
                        self.metrics.record_full_gpu_ms(timing.total_ms);
                    }
                    if p.update_budget && chunks > 0 {
                        // GPU 时间戳只覆盖本批 compute/render pass，不含队列中
                        // 先前上传/提交的等待时间，避免预算被一次上传打崩。
                        self.record_gpu_ms_per_chunk(timing.total_ms, chunks);
                    }
                    #[cfg(feature = "tracy")]
                    {
                        tracy_client::plot!("PR GPU ms", timing.total_ms);
                        tracy_client::plot!("PR GPU compute ms", timing.compute_ms);
                        tracy_client::plot!("PR GPU render ms", timing.render_ms);
                        tracy_client::plot!("PR GPU chunks", chunks as f64);
                        tracy_client::plot!("PR gpu_ms_per_chunk", self.gpu_ms_per_chunk);
                    }
                }
            }
            GpuTimingPoll::Invalid => {
                self.metrics.gpu_invalid = self.metrics.gpu_invalid.saturating_add(1);
                if let Some(p) = self.pending_timing.pop_front()
                    && p.update_budget
                    && let Some((total_ms, chunks)) = p.wall_sample
                {
                    self.record_gpu_ms_per_chunk(total_ms, chunks);
                }
            }
            GpuTimingPoll::Pending | GpuTimingPoll::Idle => {}
        }
    }

    /// 用真实提交完成耗时更新每 chunk 耗时估计；EWMA 避免单次抖动样本打崩预算。
    pub(super) fn record_gpu_ms_per_chunk(&mut self, total_ms: f64, chunks: u64) {
        // 0/非有限耗时不是有效的正工作量样本；把 0 当成本只会无依据放大预算。
        if chunks == 0 || !total_ms.is_finite() || total_ms <= 0.0 {
            return;
        }
        let sample = total_ms / chunks as f64;
        // 0.5 权重让预算在几批内追上新工作量，同时仍平滑单个慢样本。
        self.gpu_ms_per_chunk = if self.gpu_ms_per_chunk > 0.0 {
            self.gpu_ms_per_chunk * 0.5 + sample * 0.5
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
                self.metrics.gpu_submit_interval_ms = interval_ms as f32;
                self.metrics.gpu_submit_interval_sum += interval_ms;
                self.metrics.gpu_submit_interval_count =
                    self.metrics.gpu_submit_interval_count.saturating_add(1);
            }
        }
        self.last_submit_at = Some(now);
        if let Some(done) = self.last_gpu_done_at.take() {
            let idle_ms = Instant::now().saturating_duration_since(done).as_secs_f64() * 1000.0;
            self.metrics.gpu_idle_ms_sum += idle_ms;
            self.metrics.gpu_idle_count = self.metrics.gpu_idle_count.saturating_add(1);
        }
        let started = Instant::now();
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
        self.diag.last_submitted = chunks;
        let timing_id = if gpu_timed {
            let id = self.next_submit_seq;
            self.next_submit_seq = self.next_submit_seq.wrapping_add(1);
            self.pending_timing.push_back(PendingTiming {
                id,
                chunks,
                full_frame,
                update_budget,
                wall_sample: None,
            });
            Some(id)
        } else {
            None
        };
        self.in_flight = Some(InFlight {
            done,
            done_at,
            started,
            chunks,
            update_budget: update_budget && timing_id.is_none(),
            timing_id,
            waited_frames: 0,
        });
    }
}
