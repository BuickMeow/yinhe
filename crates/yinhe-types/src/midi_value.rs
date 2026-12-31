//! MIDI 控制值的纯计算与可解释单位格式化。
//!
//! 这里是增益、声像、包络曲线与显示文案的唯一来源：DSP/合成器的实际计算
//! 与 UI 的拖动浮层、数值编辑、事件详情共用同一组纯函数，避免显示与声音
//! 各写一套公式。显示换算总是先按目标消息位宽量化到原始整数，绝不把显示
//! 单位反算写回工程值。

use crate::automation::AutomationTarget;
use crate::param_table::{ParamInfo, ParamKind, param_info};

/// 相对增益线性值 → dB；零增益返回 `None`（显示为 −∞）。
pub fn linear_to_db(linear: f32) -> Option<f32> {
    if linear <= 0.0 || !linear.is_finite() {
        None
    } else {
        Some(20.0 * linear.log10())
    }
}

/// 通道音量/表情实际增益（与 yinhe-dsp `ChannelGain` 共用）：
/// `((volume/127) * (expression/127))^2`，输入为原始 0..127 值（f32 以兼容平滑/调用方）。
#[inline]
pub fn channel_gain(volume_raw: f32, expression_raw: f32) -> f32 {
    ((volume_raw / 127.0) * (expression_raw / 127.0)).powi(2)
}

/// 单个控制器（CC7 或 CC11）对通道增益的贡献（另一个视为 127 满值）。
pub fn channel_gain_single_raw(cc: u8, raw: u8) -> f32 {
    match cc {
        7 => channel_gain(f32::from(raw), 127.0),
        11 => channel_gain(127.0, f32::from(raw)),
        _ => 1.0,
    }
}

/// 单控制器相对增益 dB（零值 → `None`，表示 −∞）。
pub fn channel_gain_single_db(cc: u8, raw: u8) -> Option<f32> {
    linear_to_db(channel_gain_single_raw(cc, raw))
}

/// 音量 + 表情组合相对增益 dB（任一为零 → `None`）。
pub fn channel_gain_combined_db(volume: u8, expression: u8) -> Option<f32> {
    linear_to_db(channel_gain(f32::from(volume), f32::from(expression)))
}

/// 等功率声像增益（归一化 pan 0..1；与 yinhe-dsp `ChannelPan` 共用）。
#[inline]
pub fn pan_gains_norm(pan: f32) -> (f32, f32) {
    let angle = pan * std::f32::consts::FRAC_PI_2;
    (angle.cos().min(1.0), angle.sin().min(1.0))
}

/// 声像左右方向。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanSide {
    Left,
    Center,
    Right,
}

/// CC10 原始值 → (方向, 0..100 百分比)。64 为中心，0 全左，127 全右。
pub fn pan_position(raw: u8) -> (PanSide, u8) {
    let raw = raw.min(127);
    if raw < 64 {
        let percent = ((u64::from(64 - raw) * 100 + 32) / 64) as u8;
        (PanSide::Left, percent)
    } else if raw > 64 {
        let percent = ((u64::from(raw - 64) * 100 + 31) / 63) as u8;
        (PanSide::Right, percent)
    } else {
        (PanSide::Center, 0)
    }
}

/// 包络时间曲线类别：CC73 Attack / CC75 Decay / CC72 Release。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EnvelopeKind {
    Attack,
    Decay,
    Release,
}

impl EnvelopeKind {
    pub fn from_cc(cc: u8) -> Option<Self> {
        match cc {
            73 => Some(Self::Attack),
            75 => Some(Self::Decay),
            72 => Some(Self::Release),
            _ => None,
        }
    }

    pub fn is_release(self) -> bool {
        matches!(self, Self::Release)
    }
}

