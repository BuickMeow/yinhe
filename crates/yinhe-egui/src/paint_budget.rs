//! 全应用共享帧预算协调（PR / AR / AM 共用同一时间片）。
//!
//! 单画布只按自身 chunks 预算工作仍可能让整帧超 16.67ms：PR 用满 12.67ms
//! 时 AR/AM 还要画。这里记录各画布最近一次真实 GPU 耗时估计（来自
//! Timestamp Query，缺失时保持旧估计），每次调度某画布时预留其他画布
//! 的估计耗时，只把剩余时间片分配给本画布的可选工作（分批 chunk 上限、
//! 增量预取）。

/// 60Hz 整帧预算（纳秒）。
pub(crate) const FRAME_BUDGET_NS: u64 = 16_667_000;
/// 预留给 egui 合成/纹理呈现的固定时间（纳秒）。
pub(crate) const PRESENT_RESERVE_NS: u64 = 4_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CanvasKind {
    Pr = 0,
    Ar = 1,
    Am = 2,
}

const CANVAS_COUNT: usize = 3;

#[derive(Clone, Debug)]
pub(crate) struct SharedFrameBudget {
    budget_ms: f64,
    /// 各画布最近的 GPU 耗时估计（EWMA；瞬时值足够稳定）。
    estimates_ms: [f64; CANVAS_COUNT],
    /// 当前 UI 帧内已用估计（同一帧多个 AM 面板共用一个 canvas 槽）。
    frame_used_ms: [f64; CANVAS_COUNT],
    /// 当前帧是否已计入一次 GPU 观测，避免多帧延迟重复记账。
    frame_active: bool,
    /// 需要按帧求和的观测（AM 多面板各自 GPU 耗时累加为一帧总成本）。
    pending_obs_ms: [f64; CANVAS_COUNT],
}

impl Default for SharedFrameBudget {
    fn default() -> Self {
        Self {
            budget_ms: (FRAME_BUDGET_NS - PRESENT_RESERVE_NS) as f64 / 1_000_000.0,
            estimates_ms: [0.0; CANVAS_COUNT],
            frame_used_ms: [0.0; CANVAS_COUNT],
            frame_active: false,
            pending_obs_ms: [0.0; CANVAS_COUNT],
        }
    }
}

impl SharedFrameBudget {
    /// 每个 UI 帧入口调用一次：清空本帧已记账估计。
    pub(crate) fn begin_frame(&mut self) {
        for i in 0..CANVAS_COUNT {
            let pending = self.pending_obs_ms[i];
            if pending > 0.0 {
                let slot = &mut self.estimates_ms[i];
                *slot = if *slot <= 0.0 {
                    pending
                } else {
                    *slot * 0.7 + pending * 0.3
                };
                self.pending_obs_ms[i] = 0.0;
            }
        }
        self.frame_used_ms = [0.0; CANVAS_COUNT];
        self.frame_active = true;
    }

    /// 累加本帧多个面板的 GPU 观测，下一帧入口合并为总成本。
    pub(crate) fn add_gpu_observation(&mut self, kind: CanvasKind, ms: f64) {
        if ms.is_finite() && ms > 0.0 {
            self.pending_obs_ms[kind as usize] += ms;
        }
    }

    #[cfg(test)]
    pub(crate) fn budget_ms(&self) -> f64 {
        self.budget_ms
    }

    /// 记录一次真实 GPU 耗时（Timestamp Query 读回后调用）。
    pub(crate) fn record_gpu(&mut self, kind: CanvasKind, ms: f64) {
        if !ms.is_finite() || ms <= 0.0 {
            return;
        }
        let slot = &mut self.estimates_ms[kind as usize];
        // 首次直接采用；之后平滑，避免偶发抖动放大预算误判。
        *slot = if *slot <= 0.0 {
            ms
        } else {
            *slot * 0.7 + ms * 0.3
        };
        if self.frame_active {
            let used = &mut self.frame_used_ms[kind as usize];
            *used = used.max(ms);
        }
    }

