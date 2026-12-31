//! SysEx 共享解释与十六进制编辑辅助（UI 列表、设备状态、测试共用）。

use crate::midi_interpret::gs_part_x_to_channel;

/// 厂商 ID（依据首字节识别；未知厂商保留原始字节，不猜设备）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SysexVendor {
    UniversalNonRealtime,
    UniversalRealtime,
    Roland,
    Yamaha,
    Korg,
    Casio,
    Unknown(u8),
    None,
}

impl SysexVendor {
    pub fn from_id(id: Option<u8>) -> Self {
        match id {
            None => Self::None,
            Some(0x7E) => Self::UniversalNonRealtime,
            Some(0x7F) => Self::UniversalRealtime,
            Some(0x41) => Self::Roland,
            Some(0x43) => Self::Yamaha,
            Some(0x42) => Self::Korg,
            Some(0x44) => Self::Casio,
            Some(other) => Self::Unknown(other),
        }
    }

    pub fn id(self) -> Option<u8> {
        match self {
            Self::None => None,
            Self::UniversalNonRealtime => Some(0x7E),
            Self::UniversalRealtime => Some(0x7F),
            Self::Roland => Some(0x41),
            Self::Yamaha => Some(0x43),
            Self::Korg => Some(0x42),
            Self::Casio => Some(0x44),
            Self::Unknown(v) => Some(v),
        }
    }
}

/// SysEx 类型筛选分类。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SysexCategory {
    GmReset,
    GsReset,
    XgReset,
    MasterVolume,
    RhythmPart,
    PartMapping,
    RolandDt1,
    Escape,
    Unknown,
}

impl SysexCategory {}

/// 已识别的 SysEx 语义；未知数据保持 `Unknown` / `Escape`，不猜设备。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SysexKind {
    GmSystemOn {
        gm2: bool,
    },
    GmSystemOff,
    GsReset,
    XgSystemOn,
    XgReset,
    GmMasterVolume {
        value: u16,
    },
    GsMasterVolume {
        value: u8,
    },
    XgMasterVolume {
        value: u8,
    },
    GsRhythmPart {
        part_x: u8,
        channel: u8,
        map: u8,
    },
    GsPartBankMsb {
        part_x: u8,
        channel: u8,
        value: u8,
    },
    GsPartBankLsb {
        part_x: u8,
        channel: u8,
        value: u8,
    },
    GsPartProgram {
        part_x: u8,
        channel: u8,
        value: u8,
    },
    RolandDt1 {
        device: u8,
        address: [u8; 3],
        value: u8,
    },
    EscapeContinuation,
    Unknown,
}

