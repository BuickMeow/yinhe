//! 主题配置：连续明度/染色/对比度/强调色/画布明度（OKLCH），以及 7 个环境色预设。
//!
//! `ThemeConfig` 是主题的唯一输入；解析成完整色板由 [`crate::resolve`] 完成。
//! 旧的 `BaseColors` 通过 [`ThemeConfig::from_base`] 迁移。

use serde::{Deserialize, Serialize};

use crate::base::BaseColors;
use crate::color::Oklch;

/// 页面底色 OKLCH L 下限（极暗近黑）。
pub const LIGHTNESS_MIN: f32 = 0.10;
/// 页面底色 OKLCH L 上限：亮色预设与页面接近白色，表面靠偏移继续向白端展开。
pub const LIGHTNESS_MAX: f32 = 0.95;
/// 画布底色 OKLCH L 范围（无岛阶梯约束，可更亮）。
pub const CANVAS_LIGHTNESS_MIN: f32 = 0.10;
pub const CANVAS_LIGHTNESS_MAX: f32 = 0.96;
/// 环境染色强度上限（OKLCH C）。
pub const TINT_CHROMA_MAX: f32 = 0.08;
/// 强调色彩度上限（OKLCH C）。
pub const ACCENT_CHROMA_MAX: f32 = 0.24;
/// 对比度倍率范围。
pub const CONTRAST_MIN: f32 = 0.75;
pub const CONTRAST_MAX: f32 = 1.35;

/// 主题配置（可持久化）。所有字段连续可调，无明/暗档位开关：
/// 明暗极性由解析时的黑/白对比度自动决定。
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ThemeConfig {
    /// 页面底色 OKLCH L（0.10..=0.93）。
    pub lightness: f32,
    /// 环境色相（度，0..360）。
    pub tint_hue: f32,
    /// 环境染色强度（OKLCH C，0..=0.08；0 = 纯中性灰）。
    pub tint_chroma: f32,
    /// 界面对比度倍率（0.75..=1.35，1.0 默认）。
    pub contrast: f32,
    /// 强调色色相（度，0..360）。
    pub accent_hue: f32,
    /// 强调色彩度（OKLCH C，0..=0.24）。
    pub accent_chroma: f32,
    /// 编辑画布底色 OKLCH L（独立于界面，0.10..=0.96）。
    pub canvas_lightness: f32,
}

impl ThemeConfig {
    /// 默认：石墨暗色（页面底色约 #191919）。
    pub const GRAPHITE: Self = Self {
        lightness: 0.2134,
        tint_hue: 260.0,
        tint_chroma: 0.0,
        contrast: 1.0,
        accent_hue: 252.0,
        accent_chroma: 0.13,
        canvas_lightness: 0.2134,
    };

    pub const MOONLIGHT: Self = Self {
        lightness: 0.16,
        tint_hue: 245.0,
        tint_chroma: 0.015,
        contrast: 1.0,
        accent_hue: 240.0,
        accent_chroma: 0.10,
        canvas_lightness: 0.16,
    };

    pub const PAPER: Self = Self {
        lightness: 0.925,
        tint_hue: 85.0,
        tint_chroma: 0.016,
        contrast: 1.0,
        accent_hue: 250.0,
        accent_chroma: 0.12,
        canvas_lightness: 0.925,
    };

    pub const FOREST: Self = Self {
        lightness: 0.22,
        tint_hue: 150.0,
        tint_chroma: 0.022,
        contrast: 1.0,
        accent_hue: 155.0,
        accent_chroma: 0.11,
        canvas_lightness: 0.22,
    };

    pub const SAKURA: Self = Self {
        lightness: 0.92,
        tint_hue: 350.0,
        tint_chroma: 0.018,
        contrast: 1.0,
        accent_hue: 345.0,
        accent_chroma: 0.11,
        canvas_lightness: 0.92,
    };

    pub const LAVENDER: Self = Self {
        lightness: 0.915,
        tint_hue: 300.0,
        tint_chroma: 0.022,
        contrast: 1.0,
        accent_hue: 285.0,
        accent_chroma: 0.12,
        canvas_lightness: 0.915,
    };

    pub const COFFEE: Self = Self {
        lightness: 0.24,
        tint_hue: 65.0,
        tint_chroma: 0.020,
        contrast: 1.0,
        accent_hue: 70.0,
        accent_chroma: 0.10,
        canvas_lightness: 0.24,
    };

