//! MIDI 线协议 RPN/NRPN 解释器（全 workspace 唯一实现）。
//!
//! 消费原始 CC 流（CC101/100 RPN 选择器、CC99/98 NRPN 选择器、CC6/38 Data Entry），
//! 维护选择器与 Data Entry 状态，输出该 CC 在 MIDI 语义中的角色：
//! - [`RpnCcOutcome::Selector`]：选择器 CC，不应当作普通音色 CC 下发或落 CC lane；
//! - [`RpnCcOutcome::DataEntry`]：属于有效 RPN/NRPN 参数的 Data Entry，已更新参数状态；
//! - [`RpnCcOutcome::PlainCc`]：普通 CC（含无有效选择器时的 CC6/38，以及 7-bit
//!   RPN 参数下的 CC38），调用方按普通 CC 处理。
//!
//! 导入层（CC → 语义 RPN lane）、音源层（CC 流 → 音源参数）与 chase 快照共用本解码器，
//! 不再各自维护选择器状态机；反向编码统一由 [`crate::automation::rpn_cc_sequence`] 负责。

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RpnMode {
    Rpn,
    Nrpn,
}

/// 一条 CC 经 RPN/NRPN 状态机解释后的去向。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RpnCcOutcome {
    Selector,
    DataEntry {
        mode: RpnMode,
        parameter: u16,
        data_msb: u8,
        data_lsb: u8,
        is_msb: bool,
    },
    PlainCc {
        controller: u8,
        value: u8,
    },
}

/// 每通道（或全局逻辑通道）的 RPN/NRPN 选择器与 Data Entry 状态。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RpnDecoder {
    mode: Option<RpnMode>,
    msb: Option<u8>,
    lsb: Option<u8>,
    data_msb: u8,
    data_lsb: u8,
}

impl RpnDecoder {
    fn select(&mut self, mode: RpnMode, is_msb: bool, value: u8) {
        if self.mode != Some(mode) {
            *self = Self::default();
            self.mode = Some(mode);
        }
        if is_msb {
            self.msb = Some(value);
        } else {
            self.lsb = Some(value);
        }
        // 重新选参数后 Data Entry 高/低位从 0 开始，避免沿用上一个参数的 LSB。
        self.data_msb = 0;
        self.data_lsb = 0;
        // RPN/NRPN 127/127 为 Null 选择：清除当前参数。
        if self.msb == Some(127) && self.lsb == Some(127) {
            *self = Self::default();
        }
    }

    fn active_parameter(&self) -> Option<(RpnMode, u16)> {
        let mode = self.mode?;
        let msb = self.msb?;
        let lsb = self.lsb?;
        if msb == 127 && lsb == 127 {
            return None;
        }
        Some((mode, (u16::from(msb) << 7) | u16::from(lsb)))
    }

    pub fn mode(&self) -> Option<RpnMode> {
        self.mode
    }

    pub fn selector_msb(&self) -> Option<u8> {
        self.msb
    }

    pub fn selector_lsb(&self) -> Option<u8> {
        self.lsb
    }

    pub fn data_msb(&self) -> u8 {
        self.data_msb
    }

    pub fn data_lsb(&self) -> u8 {
        self.data_lsb
    }

    /// Data Entry 满量程：RPN2 粗调音为 7-bit（127），其余参数为 14-bit（16383）。
    pub fn data_entry_max(mode: RpnMode, parameter: u16) -> f32 {
        if matches!((mode, parameter), (RpnMode::Rpn, 2)) {
            127.0
        } else {
            16_383.0
        }
    }

    /// 已知参数的 Data Increment/Decrement 步进依据：
    /// - RPN 0/1：14-bit Data Entry 原始整数 `(MSB<<7)|LSB` 按 ±1 步进，
    ///   0/16383 处钳位不环绕；
    /// - RPN 2（7-bit）与已知 GM2 NRPN 别名（音源按 MSB 映射到 CC 别名）：
    ///   按 7-bit MSB 值 0..127 ±1 步进并钳位，LSB 归零；
    /// - 未选择参数、未知 RPN/NRPN：不是已知设备状态，调用方保留原始 CC96/97。
    fn step_known_data(&mut self, mode: RpnMode, parameter: u16, dir: i32) -> (u8, u8) {
        let seven_bit = Self::data_entry_max(mode, parameter) <= 127.0
            || (mode == RpnMode::Nrpn && nrpn_alias_cc(parameter).is_some());
        if seven_bit {
            let next = (i32::from(self.data_msb) + dir).clamp(0, 127) as u8;
            self.data_msb = next;
            self.data_lsb = 0;
        } else {
            let raw = (i32::from(self.data_msb) << 7) | i32::from(self.data_lsb);
            let next = (raw + dir).clamp(0, 16_383) as u16;
            self.data_msb = (next >> 7) as u8;
            self.data_lsb = (next & 0x7F) as u8;
        }
        (self.data_msb, self.data_lsb)
    }

