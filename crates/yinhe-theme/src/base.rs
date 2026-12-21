//! 旧版主题标准色（`BaseColors`）与固定语义色。
//!
//! 完整主题由 [`crate::config::ThemeConfig`] 经 [`crate::resolve::ResolvedTheme`] 派生；
//! `BaseColors` 现在只承担旧配置持久化与 `ThemeConfig::from_base` 迁移。
//! 其中 bg / accent 的 OKLCH 明度、色相、染色与彩度会被迁移；text / selection / border
//! 不再参与新派生。danger/warning 为固定语义色（`FIXED_DANGER`/`FIXED_WARNING`）。

mod presets;

use serde::{Deserialize, Serialize};

/// 8-bit RGBA 颜色（非预乘）。不依赖 egui，可跨 crate 持久化。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

/// 固定语义色（不随主题可调）：危险红 / 警告金 / 成功绿。
pub const FIXED_DANGER: Rgba = Rgba::new(255, 69, 69, 255);
pub const FIXED_WARNING: Rgba = Rgba::new(255, 184, 0, 255);
pub const FIXED_SUCCESS: Rgba = Rgba::new(32, 200, 117, 255);
/// 默认强调原色（两套明暗模式共用同一原色）。
pub const DEFAULT_ACCENT: Rgba = Rgba::new(0, 120, 212, 255);

fn default_danger() -> Rgba {
    FIXED_DANGER
}
fn default_warning() -> Rgba {
    FIXED_WARNING
}

impl Rgba {
    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    /// sRGB 线性插值（与 egui_colors::mix 同步，纯数据层可用）。
    pub fn mix(self, other: Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        Self {
            r: (self.r as f32 * (1.0 - t) + other.r as f32 * t) as u8,
            g: (self.g as f32 * (1.0 - t) + other.g as f32 * t) as u8,
            b: (self.b as f32 * (1.0 - t) + other.b as f32 * t) as u8,
            a: (self.a as f32 * (1.0 - t) + other.a as f32 * t) as u8,
        }
    }

    /// Rec.601 感知亮度（旧诊断/测试用；极性判断请用 `color::relative_luminance`）。
    pub fn luminance(self) -> f32 {
        (0.299 * self.r as f32 + 0.587 * self.g as f32 + 0.114 * self.b as f32) / 255.0
    }

    /// 规范化为不透明色（主题输入色不允许 alpha 参与派生）。
    pub const fn opaque(self) -> Self {
        Self {
            r: self.r,
            g: self.g,
            b: self.b,
            a: 255,
        }
    }

    /// `#RRGGBB` 文本（大写，用于设置页展示）。
    pub fn to_hex_rgb(self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
    }

    /// 解析 `#RRGGBB` / `RRGGBB` / `#RGB` 为不透明颜色；null/非法输入返回 None。
    pub fn from_hex(input: &str) -> Option<Self> {
        let s = input.trim().trim_start_matches('#');
        let parse = |s: &str| u8::from_str_radix(s, 16).ok();
        match s.len() {
            6 => Some(Self {
                r: parse(&s[0..2])?,
                g: parse(&s[2..4])?,
                b: parse(&s[4..6])?,
                a: 255,
            }),
            3 => {
                let r = parse(&s[0..1])?;
                let g = parse(&s[1..2])?;
                let b = parse(&s[2..3])?;
                Some(Self {
                    r: r * 17,
                    g: g * 17,
                    b: b * 17,
                    a: 255,
                })
            }
            _ => None,
        }
    }

    #[cfg(feature = "egui")]
    pub fn to_color32(self) -> egui::Color32 {
        egui::Color32::from_rgba_unmultiplied(self.r, self.g, self.b, self.a)
    }

    #[cfg(feature = "egui")]
    pub fn from_color32(c: egui::Color32) -> Self {
        // from_rgba_unmultiplied 会把 premultiplied 转回非预乘
        let c = c.to_srgba_unmultiplied();
        Self {
            r: c[0],
            g: c[1],
            b: c[2],
            a: c[3],
        }
    }
}

