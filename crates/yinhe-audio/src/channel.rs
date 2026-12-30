use crate::audio_model::{ChannelAudioEvent, ControlEvent};

use crate::audio_model::AudioEvent;

/// MIDI channel state for chase (restoring controller values after seek).
///
/// Default values match xsynth-core's internal defaults and GM spec:
///   - Volume 127, Pan 64, Expression 127
///   - Pitch bend sensitivity 2 semitones
///   - Sustain 0 (damper off)
///   - Attack/Release are `None` in xsynth → only sent when MIDI file sets them
#[derive(Clone, Copy)]
pub(crate) struct ChannelState {
    pub(crate) bank_msb: u8,
    pub(crate) bank_lsb: u8,
    pub(crate) program: u8,
    pub(crate) volume: u8,
    pub(crate) pan: u8,
    pub(crate) expression: u8,
    pub(crate) sustain: u8,
    pub(crate) attack: u8,
    pub(crate) release: u8,
    pub(crate) pitch_bend: f32,
    /// RPN MSB (CC 101). `None` if never selected.
    pub(crate) rpn_msb: Option<u8>,
    /// RPN LSB (CC 100). `None` if never selected.
    pub(crate) rpn_lsb: Option<u8>,
    /// Raw Data Entry MSB (CC 6).
    pub(crate) data_entry_msb: u8,
    /// Raw Data Entry LSB (CC 38).
    pub(crate) data_entry_lsb: u8,
    /// Resolved Pitch Bend Sensitivity in semitones (RPN 0). Default 2.0.
    pub(crate) pitch_bend_sensitivity: f32,
    /// Resolved Fine Tune in cents (RPN 1). Default 0.0.
    pub(crate) fine_tune: f32,
    /// Resolved Coarse Tune in semitones (RPN 2). Default 0.0.
    pub(crate) coarse_tune: f32,
    /// RPN 0/1/2 的归一化 f32 值（0..=1，与自动化 lane 同值域；chase 无损重放）。
    /// 默认 2 半音 / 中心 / 0 半音。
    pub(crate) rpn0_value: f32,
    pub(crate) rpn1_value: f32,
    pub(crate) rpn2_value: f32,
    /// Tracks whether attack/release were explicitly set by MIDI events.
    /// If false, send_to skips CC 73/72 to avoid overriding xsynth's `None`.
    pub(crate) env_set: bool,
    /// Generic CC values for all 128 controllers.
    /// Used to chase CC numbers not covered by the specific fields above.
    pub(crate) cc_values: [u8; 128],
}

impl Default for ChannelState {
    fn default() -> Self {
        Self {
            bank_msb: 0,
            bank_lsb: 0,
            program: 0,
            // Volume 默认 127（满；伪装 CC。xsynth 已不处理该 CC，
            // chase 回填给 yinhe-dsp 的 ChannelGain 用）。
            volume: 127,
            pan: 64,
            expression: 127,
            sustain: 0,
            attack: 0,
            release: 0,
            pitch_bend: 0.0,
            rpn_msb: None,
            rpn_lsb: None,
            data_entry_msb: 2,
            data_entry_lsb: 0,
            pitch_bend_sensitivity: 2.0,
            fine_tune: 0.0,
            coarse_tune: 0.0,
            rpn0_value: 256.0 / 16383.0,
            rpn1_value: 0.5,
            rpn2_value: 64.0 / 127.0,
            env_set: false,
            cc_values: [0; 128],
        }
    }
}

/// RPN 线协议涉及的原始 CC：选择器（101/100）与 Data Entry（6/38）。
/// chase 重放语义 RPN 时会改动这些 CC，需要按实时 dispatch 状态跳过/恢复。
pub(crate) const RPN_SELECTOR_CC_MASK: u128 =
    (1u128 << 101) | (1u128 << 100) | (1u128 << 6) | (1u128 << 38);