impl SysexKind {
    pub fn category(self) -> SysexCategory {
        match self {
            Self::GmSystemOn { .. } | Self::GmSystemOff => SysexCategory::GmReset,
            Self::GsReset => SysexCategory::GsReset,
            Self::XgSystemOn | Self::XgReset => SysexCategory::XgReset,
            Self::GmMasterVolume { .. }
            | Self::GsMasterVolume { .. }
            | Self::XgMasterVolume { .. } => SysexCategory::MasterVolume,
            Self::GsRhythmPart { .. } => SysexCategory::RhythmPart,
            Self::GsPartBankMsb { .. }
            | Self::GsPartBankLsb { .. }
            | Self::GsPartProgram { .. } => SysexCategory::PartMapping,
            Self::RolandDt1 { .. } => SysexCategory::RolandDt1,
            Self::EscapeContinuation => SysexCategory::Escape,
            Self::Unknown => SysexCategory::Unknown,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SysexChecksum {
    /// 校验和字节在原始 `data` 中的下标（可能位于末尾 F7 之前）。
    pub byte_index: usize,
    pub expected: u8,
    pub actual: u8,
}

impl SysexChecksum {
    pub fn ok(self) -> bool {
        self.expected == self.actual
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SysexInfo {
    pub vendor: SysexVendor,
    pub device_id: Option<u8>,
    pub kind: SysexKind,
    pub checksum: Option<SysexChecksum>,
    /// 原始载荷是否以 F7 结尾（仅用于显示/诊断，不自动增删）。
    pub has_trailing_f7: bool,
}

impl SysexInfo {
    pub fn category(&self) -> SysexCategory {
        self.kind.category()
    }

    /// 显式修正已知 Roland 校验和：仅替换校验和字节，保留其余原始字节
    /// （包括末尾 F7 或异常数据），不做其他自动修复。
    pub fn fixed_checksum_payload(&self, data: &[u8]) -> Option<Vec<u8>> {
        let cs = self.checksum?;
        if cs.byte_index >= data.len() {
            return None;
        }
        let mut fixed = data.to_vec();
        fixed[cs.byte_index] = cs.expected;
        Some(fixed)
    }
}

pub fn roland_expected_checksum(addr_and_value: &[u8]) -> u8 {
    let sum: u32 = addr_and_value.iter().map(|&b| u32::from(b & 0x7F)).sum();
    ((0x80u32.wrapping_sub(sum & 0x7F)) & 0x7F) as u8
}

fn roland_info(device: u8, body: &[u8], data: &[u8], has_trailing_f7: bool) -> SysexInfo {
    // body: 41 dev 42 12 addr0 addr1 addr2 value sum
    if body.len() == 9 && body[2] == 0x42 && body[3] == 0x12 {
        let addr = [body[4], body[5], body[6]];
        let value = body[7];
        let actual = body[8];
        let expected = roland_expected_checksum(&body[4..8]);
        // data 与 body 只可能相差末尾 F7；校验和字节索引在 data 中仍是 body.len()-1。
        let byte_index = body.len() - 1;
        let checksum = (byte_index < data.len()).then_some(SysexChecksum {
            byte_index,
            expected,
            actual,
        });
        let kind = if addr == [0x40, 0x00, 0x7F] && value == 0 {
            SysexKind::GsReset
        } else if addr == [0x40, 0x00, 0x04] {
            SysexKind::GsMasterVolume { value }
        } else if addr[0] == 0x40
            && (0x10..=0x1F).contains(&addr[1])
            && let Some(channel) = gs_part_x_to_channel(addr[1] & 0x0F)
        {
            let part_x = addr[1] & 0x0F;
            match addr[2] {
                0x15 if value <= 2 => SysexKind::GsRhythmPart {
                    part_x,
                    channel,
                    map: value,
                },
                0x00 if value < 128 => SysexKind::GsPartBankMsb {
                    part_x,
                    channel,
                    value,
                },
                0x01 if value < 128 => SysexKind::GsPartBankLsb {
                    part_x,
                    channel,
                    value,
                },
                0x02 if value < 128 => SysexKind::GsPartProgram {
                    part_x,
                    channel,
                    value,
                },
                _ => SysexKind::RolandDt1 {
                    device,
                    address: addr,
                    value,
                },
            }
        } else {
            SysexKind::RolandDt1 {
                device,
                address: addr,
                value,
            }
        };
        return SysexInfo {
            vendor: SysexVendor::Roland,
            device_id: Some(device),
            kind,
            checksum,
            has_trailing_f7,
        };
    }
    SysexInfo {
        vendor: SysexVendor::Roland,
        device_id: Some(device),
        kind: SysexKind::Unknown,
        checksum: None,
        has_trailing_f7,
    }
}

/// 按共享规则解释一条 SMF SysEx 事件（`status` 为 F0 或 F7；载荷不含状态字节和长度）。
pub fn interpret_sysex(status: u8, data: &[u8]) -> SysexInfo {
    let has_trailing_f7 = data.last() == Some(&0xF7);
    if status != 0xF0 {
        return SysexInfo {
            vendor: SysexVendor::None,
            device_id: None,
            kind: SysexKind::EscapeContinuation,
            checksum: None,
            has_trailing_f7,
        };
    }
    let body = data.strip_suffix(&[0xF7]).unwrap_or(data);
    let Some(&vendor_id) = body.first() else {
        return SysexInfo {
            vendor: SysexVendor::None,
            device_id: None,
            kind: SysexKind::Unknown,
            checksum: None,
            has_trailing_f7,
        };
    };
    let vendor = SysexVendor::from_id(Some(vendor_id));
    let device_id = match vendor {
        SysexVendor::UniversalNonRealtime
        | SysexVendor::UniversalRealtime
        | SysexVendor::Roland
        | SysexVendor::Yamaha
        | SysexVendor::Korg
        | SysexVendor::Casio => body.get(1).copied(),
        _ => None,
    };
    let kind = match vendor {
        SysexVendor::UniversalNonRealtime | SysexVendor::UniversalRealtime => {
            if body.len() == 4 && body[2] == 0x09 {
                match (vendor, body[3]) {
                    (SysexVendor::UniversalNonRealtime, 0x01) => {
                        SysexKind::GmSystemOn { gm2: false }
                    }
                    (SysexVendor::UniversalNonRealtime, 0x03) => {
                        SysexKind::GmSystemOn { gm2: true }
                    }
                    (SysexVendor::UniversalNonRealtime, 0x02) => SysexKind::GmSystemOff,
                    _ => SysexKind::Unknown,
                }
            } else if vendor == SysexVendor::UniversalRealtime
                && body.len() == 7
                && body[2] == 0x04
                && body[3] == 0x01
                && body[4] == 0x00
            {
                SysexKind::GmMasterVolume {
                    value: (u16::from(body[5]) << 7) | u16::from(body[6]),
                }
            } else {
                SysexKind::Unknown
            }
        }
        SysexVendor::Yamaha => {
            if body.len() == 7
                && (0x10..=0x1F).contains(&body[1])
                && body[2] == 0x4C
                && body[3] == 0x00
                && body[4] == 0x00
                && body[6] == 0x00
            {
                if body[5] == 0x7E {
                    SysexKind::XgSystemOn
                } else if body[5] == 0x7F {
                    SysexKind::XgReset
                } else {
                    SysexKind::Unknown
                }
            } else if body.len() == 6
                && (0x10..=0x1F).contains(&body[1])
                && body[2] == 0x27
                && body[3] == 0x00
                && body[4] == 0x00
            {
                SysexKind::XgMasterVolume { value: body[5] }
            } else {
                SysexKind::Unknown
            }
        }
        SysexVendor::Roland => {
            let device = body[1];
            return roland_info(device, body, data, has_trailing_f7);
        }
        _ => SysexKind::Unknown,
    };
    SysexInfo {
        vendor,
        device_id,
        kind,
        checksum: None,
        has_trailing_f7,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HexErrorKind {
    InvalidChar,
    OddDigits,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HexParseError {
    /// 出错字符在输入文本中的 0-based 下标（奇数字节时指向最后一个半字节）。
    pub position: usize,
    pub kind: HexErrorKind,
}

/// 宽松解析十六进制字节：允许空白与逗号分隔，其余字符要求 ASCII hex；
/// 不自动增删 F7、不限制字节为 7-bit（F7 Escape 可含任意字节）。
pub fn parse_hex_bytes(text: &str) -> Result<Vec<u8>, HexParseError> {
    let mut out = Vec::new();
    let mut hi: Option<(u8, usize)> = None;
    for (pos, ch) in text.char_indices() {
        if ch.is_ascii_whitespace() || ch == ',' {
            continue;
        }
        let Some(nibble) = ch.to_digit(16) else {
            return Err(HexParseError {
                position: pos,
                kind: HexErrorKind::InvalidChar,
            });
        };
        match hi {
            None => hi = Some((nibble as u8, pos)),
            Some((h, _)) => {
                out.push((h << 4) | nibble as u8);
                hi = None;
            }
        }
    }
    if let Some((_, pos)) = hi {
        return Err(HexParseError {
            position: pos,
            kind: HexErrorKind::OddDigits,
        });
    }
    Ok(out)
}

/// 原始字节以大写十六进制空格分隔显示（不自动补 F7）。
pub fn format_hex_bytes(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().saturating_mul(3));
    for (i, b) in bytes.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02X}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dt1(addr: [u8; 3], value: u8, bad_checksum: bool) -> Vec<u8> {
        let mut data = vec![0x41, 0x10, 0x42, 0x12, addr[0], addr[1], addr[2], value];
        let mut chk = roland_expected_checksum(&data[4..]);
        if bad_checksum {
            chk ^= 1;
        }
        data.push(chk);
        data.push(0xF7);
        data
    }

    #[test]
    fn identifies_gm_gs_xg_and_checksum_without_guessing_unknown() {
        let gm = interpret_sysex(0xF0, &[0x7E, 0x7F, 0x09, 0x01, 0xF7]);
        assert_eq!(gm.vendor, SysexVendor::UniversalNonRealtime);
        assert_eq!(gm.kind, SysexKind::GmSystemOn { gm2: false });
        assert_eq!(gm.category(), SysexCategory::GmReset);

        let gm2 = interpret_sysex(0xF0, &[0x7E, 0x7F, 0x09, 0x03, 0xF7]);
        assert_eq!(gm2.kind, SysexKind::GmSystemOn { gm2: true });

        let xg = interpret_sysex(0xF0, &[0x43, 0x10, 0x4C, 0x00, 0x00, 0x7E, 0x00, 0xF7]);
        assert_eq!(xg.vendor, SysexVendor::Yamaha);
        assert_eq!(xg.kind, SysexKind::XgSystemOn);
        let xg_reset = interpret_sysex(0xF0, &[0x43, 0x10, 0x4C, 0x00, 0x00, 0x7F, 0x00, 0xF7]);
        assert_eq!(xg_reset.kind, SysexKind::XgReset);
        assert_eq!(xg_reset.category(), SysexCategory::XgReset);
        // 异常 8-bit 数据字节不当作合法 GS 参数。
        let malformed = dt1([0x40, 0x1A, 0x02], 0x90, false);
        assert_eq!(
            interpret_sysex(0xF0, &malformed).kind,
            SysexKind::RolandDt1 {
                device: 0x10,
                address: [0x40, 0x1A, 0x02],
                value: 0x90,
            }
        );

        let xg_vol = interpret_sysex(0xF0, &[0x43, 0x10, 0x27, 0x00, 0x00, 0x64, 0xF7]);
        assert_eq!(xg_vol.kind, SysexKind::XgMasterVolume { value: 0x64 });

        let gm_vol = interpret_sysex(0xF0, &[0x7F, 0x7F, 0x04, 0x01, 0x00, 0x40, 0x00, 0xF7]);
        assert_eq!(gm_vol.kind, SysexKind::GmMasterVolume { value: 0x2000 });

        let rhythm = interpret_sysex(0xF0, &dt1([0x40, 0x1A, 0x15], 2, false));
        assert_eq!(
            rhythm.kind,
            SysexKind::GsRhythmPart {
                part_x: 0x0A,
                channel: 10,
                map: 2
            }
        );
        assert!(rhythm.checksum.unwrap().ok());

        let bad = dt1([0x40, 0x00, 0x7F], 0, true);
        let info = interpret_sysex(0xF0, &bad);
        assert_eq!(info.kind, SysexKind::GsReset);
        let cs = info.checksum.unwrap();
        assert!(!cs.ok());
        let fixed = info.fixed_checksum_payload(&bad).unwrap();
        assert_eq!(fixed.len(), bad.len());
        assert_eq!(fixed[8], cs.expected);
        assert_eq!(fixed[9], 0xF7);
        assert_eq!(&fixed[..8], &bad[..8]);

        let unknown = interpret_sysex(0xF0, &[0x55, 0x66, 0xF7]);
        assert_eq!(unknown.vendor, SysexVendor::Unknown(0x55));
        assert_eq!(unknown.kind, SysexKind::Unknown);
        assert_eq!(unknown.checksum, None);

        let escape = interpret_sysex(0xF7, &[0x80, 0xFF, 0x00]);
        assert_eq!(escape.kind, SysexKind::EscapeContinuation);
        assert_eq!(escape.vendor, SysexVendor::None);
        assert_eq!(escape.category(), SysexCategory::Escape);
    }

    #[test]
    fn hex_parser_reports_specific_position_and_preserves_all_bytes() {
        assert_eq!(
            parse_hex_bytes("7E 7F, 09\n01 F7").unwrap(),
            vec![0x7E, 0x7F, 0x09, 0x01, 0xF7]
        );
        assert_eq!(parse_hex_bytes("80 ff 00").unwrap(), vec![0x80, 0xFF, 0x00]);
        assert_eq!(parse_hex_bytes("  ").unwrap(), Vec::<u8>::new());
        assert_eq!(
            parse_hex_bytes("7E 7G"),
            Err(HexParseError {
                position: 4,
                kind: HexErrorKind::InvalidChar
            })
        );
        assert_eq!(
            parse_hex_bytes("7E 7"),
            Err(HexParseError {
                position: 3,
                kind: HexErrorKind::OddDigits
            })
        );
        assert_eq!(format_hex_bytes(&[0x80, 0x00, 0xFF]), "80 00 FF");
    }
}
