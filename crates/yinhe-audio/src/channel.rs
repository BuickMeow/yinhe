use yinhe_types::midi_interpret::{RpnDecoder, RpnMode};

use crate::audio_model::{ChannelAudioEvent, ControlEvent};

use crate::audio_model::AudioEvent;

/// MIDI channel state for chase (restoring controller values after seek).
///
/// Default values match xsynth-core's internal defaults and GM spec:
///   - Volume 127, Pan 64, Expression 127
///   - Pitch bend sensitivity 2 semitones
///   - Sustain 0 (damper off)
///   - Attack/Release are `None` in xsynth → only sent when MIDI file sets them
#[derive(Clone)]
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
    /// `cc_set` 区分“从未设置（未知/默认）”与“显式写入了 0”。
    pub(crate) cc_values: [u8; 128],
    pub(crate) cc_set: u128,
    pub(crate) program_set: bool,
    pub(crate) pitch_bend_set: bool,
    /// RPN 0/1/2 是否被显式写入（bit0/1/2）。
    pub(crate) rpn_set: u8,
    /// 未知/通用 NRPN 参数最后写入值（归一化 0..1），保持写入更新顺序。
    pub(crate) nrpn_values: Vec<(u16, f32)>,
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
            pitch_bend_sensitivity: 2.0,
            fine_tune: 0.0,
            coarse_tune: 0.0,
            rpn0_value: 256.0 / 16383.0,
            rpn1_value: 0.5,
            rpn2_value: 64.0 / 127.0,
            env_set: false,
            cc_values: [0; 128],
            cc_set: 0,
            program_set: false,
            pitch_bend_set: false,
            rpn_set: 0,
            nrpn_values: Vec::new(),
        }
    }
}

impl ChannelState {
    /// 无剩余自动化来源时控制器恢复到的有效初始值（GM 默认 / 引擎初值）。
    pub(crate) fn default_cc_value(cc: u8) -> u8 {
        match cc {
            7 | 11 => 127,
            10 => 64,
            71..=78 => 64,
            91 => 40,
            _ => 0,
        }
    }

    fn rpn_default_value(parameter: u16) -> f32 {
        match parameter {
            0 => 256.0 / 16383.0,
            1 => 8192.0 / 16383.0,
            2 => 64.0 / 127.0,
            _ => 0.0,
        }
    }

    fn rpn_raw(parameter: u16, value: f32) -> u16 {
        let max = if parameter == 2 { 127.0 } else { 16383.0 };
        (value.clamp(0.0, 1.0) * max).round() as u16
    }
}

/// chase 应用时的跳过信息：seek 后已被实时事件 dispatch 过的控制器。
///
/// chase 是异步的，结果到达时渲染器可能已经 dispatch 了 seek 点之后的
/// 事件（包括 seek 点同 sample 的事件）。若整体覆盖，这些新值会被打回
/// seek 前的旧值（从中间小节开始播放时 PBS/PitchBend 被覆盖的根因），
/// 因此这些控制器必须跳过，只补齐尚未被实时事件覆盖的状态。
#[derive(Clone)]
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
    /// 已 dispatch 的 NRPN (channel, parameter)；数量通常为 0，用稀疏表避免
    /// 每个通道 16384 bit 的固定开销。
    pub(crate) nrpn_dispatched: Vec<(u16, u16)>,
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
            nrpn_dispatched: Vec::new(),
        }
    }
}

impl ChaseSkip {
    /// 清空指定通道自 seek 以来已派发的标记（旁通/掩码变化时只清理受影响
    /// 通道，后续新事件仍会重新打点，旧异步 chase 结果由 generation 丢弃）。
    pub(crate) fn clear_channel(&mut self, channel: usize) {
        if channel >= 256 {
            return;
        }
        self.cc_mask[channel] = 0;
        self.pitch_bend[channel] = false;
        self.pbs[channel] = false;
        self.fine_tune[channel] = false;
        self.coarse_tune[channel] = false;
        self.program[channel] = false;
        self.nrpn_dispatched
            .retain(|&(ch, _)| usize::from(ch) != channel);
    }

    pub(crate) fn nrpn_dispatched(&self, channel: usize, parameter: u16) -> bool {
        self.nrpn_dispatched
            .iter()
            .any(|&(ch, p)| usize::from(ch) == channel && p == parameter)
    }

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
            AudioEvent::Rpn { parameter, .. } => match parameter {
                0 => self.pbs[channel] = true,
                1 => self.fine_tune[channel] = true,
                2 => self.coarse_tune[channel] = true,
                _ => {}
            },
            AudioEvent::Nrpn { parameter, .. } => {
                let ch = channel as u16;
                if !self
                    .nrpn_dispatched
                    .iter()
                    .any(|&(c, p)| c == ch && p == *parameter)
                {
                    self.nrpn_dispatched.push((ch, *parameter));
                }
            }
        }
    }
}