/// chase 应用时的跳过信息：seek 后已被实时事件 dispatch 过的控制器。
///
/// chase 是异步的，结果到达时渲染器可能已经 dispatch 了 seek 点之后的
/// 事件（包括 seek 点同 sample 的事件）。若整体覆盖，这些新值会被打回
/// seek 前的旧值（从中间小节开始播放时 PBS/PitchBend 被覆盖的根因），
/// 因此这些控制器必须跳过，只补齐尚未被实时事件覆盖的状态。
#[derive(Clone, Copy)]
pub(crate) struct ChaseSkip {
    /// 每 channel 128 bit：bit cc = 该 Raw CC 已被 dispatch。
    pub(crate) cc_mask: [u128; 256],
    /// PitchBendValue 已被 dispatch。
    pub(crate) pitch_bend: [bool; 256],
    /// PitchBendSensitivity（RPN 0）已被 dispatch。
    pub(crate) pbs: [bool; 256],
    /// FineTune（RPN 1）已被 dispatch。
    pub(crate) fine_tune: [bool; 256],
    /// CoarseTune（RPN 2）已被 dispatch。
    pub(crate) coarse_tune: [bool; 256],
    /// ProgramChange 已被 dispatch。
    pub(crate) program: [bool; 256],
}

// [T; 256] 不实现 Default（标准库只覆盖 N<=32），手写。
impl Default for ChaseSkip {
    fn default() -> Self {
        Self {
            cc_mask: [0; 256],
            pitch_bend: [false; 256],
            pbs: [false; 256],
            fine_tune: [false; 256],
            coarse_tune: [false; 256],
            program: [false; 256],
        }
    }
}

impl ChaseSkip {
    /// 标记一个已 dispatch 的事件，chase 应用时跳过对应控制器。
    pub(crate) fn mark(&mut self, event: &AudioEvent, channel: usize) {
        match event {
            AudioEvent::Channel(ev) => match ev {
                ChannelAudioEvent::Control(ControlEvent::Raw(cc, _)) => {
                    self.cc_mask[channel] |= 1u128 << cc;
                }
                ChannelAudioEvent::Control(ControlEvent::PitchBendValue(_)) => {
                    self.pitch_bend[channel] = true;
                }
                ChannelAudioEvent::ProgramChange(_) => self.program[channel] = true,
                _ => {}
            },
            // 引擎内部浮点 CC：chase 跳过粒度与 xsynth Raw CC 一致。
            AudioEvent::Cc { controller, .. } => {
                self.cc_mask[channel] |= 1u128 << controller;
            }
            AudioEvent::PitchBend(_) => self.pitch_bend[channel] = true,
            AudioEvent::ProgramChange(_) => self.program[channel] = true,
            // 原生 RPN 0/1/2 与三个高层参数同语义（chase 跳过粒度一致）。
            // 语义 RPN 在线协议上展开为 101/100/6/38，实时事件同样改动选择器与
            // Data Entry 原始值，记录到 cc_mask 以供 chase 决定是否恢复选择器。
            AudioEvent::Rpn { parameter, .. } => {
                // 与 rpn_cc_sequence 一致：RPN2 是 7-bit，只发 101/100/6；
                // 其余 14-bit 参数（含 RPN0/1）额外发 38。
                let mut mask = (1u128 << 101) | (1u128 << 100) | (1u128 << 6);
                if *parameter != 2 {
                    mask |= 1u128 << 38;
                }
                self.cc_mask[channel] |= mask;
                match parameter {
                    0 => self.pbs[channel] = true,
                    1 => self.fine_tune[channel] = true,
                    2 => self.coarse_tune[channel] = true,
                    _ => {}
                }
            }
            AudioEvent::Nrpn { .. } => {}
        }
    }
}

