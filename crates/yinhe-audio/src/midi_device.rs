//! 设备级 MIDI 语义在音源/引擎侧的应用。
//!
//! 纯协议状态机 `DeviceState` / `DeviceEffect` 位于 `yinhe_types::midi_interpret`，
//! 与 `yinhe-cli render` 共用同一份 SysEx 解释，避免 GUI 播放与 CLI 导出两套语义。

#[cfg(test)]
pub(crate) use yinhe_types::midi_interpret::DeviceMode;
pub(crate) use yinhe_types::midi_interpret::{DeviceEffect, DeviceState};

use yinhe_core::YinModel;

use crate::engine::AudioEngine;

/// 播放时间线上的 SysEx（预存归属 port/status，零拷贝共享载荷）。
#[derive(Clone, Debug)]
pub(crate) struct PlaySysex {
    pub(crate) tick: u32,
    pub(crate) track: u16,
    pub(crate) port: u8,
    pub(crate) status: u8,
    /// 源轨同 tick 稀疏秩序序号（1 起；0 = 默认规范顺序）。
    pub(crate) order_rank: u32,
    pub(crate) data: std::sync::Arc<[u8]>,
}

/// 在准备线程/加载路径构建播放时间线：排序、解析所属 port，载荷转 Arc
/// 共享，音频回调只安装 Arc 指针，不做逐条载荷复制。
pub(crate) fn build_sysex_timeline(model: &YinModel) -> std::sync::Arc<Vec<PlaySysex>> {
    // 按 (tick, track) 稳定排序后，为每轨同 tick SysEx 计算出现序号，
    // 再映射到源轨 TickOrder 的 SysEx token 位置（与 CC/PC/音符共用秩序）。
    let mut events: Vec<&yinhe_core::SysexEvent> = model.sysex_events.iter().collect();
    events.sort_by_key(|e| (e.tick, e.track));
    let mut sorted: Vec<PlaySysex> = Vec::with_capacity(events.len());
    let mut prev_key: Option<(u32, u16)> = None;
    let mut ordinal = 0u16;
    for e in events {
        let key = (e.tick, e.track);
        if prev_key == Some(key) {
            ordinal = ordinal.saturating_add(1);
        } else {
            prev_key = Some(key);
            ordinal = 0;
        }
        let port = model
            .tracks
            .get(usize::from(e.track))
            .map(|t| t.port)
            .unwrap_or(0);
        let token = yinhe_core::OrderAux::SysEx { ordinal };
        let order_rank = model.tracks.get(usize::from(e.track)).map_or(0, |t| {
            crate::audio_model::track_order_rank(t, e.tick, token)
        });
        sorted.push(PlaySysex {
            tick: e.tick,
            track: e.track,
            port,
            status: e.status,
            order_rank,
            data: std::sync::Arc::from(e.data.as_slice()),
        });
    }
    std::sync::Arc::new(sorted)
}

/// 工程初态设备状态：GM 约定 + 通道默认鼓属性（时间线之前）。
pub(crate) fn model_device_state(model: &YinModel) -> DeviceState {
    let mut state = DeviceState::default();
    for (ch, slot) in state.rhythm_map.iter_mut().enumerate() {
        if let Some(on) = model.channel_drum_default(ch) {
            *slot = if on { 1 } else { 0 };
        }
    }
    state
}

/// 重放 [0, tick] 前缀的设备 SysEx，计算跳过指定手动静音轨后的设备状态。
/// 供旁通/取消旁通 Setup 轨时按端口重算设备模式与 Rhythm Map，不扫描全曲音符。
pub(crate) fn replay_device_state_at(
    model: &yinhe_core::YinModel,
    tick: u32,
    skip_track: &[bool],
) -> DeviceState {
    let mut order: Vec<usize> = (0..model.sysex_events.len())
        .filter(|&i| model.sysex_events[i].tick <= tick)
        .collect();
    order.sort_by_key(|&i| {
        let e = &model.sysex_events[i];
        (e.tick, e.track, i)
    });
    let mut state = model_device_state(model);
    for i in order {
        let e = &model.sysex_events[i];
        let ti = usize::from(e.track);
        if skip_track.get(ti).copied().unwrap_or(false) {
            continue;
        }
        let port = model.tracks.get(ti).map(|t| t.port).unwrap_or(0);
        state.handle_sysex_event(port, e.status, &e.data);
    }
    state
}

impl AudioEngine {
    /// 将 `DeviceState` 当前 Rhythm Part 表同步应用到所有有 dense 映射的全局通道。
    /// 用于 seek 重放前缀后一次性落状态（避免逐条重放历史动作）。
    pub(crate) fn apply_device_rhythm_state(&mut self, sample: u64) {
        for global in 0..256usize {
            let dense = self.channel_layout.dense_for(global);
            if dense == u32::MAX {
                continue;
            }
            let on = self.playback.device_state.rhythm_map[global] != 0;
            self.synth
                .cpu_synth
                .send_event(yinhe_synth::SynthEvent::Control {
                    sample,
                    channel: dense as u8,
                    event: yinhe_synth::ControlEvent::PercussionMode(on),
                });
        }
    }

    /// 把设备状态机解释出的控制效果投递到音源事件队列（实时线程与测试共用）。
    pub(crate) fn apply_device_effects(&mut self, effects: Vec<DeviceEffect>, sample: u64) {
        for eff in effects {
            match eff {
                DeviceEffect::Percussion { channel, on } => {
                    let dense = self.channel_layout.dense_for(usize::from(channel));
                    if dense != u32::MAX {
                        self.synth
                            .cpu_synth
                            .send_event(yinhe_synth::SynthEvent::Control {
                                sample,
                                channel: dense as u8,
                                event: yinhe_synth::ControlEvent::PercussionMode(on),
                            });
                    }
                }
                DeviceEffect::ChannelCc { channel, cc, value } => {
                    let dense = self.channel_layout.dense_for(usize::from(channel));
                    if dense == u32::MAX {
                        continue;
                    }
                    let ev = if cc == 0xFF {
                        yinhe_synth::ControlEvent::ProgramChange(value)
                    } else {
                        yinhe_synth::ControlEvent::Raw(cc, f32::from(value))
                    };
                    self.synth
                        .cpu_synth
                        .send_event(yinhe_synth::SynthEvent::Control {
                            sample,
                            channel: dense as u8,
                            event: ev,
                        });
                }
                DeviceEffect::ResetControllers { port_mask } => {
                    for p in 0..16usize {
                        if port_mask & (1u16 << p) == 0 {
                            continue;
                        }
                        for c in 0..16usize {
                            let g = p * 16 + c;
                            let dense = self.channel_layout.dense_for(g);
                            if dense == u32::MAX {
                                continue;
                            }
                            // 复用音源层 CC121（保留 bank/program 并复位 CC/RPN/PB 与活跃 voice），
                            // 随后按重置后的 Rhythm Part 表重设鼓组。
                            self.synth
                                .cpu_synth
                                .send_event(yinhe_synth::SynthEvent::Control {
                                    sample,
                                    channel: dense as u8,
                                    event: yinhe_synth::ControlEvent::Raw(121, 0.0),
                                });
                            let on = self.playback.device_state.rhythm_map[g] != 0;
                            self.synth
                                .cpu_synth
                                .send_event(yinhe_synth::SynthEvent::Control {
                                    sample,
                                    channel: dense as u8,
                                    event: yinhe_synth::ControlEvent::PercussionMode(on),
                                });
                        }
                    }
                }
            }
        }
    }
}
