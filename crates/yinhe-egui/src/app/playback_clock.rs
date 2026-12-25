//! 播放头连续时钟估计。
//!
//! 音频回调按设备缓冲块更新 `sample_position()`（通常 128~2048 样本一块），
//! UI 帧率与回调频率无关。若每次看到采样位置变化就直接把播放头跳到新值，
//! 画面位移会按缓冲块量化成一张一弛的抖动（judder）。
//!
//! 这里把「音频消费位置」当作权威相位、把单调墙钟当作帧间推进源：
//! - 帧间按墙钟连续外推，保证每个 UI 帧的位移平滑；
//! - 音频位置更新时只按指数比例修正相位误差，不直接跳到块边界；
//! - 检测到回退（循环回绕）或大幅前跳（seek）时立即重新锚定；
//! - 音频没有更新时继续按墙钟外推，上游仍可钳制到 producer 位置。

use std::time::Instant;

/// 相位误差超过该阈值（秒）视为真实跳变，立即重新锚定而不是缓慢追赶。
const RESYNC_THRESHOLD_SECS: f64 = 0.25;
/// 相位校正时间常数（秒）：约 80ms 收敛，既消除块量化抖动又不明显拖慢跟随。
const PHASE_TAU_SECS: f64 = 0.08;

/// 连续播放头时钟：输入音频消费采样位置，输出当前帧估计采样位置。
#[derive(Clone, Debug)]
pub(crate) struct PlaybackClock {
    sample_rate: f64,
    initialized: bool,
    estimate: f64,
    reference_time: Instant,
    last_observed: u64,
}

impl PlaybackClock {
    pub(crate) fn new(sample_rate: f64) -> Self {
        let sr = if sample_rate.is_finite() && sample_rate > 0.0 {
            sample_rate
        } else {
            48_000.0
        };
        Self {
            sample_rate: sr,
            initialized: false,
            estimate: 0.0,
            reference_time: Instant::now(),
            last_observed: 0,
        }
    }

    /// 推进到 `now` 并融合 `observed_sample`；返回平滑后的估计采样位置。
    pub(crate) fn update(&mut self, observed_sample: u64, now: Instant) -> f64 {
        if !self.initialized {
            self.initialized = true;
            self.estimate = observed_sample as f64;
            self.reference_time = now;
            self.last_observed = observed_sample;
            return self.estimate;
        }

        let dt = now
            .saturating_duration_since(self.reference_time)
            .as_secs_f64();
        let predicted = self.estimate + dt * self.sample_rate;
        self.reference_time = now;
        self.estimate = predicted;

        if observed_sample == self.last_observed {
            return self.estimate.max(0.0);
        }

        let observed = observed_sample as f64;
        let error = observed - predicted;
        // 回退（循环回绕/回跳）或大幅前跳（seek/换工程）必须立即重建锚点，
        // 不能在几十毫秒内快速滑过去。
        if observed_sample < self.last_observed
            || error.abs() > RESYNC_THRESHOLD_SECS * self.sample_rate
        {
            self.estimate = observed;
            self.last_observed = observed_sample;
            return self.estimate.max(0.0);
        }

        // 只在音频位置真正更新时做相位修正；帧间保持纯墙钟外推，避免把
        // 回调节奏再次带入画面速度。
        let alpha = if dt <= 0.0 {
            1.0
        } else {
            1.0 - (-dt / PHASE_TAU_SECS).exp()
        };
        self.estimate = predicted + error * alpha;
        self.last_observed = observed_sample;
        self.estimate.max(0.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// 旧实现：采样位置变了就直接重锚，作为对照。
    fn old_anchor_interpolate(
        anchor: &mut Option<(u64, Instant)>,
        engine_sample: u64,
        now: Instant,
        sr: f64,
    ) -> f64 {
        match *anchor {
            Some((anchor_sample, anchor_time)) if engine_sample == anchor_sample => {
                anchor_sample as f64 + now.saturating_duration_since(anchor_time).as_secs_f64() * sr
            }
            _ => {
                *anchor = Some((engine_sample, now));
                engine_sample as f64
            }
        }
    }

    #[test]
    fn smooths_quantized_audio_callback_steps() {
        let sr = 48_000.0_f64;
        let ui_step = Duration::from_secs_f64(1.0 / 60.0);
        let block_samples = 512u64;
        let cb_period = block_samples as f64 / sr;
        let base = Instant::now();
        let mut clock = PlaybackClock::new(sr);
        let mut old_anchor = None;
        let expected_step = 1.0 / 60.0 * sr;

        let mut new_outputs = Vec::new();
        let mut old_outputs = Vec::new();
        let mut observed_at = Vec::new();
        for i in 0..180u32 {
            let t = ui_step * i;
            let now = base + t;
            let callbacks = (t.as_secs_f64() / cb_period).floor() as u64;
            let observed = callbacks * block_samples;
            observed_at.push(observed as f64);
            new_outputs.push(clock.update(observed, now));
            old_outputs.push(old_anchor_interpolate(&mut old_anchor, observed, now, sr));
        }

        let deviation = |outputs: &[f64]| -> f64 {
            outputs
                .windows(2)
                .skip(5) // 跳过启动收敛
                .map(|w| ((w[1] - w[0]) - expected_step).abs())
                .fold(0.0_f64, f64::max)
        };
        let old_dev = deviation(&old_outputs);
        let new_dev = deviation(&new_outputs);
        assert!(
            old_dev > 200.0,
            "旧重锚实现应呈现明显块步进，实际最大偏差 {old_dev}"
        );
        assert!(
            new_dev < old_dev / 4.0,
            "连续估计应显著降低帧间位移波动：old={old_dev} new={new_dev}"
        );
        assert!(new_dev < 80.0, "帧间位移偏差应小于约 1.7ms：{new_dev}");
        // 长期相位不能明显偏离真实音频位置。
        let last_new = *new_outputs.last().unwrap_or(&0.0);
        let last_observed = *observed_at.last().unwrap_or(&0.0);
        assert!(
            (last_new - last_observed).abs() < 900.0,
            "估计值应贴近音频真实位置: new={last_new} observed={last_observed}"
        );
    }

    #[test]
    fn resets_immediately_on_loop_wrap_and_forward_seek() {
        let sr = 48_000.0;
        let base = Instant::now();
        let mut clock = PlaybackClock::new(sr);
        assert_eq!(clock.update(48_000, base), 48_000.0);
        // 小幅正常推进：平滑融合而非直接跳变。
        let normal = clock.update(48_512, base + Duration::from_millis(10));
        assert!((normal - 48_512.0).abs() < 100.0);

        // 循环回绕：采样位置回退 → 立即锚定。
        let wrapped = clock.update(1_000, base + Duration::from_millis(20));
        assert_eq!(wrapped, 1_000.0);

        // 大幅前跳（seek）：立即锚定。
        let seeked = clock.update(500_000, base + Duration::from_millis(30));
        assert_eq!(seeked, 500_000.0);
    }

    #[test]
    fn holds_wall_clock_extrapolation_when_audio_position_unchanged() {
        let sr = 48_000.0;
        let base = Instant::now();
        let mut clock = PlaybackClock::new(sr);
        assert_eq!(clock.update(10_000, base), 10_000.0);
        let next = clock.update(10_000, base + Duration::from_millis(10));
        assert!((next - 10_480.0).abs() < 0.01);
    }
}
