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
