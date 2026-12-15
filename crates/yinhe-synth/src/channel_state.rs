//! 音源层通道状态机（CC/RPN/弯音/鼓组）与 chase 跳过信息。
//!
//! CPU 渲染路径与预览引擎共用的纯状态逻辑。
//! RPN/NRPN 只通过标准 MIDI CC 序列进入这里（101/100/99/98 + 6/38），
//! 本模块内部再解析成弯音灵敏度/微调/粗调或 GM2 NRPN 别名。

use crate::events::ControlEvent;

/// 合成器通道数上限（dense 通道槽位；两条渲染路径一致）。
///
/// 256 = MIDI 源通道全集（16 port × 16 通道）。实际启用的数量由
/// `ChannelLayout` 压缩后的 dense 通道数决定；这里只是数组容量上限。
pub const MAX_CHANNELS: usize = 256;

/// `process_control` 的处理结果（CPU/GPU 共用语义）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ControlAction {
    /// 延音踏板松开（CC64 抬起或 CC121 重置）：需要释放被踏板保持的 voice。
    pub damper_released: bool,
    /// CC120 All Sound Off：立即结束该通道全部 voice（1ms 淡出）。
    pub all_sound_off: bool,
    /// CC123 All Notes Off：释放该通道全部未踏板保持的 voice。
    pub all_notes_off: bool,
    /// CC71/74 变化：需要按新值重算该通道活跃 voice 的滤波器系数。
    pub filter_changed: bool,
    /// 弯音/RPN0-2 变化：需要更新该通道活跃 voice 的音高倍率。
    pub pitch_changed: bool,
    /// 包络时长类控制变化（CC72/73/75、NRPN 包络别名、CC121）。
    pub env_changed: bool,
    /// 颤音类控制变化（CC76/77/78、NRPN 颤音别名）。
    pub vibrato_changed: bool,
    /// 发生变化的有效 CC（供 SF2 文件 modulator 按来源刷新；RPN 选择/
    /// 数据 CC 本身不触发额外的全声部扫描，别名 CC 会在这里报告）。
    pub changed_cc: Option<u8>,
}