/// xsynth `calculate_curve`：CC72/73/75 值缩放 region 原始时长（秒）。
///
/// v<=64：`(v/64)^5 × orig`；v>64：`orig + ((v-64)/64)^3 × 15`。
/// release 有 0.02s 下限；attack/decay 无下限。
/// 实际合成器与 UI 时间参照都调用本函数。
#[inline]
pub fn env_curve_seconds(value: u8, orig_seconds: f32, is_release: bool) -> f32 {
    let curve = if value <= 64 {
        (f32::from(value) / 64.0).powi(5) * orig_seconds
    } else {
        orig_seconds + ((f32::from(value) - 64.0) / 64.0).powi(3) * 15.0
    };
    if is_release { curve.max(0.02) } else { curve }
}

/// 与 [`env_curve_seconds`] 等价、以帧为单位（合成器内部使用）。
#[inline]
pub fn env_curve_frames(value: u8, orig_frames: f32, sample_rate: u32, is_release: bool) -> f32 {
    let orig_seconds = if sample_rate == 0 {
        0.0
    } else {
        orig_frames / sample_rate as f32
    };
    env_curve_seconds(value, orig_seconds, is_release) * sample_rate as f32
}

/// v>64 时相对原始时长的固定增量（秒）；v<=64 时为 0。
pub fn env_curve_added_seconds(value: u8) -> f32 {
    if value > 64 {
        ((f32::from(value) - 64.0) / 64.0).powi(3) * 15.0
    } else {
        0.0
    }
}

/// v<=64 时相对原始时长的倍率；v>64 时返回 None（此时是固定增量）。
pub fn env_curve_scale_factor(value: u8) -> Option<f32> {
    if value <= 64 {
        Some((f32::from(value) / 64.0).powi(5))
    } else {
        None
    }
}

fn format_ms(seconds: f32) -> String {
    let ms = f64::from(seconds) * 1000.0;
    if (ms - ms.round()).abs() < 1e-4 {
        format!("{:.0} ms", ms)
    } else {
        let mut s = format!("{ms:.3}");
        while s.ends_with('0') {
            s.pop();
        }
        if s.ends_with('.') {
            s.pop();
        }
        format!("{s} ms")
    }
}

fn format_factor(factor: f32) -> String {
    let mut s = format!("{factor:.5}");
    while s.ends_with('0') {
        s.pop();
    }
    if s.ends_with('.') {
        s.pop();
    }
    format!("×{s}")
}

fn format_db(db: f32) -> String {
    let rounded = (db * 10.0).round() / 10.0;
    if rounded == 0.0 {
        "0.0 dB".to_string()
    } else {
        format!("{rounded:.1} dB")
    }
}

fn format_cents(cents: f32) -> String {
    let rounded = (cents * 10.0).round() / 10.0;
    if rounded == 0.0 {
        "0.0 ct".to_string()
    } else {
        format!("{rounded:+.1} ct")
    }
}

/// 包络时间参照显示：已知原始时长时给总时长 + 增量/倍率；未知时只给
/// 能由当前曲线证明的固定增量或倍率，不把多采样层说成固定毫秒。
pub fn envelope_time_detail(kind: EnvelopeKind, value: u8, origin_seconds: Option<f32>) -> String {
    let is_release = kind.is_release();
    if value > 64 {
        let added = env_curve_added_seconds(value);
        match origin_seconds {
            Some(orig) => {
                let total = env_curve_seconds(value, orig, is_release);
                format!("{} (+{})", format_ms(total), format_ms(added))
            }
            None => {
                if is_release {
                    format!("+{} (≥20 ms)", format_ms(added))
                } else {
                    format!("+{}", format_ms(added))
                }
            }
        }
    } else {
        let factor = env_curve_scale_factor(value).unwrap_or(0.0);
        match origin_seconds {
            Some(orig) => {
                let total = env_curve_seconds(value, orig, is_release);
                format!("{} ({})", format_ms(total), format_factor(factor))
            }
            None => {
                if is_release {
                    format!("{} (≥20 ms)", format_factor(factor))
                } else {
                    format_factor(factor)
                }
            }
        }
    }
}

