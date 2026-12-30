//! OKLCH 感知色空间与 WCAG 对比度计算（纯数据层，不依赖 egui）。
//!
//! 分工：
//! - OKLCH 的 `L` 用于明度主轴、表面层级与墨色求解；
//! - 线性化 sRGB 的相对亮度 `Y` 用于 WCAG 对比度门槛与黑/白极性判断。
//!
//! 所有输出都经过 sRGB 色域裁剪（保持 L 与色相，二分降低彩度）。

use crate::base::{BaseColors, Rgba};

/// sRGB 编码值（0..1）→ 线性光。
pub fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// 线性光 → sRGB 编码值（0..1），未做 0..1 裁剪。
pub fn linear_to_srgb(c: f32) -> f32 {
    if c <= 0.0031308 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

/// 8-bit sRGB → 线性光（0..1）。
fn linear_from_u8(c: u8) -> f32 {
    srgb_to_linear(c as f32 / 255.0)
}

/// 线性光 → 8-bit sRGB（四舍五入并裁剪）。
fn u8_from_linear(c: f32) -> u8 {
    let encoded = linear_to_srgb(c.clamp(0.0, 1.0));
    (encoded * 255.0 + 0.5).clamp(0.0, 255.0) as u8
}

/// WCAG 相对亮度（线性化 sRGB，含 alpha 忽略）。
pub fn relative_luminance(c: Rgba) -> f32 {
    0.2126 * linear_from_u8(c.r) + 0.7152 * linear_from_u8(c.g) + 0.0722 * linear_from_u8(c.b)
}

/// 两个已线性化亮度（Y 0..1）的 WCAG 对比度（1..21）。
pub fn contrast_ratio_y(a: f32, b: f32) -> f32 {
    let hi = a.max(b);
    let lo = a.min(b);
    (hi + 0.05) / (lo + 0.05)
}

/// 两个颜色的 WCAG 对比度（1..21）。
pub fn contrast_ratio(a: Rgba, b: Rgba) -> f32 {
    contrast_ratio_y(relative_luminance(a), relative_luminance(b))
}

/// 在给定背景亮度上，白字是否比黑字对比度更高。
///
/// 换算式：`1.05 / (Y + 0.05) >= (Y + 0.05) / 0.05`，
/// 即 `Y <= sqrt(1.05 * 0.05) - 0.05 ≈ 0.1791`。这是唯一的极性判据，
/// 界面、GPU 与强调色前景色都必须调用它，不再各自拿不同亮度公式判明暗。
pub fn light_ink_wins(bg_luminance: f32) -> bool {
    contrast_ratio_y(1.0, bg_luminance) >= contrast_ratio_y(0.0, bg_luminance)
}

/// 在任意背景上选可读前景色（纯白或纯黑，取 WCAG 对比度更高者）。
pub fn contrast_text_rgba(bg: Rgba) -> Rgba {
    if light_ink_wins(relative_luminance(bg)) {
        Rgba::new(255, 255, 255, 255)
    } else {
        Rgba::new(0, 0, 0, 255)
    }
}

impl BaseColors {
    /// 当前背景是否为暗基底：与全系统同一判据（白字/黑字谁对比度高，`base.is_dark()` 为真表示亮墨色胜出）。
    pub fn is_dark(&self) -> bool {
        light_ink_wins(relative_luminance(self.bg))
    }

    /// 互换背景与文字以得到对向明暗方案（每家族双 accent：强调色随目标明暗微调）。
    ///
    /// - bg ↔ text 互换，selection/border 保留（派生侧已忽略，旧配置兼容）
    /// - accent 保持色相但按目标明暗各调一档：浅底时向黑混 18%（压暗保证对比），
    ///   深底时向白混 14%（提亮），与 `derive_theme` 的 light/dark 两套 token 同向
    pub fn inverted(&self) -> Self {
        let new_bg = self.text;
        let new_text = self.bg;
        let new_is_dark = light_ink_wins(relative_luminance(new_bg));
        let new_accent = if new_is_dark {
            // 深底：强调色提亮 14%（暗色主题中浅色 accent 更通透）
            self.accent.mix(Rgba::new(255, 255, 255, 255), 0.14)
        } else {
            // 浅底：强调色压暗 18%（浅色主题中深色 accent 对比更强）
            self.accent.mix(Rgba::new(0, 0, 0, 255), 0.18)
        };
        Self {
            bg: new_bg,
            text: new_text,
            accent: new_accent,
            selection: self.selection,
            danger: self.danger,
            border: self.border,
            warning: self.warning,
        }
    }
}

/// OKLCH 颜色（L 0..1，C >= 0，H 0..360 度）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Oklch {
    pub l: f32,
    pub c: f32,
    pub h: f32,
}

