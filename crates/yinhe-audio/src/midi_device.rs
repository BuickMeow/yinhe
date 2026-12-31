//! 设备级 MIDI 语义状态机（GM / GS / XG 模式、Rhythm Part 与系统级配置）。
//!
//! 只承载稀疏、通道/系统级的设备协议状态（不进入 Voice 或音符结构）：
//! - 实时播放：由 `dispatch` 的 `sysex_cursor` 按 tick 顺序喂入 SysEx；
//! - 途中起播（seek/循环定位）：按 `< current_tick` 的 SysEx 前缀顺序重放重建状态表，
//!   并把最终 Rhythm Part 表统一应用到音源，不依赖异步 chase，也不扫描音符桶。

use crate::engine::AudioEngine;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DeviceMode {
    Gm,
    Gs,
    Xg,
}

/// 播放时间线上的 SysEx（预存归属 port，避免播放/重放时反复查轨道表）。
#[derive(Clone, Debug)]
pub(crate) struct PlaySysex {
    pub(crate) tick: u32,
    pub(crate) track: u16,
    pub(crate) port: u8,
    pub(crate) data: Vec<u8>,
}

/// 设备状态机解释一条 SysEx 后需要应用到音源引擎的动作。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DeviceEffect {
    /// 设置某全局通道（port*16 + ch）的鼓组/旋律模式（true=鼓组，false=旋律）。
    Percussion { channel: u8, on: bool },
    /// 向某全局通道发送一条原始 CC（GS SysEx Part 的 Bank/Program 参数映射）。
    ChannelCc { channel: u8, cc: u8, value: u8 },
    /// 系统级复位（GM System On / GS Reset / XG System On）：对掩码覆盖的 port 下全部
    /// 通道复位控制器（CC121）并按当前默认 Rhythm Part 表重设鼓组。
    ResetControllers { port_mask: u16 },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DeviceState {
    pub(crate) mode: DeviceMode,
    /// 按全局通道（`port * 16 + ch`）索引的 Rhythm Map：0=Off(旋律)，1=Map 1，2=Map 2。
    pub(crate) rhythm_map: [u8; 256],
}

impl Default for DeviceState {
    fn default() -> Self {
        Self {
            mode: DeviceMode::Gm,
            rhythm_map: default_rhythm_map(),
        }
    }
}

fn default_rhythm_map() -> [u8; 256] {
    let mut map = [0u8; 256];
    for port in 0..16usize {
        // GM/GS 默认只有通道 10（0-based 索引 9）为打击乐声部。
        map[port * 16 + 9] = 1;
    }
    map
}

/// GS 地址块 `40 1x` 的低 4 位 `x` → 0-based 声部 MIDI 通道：
/// `0 → 9 (CH10)`、`1..=9 → 0..=8 (CH1..CH9)`、`A..F → 10..15 (CH11..CH16)`。
pub(crate) fn gs_part_x_to_channel(x: u8) -> Option<u8> {
    match x {
        0 => Some(9),
        1..=9 => Some(x - 1),
        10..=15 => Some(x),
        _ => None,
    }
}

/// Roland GS DT1（`41 dev 42 12`）消息校验：地址+数据之和的补码等于校验和字节。
fn roland_checksum_ok(body: &[u8]) -> bool {
    if body.len() < 6 {
        return false;
    }
    let data = &body[4..body.len() - 1];
    let sum: u32 = data.iter().map(|&b| u32::from(b & 0x7F)).sum();
    let expected = (0x80u32.wrapping_sub(sum & 0x7F)) & 0x7F;
    u32::from(body[body.len() - 1]) == expected
}