/// 按目标位宽把归一化值量化成原始消息整数，并给出需要的数据位数。
pub fn target_raw_quantized(target: &AutomationTarget, value: f32) -> Option<(u8, u16)> {
    let (bits, max) = match target {
        AutomationTarget::CC { .. } => (7u8, 127u16),
        AutomationTarget::PitchBend => (14, 16_383),
        AutomationTarget::Rpn { parameter } => {
            let info = param_info(ParamKind::Rpn, *parameter)?;
            if info.value_max == 0 {
                return None;
            }
            (info.value_bits, info.value_max)
        }
        AutomationTarget::Nrpn { parameter } => {
            let info = param_info(ParamKind::Nrpn, *parameter)?;
            if info.value_max == 0 {
                return None;
            }
            (info.value_bits, info.value_max)
        }
        AutomationTarget::Param { device, id, .. } => {
            let p = crate::automation::builtin_param(device, *id)?;
            match p.midi {
                crate::automation::MidiBinding::Cc(_) => (7, 127),
                crate::automation::MidiBinding::PitchBend => (14, 16_383),
                crate::automation::MidiBinding::Rpn(n) => {
                    let max = if n == 2 { 127 } else { 16_383 };
                    (if n == 2 { 7 } else { 14 }, max)
                }
            }
        }
        AutomationTarget::Tempo
        | AutomationTarget::MixerGain { .. }
        | AutomationTarget::MixerPan { .. }
        | AutomationTarget::MixerSend { .. }
        | AutomationTarget::InsertParam { .. } => return None,
    };
    let raw = (value.clamp(0.0, 1.0) * f32::from(max)).round() as u16;
    Some((bits, raw.min(max)))
}

/// 参数表元数据 + 原始消息值 → 可解释单位（无可靠映射的返回 None）。
pub fn format_param_raw(
    info: &ParamInfo,
    raw: u16,
    envelope_origin_seconds: Option<f32>,
) -> Option<String> {
    use crate::param_table::ParamUnit;
    match info.unit {
        ParamUnit::Raw => None,
        ParamUnit::RelativeGainDb => {
            if !matches!(info.kind, ParamKind::Cc) || !matches!(info.number, 7 | 11) {
                return None;
            }
            let raw = raw.min(127) as u8;
            let detail = match channel_gain_single_db(info.number as u8, raw) {
                Some(db) => format_db(db),
                None => "−∞ dB".to_string(),
            };
            Some(detail)
        }
        ParamUnit::Pan => {
            if !matches!(info.kind, ParamKind::Cc) || info.number != 10 {
                return None;
            }
            let (side, percent) = pan_position(raw.min(127) as u8);
            Some(match side {
                PanSide::Center => "C".to_string(),
                PanSide::Left => format!("L {percent}%"),
                PanSide::Right => format!("R {percent}%"),
            })
        }
        ParamUnit::Switch => {
            if !matches!(info.kind, ParamKind::Cc) || info.number != 64 {
                return None;
            }
            Some(if raw >= 64 { "ON" } else { "OFF" }.to_string())
        }
        ParamUnit::SemitonesCents => {
            if info.kind != ParamKind::Rpn || info.number != 0 {
                return None;
            }
            let raw = raw.min(16_383);
            let msb = (raw >> 7) as u32;
            let lsb = raw & 0x7F;
            Some(format!("{msb} st {lsb} ct"))
        }
        ParamUnit::FineTuneCents => {
            if info.kind != ParamKind::Rpn || info.number != 1 {
                return None;
            }
            let raw = f32::from(raw.min(16_383));
            let cents = (raw - 8192.0) / 8192.0 * 100.0;
            Some(format_cents(cents))
        }
        ParamUnit::CoarseTuneSemitones => {
            if info.kind != ParamKind::Rpn || info.number != 2 {
                return None;
            }
            let semis = i32::from(raw.min(127)) - 64;
            Some(if semis == 0 {
                "0 st".to_string()
            } else {
                format!("{semis:+} st")
            })
        }
        ParamUnit::TimeReference => {
            if info.kind != ParamKind::Cc {
                return None;
            }
            let kind = EnvelopeKind::from_cc(info.number as u8)?;
            Some(envelope_time_detail(
                kind,
                raw.min(127) as u8,
                envelope_origin_seconds,
            ))
        }
    }
}