    fn known_parameter(mode: RpnMode, parameter: u16) -> bool {
        match mode {
            RpnMode::Rpn => parameter <= 2,
            RpnMode::Nrpn => nrpn_alias_cc(parameter).is_some(),
        }
    }

    /// 消费一条 CC，返回其在 RPN/NRPN 协议中的角色。
    pub fn handle_cc(&mut self, cc: u8, value: u8) -> RpnCcOutcome {
        match cc {
            101 => {
                self.select(RpnMode::Rpn, true, value);
                RpnCcOutcome::Selector
            }
            100 => {
                self.select(RpnMode::Rpn, false, value);
                RpnCcOutcome::Selector
            }
            99 => {
                self.select(RpnMode::Nrpn, true, value);
                RpnCcOutcome::Selector
            }
            98 => {
                self.select(RpnMode::Nrpn, false, value);
                RpnCcOutcome::Selector
            }
            6 | 38 => {
                let Some((mode, parameter)) = self.active_parameter() else {
                    return RpnCcOutcome::PlainCc {
                        controller: cc,
                        value,
                    };
                };
                let is_msb = cc == 6;
                let is_7bit = Self::data_entry_max(mode, parameter) <= 127.0;
                if is_msb {
                    self.data_msb = value;
                } else if is_7bit {
                    return RpnCcOutcome::PlainCc {
                        controller: cc,
                        value,
                    };
                } else {
                    self.data_lsb = value;
                }
                RpnCcOutcome::DataEntry {
                    mode,
                    parameter,
                    data_msb: self.data_msb,
                    data_lsb: self.data_lsb,
                    is_msb,
                }
            }
            96 | 97 => {
                let Some((mode, parameter)) = self.active_parameter() else {
                    return RpnCcOutcome::PlainCc {
                        controller: cc,
                        value,
                    };
                };
                if !Self::known_parameter(mode, parameter) {
                    return RpnCcOutcome::PlainCc {
                        controller: cc,
                        value,
                    };
                }
                let dir = if cc == 96 { 1 } else { -1 };
                let (data_msb, data_lsb) = self.step_known_data(mode, parameter, dir);
                RpnCcOutcome::DataEntry {
                    mode,
                    parameter,
                    data_msb,
                    data_lsb,
                    is_msb: true,
                }
            }
            // Reset All Controllers：RPN/NRPN 选择器回到 Null，Data Entry
            // 暂存清零；原始 CC121 仍由调用方按普通 CC 保留/派发。
            121 => {
                *self = Self::default();
                RpnCcOutcome::PlainCc {
                    controller: cc,
                    value,
                }
            }
            _ => RpnCcOutcome::PlainCc {
                controller: cc,
                value,
            },
        }
    }
}