/// 用户可调的标准色 + 固定语义色。
/// 可调：bg / text / accent / selection / border 共 5 个；
/// danger / warning 为固定语义色（`FIXED_DANGER`/`FIXED_WARNING`），
/// 保留在结构中仅为兼容旧配置反序列化，派生时不再读取。
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
pub struct BaseColors {
    /// 应用背景（最深的底色）。
    pub bg: Rgba,
    /// 主文字（灰阶从这里派生：乘以亮度系数得到从亮到暗的各级文字）。
    pub text: Rgba,
    /// 强调色（激活/选中高亮/插入线等）。
    pub accent: Rgba,
    /// 选中底色（列表行选中、根音行）。
    pub selection: Rgba,
    /// 危险色（已固定为 `FIXED_DANGER`，仅兼容旧配置）。
    #[serde(default = "default_danger")]
    pub danger: Rgba,
    /// 边框/分隔线。
    pub border: Rgba,
    /// 警告/标记金（已固定为 `FIXED_WARNING`，仅兼容旧配置）。
    #[serde(default = "default_warning")]
    pub warning: Rgba,
}

impl BaseColors {
    /// 当前背景是否为暗基底：与全系统同一判据（白字/黑字谁对比度高，`base.is_dark()` 为真表示亮墨色胜出）。
    pub fn is_dark(&self) -> bool {
        crate::color::light_ink_wins(crate::color::relative_luminance(self.bg))
    }

    /// 互换背景与文字以得到对向明暗方案（每家族双 accent：强调色随目标明暗微调）。
    ///
    /// - bg ↔ text 互换，selection/border 保留（派生侧已忽略，旧配置兼容）
    /// - accent 保持色相但按目标明暗各调一档：浅底时向黑混 18%（压暗保证对比），
    ///   深底时向白混 14%（提亮），与 `derive_theme` 的 light/dark 两套 token 同向
    pub fn inverted(&self) -> Self {
        let new_bg = self.text;
        let new_text = self.bg;
        let new_is_dark = crate::color::light_ink_wins(crate::color::relative_luminance(new_bg));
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

    pub fn preset_by_name(name: &str) -> Option<Self> {
        Self::PRESETS
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, b)| *b)
    }
}

impl Default for BaseColors {
    fn default() -> Self {
        Self::DARK
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inverted_swaps_bg_text_and_flips_dark() {
        for (_, base) in BaseColors::PRESETS {
            let inv = base.inverted();
            assert_eq!(inv.bg, base.text, "bg should swap");
            assert_eq!(inv.text, base.bg, "text should swap");
            assert_ne!(
                inv.is_dark(),
                base.is_dark(),
                "dark should flip for {base:?}"
            );
            // 强调色保持色相但明暗各调一档：新旧 accent 不等但同系
            assert_ne!(inv.accent, base.accent);
            // 二次互换回到原背景/文字（强调色因 14%/18% 非对称会有漂移，允许）
            let inv2 = inv.inverted();
            assert_eq!(inv2.bg, base.bg);
            assert_eq!(inv2.text, base.text);
        }
    }

    #[test]
    fn inverted_accent_contrast_direction() {
        // 暗底→浅底：强调色应压暗；浅底→暗底：强调色应提亮
        let dark = BaseColors::DARK;
        let inv_light = dark.inverted();
        assert!(!inv_light.is_dark());
        assert!(inv_light.accent.luminance() < dark.accent.luminance());
        let light = BaseColors::LIGHT;
        let inv_dark = light.inverted();
        assert!(inv_dark.is_dark());
        assert!(inv_dark.accent.luminance() > light.accent.luminance());
    }

    #[test]
    fn hex_roundtrip_and_shorthand() {
        let blue = Rgba::new(0, 120, 212, 255);
        assert_eq!(blue.to_hex_rgb(), "#0078D4");
        assert_eq!(Rgba::from_hex("#0078d4"), Some(blue));
        assert_eq!(Rgba::from_hex("0078D4"), Some(blue));
        assert_eq!(Rgba::from_hex("#08C"), Some(Rgba::new(0, 136, 204, 255)));
        assert_eq!(Rgba::from_hex("#12"), None);
        assert_eq!(Rgba::from_hex("#GGGGGG"), None);
    }
}