impl ChannelState {
    /// 应用一条事件流事件（原生 RPN/NRPN 或 xsynth 通道事件）。
    pub(crate) fn apply(&mut self, event: &AudioEvent) {
        match event {
            AudioEvent::Channel(ev) => self.apply_channel_event(ev),
            // 浮点 CC → chase 状态量化存 u8（xsynth/DSP 侧整数语义）。
            AudioEvent::Cc { controller, value } => {
                self.apply_cc(*controller, value.round().clamp(0.0, 127.0) as u8);
            }
            AudioEvent::PitchBend(v) => self.pitch_bend = *v,
            AudioEvent::ProgramChange(p) => self.program = *p,
            AudioEvent::Rpn { parameter, value } => self.apply_native_rpn(*parameter, *value),
            // NRPN：协议已是一等事件，当前无内部参数语义（留待扩展参数）。
            AudioEvent::Nrpn { .. } => {}
        }
    }

    /// 原生 RPN（归一化 f32 0..=1）展开为标准 MIDI CC 序列后走同一套
    /// `apply_cc` 路径：选择器（101/100）、Data Entry（6/38）、解析后的参数值
    /// 与原始 CC 记录都与实际播放/音源后端完全一致（单一语义来源）。
    fn apply_native_rpn(&mut self, parameter: u16, value: f32) {
        let (ccs, n) = yinhe_types::automation::rpn_cc_sequence(parameter, value, false, true);
        for &(cc, val) in &ccs[..n] {
            self.apply_cc(cc, val);
        }
    }

    fn apply_channel_event(&mut self, event: &ChannelAudioEvent) {
        match event {
            ChannelAudioEvent::Control(ControlEvent::Raw(cc, val)) => self.apply_cc(*cc, *val),
            ChannelAudioEvent::Control(ControlEvent::PitchBendValue(v)) => self.pitch_bend = *v,
            ChannelAudioEvent::ProgramChange(p) => self.program = *p,
            _ => {}
        }
    }

    /// 应用一条 CC（号 + 已量化的 u8 值）：记录 cc_values 并更新语义字段。
    fn apply_cc(&mut self, cc: u8, val: u8) {
        let cc_idx = cc as usize;
        if cc_idx < 128 {
            self.cc_values[cc_idx] = val;
        }
        match cc {
            0 => self.bank_msb = val,
            6 => {
                self.data_entry_msb = val;
                self.resolve_rpn();
            }
            7 => self.volume = val,
            10 => self.pan = val,
            11 => self.expression = val,
            32 => self.bank_lsb = val,
            38 => {
                self.data_entry_lsb = val;
                self.resolve_rpn();
            }
            64 => self.sustain = val,
            72 => {
                self.release = val;
                self.env_set = true;
            }
            73 => {
                self.attack = val;
                self.env_set = true;
            }
            100 => self.rpn_lsb = Some(val),
            101 => self.rpn_msb = Some(val),
            _ => {}
        }
    }

    fn resolve_rpn(&mut self) {
        let (Some(msb), Some(lsb)) = (self.rpn_msb, self.rpn_lsb) else {
            return;
        };
        if msb != 0 {
            return;
        }
        match lsb {
            0 => {
                self.pitch_bend_sensitivity =
                    self.data_entry_msb as f32 + self.data_entry_lsb as f32 / 100.0;
                self.rpn0_value = (((self.data_entry_msb as u16) << 7)
                    | u16::from(self.data_entry_lsb)) as f32
                    / 16383.0;
            }
            1 => {
                let val = ((self.data_entry_msb as u16) << 7) + self.data_entry_lsb as u16;
                self.fine_tune = (val as f32 - 8192.0) / 8192.0 * 100.0;
                self.rpn1_value = (val as f32 / 16383.0).clamp(0.0, 1.0);
            }
            2 => {
                self.coarse_tune = self.data_entry_msb as f32 - 64.0;
                self.rpn2_value = (self.data_entry_msb as f32 / 127.0).clamp(0.0, 1.0);
            }
            _ => {}
        }
    }

    /// 编辑试听的状态清洗：忽略工程的 CC64 延音踏板，避免 NoteOff 后声音被踏板
    /// 永久 hold 住。其余音色/音量/声像/弯音/音源参数照常跟随。
    pub(crate) fn sanitize_for_preview(&mut self) {
        self.sustain = 0;
        self.cc_values[64] = 0;
    }

