//! 设备级 MIDI 语义状态机（GM / GS / XG 模式与系统级配置）。
//!
//! 只承载稀疏、通道/系统级的设备协议状态（不进入 Voice 或音符结构）：
//! - 实时播放：由 `dispatch` 的 `sysex_cursor` 按 tick 顺序喂入 SysEx；
//! - 途中起播（seek/循环定位）：按 `< current_tick` 的 SysEx 前缀顺序重放重建，
//!   不依赖异步 chase 结果，也不在音频线程做全曲音符扫描。

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DeviceMode {
    Gm,
    Gs,
    Xg,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DeviceState {
    pub(crate) mode: DeviceMode,
}

impl Default for DeviceState {
    fn default() -> Self {
        Self {
            mode: DeviceMode::Gm,
        }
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
    /// 消费一条 SMF SysEx 载荷（不含 `F0` 状态字节；`data` 末尾的 `F7` 自动剥离）。
    pub(crate) fn handle_sysex(&mut self, data: &[u8]) {
        let body = data.strip_suffix(&[0xF7]).unwrap_or(data);
        match body {
            // GM1 System On (`7E dev 09 01`) / GM2 System On (`09 03`)
            [0x7E, _, 0x09, 0x01] | [0x7E, _, 0x09, 0x03] => {
                self.mode = DeviceMode::Gm;
            }
            _ => self.handle_vendor_body(body),
        }
    }

    fn handle_vendor_body(&mut self, body: &[u8]) {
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
            return;
        }
        // Roland GS Reset：`41 dev 42 12 40 00 7F 00 sum`（地址 40 00 7F，值 00）
        if body.len() == 9
            && body[0] == 0x41
            && body[2] == 0x42
            && body[3] == 0x12
            && body[4..8] == [0x40, 0x00, 0x7F, 0x00]
            && roland_checksum_ok(body)
        {
            self.mode = DeviceMode::Gs;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode_switches_only_on_official_frames_and_ignores_unknown() {
        let mut d = DeviceState::default();
        assert_eq!(d.mode, DeviceMode::Gm);
        d.handle_sysex(&[0x41, 0x10, 0x42, 0x12, 0x40, 0x00, 0x7F, 0x00, 0x41, 0xF7]);
        assert_eq!(d.mode, DeviceMode::Gs);
        // 非 Yamaha 厂商或非官方地址不得切 XG
        d.handle_sysex(&[0x7F, 0x7F, 0x04, 0x01, 0x00, 0x7F, 0xF7]);
        assert_eq!(d.mode, DeviceMode::Gs);
        d.handle_sysex(&[0x43, 0x10, 0x4C, 0x00, 0x00, 0x7E, 0x00, 0xF7]);
        assert_eq!(d.mode, DeviceMode::Xg);
        d.handle_sysex(&[0x7E, 0x7F, 0x09, 0x01, 0xF7]);
        assert_eq!(d.mode, DeviceMode::Gm);
        // 校验和错误的 GS Reset 不触发
        d.handle_sysex(&[0x41, 0x10, 0x42, 0x12, 0x40, 0x00, 0x7F, 0x00, 0x00, 0xF7]);
        assert_eq!(d.mode, DeviceMode::Gm);
    }
}