    /// 7 个内置环境色预设（顺序即 UI 顺序）。
    pub const PRESETS: &'static [(&'static str, ThemeConfig)] = &[
        ("graphite", Self::GRAPHITE),
        ("moonlight", Self::MOONLIGHT),
        ("paper", Self::PAPER),
        ("forest", Self::FOREST),
        ("sakura", Self::SAKURA),
        ("lavender", Self::LAVENDER),
        ("coffee", Self::COFFEE),
    ];

    /// 按名称查预设（`ink-wash` 是旧默认名，兼容映射到 graphite）。
    pub fn preset_by_name(name: &str) -> Option<Self> {
        let name = if name == "ink-wash" { "graphite" } else { name };
        Self::PRESETS
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, c)| *c)
    }

    /// 数值收拢到合法范围（色相归一化，明度/彩度/对比度裁剪）。
    pub fn sanitize(mut self) -> Self {
        self.lightness = self.lightness.clamp(LIGHTNESS_MIN, LIGHTNESS_MAX);
        self.tint_hue = normalize_hue(self.tint_hue);
        self.tint_chroma = self.tint_chroma.clamp(0.0, TINT_CHROMA_MAX);
        self.contrast = self.contrast.clamp(CONTRAST_MIN, CONTRAST_MAX);
        self.accent_hue = normalize_hue(self.accent_hue);
        self.accent_chroma = self.accent_chroma.clamp(0.0, ACCENT_CHROMA_MAX);
        self.canvas_lightness = self
            .canvas_lightness
            .clamp(CANVAS_LIGHTNESS_MIN, CANVAS_LIGHTNESS_MAX);
        self
    }

    /// 从旧 `BaseColors` 迁移：底色取 OKLCH 的 L/色相/染色，强调色取色相/彩度；
    /// 画布默认跟随界面底色。旧 `text`/`selection`/`border`/`danger`/`warning` 不参与派生。
    pub fn from_base(base: BaseColors) -> Self {
        let bg = Oklch::from_rgba(base.bg);
        let accent = Oklch::from_rgba(base.accent);
        let neutral = bg.c < 0.001;
        let cfg = Self {
            lightness: bg.l,
            tint_hue: if neutral { 260.0 } else { bg.h },
            tint_chroma: if neutral { 0.0 } else { bg.c },
            contrast: 1.0,
            accent_hue: accent.h,
            accent_chroma: accent.c,
            canvas_lightness: bg.l,
        };
        cfg.sanitize()
    }
}

impl Default for ThemeConfig {
    fn default() -> Self {
        Self::GRAPHITE
    }
}

fn normalize_hue(h: f32) -> f32 {
    if h.is_finite() {
        h.rem_euclid(360.0)
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::base::Rgba;

    #[test]
    fn presets_are_valid_and_named() {
        assert_eq!(ThemeConfig::PRESETS.len(), 7);
        for (name, cfg) in ThemeConfig::PRESETS {
            assert_eq!(cfg.sanitize(), *cfg, "{name} 预设应在合法范围内");
            assert_eq!(ThemeConfig::preset_by_name(name), Some(*cfg));
        }
        assert_eq!(
            ThemeConfig::preset_by_name("ink-wash"),
            Some(ThemeConfig::GRAPHITE)
        );
        assert_eq!(ThemeConfig::preset_by_name("nope"), None);
    }

    #[test]
    fn sanitize_clamps_and_normalizes() {
        let cfg = ThemeConfig {
            lightness: 2.0,
            tint_hue: -30.0,
            tint_chroma: -1.0,
            contrast: 9.0,
            accent_hue: 400.0,
            accent_chroma: 5.0,
            canvas_lightness: -3.0,
        }
        .sanitize();
        assert_eq!(cfg.lightness, LIGHTNESS_MAX);
        assert_eq!(cfg.tint_hue, 330.0);
        assert_eq!(cfg.tint_chroma, 0.0);
        assert_eq!(cfg.contrast, CONTRAST_MAX);
        assert_eq!(cfg.accent_hue, 40.0);
        assert_eq!(cfg.accent_chroma, ACCENT_CHROMA_MAX);
        assert_eq!(cfg.canvas_lightness, CANVAS_LIGHTNESS_MIN);
    }

    #[test]
    fn from_base_preserves_bg_lightness_and_accent_family() {
        for base in [BaseColors::DARK, BaseColors::LIGHT, BaseColors::LIGHT_COOL] {
            let cfg = ThemeConfig::from_base(base);
            let bg = Oklch::from_rgba(base.bg);
            let accent = Oklch::from_rgba(base.accent);
            assert!((cfg.lightness - bg.l.clamp(LIGHTNESS_MIN, LIGHTNESS_MAX)).abs() < 1e-6);
            assert!((cfg.tint_chroma - bg.c.clamp(0.0, TINT_CHROMA_MAX)).abs() < 1e-6);
            assert!((cfg.accent_chroma - accent.c.clamp(0.0, ACCENT_CHROMA_MAX)).abs() < 1e-6);
            if accent.c > 0.01 {
                assert!((cfg.accent_hue - accent.h).abs() < 1e-3);
            }
            assert_eq!(
                cfg.canvas_lightness,
                bg.l.clamp(CANVAS_LIGHTNESS_MIN, CANVAS_LIGHTNESS_MAX)
            );
        }
    }

    #[test]
    fn serde_default_fills_missing_fields() {
        let cfg: ThemeConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(cfg, ThemeConfig::GRAPHITE);
        let partial: ThemeConfig = serde_json::from_str(r#"{"lightness":0.5}"#).unwrap();
        assert_eq!(partial.lightness, 0.5);
        assert_eq!(partial.accent_hue, ThemeConfig::GRAPHITE.accent_hue);
    }

    #[test]
    fn neutral_base_gets_default_hue_without_tint() {
        // 纯灰底：chroma 0，hue 取默认 260 但染色强度为 0
        let base = BaseColors {
            bg: Rgba::new(128, 128, 128, 255),
            text: Rgba::new(220, 220, 220, 255),
            accent: Rgba::new(100, 180, 255, 255),
            selection: Rgba::new(60, 60, 60, 255),
            danger: crate::base::FIXED_DANGER,
            border: Rgba::new(90, 90, 90, 255),
            warning: crate::base::FIXED_WARNING,
        };
        let cfg = ThemeConfig::from_base(base);
        assert_eq!(cfg.tint_hue, 260.0);
        assert_eq!(cfg.tint_chroma, 0.0);
    }
}