    /// 计算 chase 应用时要发送的事件列表；`skip` 中标记的控制器跳过。
    /// 独立为纯函数，便于单元测试直接观察跳过行为。
    pub(crate) fn events_to_send(&self, channel: usize, skip: &ChaseSkip) -> Vec<AudioEvent> {
        let mut out = Vec::with_capacity(24);
        let mut push_raw = |cc: u8, val: u8| {
            if skip.cc_mask[channel] & (1u128 << cc) == 0 {
                out.push(AudioEvent::Cc {
                    controller: cc,
                    value: f32::from(val),
                });
            }
        };
        push_raw(0, self.bank_msb);
        push_raw(32, self.bank_lsb);
        push_raw(64, self.sustain);
        if self.env_set {
            push_raw(73, self.attack);
            push_raw(72, self.release);
        }
        // CC7/10/11 的增益/声像由 yinhe-dsp 通道段处理，但音源层也要拿到
        // 实时值（SF2 文件 modulator 的来源、SFZ `xfin/xfout` 门控），所以
        // 这里仍作为普通 CC 重放；CC71/74 只走音源层。
        // DSP 侧的回填见 `AudioEngine::apply_chase_result`。
        if !skip.program[channel] {
            out.push(AudioEvent::ProgramChange(self.program));
        }
        // RPN 0/1/2：以原生事件重放（按后端适配），原始 14-bit 值无损。
        // 与后端默认值等价的参数不发送：避免无谓的 RPN 选择器/Data Entry
        // 改写（连续播放里从未发过事件的参数不会改变选择器状态）。
        let rpn_raw = |parameter: u16, value: f32| -> u16 {
            let max = if parameter == 2 { 127.0 } else { 16383.0 };
            (value.clamp(0.0, 1.0) * max).round() as u16
        };
        if !skip.pbs[channel] && rpn_raw(0, self.rpn0_value) != 256 {
            out.push(AudioEvent::Rpn {
                parameter: 0,
                value: self.rpn0_value,
            });
        }
        if !skip.fine_tune[channel] && rpn_raw(1, self.rpn1_value) != 8192 {
            out.push(AudioEvent::Rpn {
                parameter: 1,
                value: self.rpn1_value,
            });
        }
        if !skip.coarse_tune[channel] && rpn_raw(2, self.rpn2_value) != 64 {
            out.push(AudioEvent::Rpn {
                parameter: 2,
                value: self.rpn2_value,
            });
        }
        if !skip.pitch_bend[channel] {
            out.push(AudioEvent::PitchBend(self.pitch_bend));
        }

        // 通用 CC：发送未被特定字段覆盖、未被 dispatch 覆盖且非 0 的控制器。
        // CCs already sent: 0, 32, 64, 72, 73。
        // CC7/10/11 不在排除列表：音源层需要它们做 modulator 来源/门控。
        // RPN-related CCs (100, 101, 6, 38) are carried by the native RPN
        // events above (never replayed as raw CC).
        const ALREADY_SENT: [u8; 7] = [0, 6, 32, 38, 64, 72, 73];
        for cc in 0u8..128u8 {
            let val = self.cc_values[cc as usize];
            if val != 0
                && !ALREADY_SENT.contains(&cc)
                && cc != 100
                && cc != 101
                && skip.cc_mask[channel] & (1u128 << cc) == 0
            {
                out.push(AudioEvent::Cc {
                    controller: cc,
                    value: f32::from(val),
                });
            }
        }
        out
    }

    /// 快照里的 RPN 线协议足迹（101/100/6/38 的原始 CC 值）；从未出现
    /// CC101 时返回 None，避免向从未选过 RPN 的通道补发默认 0/0 选择器。
    pub(crate) fn rpn_cc_footprint(&self) -> Option<[u8; 4]> {
        self.rpn_msb?;
        Some([
            self.cc_values[101],
            self.cc_values[100],
            self.cc_values[6],
            self.cc_values[38],
        ])
    }

