//! yinhe-synth 事件转换：`AudioEvent` → 后端控制事件。
//!
//! 所有 RPN/NRPN 都在这里统一拆成标准 MIDI CC 序列（与插件出口同一套
//! `rpn_cc_sequence`），yinhe-synth 只消费 Raw CC，不认识任何专有 RPN 事件。

use crate::audio_model::ControlEvent;

/// 一条 `AudioEvent` 展开后的后端控制事件（RPN/NRPN 最多 4 条 CC）。
pub(crate) struct BackendControlEvents {
    events: [yinhe_synth::ControlEvent; 4],
    len: usize,
}

impl BackendControlEvents {
    fn new() -> Self {
        Self {
            events: [yinhe_synth::ControlEvent::Raw(0, 0.0); 4],
            len: 0,
        }
    }

    fn push(&mut self, event: yinhe_synth::ControlEvent) {
        if self.len < self.events.len() {
            self.events[self.len] = event;
            self.len += 1;
        }
    }

    pub(crate) fn as_slice(&self) -> &[yinhe_synth::ControlEvent] {
        &self.events[..self.len]
    }
}

/// 事件流 `AudioEvent` → yinhe-synth 控制事件（RPN/NRPN 展开为标准 CC 序列）。
pub(crate) fn to_backend_control_events(
    ev: &crate::audio_model::AudioEvent,
) -> BackendControlEvents {
    use crate::audio_model::AudioEvent;
    let mut out = BackendControlEvents::new();
    match *ev {
        // 引擎内部浮点 CC → yinhe-synth f32（全精度）。
        //
        // CC7/10/11 同时送音源层：混音台通道段仍负责音量/声像/表情，
        // 音源层只用它们做 SF2 文件 modulator 的来源与 SFZ `xfin/xfout`
        // 门控；不在这里过滤，否则 seek/实时改动后音源层拿到的是旧值。
        AudioEvent::Cc { controller, value } => {
            // 工程导入时把有效 RPN Data Entry 折叠成了 RPN lane，裸 CC6/38 落普通 CC lane，
            // 而选择器 CC101/100 不落 lane；裸 CC96/97 是未知设备保留的相对命令。
            // 若音源当前仍残留此前的 RPN 选择器，直接把裸 CC6/38/96/97 发过去会被误食
            // 为该 RPN 的 Data Entry/步进。发送前先按 MIDI 标准发 RPN Null 选择器
            // （101=127, 100=127）解除选择，确保裸命令只按普通 CC 处理；
            // 后续语义 RPN 事件会自行重设选择器。
            if matches!(controller, 6 | 38 | 96 | 97) {
                out.push(yinhe_synth::ControlEvent::Raw(101, 127.0));
                out.push(yinhe_synth::ControlEvent::Raw(100, 127.0));
            }
            out.push(yinhe_synth::ControlEvent::Raw(controller, value));
        }
        AudioEvent::Channel(crate::audio_model::ChannelAudioEvent::Control(ControlEvent::Raw(
            c,
            v,
        ))) => out.push(yinhe_synth::ControlEvent::Raw(c, f32::from(v))),
        AudioEvent::Channel(crate::audio_model::ChannelAudioEvent::Control(
            ControlEvent::PitchBendValue(v) | ControlEvent::PitchBend(v),
        )) => out.push(yinhe_synth::ControlEvent::PitchBend(v)),
        AudioEvent::Channel(crate::audio_model::ChannelAudioEvent::ProgramChange(p)) => {
            out.push(yinhe_synth::ControlEvent::ProgramChange(p));
        }
        // 引擎通用 PB / PC（收敛后不再走 xsynth 通道事件）。
        AudioEvent::PitchBend(v) => out.push(yinhe_synth::ControlEvent::PitchBend(v)),
        AudioEvent::ProgramChange(p) => out.push(yinhe_synth::ControlEvent::ProgramChange(p)),
        // 语义 RPN/NRPN：统一拆成标准 MIDI CC 序列（包含 CC101/100/99/98 +
        // CC6/38），与插件出口共用 rpn_cc_sequence。
        AudioEvent::Rpn { parameter, value } => {
            let (ccs, n) = yinhe_types::automation::rpn_cc_sequence(parameter, value, false, true);
            for &(controller, val) in &ccs[..n] {
                out.push(yinhe_synth::ControlEvent::Raw(controller, f32::from(val)));
            }
        }
        AudioEvent::Nrpn { parameter, value } => {
            let (ccs, n) = yinhe_types::automation::rpn_cc_sequence(parameter, value, true, true);
            for &(controller, val) in &ccs[..n] {
                out.push(yinhe_synth::ControlEvent::Raw(controller, f32::from(val)));
            }
        }
        _ => {}
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio_model::AudioEvent;

    #[test]
    fn cc7_10_11_reach_synth() {
        for cc in [7u8, 10, 11] {
            let out = to_backend_control_events(&AudioEvent::Cc {
                controller: cc,
                value: 100.0,
            });
            assert!(
                matches!(out.as_slice(), [yinhe_synth::ControlEvent::Raw(c, _)] if *c == cc),
                "CC{cc} 必须进入音源层"
            );
        }
    }

    #[test]
    fn rpn_and_nrpn_expand_to_raw_cc_on_synth_backend() {
        let rpn = to_backend_control_events(&AudioEvent::Rpn {
            parameter: 0,
            value: 0.5,
        });
        assert_eq!(
            rpn.as_slice(),
            &[
                yinhe_synth::ControlEvent::Raw(101, 0.0),
                yinhe_synth::ControlEvent::Raw(100, 0.0),
                yinhe_synth::ControlEvent::Raw(6, 64.0),
                yinhe_synth::ControlEvent::Raw(38, 0.0),
            ]
        );
        let nrpn = to_backend_control_events(&AudioEvent::Nrpn {
            parameter: 0x0120,
            value: 0.25,
        });
        assert_eq!(
            nrpn.as_slice(),
            &[
                yinhe_synth::ControlEvent::Raw(99, 2.0),
                yinhe_synth::ControlEvent::Raw(98, 32.0),
                yinhe_synth::ControlEvent::Raw(6, 32.0),
                yinhe_synth::ControlEvent::Raw(38, 0.0),
            ]
        );
    }
}