/// 目标值显示：原始值始终保留，解释单位作为同行明细（可为空）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValueDisplay {
    pub raw: String,
    pub detail: Option<String>,
}

impl ValueDisplay {
    /// 单行文案：`原始值 · 单位/含义`；无可靠映射时只显示原始值。
    pub fn text(&self) -> String {
        match &self.detail {
            Some(detail) => format!("{} · {}", self.raw, detail),
            None => self.raw.clone(),
        }
    }
}

/// 统一的目标值格式化（规范化浮点预览 → 按消息位宽量化 → 原始值 + 单位）。
///
/// `envelope_origin_seconds` 为已知音源原始阶段的秒数；多采样层无唯一时长时
/// 传 `None`，此时时间参照只显示曲线可证明的增量或倍率。
pub fn format_target_value_with_origin(
    target: &AutomationTarget,
    value: f32,
    envelope_origin_seconds: Option<f32>,
) -> ValueDisplay {
    if let Some((kind, number)) = target.midi_param()
        && let Some(info) = param_info(kind, number)
        && let Some((_, raw)) = target_raw_quantized(target, value)
    {
        let detail = format_param_raw(&info, raw, envelope_origin_seconds);
        return ValueDisplay {
            raw: raw.to_string(),
            detail,
        };
    }
    // PitchBend / 内置参数 / Tempo / 插件等：保留既有原始显示规则。
    ValueDisplay {
        raw: target.format_display_value(value),
        detail: None,
    }
}