/// OKLab 直角坐标（L, a, b），用于平滑插值。
fn oklab_from_linear(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    let l = 0.412_221_47 * r + 0.536_332_54 * g + 0.051_445_995 * b;
    let m = 0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_95 * b;
    let s = 0.088_302_46 * r + 0.281_718_84 * g + 0.629_978_7 * b;
    let l_ = l.cbrt();
    let m_ = m.cbrt();
    let s_ = s.cbrt();
    (
        0.210_454_26 * l_ + 0.793_617_8 * m_ - 0.004_072_047 * s_,
        1.977_998_5 * l_ - 2.428_592_2 * m_ + 0.450_593_7 * s_,
        0.025_904_037 * l_ + 0.782_771_77 * m_ - 0.808_675_77 * s_,
    )
}

/// OKLab（L, a, b）→ 线性 sRGB（可能超出 [0,1]）。
fn linear_from_oklab(l: f32, a: f32, b: f32) -> [f32; 3] {
    let l_ = l + 0.396_337_78 * a + 0.215_803_76 * b;
    let m_ = l - 0.105_561_346 * a - 0.063_854_17 * b;
    let s_ = l - 0.089_484_18 * a - 1.291_485_5 * b;
    let l = l_ * l_ * l_;
    let m = m_ * m_ * m_;
    let s = s_ * s_ * s_;
    [
        4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_94 * s,
        -1.268_438 * l + 2.609_757_4 * m - 0.341_319_4 * s,
        -0.004_196_086_3 * l - 0.703_418_6 * m + 1.707_614_7 * s,
    ]
}

fn oklab_from_rgba(color: Rgba) -> (f32, f32, f32) {
    oklab_from_linear(
        linear_from_u8(color.r),
        linear_from_u8(color.g),
        linear_from_u8(color.b),
    )
}

fn in_gamut(lin: [f32; 3]) -> bool {
    const EPS: f32 = 1e-4;
    lin.iter().all(|&v| (-EPS..=1.0 + EPS).contains(&v))
}

fn linear_to_rgba(lin: [f32; 3], a: u8) -> Rgba {
    Rgba::new(
        u8_from_linear(lin[0]),
        u8_from_linear(lin[1]),
        u8_from_linear(lin[2]),
        a,
    )
}

impl Oklch {
    pub const fn new(l: f32, c: f32, h: f32) -> Self {
        Self { l, c, h }
    }

    /// 从 8-bit sRGB 颜色读取 OKLCH（无彩度时 hue 归 0）。
    pub fn from_rgba(color: Rgba) -> Self {
        let (l, a, b) = oklab_from_rgba(color);
        let c = (a * a + b * b).sqrt();
        let h = if c < 1e-6 {
            0.0
        } else {
            b.atan2(a).to_degrees().rem_euclid(360.0)
        };
        Self { l, c, h }
    }

    /// OKLCH → 原始线性 sRGB（可能越界）。
    pub fn to_linear(self) -> [f32; 3] {
        let h = self.h.to_radians();
        let a = self.c * h.cos();
        let b = self.c * h.sin();
        linear_from_oklab(self.l.clamp(0.0, 1.0), a, b)
    }

