//! 状态栏帧率统计：主窗口单调时钟窗口计数，而不是对瞬时 `1/dt` 做 EMA。
//!
//! 只在根窗口每次绘制提交前的探针记录（`App::output_hook`），并区分：
//! - 连续呈现：上一 pass 请求了立即重绘，按实际单调时长计算最近窗口帧率；
//! - 空闲恢复 / 反应式刷新：上一 pass 没有请求立即重绘，清空样本并保留上次数值；
//! - 隐藏 / 多窗口：非根 viewport 不进入探针，窗口隐藏时通过 `pause` 清空样本。
//!
//! 结果表示应用向主窗口提交呈现的节奏，不等同于显示器实际显示帧率。

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// 最近多少真实时间内的帧间隔用于计算 FPS。
const RATE_WINDOW: Duration = Duration::from_millis(500);

#[derive(Default)]
pub(crate) struct FrameRateMeter {
    /// 连续呈现链上的探针时间，前端保留一个跨越窗口边界的锚点。
    samples: VecDeque<Instant>,
    fps: f32,
}

impl FrameRateMeter {
    pub(crate) fn fps(&self) -> f32 {
        self.fps
    }

    /// 窗口隐藏/切走时清空统计样本，保留上一次有效显示值。
    pub(crate) fn pause(&mut self) {
        self.samples.clear();
    }

    /// 记录一次主窗口提交探针。
    ///
    /// `continuous`: 上一 pass 是否请求了立即重绘。为 false 表示本帧来自空闲恢复
    /// 或反应式刷新，不能拿它与上一帧的时间差当作连续呈现帧间隔。
    pub(crate) fn record_frame(&mut self, now: Instant, continuous: bool) {
        if !continuous {
            // 空闲恢复/反应式刷新：重新开始采样，保留上次数值，避免把休眠时间
            // 误算成低帧率，也避免旧样本影响恢复后的连续统计。
            self.samples.clear();
            self.samples.push_back(now);
            return;
        }

        self.samples.push_back(now);
        // 保留一个位于窗口起点之前的锚点，窗口内帧间隔数量 = len - 1。
        while self.samples.len() >= 3 {
            let Some(&second) = self.samples.get(1) else {
                break;
            };
            if now.saturating_duration_since(second) >= RATE_WINDOW {
                self.samples.pop_front();
            } else {
                break;
            }
        }

        let Some(&oldest) = self.samples.front() else {
            return;
        };
        let elapsed = now.saturating_duration_since(oldest);
        let intervals = self.samples.len().saturating_sub(1);
        if elapsed >= RATE_WINDOW && intervals > 0 {
            self.fps = intervals as f32 / elapsed.as_secs_f32();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(
        meter: &mut FrameRateMeter,
        start: Instant,
        intervals_ms: &[f64],
        continuous: bool,
    ) -> f32 {
        let mut t = start;
        let mut last = meter.fps();
        for &ms in intervals_ms {
            t += Duration::from_secs_f64(ms / 1000.0);
            meter.record_frame(t, continuous);
            last = meter.fps();
        }
        last
    }

    #[test]
    fn steady_60hz_reports_60() {
        let mut meter = FrameRateMeter::default();
        let start = Instant::now();
        let intervals = vec![1000.0 / 60.0; 180];
        let fps = feed(&mut meter, start, &intervals, true);
        assert!((fps - 60.0).abs() < 0.5, "60Hz -> {fps}");
    }

    #[test]
    fn steady_120hz_reports_120() {
        let mut meter = FrameRateMeter::default();
        let start = Instant::now();
        let intervals = vec![1000.0 / 120.0; 360];
        let fps = feed(&mut meter, start, &intervals, true);
        assert!((fps - 120.0).abs() < 1.0, "120Hz -> {fps}");
    }

    #[test]
    fn long_short_alternating_frames_average_to_60_without_spike() {
        let mut meter = FrameRateMeter::default();
        let start = Instant::now();
        // 32.33ms 长帧 + 1ms 回补帧 = 33.33ms / 2 帧 = 60Hz。
        let mut t = start;
        let mut min_seen = f32::MAX;
        let mut max_seen: f32 = 0.0;
        for _ in 0..240 {
            for ms in [32.33, 1.0] {
                t += Duration::from_secs_f64(ms / 1000.0);
                meter.record_frame(t, true);
                let fps = meter.fps();
                if fps > 0.0 {
                    min_seen = min_seen.min(fps);
                    max_seen = max_seen.max(fps);
                }
            }
        }
        let fps = meter.fps();
        assert!((fps - 60.0).abs() < 2.0, "long-short -> {fps}");
        assert!(
            (57.0..65.0).contains(&min_seen) && max_seen < 65.0,
            "长短帧交替应按窗口平均在 60 附近，不应出现瞬时 100~200 FPS 尖峰: {min_seen}..{max_seen}"
        );
    }

    #[test]
    fn idle_resume_resets_window_without_low_fps_or_stale_spike() {
        let mut meter = FrameRateMeter::default();
        let start = Instant::now();
        let steady = vec![1000.0 / 60.0; 120];
        let before = feed(&mut meter, start, &steady, true);
        assert!((before - 60.0).abs() < 0.5);
        let last = start + Duration::from_secs_f64(steady.iter().sum::<f64>() / 1000.0);

        // 空闲 10 秒后由输入唤醒：本帧是反应式刷新，不参与连续帧率。
        let wake = last + Duration::from_secs(10);
        meter.record_frame(wake, false);
        assert!(
            (meter.fps() - before).abs() < 0.01,
            "空闲唤醒不应把 10s 休眠算成低帧率或尖峰: {}",
            meter.fps()
        );

        // 恢复连续 60Hz 后，统计窗口重新稳定到 60。
        let resumed = feed(&mut meter, wake, &vec![1000.0 / 60.0; 120], true);
        assert!((resumed - 60.0).abs() < 0.5, "resume -> {resumed}");
    }

    #[test]
    fn pause_clears_window_and_keeps_last_value() {
        let mut meter = FrameRateMeter::default();
        let start = Instant::now();
        let fps = feed(&mut meter, start, &vec![1000.0 / 60.0; 120], true);
        assert!((fps - 60.0).abs() < 0.5);
        meter.pause();
        assert_eq!(meter.samples.len(), 0);
        assert!((meter.fps() - fps).abs() < 0.01);
    }
}
