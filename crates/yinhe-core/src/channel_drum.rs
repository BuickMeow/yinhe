//! 通道鼓组默认属性与当前有效设备映射的只读推导。
//!
//! 默认开关、设备约定、SysEx 时间线是三类独立事实：默认属性由工程设置决定，
//! 当前映射由位置之前的方向性设备事件决定，二者互不偷偷改写。

use yinhe_types::midi_interpret::{DeviceEffect, DeviceMode, DeviceState};
use yinhe_types::{SysexKind, interpret_sysex};

use crate::YinModel;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChannelDrumMap {
    Off,
    Map1,
    Map2,
}

impl ChannelDrumMap {
    pub fn from_raw(map: u8) -> Self {
        match map {
            1 => Self::Map1,
            2 => Self::Map2,
            _ => Self::Off,
        }
    }

    pub fn raw(self) -> u8 {
        match self {
            Self::Off => 0,
            Self::Map1 => 1,
            Self::Map2 => 2,
        }
    }

    pub fn is_drum(self) -> bool {
        !matches!(self, Self::Off)
    }

    /// 稳定标签（UI 本地化前缀使用 raw 值；此处供诊断/测试）。
    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Map1 => "Map 1",
            Self::Map2 => "Map 2",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChannelDrumSourceKind {
    /// GM/GS 约定初态（无显式默认属性、未受设备事件影响）。
    Convention,
    /// 工程通道默认鼓属性。
    UserDefault,
    /// 设备重置（GM System On / GS Reset / XG System On）。
    DeviceReset,
    /// GS Rhythm Part 指派。
    RhythmPart,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChannelDrumSource {
    pub kind: ChannelDrumSourceKind,
    /// 产生来源的源轨/ SysEx 事件身份（可点击定位）。
    pub track: Option<u16>,
    pub sysex_id: Option<u32>,
    pub tick: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChannelDrumView {
    /// 工程通道默认开关：None=跟随设备，Some(true/false)=显式默认。
    pub default_override: Option<bool>,
    pub current_map: ChannelDrumMap,
    pub mode: DeviceMode,
    pub source: ChannelDrumSource,
}

impl YinModel {
    /// 计算某全局 MIDI 通道在 `tick` 的有效鼓组映射与来源（只读，不修改工程）。
    ///
    /// 只扫描稀疏 SysEx（不扫描音符/全曲 Bank）：初始为 GM 约定 + 通道默认属性，
    /// 再按源轨/时间顺序应用该端口上的设备重置与 Rhythm Part 指派。
    pub fn channel_drum_view(&self, channel: u8, tick: u32) -> ChannelDrumView {
        let ch = usize::from(channel);
        let port = usize::from((channel >> 4) & 0x0F);
        let local = usize::from(channel & 0x0F);
        let map_idx = port * 16 + local;
        let default_override = self.channel_drum_default(ch);
        let mut device = DeviceState::default();
        let mut source = ChannelDrumSource {
            kind: ChannelDrumSourceKind::Convention,
            track: None,
            sysex_id: None,
            tick: None,
        };
        if let Some(on) = default_override {
            device.rhythm_map[map_idx] = if on { 1 } else { 0 };
            source.kind = ChannelDrumSourceKind::UserDefault;
        }
        let mut events: Vec<usize> = (0..self.sysex_events.len())
            .filter(|&i| self.sysex_events[i].tick <= tick)
            .collect();
        events.sort_by_key(|&i| {
            let e = &self.sysex_events[i];
            (e.tick, e.track, i)
        });
        for i in events {
            let e = &self.sysex_events[i];
            let e_port = self
                .tracks
                .get(usize::from(e.track))
                .map(|t| usize::from(t.port & 0x0F))
                .unwrap_or(0);
            if e_port != port {
                continue;
            }
            let info = interpret_sysex(e.status, &e.data);
            let effects = device.handle_sysex_event(e_port as u8, e.status, &e.data);
            let applied = match info.kind {
                SysexKind::GsRhythmPart { channel: c, .. } if usize::from(c) == local => {
                    effects.iter().any(|eff| {
                        matches!(
                            eff,
                            DeviceEffect::Percussion { channel, .. }
                                if usize::from(*channel) == map_idx
                        )
                    })
                }
                SysexKind::GmSystemOn { .. }
                | SysexKind::GsReset
                | SysexKind::XgSystemOn
                | SysexKind::XgReset => effects.iter().any(|eff| {
                    matches!(
                        eff,
                        DeviceEffect::ResetControllers { port_mask }
                            if port_mask & (1u16 << e_port) != 0
                    )
                }),
                _ => false,
            };
            if applied {
                source = ChannelDrumSource {
                    kind: match info.kind {
                        SysexKind::GsRhythmPart { .. } => ChannelDrumSourceKind::RhythmPart,
                        _ => ChannelDrumSourceKind::DeviceReset,
                    },
                    track: Some(e.track),
                    sysex_id: Some(e.id),
                    tick: Some(e.tick),
                };
            }
        }
        ChannelDrumView {
            default_override,
            current_map: ChannelDrumMap::from_raw(device.rhythm_map[map_idx]),
            mode: device.mode(port as u8),
            source,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ConductorData, SysexEvent, TrackData, YinModel};
    use std::sync::Arc;

    fn roland_dt1(addr: [u8; 3], value: u8) -> Vec<u8> {
        let sum: u32 = addr.iter().map(|&b| u32::from(b)).sum::<u32>() + u32::from(value);
        let chk = (0x80u32.wrapping_sub(sum & 0x7F)) & 0x7F;
        vec![
            0x41, 0x10, 0x42, 0x12, addr[0], addr[1], addr[2], value, chk as u8, 0xF7,
        ]
    }

    fn model_with_sysex(events: Vec<SysexEvent>) -> YinModel {
        let mut t = TrackData::new(0, 10);
        t.name = "T".into();
        YinModel {
            conductor: Arc::new(ConductorData::default()),
            tracks: vec![Arc::new(t)],
            sysex_events: events,
            ..Default::default()
        }
    }

    #[test]
    fn default_override_and_device_timeline_are_separate_facts() {
        let mut model = model_with_sysex(Vec::new());
        let ch10 = 9u8;
        let ch11 = 10u8;
        let v = model.channel_drum_view(ch10, 0);
        assert_eq!(v.default_override, None, "缺省为跟随设备");
        assert_eq!(v.current_map, ChannelDrumMap::Map1, "GM CH10 约定鼓组");
        assert_eq!(v.mode, DeviceMode::Gm);
        assert_eq!(v.source.kind, ChannelDrumSourceKind::Convention);

        model.ensure_channel_drum_defaults();
        model.channel_drum_defaults[ch10 as usize] = Some(false);
        let v = model.channel_drum_view(ch10, 0);
        assert_eq!(v.default_override, Some(false));
        assert_eq!(v.current_map, ChannelDrumMap::Off);
        assert_eq!(v.source.kind, ChannelDrumSourceKind::UserDefault);
        model.channel_drum_defaults[ch10 as usize] = Some(true);
        assert_eq!(
            model.channel_drum_view(ch10, 0).current_map,
            ChannelDrumMap::Map1
        );

        // GS Reset 之后 CH10 回设备默认，CH11 Map 2；来源可定位到原始 SysEx。
        model.sysex_events = vec![
            SysexEvent {
                tick: 0,
                track: 0,
                status: 0xF0,
                data: roland_dt1([0x40, 0x00, 0x7F], 0),
                id: 11,
            },
            SysexEvent {
                tick: 10,
                track: 0,
                status: 0xF0,
                data: roland_dt1([0x40, 0x1A, 0x15], 2),
                id: 12,
            },
            SysexEvent {
                tick: 20,
                track: 0,
                status: 0xF0,
                data: roland_dt1([0x40, 0x1A, 0x15], 0),
                id: 13,
            },
        ];
        let v0 = model.channel_drum_view(ch11, 0);
        assert_eq!(v0.current_map, ChannelDrumMap::Off);
        assert_eq!(v0.mode, DeviceMode::Gs);
        assert_eq!(v0.source.kind, ChannelDrumSourceKind::DeviceReset);
        assert_eq!(
            (v0.source.track, v0.source.tick, v0.source.sysex_id),
            (Some(0), Some(0), Some(11))
        );

        let v10 = model.channel_drum_view(ch11, 10);
        assert_eq!(
            v10.current_map,
            ChannelDrumMap::Map2,
            "Map 2 原值保留到边界"
        );
        assert_eq!(v10.source.kind, ChannelDrumSourceKind::RhythmPart);
        assert_eq!(v10.source.sysex_id, Some(12));
        assert_eq!(v10.default_override, None, "时间线不改写工程默认属性");

        let v20 = model.channel_drum_view(ch11, 20);
        assert_eq!(v20.current_map, ChannelDrumMap::Off, "Map 2 → Off");
        assert_eq!(v20.source.sysex_id, Some(13));
        // CH10 被 GS Reset 重置为设备默认 Map1，不保留工程 Some(true/false) 的当前值
        let v9 = model.channel_drum_view(ch10, 1);
        assert_eq!(v9.default_override, Some(true));
        assert_eq!(v9.current_map, ChannelDrumMap::Map1);
        assert_eq!(v9.source.kind, ChannelDrumSourceKind::DeviceReset);
    }

    #[test]
    fn legacy_model_without_drum_defaults_falls_back_to_instrument_is_drum() {
        let mut model = YinModel::default();
        model.channel_instruments[4] = Some(crate::ChannelInstrument {
            bank_msb: 0,
            bank_lsb: 0,
            program: 0,
            is_drum: true,
        });
        assert_eq!(model.channel_drum_default(4), Some(true));
        model.ensure_channel_drum_defaults();
        assert_eq!(model.channel_drum_default(4), Some(true));
        assert_eq!(model.channel_drum_default(5), None);
    }

    #[test]
    fn f7_escape_and_unknown_sysex_do_not_change_drum_view() {
        let model = model_with_sysex(vec![
            SysexEvent {
                tick: 0,
                track: 0,
                status: 0xF7,
                data: roland_dt1([0x40, 0x00, 0x7F], 0),
                id: 1,
            },
            SysexEvent {
                tick: 0,
                track: 0,
                status: 0xF0,
                data: vec![0x55, 0x66, 0x77, 0xF7],
                id: 2,
            },
        ]);
        let v = model.channel_drum_view(10, 100);
        assert_eq!(v.mode, DeviceMode::Gm);
        assert_eq!(v.source.kind, ChannelDrumSourceKind::Convention);
    }
}