/// 瞬时/相对控制命令：不作为可持久恢复的控制器状态（CC96/97 已知参数
/// 在导入/音源层解析成绝对语义，CC120/121/123 是动作命令）。
fn is_persistent_channel_cc(cc: u8) -> bool {
    !matches!(cc, 96 | 97 | 120 | 121 | 123)
}

fn skip_bit_rpn(parameter: u16, channel: usize, skip: &ChaseSkip) -> bool {
    match parameter {
        0 => skip.pbs[channel],
        1 => skip.fine_tune[channel],
        2 => skip.coarse_tune[channel],
        _ => false,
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
            AudioEvent::PitchBend(v) => {
                self.pitch_bend = *v;
                self.pitch_bend_set = true;
            }
            AudioEvent::ProgramChange(p) => {
                self.program = *p;
                self.program_set = true;
            }
            AudioEvent::Rpn { parameter, value } => self.apply_native_rpn(*parameter, *value),
            // NRPN：保留最后写入值（未知参数不虚构音源效果，但可随 chase/旁通恢复）。
            AudioEvent::Nrpn { parameter, value } => {
                // GM2 NRPN 别名（如 1:32 → CC74）与普通 CC 控制同一有效目标：
                // 状态按实际作用目标归并，后写覆盖前写；模型仍保留原始 NRPN lane身份。
                if let Some(cc) = yinhe_types::midi_interpret::nrpn_alias_cc(*parameter) {
                    let max = RpnDecoder::data_entry_max(RpnMode::Nrpn, *parameter);
                    let raw = (value.clamp(0.0, 1.0) * max).round() as u16;
                    let msb = if max <= 127.0 {
                        raw as u8
                    } else {
                        (raw >> 7) as u8
                    };
                    self.apply_cc(cc, msb);
                } else if let Some(slot) =
                    self.nrpn_values.iter_mut().find(|(p, _)| *p == *parameter)
                {
                    slot.1 = *value;
                } else {
                    self.nrpn_values.push((*parameter, *value));
                }
            }
        }
    }

    fn apply_channel_event(&mut self, event: &ChannelAudioEvent) {
        match event {
            ChannelAudioEvent::Control(ControlEvent::Raw(cc, val)) => self.apply_cc(*cc, *val),
            ChannelAudioEvent::Control(ControlEvent::PitchBendValue(v)) => {
                self.pitch_bend = *v;
                self.pitch_bend_set = true;
            }
            ChannelAudioEvent::ProgramChange(p) => {
                self.program = *p;
                self.program_set = true;
            }
            _ => {}
        }
    }

    /// 应用一条普通 CC（号 + 已量化的 u8 值）：只记录 CC 状态，不解析 RPN 选择器。
    /// RPN 参数由 `apply` 的 `AudioEvent::Rpn` 分支直接更新（与 Plain CC6/38 状态
    /// 解耦，chase 按 lane 查询应用的结果与 lane 遍历顺序无关）。
    fn apply_cc(&mut self, cc: u8, val: u8) {
        match cc {
            121 => {
                self.reset_controllers();
                return;
            }
            96 | 97 | 119 | 120 | 123 => return,
            _ => {}
        }
        let cc_idx = cc as usize;
        if cc_idx < 128 {
            self.cc_values[cc_idx] = val;
            self.cc_set |= 1u128 << cc;
        }
        match cc {
            0 => self.bank_msb = val,
            7 => self.volume = val,
            10 => self.pan = val,
            11 => self.expression = val,
            32 => self.bank_lsb = val,
            64 => self.sustain = val,
            72 => {
                self.release = val;
                self.env_set = true;
            }
            73 => {
                self.attack = val;
                self.env_set = true;
            }
            _ => {}
        }
    }

    /// 原生 RPN（归一化 f32 0..=1）量化到 Data Entry 14-bit/7-bit 后更新调音参数。
    /// 编码域与 `rpn_cc_sequence` 完全一致（RPN2 7-bit，RPN0/1 14-bit），不触碰
    /// Plain CC 的原始 CC 记录。
    fn apply_native_rpn(&mut self, parameter: u16, value: f32) {
        if parameter <= 2 {
            self.rpn_set |= 1u8 << parameter;
        }
        let max = RpnDecoder::data_entry_max(RpnMode::Rpn, parameter);
        let raw = (value.clamp(0.0, 1.0) * max).round() as u16;
        let data_msb = if max <= 127.0 {
            raw as u8
        } else {
            (raw >> 7) as u8
        };
        let data_lsb = if max <= 127.0 { 0 } else { (raw & 0x7F) as u8 };
        self.apply_rpn_param(parameter, data_msb, data_lsb);
        match parameter {
            0 => self.rpn0_value = f32::from(raw) / max,
            1 => self.rpn1_value = f32::from(raw) / max,
            2 => self.rpn2_value = f32::from(raw) / max,
            _ => {}
        }
    }

    fn apply_rpn_param(&mut self, parameter: u16, data_msb: u8, data_lsb: u8) {
        match parameter {
            0 => self.pitch_bend_sensitivity = f32::from(data_msb) + f32::from(data_lsb) / 100.0,
            1 => {
                let raw = (u16::from(data_msb) << 7) | u16::from(data_lsb);
                self.fine_tune = (f32::from(raw) - 8192.0) / 8192.0 * 100.0;
            }
            2 => self.coarse_tune = f32::from(data_msb) - 64.0,
            _ => {}
        }
    }

    /// CC121 Reset All Controllers：清空控制器与 RPN/NRPN 状态，恢复
    /// 默认 PB/音量/声像/表情；保留 Bank 与 Program（与音源层语义一致），
    /// 并保留 Channel Volume（CC7）。
    fn reset_controllers(&mut self) {
        let bank_msb = self.bank_msb;
        let bank_lsb = self.bank_lsb;
        let program = self.program;
        let program_set = self.program_set;
        let volume = self.volume;
        let cc7 = self.cc_values[7];
        let cc7_set = self.cc_set & (1u128 << 7) != 0;
        *self = Self::default();
        self.bank_msb = bank_msb;
        self.bank_lsb = bank_lsb;
        self.program = program;
        self.program_set = program_set;
        self.volume = volume;
        self.cc_values[7] = cc7;
        if cc7_set {
            self.cc_set |= 1u128 << 7;
        }
    }

    /// 编辑试听的状态清洗：忽略工程的 CC64 延音踏板，避免 NoteOff 后声音被踏板
    /// 永久 hold 住。其余音色/音量/声像/弯音/音源参数照常跟随。
    pub(crate) fn sanitize_for_preview(&mut self) {
        self.sustain = 0;
        self.cc_values[64] = 0;
        // 试听必须显式发 CC64=0（保留 known 标记，不能被“未设置不发送”过滤）。
        self.cc_set |= 1u128 << 64;
    }

    /// 计算 chase 应用时要发送的事件列表；`skip` 中标记的控制器跳过。
    /// 独立为纯函数，便于单元测试直接观察跳过行为。
    pub(crate) fn events_to_send(&self, channel: usize, skip: &ChaseSkip) -> Vec<AudioEvent> {
        let mut out = Vec::with_capacity(24);
        let skipped_cc = |cc: u8| skip.cc_mask[channel] & (1u128 << cc) != 0;
        let mut push_raw = |cc: u8, val: u8| {
            if !skipped_cc(cc) {
                out.push(AudioEvent::Cc {
                    controller: cc,
                    value: f32::from(val),
                });
            }
        };
        let cc_known = |cc: u8| self.cc_set & (1u128 << cc) != 0;
        // 只发送显式已知或非默认值：未知 CC 不应在 seek/旁通时被批量写 0。
        if cc_known(0) || self.bank_msb != 0 {
            push_raw(0, self.bank_msb);
        }
        if cc_known(32) || self.bank_lsb != 0 {
            push_raw(32, self.bank_lsb);
        }
        if cc_known(64) || self.sustain != 0 {
            push_raw(64, self.sustain);
        }
        if cc_known(73) || (self.env_set && self.attack != 0) {
            push_raw(73, self.attack);
        }
        if cc_known(72) || (self.env_set && self.release != 0) {
            push_raw(72, self.release);
        }
        if (self.program_set || self.program != 0) && !skip.program[channel] {
            out.push(AudioEvent::ProgramChange(self.program));
        }
        // RPN 0/1/2：只有显式写入或非默认值才重放；显式写入默认值也要重放。
        for parameter in 0u16..=2 {
            if skip_bit_rpn(parameter, channel, skip) {
                continue;
            }
            let value = match parameter {
                0 => self.rpn0_value,
                1 => self.rpn1_value,
                _ => self.rpn2_value,
            };
            let set = self.rpn_set & (1u8 << parameter) != 0;
            if set
                || Self::rpn_raw(parameter, value)
                    != Self::rpn_raw(parameter, Self::rpn_default_value(parameter))
            {
                out.push(AudioEvent::Rpn { parameter, value });
            }
        }
        if !skip.pitch_bend[channel] && (self.pitch_bend_set || self.pitch_bend != 0.0) {
            out.push(AudioEvent::PitchBend(self.pitch_bend));
        }
        for &(parameter, value) in &self.nrpn_values {
            if !skip.nrpn_dispatched(channel, parameter) {
                out.push(AudioEvent::Nrpn { parameter, value });
            }
        }
        // 通用 CC：显式已知（含 0）或非 0 才发送；RPN 选择器 CC 由语义 RPN 负责。
        const HANDLED_EXPLICIT: [u8; 5] = [0, 32, 64, 72, 73];
        for cc in 0u8..128u8 {
            let val = self.cc_values[cc as usize];
            if !cc_known(cc) && val == 0 {
                continue;
            }
            if HANDLED_EXPLICIT.contains(&cc)
                || cc == 100
                || cc == 101
                || cc == 98
                || cc == 99
                || !is_persistent_channel_cc(cc)
                || skipped_cc(cc)
            {
                continue;
            }
            out.push(AudioEvent::Cc {
                controller: cc,
                value: f32::from(val),
            });
        }
        out
    }

    /// 旁通变化时 old -> new 的最小恢复事件集：
    /// - 仍在的来源：新值或新出现的值；
    /// - 已失效的来源（old 已知、new 未知）：显式恢复有效初始值；
    /// - 两侧未知的参数完全不触碰（不粗暴全通道 Reset）。
    pub(crate) fn bypass_restore_events(
        old: Option<&ChannelState>,
        new: Option<&ChannelState>,
    ) -> Vec<AudioEvent> {
        let default_state = ChannelState::default();
        let old = old.unwrap_or(&default_state);
        let new = new.unwrap_or(&default_state);
        let mut out = Vec::new();
        for cc in 0u8..128u8 {
            if !is_persistent_channel_cc(cc) || matches!(cc, 98..=101) {
                continue;
            }
            let bit = 1u128 << cc;
            let old_known = old.cc_set & bit != 0;
            let new_known = new.cc_set & bit != 0;
            if new_known {
                if !old_known || old.cc_values[cc as usize] != new.cc_values[cc as usize] {
                    out.push(AudioEvent::Cc {
                        controller: cc,
                        value: f32::from(new.cc_values[cc as usize]),
                    });
                }
            } else if old_known {
                out.push(AudioEvent::Cc {
                    controller: cc,
                    value: f32::from(Self::default_cc_value(cc)),
                });
            }
        }
        if new.program_set {
            if !old.program_set || old.program != new.program {
                out.push(AudioEvent::ProgramChange(new.program));
            }
        } else if old.program_set {
            out.push(AudioEvent::ProgramChange(0));
        }
        if new.pitch_bend_set {
            if !old.pitch_bend_set || (old.pitch_bend - new.pitch_bend).abs() > 1e-6 {
                out.push(AudioEvent::PitchBend(new.pitch_bend));
            }
        } else if old.pitch_bend_set {
            out.push(AudioEvent::PitchBend(0.0));
        }
        for parameter in 0u16..=2 {
            let mask = 1u8 << parameter;
            let old_value = match parameter {
                0 => old.rpn0_value,
                1 => old.rpn1_value,
                _ => old.rpn2_value,
            };
            let new_value = match parameter {
                0 => new.rpn0_value,
                1 => new.rpn1_value,
                _ => new.rpn2_value,
            };
            let old_known = old.rpn_set & mask != 0;
            let new_known = new.rpn_set & mask != 0;
            if new_known {
                if !old_known
                    || Self::rpn_raw(parameter, old_value) != Self::rpn_raw(parameter, new_value)
                {
                    out.push(AudioEvent::Rpn {
                        parameter,
                        value: new_value,
                    });
                }
            } else if old_known {
                out.push(AudioEvent::Rpn {
                    parameter,
                    value: Self::rpn_default_value(parameter),
                });
            }
        }
        for &(parameter, value) in &new.nrpn_values {
            let old_value = old
                .nrpn_values
                .iter()
                .find(|(p, _)| *p == parameter)
                .map(|&(_, v)| v);
            if old_value.is_none_or(|ov| (ov - value).abs() > 1e-6) {
                out.push(AudioEvent::Nrpn { parameter, value });
            }
        }
        // 未知 NRPN 没有统一默认音源效果；消失时不再盲目发 0 覆盖仍在生效的
        // 同目标 CC/插件状态（别名已在上方归并到实际 CC 目标恢复默认值）。
        let _ = &old.nrpn_values;
        out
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

        state.apply_channel_event(&ChannelAudioEvent::Control(ControlEvent::Raw(6, 12)));
        assert_eq!(state.cc_values[6], 12);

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
        assert!(!state.env_set);
        assert!((state.pitch_bend).abs() < f32::EPSILON);
        assert!((state.pitch_bend_sensitivity - 2.0).abs() < f32::EPSILON);
        assert!((state.fine_tune - 0.0).abs() < f32::EPSILON);
        assert!((state.coarse_tune - 0.0).abs() < f32::EPSILON);
    }

    // 引擎 chase 快照只消费 lane 展平出的语义 RPN 事件；原始 CC 选择器解析由
    // `yinhe_types::midi_interpret::RpnDecoder` 及其测试覆盖。
    #[test]
    fn test_rpn_pitch_bend_sensitivity() {
        let mut state = ChannelState::default();
        state.apply(&AudioEvent::Rpn {
            parameter: 0,
            value: 640.0 / 16_383.0,
        });
        assert!((state.pitch_bend_sensitivity - 5.0).abs() < f32::EPSILON);
    }

    #[test]
    fn test_rpn_pitch_bend_sensitivity_with_lsb() {
        let mut state = ChannelState::default();
        state.apply(&AudioEvent::Rpn {
            parameter: 0,
            value: 306.0 / 16_383.0, // (2 << 7) | 50
        });
        assert!((state.pitch_bend_sensitivity - 2.5).abs() < f32::EPSILON);
    }

    #[test]
    fn test_rpn_fine_tune() {
        let mut state = ChannelState::default();
        state.apply(&AudioEvent::Rpn {
            parameter: 1,
            value: 12_288.0 / 16_383.0,
        });
        assert!((state.fine_tune - 50.0).abs() < 1e-3);
    }

    #[test]
    fn test_rpn_coarse_tune() {
        let mut state = ChannelState::default();
        state.apply(&AudioEvent::Rpn {
            parameter: 2,
            value: 70.0 / 127.0,
        });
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
            program: 5,
            program_set: true,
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
        let mut skip7 = skip.clone();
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

    #[test]
    fn nrpn_chase_skip_granularity_and_clear_channel() {
        let state = ChannelState {
            nrpn_values: vec![(0x1234, 0.25), (0x5678, 0.75)],
            ..Default::default()
        };
        let mut skip = ChaseSkip::default();
        skip.mark(
            &AudioEvent::Nrpn {
                parameter: 0x1234,
                value: 0.5,
            },
            3,
        );
        let events = state.events_to_send(3, &skip);
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, AudioEvent::Nrpn { parameter, .. } if *parameter == 0x1234)),
            "已 dispatch 的 NRPN 参数应被 chase 跳过"
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, AudioEvent::Nrpn { parameter, .. } if *parameter == 0x5678)),
            "其他 NRPN 参数仍需补齐"
        );
        skip.clear_channel(3);
        let events = state.events_to_send(3, &skip);
        assert!(
            events
                .iter()
                .any(|e| matches!(e, AudioEvent::Nrpn { parameter, .. } if *parameter == 0x1234))
        );
    }

    #[test]
    fn transient_channel_commands_never_become_chase_or_bypass_state() {
        let mut state = ChannelState::default();
        let commands: [(u8, u8); 5] = [(96, 12), (97, 3), (120, 0), (121, 0), (123, 0)];
        for (cc, val) in commands {
            state.apply(&AudioEvent::Cc {
                controller: cc,
                value: f32::from(val),
            });
        }
        assert_eq!(state.cc_set, 0, "瞬时命令不进入持续 CC 位图");
        assert!(state.events_to_send(0, &ChaseSkip::default()).is_empty());

        // 即使旧快照人为带有这些位，旁通差量也不得把它们当默认值重放。
        let mut old = ChannelState::default();
        for cc in [96u8, 97, 120, 121, 123] {
            old.cc_values[cc as usize] = 1;
            old.cc_set |= 1u128 << cc;
        }
        let events =
            ChannelState::bypass_restore_events(Some(&old), Some(&ChannelState::default()));
        assert!(
            !events.iter().any(|e| matches!(
                e,
                AudioEvent::Cc { controller, .. }
                    if matches!(controller, 96 | 97 | 120 | 121 | 123)
            )),
            "瞬时命令不得作为旁通默认值重放: {events:?}"
        );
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