    /// 色域裁剪：保持 L 与 H，必要时二分降低 C 直到落入 sRGB 色域。
    pub fn mapped_linear(self) -> [f32; 3] {
        let l = self.l.clamp(0.0, 1.0);
        let c = self.c.max(0.0);
        let raw = Self { l, c, h: self.h }.to_linear();
        if in_gamut(raw) {
            return raw;
        }
        let (mut lo, mut hi) = (0.0_f32, c);
        for _ in 0..24 {
            let mid = (lo + hi) * 0.5;
            if in_gamut(
                Self {
                    l,
                    c: mid,
                    h: self.h,
                }
                .to_linear(),
            ) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        Self {
            l,
            c: lo,
            h: self.h,
        }
        .to_linear()
    }

    /// OKLCH → 8-bit sRGB（带色域裁剪，alpha=255）。
    pub fn to_rgba(self) -> Rgba {
        linear_to_rgba(self.mapped_linear(), 255)
    }
}

/// 在 OKLab 空间按 `t` 插值两个 sRGB 颜色（保持感知亮度过渡，避免 sRGB 直混发灰）。
pub fn mix_oklab(a: Rgba, b: Rgba, t: f32) -> Rgba {
    let t = t.clamp(0.0, 1.0);
    let (la, aa, ba) = oklab_from_rgba(a);
    let (lb, ab, bb) = oklab_from_rgba(b);
    let l = la + (lb - la) * t;
    let a_ = aa + (ab - aa) * t;
    let b_ = ba + (bb - ba) * t;
    let raw = linear_from_oklab(l, a_, b_);
    if in_gamut(raw) {
        linear_to_rgba(raw, 255)
    } else {
        let c = (a_ * a_ + b_ * b_).sqrt();
        let h = b_.atan2(a_).to_degrees().rem_euclid(360.0);
        Oklch { l, c, h }.to_rgba()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn black_white_roundtrip() {
        let white = Rgba::new(255, 255, 255, 255);
        let black = Rgba::new(0, 0, 0, 255);
        let w = Oklch::from_rgba(white);
        assert!((w.l - 1.0).abs() < 1e-3 && w.c < 1e-4, "{w:?}");
        let b = Oklch::from_rgba(black);
        assert!(b.l.abs() < 1e-3 && b.c < 1e-4, "{b:?}");
        assert_eq!(Oklch::new(1.0, 0.0, 0.0).to_rgba(), white);
        assert_eq!(Oklch::new(0.0, 0.0, 0.0).to_rgba(), black);
    }

    #[test]
    fn oklch_rgba_roundtrip_within_one_step() {
        for c in [
            Rgba::new(25, 25, 28, 255),
            Rgba::new(240, 240, 244, 255),
            Rgba::new(100, 180, 255, 255),
            Rgba::new(232, 17, 35, 255),
            Rgba::new(240, 200, 60, 255),
        ] {
            let back = Oklch::from_rgba(c).to_rgba();
            assert!(
                (back.r as i16 - c.r as i16).abs() <= 2
                    && (back.g as i16 - c.g as i16).abs() <= 2
                    && (back.b as i16 - c.b as i16).abs() <= 2,
                "{c:?} -> {back:?}"
            );
        }
    }

    #[test]
    fn gamut_mapping_keeps_lightness_and_hue() {
        // 高彩度黄色在亮端必越界，裁剪后仍应能编码且色相不跑偏。
        let mapped = Oklch::new(0.9, 0.4, 100.0).to_rgba();
        let back = Oklch::from_rgba(mapped);
        assert!((back.l - 0.9).abs() < 0.03, "lightness {back:?}");
        assert!(back.h > 80.0 && back.h < 120.0, "hue {back:?}");
        assert!(back.c < 0.4, "chroma should be reduced: {back:?}");
    }

    #[test]
    fn luminance_and_contrast_match_wcag() {
        let white = Rgba::new(255, 255, 255, 255);
        let black = Rgba::new(0, 0, 0, 255);
        assert!((relative_luminance(white) - 1.0).abs() < 1e-6);
        assert!(relative_luminance(black).abs() < 1e-6);
        assert!((contrast_ratio(white, black) - 21.0).abs() < 1e-3);
        assert!((contrast_ratio(white, white) - 1.0).abs() < 1e-3);
    }

    #[test]
    fn light_ink_switch_consistent_with_contrast() {
        for y in [0.0, 0.05, 0.12, 0.179, 0.18, 0.3, 0.7, 1.0] {
            let wins_light = contrast_ratio_y(1.0, y) >= contrast_ratio_y(0.0, y);
            assert_eq!(light_ink_wins(y), wins_light, "y={y}");
        }
        assert!(light_ink_wins(0.02));
        assert!(!light_ink_wins(0.8));
    }

    #[test]
    fn mix_oklab_endpoints_are_exact() {
        let a = Rgba::new(25, 25, 28, 255);
        let b = Rgba::new(240, 240, 244, 255);
        assert_eq!(mix_oklab(a, b, 0.0), a);
        assert_eq!(mix_oklab(a, b, 1.0), b);
    }
}