/// [`format_target_value_with_origin`] 的常用入口（无已知包络基准时长）。
pub fn format_target_value(target: &AutomationTarget, value: f32) -> ValueDisplay {
    format_target_value_with_origin(target, value, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cc(controller: u8) -> AutomationTarget {
        AutomationTarget::CC { controller }
    }

    #[test]
    fn gain_single_and_combined_match_current_curve() {
        let single7 = channel_gain_single_db(7, 64).unwrap();
        let single11 = channel_gain_single_db(11, 127).unwrap();
        let combined = channel_gain_combined_db(64, 64).unwrap();
        assert!((single7 - (-11.9)).abs() < 0.1, "CC7=64: {single7}");
        assert!((single11 - 0.0).abs() < 1e-5, "CC11=127: {single11}");
        assert!((combined - (-23.8)).abs() < 0.1, "CC7+CC11=64: {combined}");
        assert!((combined - (single7 * 2.0)).abs() < 1e-4);
        assert!(channel_gain_single_db(7, 0).is_none());
        assert!(channel_gain_combined_db(0, 127).is_none());
        assert!((channel_gain_single_raw(7, 127) - 1.0).abs() < 1e-6);
        assert_eq!(format_target_value(&cc(7), 0.0).text(), "0 · −∞ dB");
        assert_eq!(
            format_target_value(&cc(7), 64.0 / 127.0).text(),
            "64 · -11.9 dB"
        );
        assert_eq!(format_target_value(&cc(11), 1.0).text(), "127 · 0.0 dB");
    }

    #[test]
    fn pan_switch_and_rpn_units_are_quantized_from_raw_bits() {
        assert_eq!(pan_position(0), (PanSide::Left, 100));
        assert_eq!(pan_position(32), (PanSide::Left, 50));
        assert_eq!(pan_position(64), (PanSide::Center, 0));
        assert_eq!(pan_position(127), (PanSide::Right, 100));
        assert_eq!(format_target_value(&cc(10), 64.0 / 127.0).text(), "64 · C");
        assert_eq!(format_target_value(&cc(10), 0.0).text(), "0 · L 100%");
        assert_eq!(format_target_value(&cc(64), 0.0).text(), "0 · OFF");
        assert_eq!(format_target_value(&cc(64), 1.0).text(), "127 · ON");

        let rpn0 = AutomationTarget::Rpn { parameter: 0 };
        assert_eq!(format_target_value(&rpn0, 0.0).text(), "0 · 0 st 0 ct");
        assert_eq!(
            format_target_value(&rpn0, 256.0 / 16383.0).text(),
            "256 · 2 st 0 ct"
        );
        assert_eq!(
            format_target_value(&rpn0, 1.0).text(),
            "16383 · 127 st 127 ct"
        );
        let rpn1 = AutomationTarget::Rpn { parameter: 1 };
        assert_eq!(
            format_target_value(&rpn1, 8192.0 / 16383.0).text(),
            "8192 · 0.0 ct"
        );
        assert_eq!(format_target_value(&rpn1, 0.0).text(), "0 · -100.0 ct");
        let rpn2 = AutomationTarget::Rpn { parameter: 2 };
        assert_eq!(format_target_value(&rpn2, 64.0 / 127.0).text(), "64 · 0 st");
        assert_eq!(format_target_value(&rpn2, 0.0).text(), "0 · -64 st");
        assert_eq!(format_target_value(&rpn2, 1.0).text(), "127 · +63 st");
    }

    #[test]
    fn envelope_time_reference_separates_increment_multiplier_and_origin() {
        assert!((env_curve_added_seconds(80) - 0.234375).abs() < 1e-6);
        assert_eq!(
            format_target_value(&cc(73), 80.0 / 127.0).detail.as_deref(),
            Some("+234.375 ms")
        );
        let with_zero = format_target_value_with_origin(&cc(73), 80.0 / 127.0, Some(0.0));
        assert_eq!(
            with_zero.detail.as_deref(),
            Some("234.375 ms (+234.375 ms)")
        );
        let with_100ms = format_target_value_with_origin(&cc(73), 80.0 / 127.0, Some(0.1));
        assert_eq!(
            with_100ms.detail.as_deref(),
            Some("334.375 ms (+234.375 ms)"),
            "原始起音 0 与 100 ms 必须区分总时长"
        );
        assert_eq!(
            format_target_value(&cc(73), 32.0 / 127.0).detail.as_deref(),
            Some("×0.03125")
        );
        assert_eq!(
            format_target_value(&cc(73), 64.0 / 127.0).detail.as_deref(),
            Some("×1")
        );
        let release = format_target_value(&cc(72), 0.0);
        assert!(release.detail.as_deref().unwrap().contains("≥20 ms"));
        let release_known = format_target_value_with_origin(&cc(72), 0.0, Some(0.1));
        assert!(
            release_known
                .detail
                .as_deref()
                .unwrap()
                .starts_with("20 ms")
        );
        // 实际合成器曲线与显示同源。
        assert!((env_curve_frames(80, 0.0, 48_000, false) - 0.234375 * 48_000.0).abs() < 1e-3);
    }

    #[test]
    fn unknown_or_unmapped_controls_show_raw_only_and_quantization_is_stable() {
        assert_eq!(format_target_value(&cc(91), 0.5).text(), "64");
        assert_eq!(format_target_value(&cc(42), 1.0).text(), "127");
        let nrpn = AutomationTarget::Nrpn { parameter: 160 };
        assert_eq!(format_target_value(&nrpn, 0.0).text(), "0");
        // 浮点预览反复格式/写回不产生累积漂移（显示先量化到原始整数）。
        let target = cc(7);
        let mut normalized = 0.5f32;
        let mut texts = Vec::new();
        for _ in 0..1000 {
            texts.push(format_target_value(&target, normalized).text());
            let raw = target.to_display_value(normalized).round();
            normalized = target.from_display_value(raw);
        }
        assert!(texts.windows(2).all(|w| w[0] == w[1]));
        assert_eq!(texts[0], "64 · -11.9 dB");
    }
}