impl DeviceState {
    /// 消费一条 SMF SysEx 载荷（不含 `F0` 状态字节；末尾 `F7` 自动剥离）。
    ///
    /// 更新内部模式与 Rhythm Part 表，并返回需要应用到音源的控制效果。
    /// 未知/非官方帧不修改任何状态，返回空 Vec（数据本身已在模型与导出链路无损保留）。
    pub(crate) fn handle_sysex(&mut self, port: u8, data: &[u8]) -> Vec<DeviceEffect> {
        let body = data.strip_suffix(&[0xF7]).unwrap_or(data);
        // GM1 System On (`7E dev 09 01`) / GM2 System On (`09 03`)：复位为 GM 默认
        if matches!(body, [0x7E, _, 0x09, 0x01] | [0x7E, _, 0x09, 0x03]) {
            self.mode = DeviceMode::Gm;
            self.rhythm_map = default_rhythm_map();
            return vec![DeviceEffect::ResetControllers { port_mask: 0xFFFF }];
        }

        // Yamaha XG System On (`43 1n 4C 00 00 7E 00`) / XG Reset (`00 00 7F 00`)
        if body.len() == 7
            && body[0] == 0x43
            && (0x10..=0x1F).contains(&body[1])
            && body[2] == 0x4C
            && body[3] == 0x00
            && body[4] == 0x00
            && (body[5] == 0x7E || body[5] == 0x7F)
            && body[6] == 0x00
        {
            self.mode = DeviceMode::Xg;
            self.rhythm_map = default_rhythm_map();
            return vec![DeviceEffect::ResetControllers { port_mask: 0xFFFF }];
        }

        // Roland GS DT1：`41 dev 42 12 addr0 addr1 addr2 value sum`
        if body.len() == 9
            && body[0] == 0x41
            && body[2] == 0x42
            && body[3] == 0x12
            && roland_checksum_ok(body)
        {
            let addr = [body[4], body[5], body[6]];
            let value = body[7];
            // GS Reset（Mode Select 40 00 7F = 00）：进入 GS 并恢复 GS 默认鼓组声部
            if addr == [0x40, 0x00, 0x7F] && value == 0x00 {
                self.mode = DeviceMode::Gs;
                self.rhythm_map = default_rhythm_map();
                return vec![DeviceEffect::ResetControllers { port_mask: 0xFFFF }];
            }
            // GS Part 块 `40 1x`：低 4 位 x 映射声部通道
            if addr[0] == 0x40
                && (0x10..=0x1F).contains(&addr[1])
                && let Some(ch_local) = gs_part_x_to_channel(addr[1] & 0x0F)
            {
                let global_ch = ((port & 0x0F) as usize) * 16 + ch_local as usize;
                match addr[2] {
                    // 15H: Use for Rhythm Part（00=Off, 01=Map 1, 02=Map 2）
                    0x15 if value <= 2 => {
                        self.rhythm_map[global_ch] = value;
                        return vec![DeviceEffect::Percussion {
                            channel: global_ch as u8,
                            on: value != 0,
                        }];
                    }
                    // 00H: Part Bank Select MSB（Variation）→ CC0
                    0x00 if value < 128 => {
                        return vec![DeviceEffect::ChannelCc {
                            channel: global_ch as u8,
                            cc: 0,
                            value,
                        }];
                    }
                    // 01H: Part Bank Select LSB → CC32
                    0x01 if value < 128 => {
                        return vec![DeviceEffect::ChannelCc {
                            channel: global_ch as u8,
                            cc: 32,
                            value,
                        }];
                    }
                    // 02H: Part Program Change → 程序变更（bank 已设则走通道 PC）
                    0x02 if value < 128 => {
                        return vec![DeviceEffect::ChannelCc {
                            channel: global_ch as u8,
                            cc: 0xFF, // 由引擎识别为 ProgramChange 而非 Raw CC
                            value,
                        }];
                    }
                    _ => {}
                }
            }
        }
        Vec::new()
    }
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