    /// 当前画布可用的帧时间片：总预算 - 其他画布估计 - 本帧其他画布已用。
    pub(crate) fn available_ms(&self, kind: CanvasKind) -> f64 {
        let idx = kind as usize;
        let mut used_by_others = 0.0;
        for i in 0..CANVAS_COUNT {
            if i != idx {
                used_by_others += self.estimates_ms[i].max(self.frame_used_ms[i]);
            }
        }
        (self.budget_ms - used_by_others).max(0.0)
    }

    /// 依据真实单 chunk 耗时上限裁剪 PR 本帧 chunk 预算；无样本时不限。
    pub(crate) fn cap_chunks(
        &self,
        kind: CanvasKind,
        requested_chunks: u64,
        ms_per_chunk: f64,
    ) -> u64 {
        if requested_chunks == 0 || !ms_per_chunk.is_finite() || ms_per_chunk <= 0.0 {
            return requested_chunks;
        }
        let fit = (self.available_ms(kind) / ms_per_chunk).floor();
        if fit < 1.0 {
            // 永远至少允许 1 chunk，避免预算估计卡死完全不出帧。
            1.min(requested_chunks)
        } else {
            (fit as u64).min(requested_chunks)
        }
    }

    /// 可选预取是否还有全局余量：所有画布估计总耗时尚未达到整帧安全片。
    pub(crate) fn has_headroom(&self) -> bool {
        let total: f64 = (0..CANVAS_COUNT)
            .map(|i| self.estimates_ms[i].max(self.frame_used_ms[i]))
            .sum();
        total < self.budget_ms
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reserves_other_canvases_when_capping_chunks() {
        let mut b = SharedFrameBudget::default();
        b.begin_frame();
        b.record_gpu(CanvasKind::Ar, 4.0);
        b.record_gpu(CanvasKind::Am, 2.0);
        // 总 12.67ms - AR 4 - AM 2 = 6.67ms；每 chunk 0.02ms → ~333 chunks。
        b.record_gpu(CanvasKind::Pr, 0.02);
        let cap = b.cap_chunks(CanvasKind::Pr, 1000, 0.02);
        assert!((330..=335).contains(&cap), "cap={cap}");
        // 超过预算时至少保留 1 chunk，不冻结整帧。
        let tiny = b.cap_chunks(CanvasKind::Pr, 1000, 100.0);
        assert_eq!(tiny, 1);
        // 未测到耗时前不限制。
        let fresh = SharedFrameBudget::default();
        assert_eq!(fresh.cap_chunks(CanvasKind::Pr, 256, 0.0), 256);
    }

    #[test]
    fn has_headroom_turns_false_when_estimates_fill_budget() {
        let mut b = SharedFrameBudget::default();
        b.begin_frame();
        assert!(b.has_headroom());
        b.record_gpu(CanvasKind::Pr, 6.0);
        b.record_gpu(CanvasKind::Ar, 2.0);
        b.record_gpu(CanvasKind::Am, 1.0);
        assert!(b.has_headroom());
        b.record_gpu(CanvasKind::Am, 2.0);
        b.record_gpu(CanvasKind::Ar, 5.0);
        assert!(!b.has_headroom(), "总估计 13ms 超过 12.67ms 安全片");
    }

    #[test]
    fn same_frame_records_keep_other_canvas_complement() {
        let mut b = SharedFrameBudget::default();
        b.begin_frame();
        b.record_gpu(CanvasKind::Pr, 6.0);
        assert!((b.available_ms(CanvasKind::Ar) - 6.667).abs() < 0.01);
        b.begin_frame();
        assert!(b.available_ms(CanvasKind::Ar) > 6.6);
        assert!((b.available_ms(CanvasKind::Pr) - b.budget_ms()).abs() < 0.01);
    }
}
