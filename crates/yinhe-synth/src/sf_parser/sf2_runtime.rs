//! SF2 运行期参数：调制器求值、ModEnv/LFO 参数、发送量。
//!
//! 语义对齐 FluidSynth / SF2.04 第 8、9 章：
//! - 调制器 = `Transform(Amount × Map(src1) × Map(src2))`；
//! - 来源支持 CC、通道压力、按键压力、弯音轮、弯音灵敏度、力度、键号、常量；
//! - 曲线支持 Linear / Concave / Convex / Switch，方向/极性齐全；
//! - generator 索引与默认值按 SF2.04 表。
//!
//! 静态来源（力度/键号/常量）在加载期烘焙进 `KeyInfo`；运行期来源
//! （CC/压力/弯音）保留在 [`Sf2Runtime::mods`]，note-on 与 CC 变化时求值。

use crate::channel_state::ChannelState;

pub(crate) const NUM_GENERATORS: usize = 61;

// 常用 generator 索引（SF2.04 8.1.2）。
pub(crate) const GEN_START_ADDROFS: usize = 0;
pub(crate) const GEN_END_ADDROFS: usize = 1;
pub(crate) const GEN_STARTLOOP_ADDROFS: usize = 2;
pub(crate) const GEN_ENDLOOP_ADDROFS: usize = 3;
pub(crate) const GEN_START_ADDR_COARSE: usize = 4;
pub(crate) const GEN_MODLFO_TO_PITCH: usize = 5;
pub(crate) const GEN_VIBLFO_TO_PITCH: usize = 6;
pub(crate) const GEN_MODENV_TO_PITCH: usize = 7;
pub(crate) const GEN_FILTER_FC: usize = 8;
pub(crate) const GEN_FILTER_Q: usize = 9;
pub(crate) const GEN_MODLFO_TO_FILTER: usize = 10;
pub(crate) const GEN_MODENV_TO_FILTER: usize = 11;
pub(crate) const GEN_END_ADDR_COARSE: usize = 12;
pub(crate) const GEN_MODLFO_TO_VOLUME: usize = 13;
pub(crate) const GEN_CHORUS_SEND: usize = 15;
pub(crate) const GEN_REVERB_SEND: usize = 16;
pub(crate) const GEN_PAN: usize = 17;
pub(crate) const GEN_DELAY_MODLFO: usize = 21;
pub(crate) const GEN_FREQ_MODLFO: usize = 22;
pub(crate) const GEN_DELAY_VIBLFO: usize = 23;
pub(crate) const GEN_FREQ_VIBLFO: usize = 24;
pub(crate) const GEN_DELAY_MODENV: usize = 25;
pub(crate) const GEN_ATTACK_MODENV: usize = 26;
pub(crate) const GEN_HOLD_MODENV: usize = 27;
pub(crate) const GEN_DECAY_MODENV: usize = 28;
pub(crate) const GEN_SUSTAIN_MODENV: usize = 29;
pub(crate) const GEN_RELEASE_MODENV: usize = 30;
pub(crate) const GEN_KEY_TO_MODENV_HOLD: usize = 31;
pub(crate) const GEN_KEY_TO_MODENV_DECAY: usize = 32;
pub(crate) const GEN_DELAY_VOLENV: usize = 33;
pub(crate) const GEN_ATTACK_VOLENV: usize = 34;
pub(crate) const GEN_HOLD_VOLENV: usize = 35;
pub(crate) const GEN_DECAY_VOLENV: usize = 36;
pub(crate) const GEN_SUSTAIN_VOLENV: usize = 37;
pub(crate) const GEN_RELEASE_VOLENV: usize = 38;
pub(crate) const GEN_KEY_TO_VOLENV_HOLD: usize = 39;
pub(crate) const GEN_KEY_TO_VOLENV_DECAY: usize = 40;
pub(crate) const GEN_INSTRUMENT: usize = 41;
pub(crate) const GEN_KEY_RANGE: usize = 43;
pub(crate) const GEN_VEL_RANGE: usize = 44;
pub(crate) const GEN_STARTLOOP_ADDR_COARSE: usize = 45;
pub(crate) const GEN_KEYNUM: usize = 46;
pub(crate) const GEN_VELOCITY: usize = 47;
pub(crate) const GEN_ATTENUATION: usize = 48;
pub(crate) const GEN_ENDLOOP_ADDR_COARSE: usize = 50;
pub(crate) const GEN_COARSE_TUNE: usize = 51;
pub(crate) const GEN_FINE_TUNE: usize = 52;
pub(crate) const GEN_SAMPLE_ID: usize = 53;
pub(crate) const GEN_SAMPLE_MODES: usize = 54;
pub(crate) const GEN_SCALE_TUNING: usize = 56;
pub(crate) const GEN_EXCLUSIVE_CLASS: usize = 57;
pub(crate) const GEN_OVERRIDING_ROOT_KEY: usize = 58;