    /// 实时播放一条未 mute 的 SysEx：经设备状态机解释并把效果投递到音源事件队列。
    pub(crate) fn apply_device_sysex(&mut self, port: u8, data: &[u8], sample: u64) {
        let effects = self.playback.device_state.handle_sysex(port, data);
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

#[cfg(test)]
mod tests {
    use super::*;

    fn roland_dt1(addr: [u8; 3], value: u8) -> Vec<u8> {
        let sum: u32 = addr.iter().map(|&b| u32::from(b)).sum::<u32>() + u32::from(value);
        let chk = (0x80u32.wrapping_sub(sum & 0x7F)) & 0x7F;
        vec![
            0x41, 0x10, 0x42, 0x12, addr[0], addr[1], addr[2], value, chk as u8, 0xF7,
        ]
    }

    #[test]
    fn gs_part_address_channel_mapping_matches_roland_layout() {
        // x=0→CH10(idx9)，x=1..9→CH1..9(idx0..8)，x=A..F→CH11..16(idx10..15)
        assert_eq!(gs_part_x_to_channel(0), Some(9));
        assert_eq!(gs_part_x_to_channel(1), Some(0));
        assert_eq!(gs_part_x_to_channel(9), Some(8));
        assert_eq!(gs_part_x_to_channel(10), Some(10));
        assert_eq!(gs_part_x_to_channel(15), Some(15));
        assert_eq!(gs_part_x_to_channel(16), None);
    }

    #[test]
    fn mode_switches_and_rhythm_map_reset_rules() {
        let mut d = DeviceState::default();
        // CH11 (part x=A) Map 2
        let eff = d.handle_sysex(0, &roland_dt1([0x40, 0x1A, 0x15], 2));
        assert_eq!(
            eff,
            vec![DeviceEffect::Percussion {
                channel: 10,
                on: true
            }]
        );
        assert_eq!(d.rhythm_map[10], 2);
        // CH10 (part x=0) Off
        d.handle_sysex(0, &roland_dt1([0x40, 0x10, 0x15], 0));
        assert_eq!(d.rhythm_map[9], 0);
        // GM System On 复位 Rhythm Part 到默认（仅 CH10）
        d.handle_sysex(0, &[0x7E, 0x7F, 0x09, 0x01, 0xF7]);
        assert_eq!(d.mode, DeviceMode::Gm);
        assert_eq!(d.rhythm_map[10], 0);
        assert_eq!(d.rhythm_map[9], 1);
        assert_eq!(d.rhythm_map[0], 0);
        // GS Reset 后保持 GS 模式与默认表
        d.handle_sysex(0, &roland_dt1([0x40, 0x00, 0x7F], 0));
        assert_eq!(d.mode, DeviceMode::Gs);
        assert_eq!(d.rhythm_map[9], 1);
        // 非 Yamaha 厂商或校验和错误的帧不影响模式
        d.handle_sysex(0, &[0x7F, 0x7F, 0x04, 0x01, 0x00, 0x7F, 0xF7]);
        assert_eq!(d.mode, DeviceMode::Gs);
        d.handle_sysex(0, &[0x43, 0x10, 0x4C, 0x00, 0x00, 0x7E, 0x00, 0xF7]);
        assert_eq!(d.mode, DeviceMode::Xg);
        d.handle_sysex(
            0,
            &[0x41, 0x10, 0x42, 0x12, 0x40, 0x00, 0x7F, 0x00, 0x00, 0xF7],
        );
        assert_eq!(d.mode, DeviceMode::Xg);
    }

    #[test]
    fn gs_part_bank_and_program_sysex_emit_channel_cc_and_pc() {
        let mut d = DeviceState::default();
        // x=1 → CH1 (index 0)，bank MSB=8
        assert_eq!(
            d.handle_sysex(0, &roland_dt1([0x40, 0x11, 0x00], 8)),
            vec![DeviceEffect::ChannelCc {
                channel: 0,
                cc: 0,
                value: 8
            }]
        );
        assert_eq!(
            d.handle_sysex(0, &roland_dt1([0x40, 0x11, 0x02], 16)),
            vec![DeviceEffect::ChannelCc {
                channel: 0,
                cc: 0xFF,
                value: 16
            }]
        );
        // port 1 的声部映射到全局通道 port*16 + ch
        assert_eq!(
            d.handle_sysex(1, &roland_dt1([0x40, 0x1A, 0x15], 1)),
            vec![DeviceEffect::Percussion {
                channel: 26,
                on: true
            }]
        );
        assert_eq!(d.rhythm_map[26], 1);
    }
}