    /// 通道级 DSP CC 的当前值（chase 回填给 yinhe-dsp 模块用）。
    pub(crate) fn dsp_cc_value(&self, cc: u8) -> u8 {
        match cc {
            7 => self.volume,
            10 => self.pan,
            11 => self.expression,
            other => self.cc_values[other as usize],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_channel_state_apply() {
        let mut state = ChannelState::default();
        state.apply_channel_event(&ChannelAudioEvent::Control(ControlEvent::Raw(7, 100)));
        assert_eq!(state.volume, 100);
        assert_eq!(state.cc_values[7], 100);
        state.apply_channel_event(&ChannelAudioEvent::Control(ControlEvent::Raw(10, 100)));
        assert_eq!(state.pan, 100);
        assert_eq!(state.cc_values[10], 100);

        state.apply_channel_event(&ChannelAudioEvent::Control(ControlEvent::Raw(101, 0)));
        assert_eq!(state.rpn_msb, Some(0));

        state.apply_channel_event(&ChannelAudioEvent::Control(ControlEvent::Raw(100, 0)));
        assert_eq!(state.rpn_lsb, Some(0));

        state.apply_channel_event(&ChannelAudioEvent::Control(ControlEvent::Raw(6, 12)));
        assert_eq!(state.data_entry_msb, 12);

        state.apply_channel_event(&ChannelAudioEvent::ProgramChange(42));
        assert_eq!(state.program, 42);

        state.apply_channel_event(&ChannelAudioEvent::Control(ControlEvent::PitchBendValue(
            0.5,
        )));
        assert!((state.pitch_bend - 0.5).abs() < f32::EPSILON);
    }

    #[test]
    fn test_channel_state_default() {
        let state = ChannelState::default();
        assert_eq!(state.volume, 127);
        assert_eq!(state.pan, 64);
        assert_eq!(state.expression, 127);
        assert_eq!(state.program, 0);
        assert_eq!(state.data_entry_msb, 2);
        assert!(!state.env_set);
        assert!((state.pitch_bend).abs() < f32::EPSILON);
        assert_eq!(state.rpn_msb, None);
        assert_eq!(state.rpn_lsb, None);
        assert!((state.pitch_bend_sensitivity - 2.0).abs() < f32::EPSILON);
        assert!((state.fine_tune - 0.0).abs() < f32::EPSILON);
        assert!((state.coarse_tune - 0.0).abs() < f32::EPSILON);
    }

    #[test]
    fn test_rpn_pitch_bend_sensitivity() {
        let mut state = ChannelState::default();
        state.apply_channel_event(&ChannelAudioEvent::Control(ControlEvent::Raw(101, 0)));
        state.apply_channel_event(&ChannelAudioEvent::Control(ControlEvent::Raw(100, 0)));
        state.apply_channel_event(&ChannelAudioEvent::Control(ControlEvent::Raw(6, 5)));
        assert!((state.pitch_bend_sensitivity - 5.0).abs() < f32::EPSILON);
    }

    #[test]
    fn test_rpn_pitch_bend_sensitivity_with_lsb() {
        let mut state = ChannelState::default();
        state.apply_channel_event(&ChannelAudioEvent::Control(ControlEvent::Raw(101, 0)));
        state.apply_channel_event(&ChannelAudioEvent::Control(ControlEvent::Raw(100, 0)));
        state.apply_channel_event(&ChannelAudioEvent::Control(ControlEvent::Raw(6, 2)));
        state.apply_channel_event(&ChannelAudioEvent::Control(ControlEvent::Raw(38, 50)));
        assert!((state.pitch_bend_sensitivity - 2.5).abs() < f32::EPSILON);
    }

    #[test]
    fn test_rpn_fine_tune() {
        let mut state = ChannelState::default();
        state.apply_channel_event(&ChannelAudioEvent::Control(ControlEvent::Raw(101, 0)));
        state.apply_channel_event(&ChannelAudioEvent::Control(ControlEvent::Raw(100, 1)));
        state.apply_channel_event(&ChannelAudioEvent::Control(ControlEvent::Raw(6, 64)));
        state.apply_channel_event(&ChannelAudioEvent::Control(ControlEvent::Raw(38, 0)));
        let expected = ((64u16 << 6) as f32 - 4096.0) / 4096.0 * 100.0;
        assert!((state.fine_tune - expected).abs() < 0.01);
    }

    #[test]
    fn test_rpn_coarse_tune() {
        let mut state = ChannelState::default();
        state.apply_channel_event(&ChannelAudioEvent::Control(ControlEvent::Raw(101, 0)));
        state.apply_channel_event(&ChannelAudioEvent::Control(ControlEvent::Raw(100, 2)));
        state.apply_channel_event(&ChannelAudioEvent::Control(ControlEvent::Raw(6, 70)));
        assert!((state.coarse_tune - 6.0).abs() < f32::EPSILON);
    }

    #[test]
    fn test_chase_skip_mark() {
        let mut skip = ChaseSkip::default();
        skip.mark(
            &AudioEvent::Cc {
                controller: 64,
                value: 1.0,
            },
            3,
        );
        skip.mark(&AudioEvent::PitchBend(0.5), 3);
        skip.mark(&AudioEvent::ProgramChange(5), 3);
        assert_ne!(skip.cc_mask[3] & (1u128 << 64), 0);
        assert_eq!(skip.cc_mask[3] & (1u128 << 7), 0);
        assert!(skip.pitch_bend[3]);
        assert!(skip.program[3]);
        assert!(!skip.pbs[3]);
        assert_eq!(skip.cc_mask[0], 0); // 其他 channel 不受影响
    }

    #[test]
    fn test_events_to_send_skips_dispatched() {
        let mut state = ChannelState {
            volume: 100,
            pitch_bend_sensitivity: 48.0,
            pitch_bend: 0.5,
            ..Default::default()
        };
        state.cc_values[91] = 80; // 通用 CC（reverb），不走专门字段
        state.cc_values[1] = 64; // Modulation（音源层 CC，会发送）
        state.cc_values[7] = 100; // 通道音量：DSP 与音源层都要
        state.cc_values[10] = 64; // 声像：DSP 与音源层都要
        state.cc_values[11] = 127; // 表情：DSP 与音源层都要

        let mut skip = ChaseSkip::default();
        skip.cc_mask[0] |= 1u128 << 1; // CC1 已 dispatch
        skip.cc_mask[0] |= 1u128 << 91; // CC91 已 dispatch
        skip.pbs[0] = true; // PitchBendSensitivity 已 dispatch
        skip.pitch_bend[0] = true; // PitchBendValue 已 dispatch

        let events = state.events_to_send(0, &skip);
        let has_raw_cc = |cc: u8| {
            events
                .iter()
                .any(|e| matches!(e, AudioEvent::Cc { controller: c, .. } if *c == cc))
        };
        // CC7/10/11：混音台 DSP 处理，但音源层也要拿实时值做 modulator 来源/门控。
        for cc in [7u8, 10, 11] {
            assert!(has_raw_cc(cc), "CC{cc} 应同时出现在 chase 事件中");
        }
        // CC71/74 只走音源层；值为 0 时不会出现在通用 CC 重放里。
        for cc in [71u8, 74] {
            assert!(!has_raw_cc(cc), "CC{cc} 当前无值，不应出现");
        }
        // skip 标记的 CC 不发送
        assert!(!has_raw_cc(1));
        assert!(!has_raw_cc(91));
        // CC7 被实时 dispatch 覆盖时，chase 也不能把旧值打回去。
        let mut skip7 = skip;
        skip7.cc_mask[0] |= 1u128 << 7;
        let events7 = state.events_to_send(0, &skip7);
        assert!(
            !events7
                .iter()
                .any(|e| matches!(e, AudioEvent::Cc { controller: 7, .. }))
        );
        // skip 标记的 RPN 0 不发送
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, AudioEvent::Rpn { parameter: 0, .. }))
        );
        assert!(!events.iter().any(|e| matches!(e, AudioEvent::PitchBend(_))));
        // 未跳过的控制器仍在
        assert!(
            events
                .iter()
                .any(|e| matches!(e, AudioEvent::ProgramChange(_)))
        );
        // 其他 channel 不受跳过影响
        let other = state.events_to_send(1, &skip);
        assert!(other.iter().any(|e| matches!(
            e,
            AudioEvent::Cc {
                controller: 1,
                value: 64.0
            }
        )));
    }

    /// RPN 0/1/2 chase 以归一化 f32 无损重放（不经过整数往返）。
    #[test]
    fn rpn_chase_replays_normalized_values() {
        let state = ChannelState {
            rpn0_value: 0.4,
            rpn1_value: 0.75,
            rpn2_value: 0.6,
            ..Default::default()
        };
        let events = state.events_to_send(0, &ChaseSkip::default());
        assert!(events.iter().any(
            |e| matches!(e, AudioEvent::Rpn { parameter: 0, value } if (*value - 0.4).abs() < 1e-6)
        ));
        assert!(events.iter().any(
            |e| matches!(e, AudioEvent::Rpn { parameter: 1, value } if (*value - 0.75).abs() < 1e-6)
        ));
        assert!(events.iter().any(
            |e| matches!(e, AudioEvent::Rpn { parameter: 2, value } if (*value - 0.6).abs() < 1e-6)
        ));
    }

    /// 原生 RPN 事件：与 MIDI 标准语义一致（全 f32），并更新归一化值。
    #[test]
    fn native_rpn_updates_state_and_normalized_values() {
        let mut state = ChannelState::default();
        let pbs_value = ((5u16 << 7) | 50) as f32 / 16383.0;
        state.apply(&AudioEvent::Rpn {
            parameter: 0,
            value: pbs_value,
        });
        assert!((state.pitch_bend_sensitivity - 5.5).abs() < 1e-5);
        assert!((state.rpn0_value - pbs_value).abs() < 1e-6);

        state.apply(&AudioEvent::Rpn {
            parameter: 1,
            value: 0.5,
        });
        assert!(state.fine_tune.abs() < 1e-5);
        // Data Entry 14-bit 中心 8192；归一化值按 8192/16383 还原。
        assert!((state.rpn1_value - 8192.0 / 16383.0).abs() < 1e-6);

        state.apply(&AudioEvent::Rpn {
            parameter: 2,
            value: 70.0 / 127.0,
        });
        assert!((state.coarse_tune - 6.0).abs() < 1e-5);
        assert!((state.rpn2_value - 70.0 / 127.0).abs() < 1e-6);

        // 扩展号安全忽略
        state.apply(&AudioEvent::Rpn {
            parameter: 77,
            value: 1.0,
        });
        assert!((state.pitch_bend_sensitivity - 5.5).abs() < 1e-5);
    }

    #[test]
    fn test_rpn_no_selection_no_resolve() {
        let mut state = ChannelState::default();
        state.apply_channel_event(&ChannelAudioEvent::Control(ControlEvent::Raw(6, 10)));
        assert!((state.pitch_bend_sensitivity - 2.0).abs() < f32::EPSILON);
        assert!((state.fine_tune - 0.0).abs() < f32::EPSILON);
        assert!((state.coarse_tune - 0.0).abs() < f32::EPSILON);
    }

    #[test]
    fn preview_state_clears_sustain_before_replaying_events() {
        let mut st = ChannelState::default();
        st.apply(&AudioEvent::Cc {
            controller: 64,
            value: 127.0,
        });
        st.apply(&AudioEvent::Cc {
            controller: 7,
            value: 100.0,
        });
        assert_eq!(st.sustain, 127);
        st.sanitize_for_preview();
        assert_eq!(st.sustain, 0);
        assert_eq!(st.cc_values[64], 0);
        let skip = ChaseSkip::default();
        let events = st.events_to_send(0, &skip);
        assert!(
            events
                .iter()
                .any(|e| matches!(e, AudioEvent::Cc { controller: 64, value } if *value == 0.0)),
            "编辑试听必须发送 CC64=0，不能继承工程的 127 踏板"
        );
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, AudioEvent::Cc { controller: 64, value } if *value > 0.0))
        );
    }
}