/// GM2 标准 NRPN → CC 别名（GS 风格音色参数编辑的常见映射）。
/// 音源层与 chase 状态快照共用同一张表，避免两边支持的 NRPN 范围分叉。
pub fn nrpn_alias_cc(parameter: u16) -> Option<u8> {
    match parameter {
        0x0088 => Some(0x4C), // Vibrato Rate → CC76
        0x0089 => Some(0x4D), // Vibrato Depth → CC77
        0x008A => Some(0x4E), // Vibrato Delay → CC78
        0x00A0 => Some(0x4A), // Filter Cutoff → CC74
        0x00A1 => Some(0x47), // Filter Resonance → CC71
        0x00E3 => Some(0x49), // EG Attack → CC73
        0x00E4 => Some(0x4B), // EG Decay → CC75
        0x00E6 => Some(0x48), // EG Release → CC72
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selector_switch_clears_data_entry_and_null_disarms() {
        let mut d = RpnDecoder::default();
        assert_eq!(
            d.handle_cc(6, 100),
            RpnCcOutcome::PlainCc {
                controller: 6,
                value: 100
            }
        );
        assert_eq!(d.handle_cc(101, 0), RpnCcOutcome::Selector);
        assert_eq!(d.handle_cc(100, 0), RpnCcOutcome::Selector);
        // 只发 CC6 时 LSB 保持 0（切换参数清零）
        let out = d.handle_cc(6, 12);
        assert!(matches!(
            out,
            RpnCcOutcome::DataEntry {
                parameter: 0,
                data_msb: 12,
                data_lsb: 0,
                ..
            }
        ));
        // 换到 NRPN 后旧 RPN 选择被清除，Data Entry 重计
        d.handle_cc(99, 1);
        assert_eq!(d.mode(), Some(RpnMode::Nrpn));
        assert_eq!(d.data_msb(), 0);
        assert_eq!(d.data_lsb(), 0);
        // Null 选择后 CC6 落回普通 CC
        d.handle_cc(101, 127);
        d.handle_cc(100, 127);
        assert_eq!(d.mode(), None);
        assert!(matches!(
            d.handle_cc(6, 50),
            RpnCcOutcome::PlainCc { controller: 6, .. }
        ));
    }

    #[test]
    fn rpn2_is_7bit_and_cc38_is_plain_cc() {
        let mut d = RpnDecoder::default();
        d.handle_cc(101, 0);
        d.handle_cc(100, 2);
        assert!(matches!(
            d.handle_cc(38, 99),
            RpnCcOutcome::PlainCc {
                controller: 38,
                value: 99
            }
        ));
        assert_eq!(d.data_lsb(), 0);
        assert!(matches!(
            d.handle_cc(6, 76),
            RpnCcOutcome::DataEntry {
                parameter: 2,
                data_msb: 76,
                ..
            }
        ));
        assert!((RpnDecoder::data_entry_max(RpnMode::Rpn, 2) - 127.0).abs() < f32::EPSILON);
        assert!((RpnDecoder::data_entry_max(RpnMode::Rpn, 0) - 16_383.0).abs() < f32::EPSILON);
    }

    /// 仅 MSB 更新（保留旧 LSB）、LSB 先后变化、参数切换与重复写入。
    #[test]
    fn partial_updates_reuse_other_selector_byte_and_switch_clears_data() {
        let mut d = RpnDecoder::default();
        d.handle_cc(101, 0);
        d.handle_cc(100, 0);
        d.handle_cc(6, 12);
        d.handle_cc(38, 34);
        // 只改 LSB：MSB 保持 0，Data Entry 值保留
        d.handle_cc(100, 1);
        assert_eq!(d.mode(), Some(RpnMode::Rpn));
        assert_eq!(d.selector_msb(), Some(0));
        assert_eq!(d.selector_lsb(), Some(1));
        // 仅改 MSB：LSB 保持 1
        d.handle_cc(101, 2);
        assert_eq!(d.selector_msb(), Some(2));
        assert_eq!(d.selector_lsb(), Some(1));
        // 切换参数后 Data Entry 高低位从 0 开始
        let out = d.handle_cc(6, 7);
        assert!(matches!(
            out,
            RpnCcOutcome::DataEntry {
                data_msb: 7,
                data_lsb: 0,
                ..
            }
        ));
        // 未完整选择时 Data Entry 落回普通 CC
        let mut partial = RpnDecoder::default();
        partial.handle_cc(101, 0);
        assert_eq!(
            partial.handle_cc(38, 50),
            RpnCcOutcome::PlainCc {
                controller: 38,
                value: 50
            }
        );
    }

    /// CC121 重置选择器；随后裸 CC6 不再落入旧 RPN。
    #[test]
    fn reset_all_controllers_clears_rpn_selection() {
        let mut d = RpnDecoder::default();
        d.handle_cc(101, 0);
        d.handle_cc(100, 0);
        d.handle_cc(6, 12);
        assert_eq!(
            d.handle_cc(121, 0),
            RpnCcOutcome::PlainCc {
                controller: 121,
                value: 0
            }
        );
        assert_eq!(d.mode(), None);
        assert_eq!(d.selector_msb(), None);
        assert_eq!(d.selector_lsb(), None);
        assert_eq!(d.data_msb(), 0);
        assert_eq!(d.data_lsb(), 0);
        assert!(matches!(
            d.handle_cc(6, 50),
            RpnCcOutcome::PlainCc {
                controller: 6,
                value: 50
            }
        ));
    }

    /// CC96/97：已知 RPN0/1 按 14-bit 原始值 ±1，RPN2/已知 NRPN 别名按
    /// 7-bit MSB ±1；边界钳位；未知参数保留原始 CC96/97。
    #[test]
    fn data_increment_decrement_known_domains_and_unknown_passthrough() {
        // RPN0 14-bit：MSB=5,LSB=127，+1 进位为 MSB=6,LSB=0；-1 回到 5/127
        let mut d = RpnDecoder::default();
        d.handle_cc(101, 0);
        d.handle_cc(100, 0);
        d.handle_cc(6, 5);
        d.handle_cc(38, 127);
        assert_eq!(
            d.handle_cc(96, 0),
            RpnCcOutcome::DataEntry {
                mode: RpnMode::Rpn,
                parameter: 0,
                data_msb: 6,
                data_lsb: 0,
                is_msb: true,
            }
        );
        assert_eq!(
            d.handle_cc(97, 0),
            RpnCcOutcome::DataEntry {
                mode: RpnMode::Rpn,
                parameter: 0,
                data_msb: 5,
                data_lsb: 127,
                is_msb: true,
            }
        );
        // 0 处减不环绕；最大值处加不溢出
        d.handle_cc(6, 0);
        d.handle_cc(38, 0);
        for _ in 0..3 {
            assert_eq!(
                d.handle_cc(97, 0),
                RpnCcOutcome::DataEntry {
                    mode: RpnMode::Rpn,
                    parameter: 0,
                    data_msb: 0,
                    data_lsb: 0,
                    is_msb: true,
                }
            );
        }
        d.handle_cc(6, 127);
        d.handle_cc(38, 127);
        for _ in 0..2 {
            assert_eq!(
                d.handle_cc(96, 0),
                RpnCcOutcome::DataEntry {
                    mode: RpnMode::Rpn,
                    parameter: 0,
                    data_msb: 127,
                    data_lsb: 127,
                    is_msb: true,
                }
            );
        }

        // RPN2 7-bit：76 +1 -> 77；边界 127 +1 保持 127
        d.handle_cc(101, 0);
        d.handle_cc(100, 2);
        d.handle_cc(6, 76);
        assert_eq!(
            d.handle_cc(96, 0),
            RpnCcOutcome::DataEntry {
                mode: RpnMode::Rpn,
                parameter: 2,
                data_msb: 77,
                data_lsb: 0,
                is_msb: true,
            }
        );
        d.handle_cc(6, 127);
        assert_eq!(
            d.handle_cc(96, 0),
            RpnCcOutcome::DataEntry {
                mode: RpnMode::Rpn,
                parameter: 2,
                data_msb: 127,
                data_lsb: 0,
                is_msb: true,
            }
        );

        // 已知 NRPN 别名 0x00A0（Filter Cutoff → CC74）：按 MSB 7-bit ±1
        d.handle_cc(99, 1);
        d.handle_cc(98, 0x20);
        d.handle_cc(6, 64);
        assert_eq!(
            d.handle_cc(96, 0),
            RpnCcOutcome::DataEntry {
                mode: RpnMode::Nrpn,
                parameter: 0x00A0,
                data_msb: 65,
                data_lsb: 0,
                is_msb: true,
            }
        );
        // 未知 NRPN：保留原 CC96/97
        d.handle_cc(99, 1);
        d.handle_cc(98, 2);
        d.handle_cc(6, 10);
        assert_eq!(
            d.handle_cc(96, 42),
            RpnCcOutcome::PlainCc {
                controller: 96,
                value: 42
            }
        );
        assert!(matches!(
            d.handle_cc(97, 7),
            RpnCcOutcome::PlainCc {
                controller: 97,
                value: 7
            }
        ));
    }

    #[test]
    fn partial_selection_requires_both_msb_and_lsb() {
        let mut d = RpnDecoder::default();
        d.handle_cc(101, 0);
        assert!(matches!(
            d.handle_cc(6, 12),
            RpnCcOutcome::PlainCc { controller: 6, .. }
        ));
    }
}

// ── GM / GS / XG 设备模式与 Rhythm Part 状态机 ──

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceMode {
    Gm,
    Gs,
    Xg,
}

/// 设备状态机解释一条 SysEx 后需要应用到音源引擎的动作。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceEffect {
    /// 设置某全局通道（port*16 + ch）的鼓组/旋律模式（true=鼓组，false=旋律）。
    Percussion { channel: u8, on: bool },
    /// 向某全局通道发送一条原始 CC（GS SysEx Part 的 Bank/Program 参数映射）。
    ChannelCc { channel: u8, cc: u8, value: u8 },
    /// 系统级复位（GM System On / GS Reset / XG System On）：对掩码覆盖的 port 下全部
    /// 通道复位控制器（CC121）并按当前默认 Rhythm Part 表重设鼓组。
    ResetControllers { port_mask: u16 },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceState {
    pub mode: DeviceMode,
    /// 按全局通道（`port * 16 + ch`）索引的 Rhythm Map：0=Off(旋律)，1=Map 1，2=Map 2。
    pub rhythm_map: [u8; 256],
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
pub fn gs_part_x_to_channel(x: u8) -> Option<u8> {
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
    pub fn handle_sysex(&mut self, port: u8, data: &[u8]) -> Vec<DeviceEffect> {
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

#[cfg(test)]
mod device_state_tests {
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