/// SF2 默认 generator 值（SF2.04 8.1.2 表）。
pub(crate) fn default_generators() -> [f32; NUM_GENERATORS] {
    let mut g = [0.0f32; NUM_GENERATORS];
    g[GEN_FILTER_FC] = 13_500.0;
    g[GEN_DELAY_MODLFO] = -12_000.0;
    g[GEN_DELAY_VIBLFO] = -12_000.0;
    g[GEN_DELAY_MODENV] = -12_000.0;
    g[GEN_ATTACK_MODENV] = -12_000.0;
    g[GEN_HOLD_MODENV] = -12_000.0;
    g[GEN_DECAY_MODENV] = -12_000.0;
    g[GEN_SUSTAIN_MODENV] = 1_000.0;
    g[GEN_RELEASE_MODENV] = -12_000.0;
    g[GEN_DELAY_VOLENV] = -12_000.0;
    g[GEN_ATTACK_VOLENV] = -12_000.0;
    g[GEN_HOLD_VOLENV] = -12_000.0;
    g[GEN_DECAY_VOLENV] = -12_000.0;
    g[GEN_RELEASE_VOLENV] = -12_000.0;
    g[GEN_INSTRUMENT] = -1.0;
    g[GEN_KEYNUM] = -1.0;
    g[GEN_VELOCITY] = -1.0;
    g[GEN_SAMPLE_ID] = -1.0;
    g[GEN_SCALE_TUNING] = 100.0;
    g[GEN_OVERRIDING_ROOT_KEY] = -1.0;
    g
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SourceKind {
    None,
    Velocity,
    Key,
    KeyPressure,
    ChannelPressure,
    PitchWheel,
    PitchWheelSens,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Curve {
    Linear,
    Concave,
    Convex,
    Switch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ModSource {
    pub kind: SourceKind,
    pub is_cc: bool,
    pub index: u8,
    pub negative: bool,
    pub bipolar: bool,
    pub curve: Curve,
}

impl ModSource {
    pub(crate) fn is_runtime(&self) -> bool {
        if self.is_cc {
            return true;
        }
        matches!(
            self.kind,
            SourceKind::KeyPressure
                | SourceKind::ChannelPressure
                | SourceKind::PitchWheel
                | SourceKind::PitchWheelSens
        )
    }

    fn value(&self, key: u8, vel: u8, ch: &ChannelState) -> (f32, f32) {
        if self.is_cc {
            return (f32::from(ch.sf2_cc(self.index)), 128.0);
        }
        match self.kind {
            SourceKind::None => (1.0, 1.0),
            SourceKind::Velocity => (f32::from(vel), 128.0),
            SourceKind::Key => (f32::from(key), 128.0),
            SourceKind::KeyPressure => (f32::from(ch.key_pressure[key as usize & 127]), 128.0),
            SourceKind::ChannelPressure => (f32::from(ch.channel_pressure), 128.0),
            // ChannelState::pitch_bend 是 -1..1 双极值；SF2 Pitch Wheel 源是
            // 0..16384、中心 8192，必须居中映射，不能 (pitch_bend + 1)/2。
            SourceKind::PitchWheel => (
                (ch.pitch_bend * 0.5 + 0.5).clamp(0.0, 1.0) * 16_384.0,
                16_384.0,
            ),
            SourceKind::PitchWheelSens => (ch.pitch_bend_sensitivity, 128.0),
        }
    }
}

impl ModSource {
    fn transform(&self, val: f32, range: f32) -> f32 {
        if !self.is_cc && self.kind == SourceKind::None {
            return 1.0;
        }
        let norm = val / range;
        let inv_norm = 1.0 - 1.0 / range - norm;
        if !self.bipolar {
            let v = if self.negative { inv_norm } else { norm };
            match self.curve {
                Curve::Linear => v,
                Curve::Switch => {
                    if v >= 0.5 {
                        1.0
                    } else {
                        0.0
                    }
                }
                Curve::Concave => concave(v).min((range - 1.0) / range),
                Curve::Convex => convex(v).min((range - 1.0) / range),
            }
        } else {
            let v = if self.negative {
                if (inv_norm - (range - 1.0) / range).abs() < f32::EPSILON {
                    inv_norm
                } else {
                    -1.0 + 2.0 * inv_norm
                }
            } else if (norm - (range - 1.0) / range).abs() < f32::EPSILON {
                norm
            } else {
                -1.0 + 2.0 * norm
            };
            match self.curve {
                Curve::Linear => v,
                Curve::Switch => {
                    if v >= 0.0 {
                        1.0
                    } else {
                        -1.0
                    }
                }
                Curve::Concave => {
                    if v >= 0.0 {
                        concave(v).min((range - 1.0) / range)
                    } else {
                        -concave(-v)
                    }
                }
                Curve::Convex => {
                    if v >= 0.0 {
                        convex(v).min((range - 1.0) / range)
                    } else {
                        -convex(-v)
                    }
                }
            }
        }
    }
}

/// SF2 8.4.1 concave 曲线：`-40/96 × log10(1 − x)`。
fn concave(x: f32) -> f32 {
    if x <= 0.0 {
        0.0
    } else if x >= 1.0 {
        1.0
    } else {
        (-40.0 / 96.0) * (1.0 - x).log10()
    }
}

/// SF2 8.4.1 convex 曲线：concave 的镜像。
fn convex(x: f32) -> f32 {
    1.0 - concave(1.0 - x)
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Modulator {
    pub src1: ModSource,
    pub src2: ModSource,
    pub dest: u8,
    pub amount: f32,
    pub absolute: bool,
}

impl Modulator {
    pub(crate) fn is_runtime(&self) -> bool {
        self.src1.is_runtime() || self.src2.is_runtime()
    }

    /// 来源身份（判断“相同调制器”用；不含 amount）。
    pub(crate) fn same_identity(&self, other: &Self) -> bool {
        self.dest == other.dest
            && self.src1 == other.src1
            && self.src2 == other.src2
            && self.absolute == other.absolute
    }

    pub(crate) fn eval(&self, key: u8, vel: u8, ch: &ChannelState) -> f32 {
        let (v1, r1) = self.src1.value(key, vel, ch);
        let (v2, r2) = self.src2.value(key, vel, ch);
        let mut out = self.amount * self.src1.transform(v1, r1) * self.src2.transform(v2, r2);
        if self.absolute {
            out = out.abs();
        }
        out
    }
}

/// 每条 region 的运行期数据（跨 key/vel 共享）。
#[derive(Clone, Debug)]
pub(crate) struct Sf2Runtime {
    /// 只保留含运行期来源的调制器。
    pub mods: Box<[Modulator]>,
    pub key_fixed: i16,
    pub vel_fixed: i16,
    /// ModEnv：delay/attack/hold/decay/release 秒，sustain 0..1。
    pub mod_env: [f32; 6],
    pub mod_env_tc: [f32; 6],
    pub mod_env_key_hold: f32,
    pub mod_env_key_decay: f32,
    pub mod_env_has_mod: bool,
    pub lfo_has_mod: bool,
    pub mod_lfo_delay: f32,
    pub mod_lfo_freq: f32,
    pub mod_lfo_delay_tc: f32,
    pub mod_lfo_freq_tc: f32,
    pub vib_lfo_delay: f32,
    pub vib_lfo_freq: f32,
    pub vib_lfo_delay_tc: f32,
    pub vib_lfo_freq_tc: f32,
    pub mod_lfo_to_pitch: f32,
    pub vib_lfo_to_pitch: f32,
    pub mod_env_to_pitch: f32,
    pub mod_lfo_to_filter: f32,
    pub mod_env_to_filter: f32,
    pub mod_lfo_to_volume: f32,
    pub chorus_send: f32,
    pub reverb_send: f32,
    /// 运行期调制器可能触及的 CC（位图）与专用来源。
    pub cc_mask: u128,
    pub uses_key_pressure: bool,
    pub uses_channel_pressure: bool,
    pub uses_pitch_wheel: bool,
}

impl Sf2Runtime {
    pub(crate) fn wants_cc(&self, cc: u8) -> bool {
        cc < 128 && self.cc_mask & (1u128 << cc) != 0
    }

    /// ModEnv 参数（delay/attack/hold/decay/release 秒，sustain 0..1）。
    /// `d` 为**全部** modulator（静态+运行期）对本 key/vel 的贡献。
    pub(crate) fn mod_env_values(&self, key: u8, d: &ModDeltas) -> [f32; 6] {
        let keytrack = 60.0 - f32::from(key);
        if !self.mod_env_has_mod {
            let mut out = self.mod_env;
            if self.mod_env_key_hold != 0.0 {
                out[2] *= 2.0f32.powf(self.mod_env_key_hold * keytrack / 1200.0);
            }
            if self.mod_env_key_decay != 0.0 {
                out[3] *= 2.0f32.powf(self.mod_env_key_decay * keytrack / 1200.0);
            }
            return out;
        }
        [
            delay_timecents_to_sec(self.mod_env_tc[0] + d.get(GEN_DELAY_MODENV)),
            attack_timecents_to_sec(self.mod_env_tc[1] + d.get(GEN_ATTACK_MODENV)),
            hold_timecents_to_sec(
                self.mod_env_tc[2] + d.get(GEN_HOLD_MODENV) + self.mod_env_key_hold * keytrack,
            ),
            timecents_to_sec(
                self.mod_env_tc[3] + d.get(GEN_DECAY_MODENV) + self.mod_env_key_decay * keytrack,
            ),
            (1.0 - (self.mod_env_tc[4] + d.get(GEN_SUSTAIN_MODENV)) / 1000.0).clamp(0.0, 1.0),
            timecents_to_sec(self.mod_env_tc[5] + d.get(GEN_RELEASE_MODENV)),
        ]
    }

    /// `(delay, frequency_hz)`。
    pub(crate) fn mod_lfo_values(&self, d: &ModDeltas) -> (f32, f32) {
        if !self.lfo_has_mod {
            return (self.mod_lfo_delay, self.mod_lfo_freq);
        }
        (
            delay_timecents_to_sec(self.mod_lfo_delay_tc + d.get(GEN_DELAY_MODLFO)),
            lfo_freq_hz(self.mod_lfo_freq_tc + d.get(GEN_FREQ_MODLFO)),
        )
    }

    pub(crate) fn vib_lfo_values(&self, d: &ModDeltas) -> (f32, f32) {
        if !self.lfo_has_mod {
            return (self.vib_lfo_delay, self.vib_lfo_freq);
        }
        (
            delay_timecents_to_sec(self.vib_lfo_delay_tc + d.get(GEN_DELAY_VIBLFO)),
            lfo_freq_hz(self.vib_lfo_freq_tc + d.get(GEN_FREQ_VIBLFO)),
        )
    }

    pub(crate) fn mod_lfo_to_pitch(&self, d: &ModDeltas) -> f32 {
        self.mod_lfo_to_pitch + d.get(GEN_MODLFO_TO_PITCH)
    }
    pub(crate) fn vib_lfo_to_pitch(&self, d: &ModDeltas) -> f32 {
        self.vib_lfo_to_pitch + d.get(GEN_VIBLFO_TO_PITCH)
    }
    pub(crate) fn mod_env_to_pitch(&self, d: &ModDeltas) -> f32 {
        self.mod_env_to_pitch + d.get(GEN_MODENV_TO_PITCH)
    }
    pub(crate) fn mod_lfo_to_filter(&self, d: &ModDeltas) -> f32 {
        self.mod_lfo_to_filter + d.get(GEN_MODLFO_TO_FILTER)
    }
    pub(crate) fn mod_env_to_filter(&self, d: &ModDeltas) -> f32 {
        self.mod_env_to_filter + d.get(GEN_MODENV_TO_FILTER)
    }
    pub(crate) fn mod_lfo_to_volume(&self, d: &ModDeltas) -> f32 {
        self.mod_lfo_to_volume + d.get(GEN_MODLFO_TO_VOLUME)
    }
    pub(crate) fn chorus_send(&self, d: &ModDeltas) -> f32 {
        (self.chorus_send + d.get(GEN_CHORUS_SEND) / 1000.0).clamp(0.0, 1.0)
    }
    pub(crate) fn reverb_send(&self, d: &ModDeltas) -> f32 {
        (self.reverb_send + d.get(GEN_REVERB_SEND) / 1000.0).clamp(0.0, 1.0)
    }
}

/// 运行期调制器对各个 generator 的累计偏移。
#[derive(Clone, Copy, Debug)]
pub(crate) struct ModDeltas {
    pub gens: [f32; NUM_GENERATORS],
}

impl Default for ModDeltas {
    fn default() -> Self {
        Self {
            gens: [0.0; NUM_GENERATORS],
        }
    }
}

impl ModDeltas {
    pub(crate) fn add(&mut self, dest: usize, value: f32) {
        if dest < NUM_GENERATORS {
            self.gens[dest] += value;
        }
    }

    pub(crate) fn get(&self, dest: usize) -> f32 {
        self.gens.get(dest).copied().unwrap_or(0.0)
    }
}

/// 同时求值“运行期来源”和“全部来源”两组偏移。
///
/// - 第一组用于 KeyInfo 已烘焙字段的增量（衰减/声像/滤波/音高/包络）；
/// - 第二组用于 ModEnv/LFO/发送量：这些字段没有烘焙进 KeyInfo，需要
///   静态+运行期一起从 generator 基础值重算。
pub(crate) fn evaluate_mods(
    mods: &[Modulator],
    key: u8,
    vel: u8,
    ch: &ChannelState,
) -> (ModDeltas, ModDeltas) {
    let mut runtime = ModDeltas::default();
    let mut all = ModDeltas::default();
    for m in mods {
        let v = m.eval(key, vel, ch);
        all.add(m.dest as usize, v);
        if m.is_runtime() {
            runtime.add(m.dest as usize, v);
        }
    }
    (runtime, all)
}

// ── 单位换算（SF2.04 8.1.3 / 9.3）──

/// timecents → 秒（`2^(tc/1200)`）；-32768 表示 0。
pub(crate) fn timecents_to_sec(tc: f32) -> f32 {
    if tc <= -32_768.0 {
        0.0
    } else {
        2.0f32.powf(tc.clamp(-12_000.0, 8_000.0) / 1200.0)
    }
}

/// delay 专用：上限 5000 timecents。
pub(crate) fn delay_timecents_to_sec(tc: f32) -> f32 {
    if tc <= -32_768.0 {
        0.0
    } else {
        2.0f32.powf(tc.clamp(-12_000.0, 5_000.0) / 1200.0)
    }
}

/// hold 专用：上限 5000；<= -32768 表示无 hold。
pub(crate) fn hold_timecents_to_sec(tc: f32) -> f32 {
    if tc <= -32_768.0 {
        0.0
    } else {
        2.0f32.powf(tc.clamp(-12_000.0, 5_000.0) / 1200.0)
    }
}

/// attack 专用：上限 8000。
pub(crate) fn attack_timecents_to_sec(tc: f32) -> f32 {
    if tc <= -32_768.0 {
        0.0
    } else {
        2.0f32.powf(tc.clamp(-12_000.0, 8_000.0) / 1200.0)
    }
}

/// 衰减 cB → 线性增益（cB = 0.1 dB）。0 直接返回 1，省一次 powf。
pub(crate) fn centibels_to_amp(cb: f32) -> f32 {
    if cb == 0.0 {
        1.0
    } else {
        10.0f32.powf(-cb / 200.0)
    }
}

/// 绝对音分 → Hz（SF2 以 8.176 Hz 为 0 音分）。
pub(crate) fn cents_to_hz(cents: f32) -> f32 {
    8.176 * 2.0f32.powf(cents / 1200.0)
}

/// absolute cents → Hz，clamp 到 SF2 滤波器范围。
pub(crate) fn filter_cents_to_hz(cents: f32) -> f32 {
    cents_to_hz(cents.clamp(1_500.0, 13_500.0))
}

/// LFO 频率（absolute cents）→ Hz。
pub(crate) fn lfo_freq_hz(cents: f32) -> f32 {
    8.176 * 2.0f32.powf(cents.clamp(-16_000.0, 4_500.0) / 1200.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concave_and_convex_are_mirrors() {
        assert_eq!(concave(0.0), 0.0);
        assert_eq!(concave(1.0), 1.0);
        assert_eq!(convex(0.0), 0.0);
        assert_eq!(convex(1.0), 1.0);
        for i in 1..100 {
            let x = i as f32 / 100.0;
            assert!((concave(x) + convex(1.0 - x) - 1.0).abs() < 1e-5);
        }
    }

    #[test]
    fn velocity_curve_hits_endpoints() {
        let src = ModSource {
            kind: SourceKind::Velocity,
            is_cc: false,
            index: 0,
            negative: true,
            bipolar: false,
            curve: Curve::Concave,
        };
        assert!(src.transform(0.0, 128.0) > 0.87);
        assert!(src.transform(127.0, 128.0) < 1e-6);
    }

    #[test]
    fn cc_modulator_uses_gm_defaults_and_runtime_value() {
        let mut ch = ChannelState::new(48_000);
        let src = ModSource {
            kind: SourceKind::None,
            is_cc: true,
            index: 1,
            negative: false,
            bipolar: false,
            curve: Curve::Linear,
        };
        let none = ModSource {
            kind: SourceKind::None,
            is_cc: false,
            index: 0,
            negative: false,
            bipolar: false,
            curve: Curve::Linear,
        };
        let m = Modulator {
            src1: src,
            src2: none,
            dest: GEN_VIBLFO_TO_PITCH as u8,
            amount: 50.0,
            absolute: false,
        };
        assert_eq!(m.eval(60, 100, &ch), 0.0);
        ch.process_control(crate::events::ControlEvent::Raw(1, 127.0));
        assert!((m.eval(60, 100, &ch) - 50.0 * 127.0 / 128.0).abs() < 1e-4);
        assert!(m.is_runtime());
    }

    #[test]
    fn channel_pressure_modulator_is_runtime() {
        let mut ch = ChannelState::new(48_000);
        let src = ModSource {
            kind: SourceKind::ChannelPressure,
            is_cc: false,
            index: 13,
            negative: false,
            bipolar: false,
            curve: Curve::Linear,
        };
        let none = ModSource {
            kind: SourceKind::None,
            is_cc: false,
            index: 0,
            negative: false,
            bipolar: false,
            curve: Curve::Linear,
        };
        let m = Modulator {
            src1: src,
            src2: none,
            dest: GEN_VIBLFO_TO_PITCH as u8,
            amount: 50.0,
            absolute: false,
        };
        ch.process_control(crate::events::ControlEvent::ChannelPressure(64.0));
        assert!((m.eval(60, 100, &ch) - 25.0).abs() < 1e-4);
    }

    #[test]
    fn mod_env_keytrack_shifts_hold_and_decay() {
        let runtime = Sf2Runtime {
            mods: Box::new([]),
            key_fixed: -1,
            vel_fixed: -1,
            mod_env: [0.0, 0.0, 0.01, 0.02, 1.0, 0.0],
            mod_env_tc: [0.0; 6],
            mod_env_key_hold: 100.0,
            mod_env_key_decay: 100.0,
            mod_env_has_mod: false,
            lfo_has_mod: false,
            mod_lfo_delay: 0.0,
            mod_lfo_freq: 5.0,
            mod_lfo_delay_tc: -12_000.0,
            mod_lfo_freq_tc: 0.0,
            vib_lfo_delay: 0.0,
            vib_lfo_freq: 5.0,
            vib_lfo_delay_tc: -12_000.0,
            vib_lfo_freq_tc: 0.0,
            mod_lfo_to_pitch: 0.0,
            vib_lfo_to_pitch: 0.0,
            mod_env_to_pitch: 0.0,
            mod_lfo_to_filter: 0.0,
            mod_env_to_filter: 0.0,
            mod_lfo_to_volume: 0.0,
            chorus_send: 0.0,
            reverb_send: 0.0,
            cc_mask: 0,
            uses_key_pressure: false,
            uses_channel_pressure: false,
            uses_pitch_wheel: false,
        };
        let d = ModDeltas::default();
        let key60 = runtime.mod_env_values(60, &d);
        let key72 = runtime.mod_env_values(72, &d);
        // 高一个八度：hold/decay 各缩短一半（100 tc/key × 12 key = 1200 tc）。
        assert!((key72[2] - key60[2] * 0.5).abs() < 1e-5);
        assert!((key72[3] - key60[3] * 0.5).abs() < 1e-5);
        assert_eq!(key72[4], 1.0);
    }

    #[test]
    fn default_generator_values_match_spec() {
        let g = default_generators();
        assert_eq!(g[GEN_FILTER_FC], 13_500.0);
        assert_eq!(g[GEN_SCALE_TUNING], 100.0);
        assert_eq!(g[GEN_SUSTAIN_MODENV], 1_000.0);
        assert_eq!(g[GEN_OVERRIDING_ROOT_KEY], -1.0);
    }

    /// SF2 Pitch Wheel source：中心 0 → 8192，负/正满量程 → 0/16384。
    #[test]
    fn pitch_wheel_source_is_centered() {
        let mut ch = ChannelState::new(48_000);
        let src = ModSource {
            kind: SourceKind::PitchWheel,
            is_cc: false,
            index: 0,
            negative: false,
            bipolar: true,
            curve: Curve::Linear,
        };
        let (center, range) = src.value(60, 100, &ch);
        assert!(
            (center - 8192.0).abs() < 1e-3,
            "中心应映射 8192，实际 {center}"
        );
        assert_eq!(range, 16_384.0);

        ch.process_control(crate::events::ControlEvent::PitchBend(-1.0));
        assert_eq!(src.value(60, 100, &ch).0, 0.0);
        ch.process_control(crate::events::ControlEvent::PitchBend(0.0));
        assert!((src.transform(src.value(60, 100, &ch).0, 16_384.0)).abs() < 1e-6);
        ch.process_control(crate::events::ControlEvent::PitchBend(1.0));
        assert_eq!(src.value(60, 100, &ch).0, 16_384.0);
    }
}
