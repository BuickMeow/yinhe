//! 全应用共享帧预算协调（PR / AR / AM 共用同一时间片）。
//!
//! 只统计**当前 UI 帧**各画布已观测到的真实 GPU 耗时，不再保留上帧/隐藏
//! 画布的历史估计——AR 收起或切走后不应该继续扣减 PR 的可用时间片。
//! 各画布自身的工作量预算由各自的实测每 chunk 耗时决定。

/// 60Hz 整帧预算（纳秒）。
#[cfg(test)]
const FRAME_BUDGET_NS: u64 = 16_667_000;
/// 预留给 egui 合成/纹理呈现的固定时间（纳秒）。
#[cfg(test)]
const PRESENT_RESERVE_NS: u64 = 4_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CanvasKind {
    Ar = 0,
    Am = 1,
}

const CANVAS_COUNT: usize = 2;

#[derive(Clone, Debug)]
pub(crate) struct SharedFrameBudget {
    /// 当前 UI 帧各画布已记账的 GPU 耗时（每帧开头清零）。
    frame_used_ms: [f64; CANVAS_COUNT],
}

impl Default for SharedFrameBudget {
    fn default() -> Self {
        Self {
            frame_used_ms: [0.0; CANVAS_COUNT],
        }
    }
}

impl SharedFrameBudget {
    /// 消费一次 `InstanceRenderer::poll_gpu_timing` 结果并记录到共享观测槽。
    pub(crate) fn record_timing_poll(&mut self, kind: CanvasKind, poll: yinhe_wgpu::GpuTimingPoll) {
        if let yinhe_wgpu::GpuTimingPoll::Ready(timing) = poll {
            self.record_gpu(kind, timing.total_ms);
        }
    }

    /// 每个 UI 帧入口调用一次：清空本帧各画布已用量。
    pub(crate) fn begin_frame(&mut self) {
        self.frame_used_ms = [0.0; CANVAS_COUNT];
    }

    /// 累加多个面板在同一帧内的观测（AM 面板共用）。
    pub(crate) fn add_gpu_observation(&mut self, kind: CanvasKind, ms: f64) {
        if ms.is_finite() && ms > 0.0 {
            self.frame_used_ms[kind as usize] += ms;
        }
    }

    #[cfg(test)]
    pub(crate) fn budget_ms(&self) -> f64 {
        (FRAME_BUDGET_NS - PRESENT_RESERVE_NS) as f64 / 1_000_000.0
    }

    /// 记录一次真实 GPU 耗时（Timestamp Query 读回后调用）。
    pub(crate) fn record_gpu(&mut self, kind: CanvasKind, ms: f64) {
        self.add_gpu_observation(kind, ms);
    }

    /// 当前画布本帧还能用的时间片：总预算 - 本帧其他画布已观测用量。
    #[cfg(test)]
    pub(crate) fn available_ms(&self, kind: CanvasKind) -> f64 {
        let idx = kind as usize;
        let mut used_by_others = 0.0;
        for (i, used) in self.frame_used_ms.iter().enumerate() {
            if i != idx {
                used_by_others += *used;
            }
        }
        (self.budget_ms() - used_by_others).max(0.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_canvas_history_does_not_reduce_next_frame_budget() {
        let mut b = SharedFrameBudget::default();
        b.begin_frame();
        b.record_gpu(CanvasKind::Ar, 12.0);
        // 同一帧内其他画布可用预算被正确扣除。
        assert!((b.available_ms(CanvasKind::Am) - (b.budget_ms() - 12.0)).abs() < 0.01);
        // 下一帧 AR 收起未出帧：AM 应拿回完整时间片（不再扣隐藏画布历史）。
        b.begin_frame();
        assert!((b.available_ms(CanvasKind::Am) - b.budget_ms()).abs() < 0.02);
    }

    #[test]
    fn same_frame_multiple_am_observations_accumulate() {
        let mut b = SharedFrameBudget::default();
        b.begin_frame();
        b.add_gpu_observation(CanvasKind::Am, 1.5);
        b.add_gpu_observation(CanvasKind::Am, 2.0);
        assert!((b.available_ms(CanvasKind::Ar) - (b.budget_ms() - 3.5)).abs() < 0.01);
    }

    #[test]
    fn timing_poll_records_only_ready_samples() {
        let mut b = SharedFrameBudget::default();
        b.begin_frame();
        let ready = yinhe_wgpu::GpuPassTiming {
            chunks: 1,
            total_ms: 2.5,
            compute_ms: 1.0,
            render_ms: 1.5,
        };
        b.record_timing_poll(CanvasKind::Am, yinhe_wgpu::GpuTimingPoll::Ready(ready));
        assert!((b.available_ms(CanvasKind::Ar) - (b.budget_ms() - 2.5)).abs() < 0.01);
        b.begin_frame();
        b.record_timing_poll(CanvasKind::Am, yinhe_wgpu::GpuTimingPoll::Pending);
        b.record_timing_poll(CanvasKind::Am, yinhe_wgpu::GpuTimingPoll::Idle);
        b.record_timing_poll(CanvasKind::Am, yinhe_wgpu::GpuTimingPoll::Invalid);
        assert!((b.available_ms(CanvasKind::Ar) - b.budget_ms()).abs() < 0.01);
    }
}
