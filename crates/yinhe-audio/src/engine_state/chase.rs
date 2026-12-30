//! Chase（控制状态快照）应用：seek 后恢复 CC/PitchBend/RPN 与插件参数状态。

use yinhe_mixer::PluginEvent;

use crate::channel::{ChannelState, ChaseSkip, RPN_SELECTOR_CC_MASK};
use crate::engine::AudioEngine;

impl AudioEngine {
    /// 方案 B：应用 worker 线程异步算好的 256 通道状态快照。
    /// 在 `seek_to` 之后由 renderer 收到 `ChaseResult` 时调用，恢复各通道的
    /// volume / pan / program / pitch bend / RPN 等控制器值。
    ///
    /// chase 是异步的：结果到达时渲染器可能已经 dispatch 了 seek 点之后的
    /// 实时事件（包括 seek 点同 sample 的事件）。若整体覆盖，这些新值会被
    /// 打回 seek 前的旧值（从中间小节开始播放时 PBS/PitchBend 被覆盖的根因）。
    /// 因此对 `[chase_cc_base, cc_cursor)` 区间内已 dispatch 的控制器跳过，
    /// 只补齐尚未被实时事件覆盖的状态。
    /// 构建 chase 跳过掩码：`dispatched_skip` 中自 seek 以来实际发送的控制器。
    /// dispatch 在发送每个 CC/PB/RPN/PC 事件时打点，`seek_to` 清零；
    /// 与旧实现（按 `[chase_cc_base, cc_cursor)` 区间扫描）不同，mute 期间
    /// 被越过但未发送的事件不会被误标——unmute 后 chase 能恢复这些控制器。
    pub(crate) fn chase_skip(&self) -> ChaseSkip {
        self.playback.dispatched_skip
    }

    pub(crate) fn apply_chase_result(
        &mut self,
        states: &[Option<ChannelState>; 256],
        plugin_params: &[(u8, u64, u32, f32)],
    ) {
        let skip = self.chase_skip();
        for ch in 0..256u32 {
            let dense = self.channel_layout.dense_for(ch as usize);
            if dense == u32::MAX {
                continue;
            }
            // 无事件通道（如被 mute 轨独占的通道）不触碰：保持当前状态不重置。
            let Some(state) = &states[ch as usize] else {
                continue;
            };
            // yinhe CPU 后端：同一份快照与 skip（engine 在 dispatch 时打点）。
            // 语义 RPN 重放会改写 101/100/6/38，重放后统一合并这组线协议足迹：
            // seek 后已被实时 dispatch 的 CC 取后端现值，其余取快照最终值。
            {
                let ch_idx = ch as usize;
                let mut events: Vec<yinhe_synth::ControlEvent> = Vec::new();
                for ev in &state.events_to_send(ch_idx, &skip) {
                    events.extend_from_slice(
                        crate::synth_events::to_backend_control_events(ev).as_slice(),
                    );
                }
                let dirty = skip.cc_mask[ch_idx] & RPN_SELECTOR_CC_MASK;
                let snap_footprint = state.rpn_cc_footprint();
                if dirty != 0 || snap_footprint.is_some() {
                    let saved = if dirty != 0 {
                        self.synth
                            .cpu_synth
                            .rpn_cc_footprint(dense)
                            .unwrap_or([0; 4])
                    } else {
                        [0; 4]
                    };
                    let snap = snap_footprint.unwrap_or(saved);
                    for (i, cc) in [101u8, 100, 6, 38].into_iter().enumerate() {
                        let val = if dirty & (1u128 << cc) != 0 {
                            saved[i]
                        } else {
                            snap[i]
                        };
                        events.push(yinhe_synth::ControlEvent::Raw(cc, f32::from(val)));
                    }
                }
                if !events.is_empty() {
                    self.synth.cpu_synth.apply_chase(dense, &events);
                }
            }
            // 内置音源通道处理段回填（与 xsynth 的 skip 语义一致：已被
            // dispatch 的 CC 不覆盖，避免旧值打回新值）。插件通道的 CC 由
            // 插件实例自身处理（透传语义），不经处理段。
            if (dense as usize) < self.channel_layout.midi_compacted() as usize
                && self
                    .plugins
                    .instruments
                    .get(dense as usize)
                    .is_none_or(|s| s.is_none())
                && let Some(chain) = self.mix.channel_dsp.get_mut(dense as usize)
            {
                for &cc in yinhe_dsp::cc::DSP_CHANNEL_CCS {
                    if skip.cc_mask[ch as usize] & (1u128 << cc) == 0 {
                        chain.apply_cc(cc, f32::from(state.dsp_cc_value(cc)));
                    }
                }
            }
        }
        // 插件参数 chase：seek 后插件已 reset（值丢失），把目标位置的
        // lane 值写回**对应 uid 的**乐器实例（归一化值，下一块 process 生效）。
        for &(ch, uid, param_id, value) in plugin_params {
            let dense = self.channel_layout.dense_for(ch as usize);
            if dense == u32::MAX {
                continue;
            }
            if let Some(Some(src)) = self.plugins.instruments.get_mut(dense as usize)
                && let Some(p) = src.chain.iter_mut().find(|p| p.slot_id == uid)
            {
                p.params.push(PluginEvent::ParamValue {
                    time: 0,
                    param_id,
                    value: f64::from(value),
                });
            }
        }
    }
}