impl ControlAction {
    fn merge(&mut self, other: Self) {
        self.damper_released |= other.damper_released;
        self.all_sound_off |= other.all_sound_off;
        self.all_notes_off |= other.all_notes_off;
        self.filter_changed |= other.filter_changed;
        self.pitch_changed |= other.pitch_changed;
        self.env_changed |= other.env_changed;
        self.vibrato_changed |= other.vibrato_changed;
        if other.changed_cc.is_some() {
            self.changed_cc = other.changed_cc;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RpnMode {
    Rpn,
    Nrpn,
}

/// 每通道的 RPN/NRPN 选择器与 Data Entry 状态（标准 CC101/100/99/98 + CC6/38）。
#[derive(Clone, Copy, Debug, Default)]
struct RpnSelector {
    mode: Option<RpnMode>,
    msb: Option<u8>,
    lsb: Option<u8>,
    data_msb: u8,
    data_lsb: u8,
}

impl RpnSelector {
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
        // 重新选参数后 Data Entry 高/低位从 0 开始。
        self.data_msb = 0;
        self.data_lsb = 0;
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

    /// 消费一个 CC：选择器返回 None；有效 Data Entry 返回 `(mode, parameter)`。
    fn handle_cc(&mut self, cc: u8, value: u8) -> Option<(RpnMode, u16)> {
        match cc {
            101 => self.select(RpnMode::Rpn, true, value),
            100 => self.select(RpnMode::Rpn, false, value),
            99 => self.select(RpnMode::Nrpn, true, value),
            98 => self.select(RpnMode::Nrpn, false, value),
            6 | 38 => {
                let (mode, parameter) = self.active_parameter()?;
                let seven_bit = matches!((mode, parameter), (RpnMode::Rpn, 2));
                if cc == 6 {
                    self.data_msb = value;
                } else if seven_bit {
                    return None;
                } else {
                    self.data_lsb = value;
                }
                return Some((mode, parameter));
            }
            _ => return None,
        }
        None
    }
}

/// 单通道 MIDI 控制状态（仅音源层参数；音量/声像在 yinhe-dsp 通道处理段）。
#[derive(Clone, Copy, Debug)]
pub(crate) struct ChannelState {
    pub(crate) damper: bool,                // CC64 >= 64
    pub(crate) pitch_bend: f32,             // -1..1
    pub(crate) pitch_bend_sensitivity: f32, // 半音（RPN0 = msb + lsb/100），默认 2
    pub(crate) fine_tune: f32,              // 音分（RPN1，14-bit 中心 8192）
    pub(crate) coarse_tune: f32,            // 半音（RPN2）
    pub(crate) program: u8,
    /// 音色库 bank MSB（CC0）：note_on 时与 program 一起选择音色库条目。
    /// 鼓组通道固定 128（`PercussionMode`），CC0 不能改。
    pub(crate) bank: u8,
    /// 音色库 bank LSB（CC32）。与 MSB 组合成 14-bit bank 优先匹配；
    /// 库里没有组合 bank 时回退到 MSB（GS/GM 的常见语义）。
    pub(crate) bank_lsb: u8,
    /// CC74 亮度（0..127，64 = 不改变音色库自身 cutoff）。
    pub(crate) filter_cutoff_cc: u8,
    /// CC71 共振（0..127，64 = 不改变音色库自身 Q）。
    pub(crate) filter_resonance_cc: u8,
    /// CC76 颤音速率（0..127，64 = 音色库原值）。
    pub(crate) vib_rate: u8,
    /// CC77 颤音深度（0..127，64 = 音色库原值）。
    pub(crate) vib_depth: u8,
    /// CC78 颤音延迟（0..127，64 = 音色库原值）。
    pub(crate) vib_delay: u8,
    /// 滤波器 CC 已变化、活跃 voice 尚未重算系数（块内首个段边界消费）。
    pub(crate) filter_dirty: bool,
    /// 工程级内置音源参数（默认 = 不改变音色库）。
    pub(crate) synth: yinhe_types::SynthParams,
    /// RPN/NRPN 选择器与 Data Entry 状态（CC101/100/99/98 + CC6/38）。
    rpn_selector: RpnSelector,
    /// 渐变长度基准（CC79 重置时需要重建 ValueLerp）
    sample_rate: u32,
    /// CC73 attack 时长倍率（u8，None = 用 region 原始值）
    pub(crate) env_attack: Option<u8>,
    /// CC75 decay 时长倍率（u8，None = 用 region 原始值）
    pub(crate) env_decay: Option<u8>,
    /// CC72 release 时长倍率（u8，None = 用 region 原始值）
    pub(crate) env_release: Option<u8>,
    /// 全部 128 个 CC 的当前值。SFZ 门控（`xfin_*` / `on_loccN`）与
    /// `<control> set_ccN=v` 默认值都读写这里。
    pub(crate) cc: [u8; 128],
    /// 哪些 CC 被显式设置过（SF2 modulator 用：未设置时取 GM 默认值，
    /// 避免把“默认 0”当成用户值；SFZ 门控仍直接读 `cc`）。
    pub(crate) cc_set: u128,
    /// 通道压力（Aftertouch，0..127）。
    pub(crate) channel_pressure: u8,
    /// 每键压力（Poly Aftertouch，0..127）。
    pub(crate) key_pressure: [u8; 128],
    /// keyswitch 当前值（SFZ `sw_last`；0xFF = 未设置）。
    pub(crate) sw_last: u8,
}

impl ChannelState {
    pub(crate) fn new(sample_rate: u32) -> Self {
        Self {
            damper: false,
            pitch_bend: 0.0,
            pitch_bend_sensitivity: 2.0,
            fine_tune: 0.0,
            coarse_tune: 0.0,
            program: 0,
            bank: 0,
            bank_lsb: 0,
            filter_cutoff_cc: 64,
            filter_resonance_cc: 64,
            vib_rate: 64,
            vib_depth: 64,
            vib_delay: 64,
            filter_dirty: false,
            synth: yinhe_types::SynthParams::default(),
            rpn_selector: RpnSelector::default(),
            sample_rate,
            env_attack: None,
            env_decay: None,
            env_release: None,
            cc: [0; 128],
            cc_set: 0,
            channel_pressure: 0,
            key_pressure: [0; 128],
            sw_last: 0xFF,
        }
    }

    /// SF2 modulator 读取 CC：未显式设置过的 CC 用 GM 默认值。
    ///
    /// CC7/10/11 由混音台通道条处理，但文件自定义 modulator 仍可能拿它们
    /// 当来源，所以这里保持 GM 默认值（100/64/127）；CC91/93 是 SF2 默认
    /// 混响/合唱发送，默认 40/0。
    pub(crate) fn sf2_cc(&self, cc: u8) -> u8 {
        if cc >= 128 {
            return 0;
        }
        if cc == 0x40 {
            return if self.damper { 127 } else { 0 };
        }
        if cc == 0x47 {
            return self.filter_resonance_cc;
        }
        if cc == 0x4A {
            return self.filter_cutoff_cc;
        }
        if self.cc_set & (1u128 << cc) != 0 {
            return self.cc[cc as usize];
        }
        match cc {
            7 => 100,
            10 => 64,
            11 => 127,
            // GM2 的包络/颤音控制器默认 64（中性）。
            72..=78 => 64,
            91 => 40,
            _ => 0,
        }
    }

    /// 弯音倍率：2^((bend×sensitivity + coarse + fine/100) / 12)（与 xsynth 一致）。
    pub(crate) fn pitch_multiplier(&self) -> f32 {
        let combined = self.pitch_bend * self.pitch_bend_sensitivity
            + self.coarse_tune
            + self.fine_tune / 100.0;
        2.0f32.powf(combined / 12.0)
    }

    /// 处理一个控制事件（音源层语义）。
    pub(crate) fn process_control(&mut self, event: ControlEvent) -> ControlAction {
        let mut action = ControlAction::default();
        match event {
            ControlEvent::Raw(controller, value) => {
                let vi = value.round().clamp(0.0, 127.0) as u8;
                if (controller as usize) < 128 {
                    self.cc[controller as usize] = vi;
                    self.cc_set |= 1u128 << controller;
                }
                match controller {
                    0x00 => {
                        if self.bank != 128 || (120..=127).contains(&vi) {
                            self.bank = vi;
                        }
                        action.changed_cc = Some(controller);
                    }
                    0x20 => {
                        self.bank_lsb = vi;
                        action.changed_cc = Some(controller);
                    }
                    0x62..=0x65 => {
                        // RPN/NRPN 选择器只更新状态，不触发额外 modulator 扫描。
                        self.rpn_selector.handle_cc(controller, vi);
                    }
                    0x06 | 0x26 => {
                        if let Some((mode, parameter)) = self.rpn_selector.handle_cc(controller, vi)
                        {
                            match mode {
                                RpnMode::Rpn => match parameter {
                                    0 => {
                                        let new = f32::from(self.rpn_selector.data_msb)
                                            + f32::from(self.rpn_selector.data_lsb) / 100.0;
                                        if (self.pitch_bend_sensitivity - new).abs() > 1e-6 {
                                            self.pitch_bend_sensitivity = new;
                                            action.pitch_changed = true;
                                        }
                                    }
                                    1 => {
                                        let raw = (u16::from(self.rpn_selector.data_msb) << 7)
                                            | u16::from(self.rpn_selector.data_lsb);
                                        let new = (f32::from(raw) - 8192.0) / 8192.0 * 100.0;
                                        if (self.fine_tune - new).abs() > 1e-4 {
                                            self.fine_tune = new;
                                            action.pitch_changed = true;
                                        }
                                    }
                                    2 if controller == 0x06 => {
                                        let new = f32::from(vi) - 64.0;
                                        if (self.coarse_tune - new).abs() > 1e-6 {
                                            self.coarse_tune = new;
                                            action.pitch_changed = true;
                                        }
                                    }
                                    _ => {}
                                },
                                RpnMode::Nrpn => {
                                    if let Some(alias_cc) = nrpn_alias_cc(parameter) {
                                        // GM2 NRPN 别名：按 MSB 作为 7-bit 值映射到对应 CC。
                                        let alias = self.process_control(ControlEvent::Raw(
                                            alias_cc,
                                            f32::from(self.rpn_selector.data_msb),
                                        ));
                                        action.merge(alias);
                                    }
                                }
                            }
                        } else {
                            // 无有效 RPN/NRPN 选择：普通 CC6/38。
                            action.changed_cc = Some(controller);
                        }
                    }
                    0x48 => {
                        self.env_release = Some(vi);
                        action.env_changed = true;
                        action.changed_cc = Some(controller);
                    }
                    0x49 => {
                        self.env_attack = Some(vi);
                        action.env_changed = true;
                        action.changed_cc = Some(controller);
                    }
                    0x4B => {
                        self.env_decay = Some(vi);
                        action.env_changed = true;
                        action.changed_cc = Some(controller);
                    }
                    0x47 => {
                        if self.filter_resonance_cc != vi {
                            self.filter_resonance_cc = vi;
                            self.filter_dirty = true;
                            action.filter_changed = true;
                        }
                        action.changed_cc = Some(controller);
                    }
                    0x4A => {
                        if self.filter_cutoff_cc != vi {
                            self.filter_cutoff_cc = vi;
                            self.filter_dirty = true;
                            action.filter_changed = true;
                        }
                        action.changed_cc = Some(controller);
                    }
                    0x40 => {
                        let damper = value >= 64.0;
                        let released = self.damper && !damper;
                        self.damper = damper;
                        action.damper_released = released;
                        action.changed_cc = Some(controller);
                    }
                    0x4C => {
                        self.vib_rate = vi;
                        action.vibrato_changed = true;
                        action.changed_cc = Some(controller);
                    }
                    0x4D => {
                        self.vib_depth = vi;
                        action.vibrato_changed = true;
                        action.changed_cc = Some(controller);
                    }
                    0x4E => {
                        self.vib_delay = vi;
                        action.vibrato_changed = true;
                        action.changed_cc = Some(controller);
                    }
                    0x79 => {
                        let bank = self.bank;
                        let bank_lsb = self.bank_lsb;
                        let program = self.program;
                        let synth = self.synth;
                        *self = ChannelState::new(self.sample_rate);
                        self.bank = bank;
                        self.bank_lsb = bank_lsb;
                        self.program = program;
                        self.synth = synth;
                        self.filter_dirty = true;
                        action.damper_released = true;
                        action.filter_changed = true;
                        action.env_changed = true;
                        action.vibrato_changed = true;
                        action.changed_cc = Some(controller);
                    }
                    0x78 => {
                        action.all_sound_off = true;
                        action.changed_cc = Some(controller);
                    }
                    0x7B => {
                        action.all_notes_off = true;
                        action.changed_cc = Some(controller);
                    }
                    _ => action.changed_cc = Some(controller),
                }
            }
            ControlEvent::ChannelPressure(value) => {
                self.channel_pressure = value.round().clamp(0.0, 127.0) as u8;
            }
            ControlEvent::KeyPressure { key, value } => {
                self.key_pressure[key as usize & 127] = value.round().clamp(0.0, 127.0) as u8;
            }
            ControlEvent::PitchBend(value) => {
                self.pitch_bend = value;
                action.pitch_changed = true;
            }
            ControlEvent::ProgramChange(value) => {
                self.program = value;
                action.changed_cc = None;
            }
            ControlEvent::PercussionMode(set) => self.bank = if set { 128 } else { 0 },
        }
        action
    }

    /// 加载音色库的 `<control> set_ccN=v`：写入通道初始 CC（含 bank LSB 与
    /// 滤波器 CC 的语义字段）。
    pub(crate) fn set_cc_default(&mut self, cc: u8, value: u8) {
        if (cc as usize) < 128 {
            self.cc[cc as usize] = value;
            self.cc_set |= 1u128 << cc;
        }
        match cc {
            0x20 => self.bank_lsb = value,
            0x47 => self.filter_resonance_cc = value,
            0x48 => self.env_release = Some(value),
            0x49 => self.env_attack = Some(value),
            0x4A => self.filter_cutoff_cc = value,
            0x4B => self.env_decay = Some(value),
            0x4C => self.vib_rate = value,
            0x4D => self.vib_depth = value,
            0x4E => self.vib_delay = value,
            _ => {}
        }
    }
}

/// chase 应用时的跳过信息（与 yinhe-audio `crate::channel::ChaseSkip` 同语义，
/// 按 dense 通道索引）：seek 后已被实时事件处理过的控制器，异步 chase
/// 到达时跳过，避免 seek 前旧值覆盖 seek 后已生效的新值。
#[derive(Clone, Copy, Debug)]
pub struct ChaseSkip {
    /// 每通道 128 bit：bit cc = 该 Raw CC 已被处理。
    pub cc_mask: [u128; MAX_CHANNELS],
    pub pitch_bend: [bool; MAX_CHANNELS],
    pub pbs: [bool; MAX_CHANNELS],
    pub fine_tune: [bool; MAX_CHANNELS],
    pub coarse_tune: [bool; MAX_CHANNELS],
    pub program: [bool; MAX_CHANNELS],
}

// [T; 256] 不实现 Default（标准库只覆盖 N<=32），手写。
impl Default for ChaseSkip {
    fn default() -> Self {
        Self {
            cc_mask: [0; MAX_CHANNELS],
            pitch_bend: [false; MAX_CHANNELS],
            pbs: [false; MAX_CHANNELS],
            fine_tune: [false; MAX_CHANNELS],
            coarse_tune: [false; MAX_CHANNELS],
            program: [false; MAX_CHANNELS],
        }
    }
}

/// dense 通道号 → 槽位索引；>= MAX_CHANNELS 返回 None（两个后端共用容量上限）。
pub fn dense_channel(channel: usize) -> Option<usize> {
    (channel < MAX_CHANNELS).then_some(channel)
}

/// 扫描一段事件，得出"哪些通道/控制类型已被 chase 覆盖"的位掩码。
/// RPN/NRPN 现在以标准 CC 序列进入后端；这里同步跟踪选择器，
/// 在 RPN0/1/2 的 Data Entry 到达时标记 pbs/fine/coarse 跳过位。
pub fn chase_skip(events: &[crate::SynthEvent]) -> ChaseSkip {
    let mut skip = ChaseSkip::default();
    let mut selectors = [RpnSelector::default(); MAX_CHANNELS];
    for ev in events {
        let crate::SynthEvent::Control { channel, event, .. } = ev else {
            continue;
        };
        let Some(ch) = dense_channel(*channel as usize) else {
            continue;
        };
        match event {
            crate::ControlEvent::Raw(cc, value) => {
                skip.cc_mask[ch] |= 1u128 << cc;
                if let Some((RpnMode::Rpn, parameter)) =
                    selectors[ch].handle_cc(*cc, value.round().clamp(0.0, 127.0) as u8)
                {
                    match parameter {
                        0 => skip.pbs[ch] = true,
                        1 => skip.fine_tune[ch] = true,
                        2 => skip.coarse_tune[ch] = true,
                        _ => {}
                    }
                }
            }
            crate::ControlEvent::ChannelPressure(_) | crate::ControlEvent::KeyPressure { .. } => {}
            crate::ControlEvent::PitchBend(_) => skip.pitch_bend[ch] = true,
            crate::ControlEvent::ProgramChange(_) => skip.program[ch] = true,
            crate::ControlEvent::PercussionMode(_) => {}
        }
    }
    skip
}

/// xsynth `calculate_curve`：CC72/73 值缩放 region 原始时长（秒）。
/// v<=64: (v/64)^5 × dur；v>64: dur + ((v-64)/64)^3 × 15
/// release 有 0.02s 下限；attack 无下限。返回帧数。
pub(crate) fn env_curve_frames(
    value: u8,
    orig_frames: f32,
    sample_rate: u32,
    is_release: bool,
) -> f32 {
    let dur = orig_frames / sample_rate as f32;
    let curve = if value <= 64 {
        (value as f32 / 64.0).powi(5) * dur
    } else {
        dur + ((value as f32 - 64.0) / 64.0).powi(3) * 15.0
    };
    let secs = if is_release { curve.max(0.02) } else { curve };
    secs * sample_rate as f32
}

/// GM2 NRPN → 现有 CC 语义的别名（标准 14-bit 参数号 `(MSB << 7) | LSB`）。
///
/// CC99/98 = 01/08、01/09、01/0A → 颤音 CC76/77/78；
/// 01/20、01/21 → 滤波 CC74/71；
/// 01/63、01/64、01/66 → 包络 CC73/75/72。
fn nrpn_alias_cc(parameter: u16) -> Option<u8> {
    match parameter {
        // (0x01 << 7) | 0x08 / 0x09 / 0x0A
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

    /// 通道状态机（音源层）：CC64 damper 阈值、RPN、CC121 重置。
    /// 通道音量/声像在 yinhe-dsp 处理段，CC71/74 在这里（per-voice 滤波）。
    #[test]
    fn channel_cc_semantics() {
        let mut ch = ChannelState::new(44100);

        // CC64：<64 关，>=64 开；松开返回 true
        assert!(
            !ch.process_control(ControlEvent::Raw(64, 63.0))
                .damper_released
        );
        assert!(!ch.damper);
        assert!(
            !ch.process_control(ControlEvent::Raw(64, 127.0))
                .damper_released
        );
        assert!(ch.damper);
        assert!(
            ch.process_control(ControlEvent::Raw(64, 0.0))
                .damper_released
        );
        assert!(!ch.damper);

        // RPN0 弯音灵敏度（默认 2.0）：CC101/100 选择 RPN0，CC6 设 msb，CC38 设 lsb
        let mut ch = ChannelState::new(44100);
        ch.process_control(ControlEvent::Raw(0x65, 0.0)); // RPN msb
        ch.process_control(ControlEvent::Raw(0x64, 0.0)); // RPN lsb = 0
        ch.process_control(ControlEvent::Raw(0x06, 5.0));
        assert_eq!(ch.pitch_bend_sensitivity, 5.0);
        ch.process_control(ControlEvent::Raw(0x26, 50.0));
        assert_eq!(ch.pitch_bend_sensitivity, 5.5);

        // RPN1 微调（14-bit：msb<<6 + lsb）
        ch.process_control(ControlEvent::Raw(0x64, 1.0));
        ch.process_control(ControlEvent::Raw(0x06, 64.0));
        ch.process_control(ControlEvent::Raw(0x26, 0.0));
        assert_eq!(ch.fine_tune, (4096.0 - 4096.0) / 4096.0 * 100.0); // 中心
        ch.process_control(ControlEvent::Raw(0x06, 65.0));
        ch.process_control(ControlEvent::Raw(0x26, 0.0));
        assert!((ch.fine_tune - (4160.0 - 4096.0) / 4096.0 * 100.0).abs() < 1e-3);

        // RPN2 粗调：CC6 设值 - 64
        ch.process_control(ControlEvent::Raw(0x64, 2.0));
        ch.process_control(ControlEvent::Raw(0x06, 70.0));
        assert_eq!(ch.coarse_tune, 6.0);

        // 弯音：bend × 灵敏度（5.5）+ 粗调 6 + 微调 1.5625 音分
        ch.process_control(ControlEvent::PitchBend(0.5));
        assert!(
            (ch.pitch_multiplier() - 2.0f32.powf((2.75 + 6.0 + 1.5625 / 100.0) / 12.0)).abs()
                < 1e-5
        );

        // CC79 重置全部控制器
        assert!(
            ch.process_control(ControlEvent::Raw(0x79, 0.0))
                .damper_released
        );
        assert_eq!(ch.pitch_bend_sensitivity, 2.0);
        assert_eq!(ch.coarse_tune, 0.0);
    }

    /// 标准 MIDI CC 序列驱动的 RPN：0 = 弯音灵敏度、1 = 微调、2 = 粗调。
    /// Raw CC 路径与旧原生 RPN 语义一致。
    #[test]
    fn raw_cc_rpn_matches_standard_midi_semantics() {
        let mut ch = ChannelState::new(44100);

        // RPN0：选择 0/0，CC6 MSB=5 半音，CC38 LSB=50 音分 → 5.5 半音
        for (cc, v) in [(101, 0), (100, 0), (6, 5), (38, 50)] {
            ch.process_control(ControlEvent::Raw(cc, v as f32));
        }
        assert!((ch.pitch_bend_sensitivity - 5.5).abs() < 1e-5);

        // RPN1：14-bit 标准编码 (MSB<<7)|LSB，中心 8192 = 64/0 → 0 音分；
        // 64/64 → 8256 → +0.78 音分；96/0 → 12288 → +50 音分。
        for (cc, v) in [(101, 0), (100, 1), (6, 64), (38, 0)] {
            ch.process_control(ControlEvent::Raw(cc, v as f32));
        }
        assert!(ch.fine_tune.abs() < 1e-5);
        for (cc, v) in [(6, 96), (38, 0)] {
            ch.process_control(ControlEvent::Raw(cc, v as f32));
        }
        assert!((ch.fine_tune - 50.0).abs() < 1e-3);

        // RPN2：7-bit，只发 CC6 → +6 半音
        for (cc, v) in [(101, 0), (100, 2), (6, 70), (38, 127)] {
            ch.process_control(ControlEvent::Raw(cc, v as f32));
        }
        assert!((ch.coarse_tune - 6.0).abs() < 1e-5);

        // 扩展 RPN 号：当前无内部参数，安全忽略且不影响既有状态。
        for (cc, v) in [(101, 0), (100, 77), (6, 100), (38, 0)] {
            ch.process_control(ControlEvent::Raw(cc, v as f32));
        }
        assert!((ch.pitch_bend_sensitivity - 5.5).abs() < 1e-5);
        assert!((ch.coarse_tune - 6.0).abs() < 1e-5);

        // ChaseSkip：标准 CC 序列到达 Data Entry 时分别标记 pbs/fine/coarse。
        let raw = |cc, v| crate::SynthEvent::Control {
            sample: 0,
            channel: 0,
            event: ControlEvent::Raw(cc, v),
        };
        let events = vec![
            raw(101, 0.0),
            raw(100, 0.0),
            raw(6, 2.0),
            raw(101, 0.0),
            raw(100, 1.0),
            raw(6, 64.0),
            raw(101, 0.0),
            raw(100, 2.0),
            raw(6, 64.0),
        ];
        let skip = chase_skip(&events);
        assert!(skip.pbs[0] && skip.fine_tune[0] && skip.coarse_tune[0]);
        assert!(skip.cc_mask[0] & (1u128 << 101) != 0);
        assert!(skip.cc_mask[0] & (1u128 << 6) != 0);
    }

    /// RPN/NRPN 选择器互斥、Null 清除，以及无有效选择时 CC6/38 是普通 CC。
    #[test]
    fn rpn_nrpn_selector_mutual_exclusion_and_null_clear() {
        let mut ch = ChannelState::new(44100);

        // 选择 RPN0 并设置 12 半音。
        for (cc, v) in [(101, 0), (100, 0), (6, 12), (38, 0)] {
            ch.process_control(ControlEvent::Raw(cc, v as f32));
        }
        assert_eq!(ch.pitch_bend_sensitivity, 12.0);

        // 切到 NRPN 后 Data Entry 不应再改 RPN0。
        for (cc, v) in [(99, 0), (98, 77), (6, 100), (38, 100)] {
            let a = ch.process_control(ControlEvent::Raw(cc, v as f32));
            assert!(!a.pitch_changed);
        }
        assert_eq!(ch.pitch_bend_sensitivity, 12.0);

        // NRPN 选择器优先于 RPN；切回 RPN1，14-bit 设置 +50 音分。
        for (cc, v) in [(101, 0), (100, 1), (6, 96), (38, 0)] {
            ch.process_control(ControlEvent::Raw(cc, v as f32));
        }
        assert!((ch.fine_tune - 50.0).abs() < 1e-3);

        // RPN Null（101=127,100=127）：后续 CC6/38 不再被解释为 RPN 数据。
        for (cc, v) in [(101, 127), (100, 127), (6, 2), (38, 0)] {
            let a = ch.process_control(ControlEvent::Raw(cc, v as f32));
            assert!(!a.pitch_changed);
        }
        assert!((ch.fine_tune - 50.0).abs() < 1e-3);

        // 无选择时 CC6/38 只是普通 CC，仍写入 cc 数组与 changed_cc。
        let a = ch.process_control(ControlEvent::Raw(6, 99.0));
        assert_eq!(a.changed_cc, Some(6));
        assert_eq!(ch.cc[6], 99);
        let a = ch.process_control(ControlEvent::Raw(38, 42.0));
        assert_eq!(a.changed_cc, Some(38));
        assert_eq!(ch.cc[38], 42);
    }

    /// 标准 CC38 先于 CC6 到达也保持语义：两步都按当前选择器更新。
    #[test]
    fn rpn_data_lsb_before_msb_still_applies() {
        let mut ch = ChannelState::new(44100);
        for (cc, v) in [(101, 0), (100, 0), (38, 50), (6, 5)] {
            ch.process_control(ControlEvent::Raw(cc, v as f32));
        }
        assert!((ch.pitch_bend_sensitivity - 5.5).abs() < 1e-5);
    }

    /// CC71/74 是 GM2/BASSMIDI 的双极相对偏移：64 = 中性，
    /// 两侧都要有值（旧实现 >=64 直接旁路）。
    #[test]
    fn filter_cc_is_bipolar_and_marks_dirty() {
        use crate::voice_params::{cutoff_cents_offset, resonance_db_offset};
        let mut ch = ChannelState::new(44100);
        assert_eq!(ch.filter_cutoff_cc, 64);
        assert_eq!(ch.filter_resonance_cc, 64);
        assert_eq!(cutoff_cents_offset(64), 0.0);
        assert!((cutoff_cents_offset(0) + 4800.0).abs() < 1e-3);
        assert!((cutoff_cents_offset(127) - 4725.0).abs() < 1e-3);
        assert_eq!(resonance_db_offset(64), 0.0);
        assert!(resonance_db_offset(0) < 0.0);
        assert!(resonance_db_offset(127) > 0.0);

        let a = ch.process_control(ControlEvent::Raw(74, 0.0));
        assert!(a.filter_changed && ch.filter_dirty);
        assert_eq!(ch.filter_cutoff_cc, 0);
        ch.filter_dirty = false;
        let a = ch.process_control(ControlEvent::Raw(71, 127.0));
        assert!(a.filter_changed && ch.filter_dirty);
        assert_eq!(ch.filter_resonance_cc, 127);
        // 值不变不重复置脏。
        ch.filter_dirty = false;
        let a = ch.process_control(ControlEvent::Raw(71, 127.0));
        assert!(!a.filter_changed && !ch.filter_dirty);
    }

    /// CC120/123 产生通道动作；CC121 重置控制器但保留 program/bank/bank_lsb。
    #[test]
    fn channel_mode_cc_actions() {
        let mut ch = ChannelState::new(44100);
        ch.process_control(ControlEvent::ProgramChange(42));
        ch.process_control(ControlEvent::Raw(0, 8.0));
        ch.process_control(ControlEvent::Raw(32, 3.0));
        assert_eq!((ch.bank, ch.bank_lsb, ch.program), (8, 3, 42));

        assert!(
            ch.process_control(ControlEvent::Raw(0x78, 0.0))
                .all_sound_off
        );
        assert!(
            ch.process_control(ControlEvent::Raw(0x7B, 0.0))
                .all_notes_off
        );

        ch.process_control(ControlEvent::Raw(74, 0.0));
        let a = ch.process_control(ControlEvent::Raw(121, 0.0));
        assert!(a.damper_released && a.filter_changed);
        assert_eq!(ch.filter_cutoff_cc, 64);
        assert_eq!((ch.bank, ch.bank_lsb, ch.program), (8, 3, 42));
    }

    /// GM2 声音控制器：CC75-78 与标准 NRPN 序列 0088/0089/008A/00A0/00A1/00E3/00E4/00E6。
    #[test]
    fn gm2_sound_controllers_and_nrpn_aliases() {
        let mut ch = ChannelState::new(44_100);

        ch.process_control(ControlEvent::Raw(75, 32.0));
        assert_eq!(ch.env_decay, Some(32));
        ch.process_control(ControlEvent::Raw(76, 100.0));
        assert_eq!(ch.vib_rate, 100);
        ch.process_control(ControlEvent::Raw(77, 20.0));
        assert_eq!(ch.vib_depth, 20);
        ch.process_control(ControlEvent::Raw(78, 90.0));
        assert_eq!(ch.vib_delay, 90);

        // 包络/颤音类动作由 action 驱动活跃 voice 更新。
        let a = ch.process_control(ControlEvent::Raw(75, 0.0));
        assert!(a.env_changed);
        assert_eq!(a.changed_cc, Some(75));
        let a = ch.process_control(ControlEvent::Raw(76, 0.0));
        assert!(a.vibrato_changed);
        assert_eq!(a.changed_cc, Some(76));

        let nrpn = |ch: &mut ChannelState, msb: u8, lsb: u8, value_msb: u8| {
            ch.process_control(ControlEvent::Raw(99, f32::from(msb)));
            ch.process_control(ControlEvent::Raw(98, f32::from(lsb)));
            ch.process_control(ControlEvent::Raw(6, f32::from(value_msb)));
        };

        // NRPN 00A0（0120 标准 14-bit 编号）→ CC74；0.25 -> value_msb 32；置脏。
        let a = {
            ch.process_control(ControlEvent::Raw(99, 1.0));
            ch.process_control(ControlEvent::Raw(98, 0x20 as f32));
            ch.process_control(ControlEvent::Raw(6, 32.0))
        };
        assert_eq!(ch.filter_cutoff_cc, 32);
        assert!(ch.filter_dirty);
        assert!(a.filter_changed);
        assert_eq!(a.changed_cc, Some(74));
        ch.filter_dirty = false;
        // NRPN 00A1 → CC71。
        nrpn(&mut ch, 1, 0x21, 127);
        assert_eq!(ch.filter_resonance_cc, 127);
        assert!(ch.filter_dirty);

        // NRPN 00E3/00E4/00E6 → CC73/75/72。
        let a = {
            ch.process_control(ControlEvent::Raw(99, 1.0));
            ch.process_control(ControlEvent::Raw(98, 0x63 as f32));
            ch.process_control(ControlEvent::Raw(6, 127.0))
        };
        assert_eq!(ch.env_attack, Some(127));
        assert!(a.env_changed);
        assert_eq!(a.changed_cc, Some(73));
        let a = {
            ch.process_control(ControlEvent::Raw(99, 1.0));
            ch.process_control(ControlEvent::Raw(98, 0x64 as f32));
            ch.process_control(ControlEvent::Raw(6, 64.0))
        };
        assert_eq!(ch.env_decay, Some(64));
        assert!(a.env_changed);
        assert_eq!(a.changed_cc, Some(75));
        nrpn(&mut ch, 1, 0x66, 0);
        assert_eq!(ch.env_release, Some(0));

        // NRPN 0088/0089/008A → CC76/77/78。
        let a = {
            ch.process_control(ControlEvent::Raw(99, 1.0));
            ch.process_control(ControlEvent::Raw(98, 0x08 as f32));
            ch.process_control(ControlEvent::Raw(6, 64.0))
        };
        assert_eq!(ch.vib_rate, 64);
        assert!(a.vibrato_changed);
        assert_eq!(a.changed_cc, Some(76));
        nrpn(&mut ch, 1, 0x09, 127);
        assert_eq!(ch.vib_depth, 127);
        nrpn(&mut ch, 1, 0x0A, 0);
        assert_eq!(ch.vib_delay, 0);

        // GM2 默认：包络/颤音 CC 未显式设置时是 64（中性），不是 0。
        let default = ChannelState::new(44_100);
        for cc in [72u8, 73, 75, 76, 77, 78] {
            assert_eq!(default.sf2_cc(cc), 64, "CC{cc} 默认值");
        }
    }

    /// 乐器库 `<control> set_ccN=v` 必须同步语义字段（否则门控与滤波器对不上）。
    #[test]
    fn cc_defaults_update_semantic_fields() {
        let mut ch = ChannelState::new(44100);
        ch.set_cc_default(74, 20);
        assert_eq!(ch.filter_cutoff_cc, 20);
        assert_eq!(ch.cc[74], 20);
        ch.set_cc_default(32, 5);
        assert_eq!(ch.bank_lsb, 5);
    }
}
