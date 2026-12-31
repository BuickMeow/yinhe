//! 内置音源通道处理段（CC7/10/11）：Gain → Pan。
//!
//! 音源输出之后、混音台 insert 链之前统一处理；主引擎 `AudioEngine` 与
//! 无头离线导出 `yinhe-cli render` 共用本实现，保证同一份 CC7/CC11/CC10
//! 曲线、斜坡与默认值行为。

use yinhe_mixer::InsertProcessor;

use super::gain::ChannelGain;
use super::pan::ChannelPan;

/// 单个 dense 通道的 DSP 处理段（Gain → Pan，顺序即处理顺序）。
pub struct ChannelDspChain {
    gain: ChannelGain,
    pan: ChannelPan,
}

impl ChannelDspChain {
    pub fn new(sample_rate: u32) -> Self {
        Self {
            gain: ChannelGain::new(sample_rate),
            pan: ChannelPan::new(sample_rate),
        }
    }

    /// 应用一条通道级 CC（`value` 为 0..127 的 f32，不量化）。7/11 → Gain、
    /// 10 → Pan，各模块自行过滤无关 CC。
    pub fn apply_cc(&mut self, cc: u8, value: f32) {
        self.gain.apply_cc(cc, value);
        self.pan.apply_cc(cc, value);
    }

    /// 处理一个块的立体声采样（就地）。
    pub fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        self.gain.process(left, right);
        self.pan.process(left, right);
    }

    /// 任意位置起播时恢复通道 DSP 默认值（Volume/Expression=127、Pan=64），
    /// 随后由 chase 快照写回目标位置的有效控制器值。
    pub fn reset(&mut self) {
        self.gain.reset();
        self.pan.reset();
    }

    /// CC121 Reset All Controllers：重置声像与表情，保留音量（CC7）。
    pub fn reset_controllers(&mut self) {
        self.apply_cc(10, 64.0);
        self.apply_cc(11, 127.0);
    }

    /// 暂停/停止时把待发参数送达（与 insert 的同名语义一致）。
    pub fn flush_pending_params(&mut self, position_samples: u64) {
        self.gain.flush_pending_params(position_samples);
        self.pan.flush_pending_params(position_samples);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// CC7 经通道处理段衰减：输出相对"未调链"的比例等于 `(v/127)^2`
    /// （相对比较，隔离 Pan 中心的固定等功率增益）。
    #[test]
    fn gain_cc_scales_output() {
        let mut base = ChannelDspChain::new(48_000);
        let mut bl = [1.0f32; 4096];
        let mut br = [1.0f32; 4096];
        base.process(&mut bl, &mut br);

        let mut chain = ChannelDspChain::new(48_000);
        chain.apply_cc(7, 64.0);
        let mut l = [1.0f32; 4096];
        let mut r = [1.0f32; 4096];
        chain.process(&mut l, &mut r);

        let expect = (64.0f32 / 127.0).powi(2);
        let ratio_l = l[4095] / bl[4095];
        assert!(
            (ratio_l - expect).abs() < 1e-3,
            "左声道相对衰减应约 {expect}，实际 {ratio_l}"
        );
        let ratio_r = r[4095] / br[4095];
        assert!((ratio_r - expect).abs() < 1e-3);
    }

    /// seek 后 reset 恢复默认值（Volume/Expression=127、Pan=64），不保留旧
    /// 控制器值；chase 快照随后写回目标位置有效值。
    #[test]
    fn reset_restores_channel_dsp_defaults() {
        let mut chain = ChannelDspChain::new(48_000);
        chain.apply_cc(7, 64.0);
        chain.apply_cc(11, 32.0);
        chain.apply_cc(10, 127.0);
        chain.reset();
        let mut l = [1.0f32; 4096];
        let mut r = [1.0f32; 4096];
        chain.process(&mut l, &mut r);
        let (gl, gr) = yinhe_types::midi_value::pan_gains_norm(64.0 / 127.0);
        assert!((l[4095] - gl).abs() < 1e-4, "left {}", l[4095]);
        assert!((r[4095] - gr).abs() < 1e-4, "right {}", r[4095]);

        // CC121 保留音量、重置表情与声像。
        let mut chain = ChannelDspChain::new(48_000);
        chain.apply_cc(7, 64.0);
        chain.apply_cc(11, 20.0);
        chain.reset_controllers();
        let mut l = [1.0f32; 4096];
        let mut r = [1.0f32; 4096];
        chain.process(&mut l, &mut r);
        let expect = (64.0f32 / 127.0).powi(2);
        let (gl, gr) = yinhe_types::midi_value::pan_gains_norm(64.0 / 127.0);
        assert!((l[4095] - expect * gl).abs() < 1e-3);
        assert!((r[4095] - expect * gr).abs() < 1e-3);
    }
}
