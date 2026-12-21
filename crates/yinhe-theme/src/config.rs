//! 主题配置：主题身份共享的连续色相/染色/对比度/强调色（OKLCH），
//! 以及亮/暗两套独立记忆的界面与画布明度。
//!
//! `ThemeConfig` 是主题的唯一输入；解析成完整色板由 [`crate::resolve`] 完成，
//! 明暗模式由独立的 [`ThemeMode`] 选择。旧的单明度 `BaseColors` 通过
//! [`ThemeConfig::from_base`] 迁移，旧 JSON 中的 `lightness`/`canvas_lightness`
//! 也由自定义反序列化迁移到对应极性槽位。

use serde::{Deserialize, Deserializer, Serialize};

use crate::base::{BaseColors, Rgba};
use crate::color::{Oklch, light_ink_wins, relative_luminance};

/// 页面底色 OKLCH L 下限（极暗近黑）。
pub const LIGHTNESS_MIN: f32 = 0.10;
/// 页面底色 OKLCH L 上限：亮色预设与页面接近白色，表面靠偏移继续向白端展开。
pub const LIGHTNESS_MAX: f32 = 0.95;
/// 暗色模式页面明度范围（保持暗基底与白字可读）。
pub const DARK_LIGHTNESS_MIN: f32 = LIGHTNESS_MIN;
pub const DARK_LIGHTNESS_MAX: f32 = 0.36;
/// 亮色模式页面明度范围（保持亮基底与深字可读）。
pub const LIGHT_LIGHTNESS_MIN: f32 = 0.68;
pub const LIGHT_LIGHTNESS_MAX: f32 = LIGHTNESS_MAX;
/// 画布底色 OKLCH L 范围（无岛阶梯约束）。
pub const CANVAS_LIGHTNESS_MIN: f32 = 0.10;
pub const CANVAS_LIGHTNESS_MAX: f32 = 0.96;
/// 环境染色强度上限（OKLCH C）。
pub const TINT_CHROMA_MAX: f32 = 0.08;
/// 强调色彩度上限（OKLCH C）。
pub const ACCENT_CHROMA_MAX: f32 = 0.24;
/// 对比度倍率范围。
pub const CONTRAST_MIN: f32 = 0.75;
pub const CONTRAST_MAX: f32 = 1.35;

/// 明暗显示模式：独立于主题身份保存在用户显示设置中。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    Light,
    #[default]
    Dark,
}

impl ThemeMode {
    pub const fn is_dark(self) -> bool {
        matches!(self, Self::Dark)
    }

    /// 当前模式允许的页面明度范围（由浅/深基底可读性决定，不含中灰死区）。
    pub const fn lightness_bounds(self) -> (f32, f32) {
        match self {
            Self::Dark => (DARK_LIGHTNESS_MIN, DARK_LIGHTNESS_MAX),
            Self::Light => (LIGHT_LIGHTNESS_MIN, LIGHT_LIGHTNESS_MAX),
        }
    }

    /// 旧配置没有明暗字段：用旧明度的中性探针恢复极性（白字胜出 = 暗色）。
    pub fn from_legacy_lightness(lightness: f32) -> Self {
        let probe = Oklch::new(lightness, 0.0, 0.0).to_rgba();
        Self::from_legacy_bg(probe)
    }

    /// 从旧底色颜色判断极性。
    pub fn from_legacy_bg(bg: Rgba) -> Self {
        if light_ink_wins(relative_luminance(bg)) {
            Self::Dark
        } else {
            Self::Light
        }
    }
}

/// 单一明暗模式下的明度参数。
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ThemeLightness {
    /// 页面底色 OKLCH L。
    pub lightness: f32,
    /// 画布明度；`None` 明确表示跟随当前界面明度。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canvas_lightness: Option<f32>,
}

impl ThemeLightness {
    /// 画布跟随界面的明度配置。
    pub const fn follow(lightness: f32) -> Self {
        Self {
            lightness,
            canvas_lightness: None,
        }
    }
}

/// 主题配置（可持久化）。色相/染色/对比度/强调色由亮暗模式共享；
/// 界面明度与画布明度按模式分别记忆。
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct ThemeConfig {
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
    /// 亮色模式参数。
    pub light: ThemeLightness,
    /// 暗色模式参数。
    pub dark: ThemeLightness,
}

impl ThemeConfig {
    /// 默认：石墨暗色（页面底色约 #191919）。
    pub const GRAPHITE: Self = Self {
        tint_hue: 260.0,
        tint_chroma: 0.0,
        contrast: 1.0,
        accent_hue: 252.0,
        accent_chroma: 0.13,
        light: ThemeLightness::follow(0.937),
        dark: ThemeLightness::follow(0.2134),
    };

    pub const MOONLIGHT: Self = Self {
        tint_hue: 245.0,
        tint_chroma: 0.015,
        contrast: 1.0,
        accent_hue: 240.0,
        accent_chroma: 0.10,
        light: ThemeLightness::follow(0.93),
        dark: ThemeLightness::follow(0.16),
    };

    pub const PAPER: Self = Self {
        tint_hue: 85.0,
        tint_chroma: 0.016,
        contrast: 1.0,
        accent_hue: 250.0,
        accent_chroma: 0.12,
        light: ThemeLightness::follow(0.925),
        dark: ThemeLightness::follow(0.22),
    };

    pub const FOREST: Self = Self {
        tint_hue: 150.0,
        tint_chroma: 0.022,
        contrast: 1.0,
        accent_hue: 155.0,
        accent_chroma: 0.11,
        light: ThemeLightness::follow(0.92),
        dark: ThemeLightness::follow(0.22),
    };

    pub const SAKURA: Self = Self {
        tint_hue: 350.0,
        tint_chroma: 0.018,
        contrast: 1.0,
        accent_hue: 345.0,
        accent_chroma: 0.11,
        light: ThemeLightness::follow(0.92),
        dark: ThemeLightness::follow(0.23),
    };

    pub const LAVENDER: Self = Self {
        tint_hue: 300.0,
        tint_chroma: 0.022,
        contrast: 1.0,
        accent_hue: 285.0,
        accent_chroma: 0.12,
        light: ThemeLightness::follow(0.915),
        dark: ThemeLightness::follow(0.235),
    };

    pub const COFFEE: Self = Self {
        tint_hue: 65.0,
        tint_chroma: 0.020,
        contrast: 1.0,
        accent_hue: 70.0,
        accent_chroma: 0.10,
        light: ThemeLightness::follow(0.925),
        dark: ThemeLightness::follow(0.24),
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

    /// 读取指定模式的明度参数。
    pub fn slot(&self, mode: ThemeMode) -> &ThemeLightness {
        match mode {
            ThemeMode::Light => &self.light,
            ThemeMode::Dark => &self.dark,
        }
    }

    /// 修改指定模式的明度参数。
    pub fn slot_mut(&mut self, mode: ThemeMode) -> &mut ThemeLightness {
        match mode {
            ThemeMode::Light => &mut self.light,
            ThemeMode::Dark => &mut self.dark,
        }
    }

    /// 数值收拢到合法范围（色相归一化，明度/彩度/对比度裁剪）。
    pub fn sanitize(mut self) -> Self {
        self.tint_hue = normalize_hue(self.tint_hue);
        self.tint_chroma = self.tint_chroma.clamp(0.0, TINT_CHROMA_MAX);
        self.contrast = self.contrast.clamp(CONTRAST_MIN, CONTRAST_MAX);
        self.accent_hue = normalize_hue(self.accent_hue);
        self.accent_chroma = self.accent_chroma.clamp(0.0, ACCENT_CHROMA_MAX);
        self.light = sanitize_slot(self.light, ThemeMode::Light);
        self.dark = sanitize_slot(self.dark, ThemeMode::Dark);
        self
    }

    /// 从旧 `BaseColors` 迁移：底色取 OKLCH 的 L/色相/染色，强调色取色相/彩度；
    /// 旧底色的极性决定填入亮/暗哪个槽位，另一模式保留石墨默认；画布跟随界面。
    /// 旧 `text`/`selection`/`border`/`danger`/`warning` 不参与派生。
    pub fn from_base(base: BaseColors) -> Self {
        let bg = Oklch::from_rgba(base.bg);
        let accent = Oklch::from_rgba(base.accent);
        let neutral = bg.c < 0.001;
        let mode = ThemeMode::from_legacy_bg(base.bg);
        let mut cfg = Self {
            tint_hue: if neutral { 260.0 } else { bg.h },
            tint_chroma: if neutral { 0.0 } else { bg.c },
            accent_hue: accent.h,
            accent_chroma: accent.c,
            ..Self::GRAPHITE
        };
        let slot = cfg.slot_mut(mode);
        slot.lightness = bg.l;
        slot.canvas_lightness = None;
        cfg.sanitize()
    }
}

fn sanitize_slot(slot: ThemeLightness, mode: ThemeMode) -> ThemeLightness {
    let (min, max) = mode.lightness_bounds();
    ThemeLightness {
        lightness: if slot.lightness.is_finite() {
            slot.lightness.clamp(min, max)
        } else if mode.is_dark() {
            ThemeConfig::GRAPHITE.dark.lightness
        } else {
            ThemeConfig::GRAPHITE.light.lightness
        },
        canvas_lightness: slot
            .canvas_lightness
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(CANVAS_LIGHTNESS_MIN, CANVAS_LIGHTNESS_MAX)),
    }
}

impl Default for ThemeConfig {
    fn default() -> Self {
        Self::GRAPHITE
    }
}

impl<'de> Deserialize<'de> for ThemeConfig {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct RawThemeConfig {
            tint_hue: Option<f32>,
            tint_chroma: Option<f32>,
            contrast: Option<f32>,
            accent_hue: Option<f32>,
            accent_chroma: Option<f32>,
            light: Option<ThemeLightness>,
            dark: Option<ThemeLightness>,
            // 旧配置单明度字段（迁移到对应极性槽位）
            lightness: Option<f32>,
            canvas_lightness: Option<f32>,
        }

        let raw = RawThemeConfig::deserialize(deserializer)?;
        let mut cfg = Self::GRAPHITE;
        if let Some(v) = raw.tint_hue {
            cfg.tint_hue = v;
        }
        if let Some(v) = raw.tint_chroma {
            cfg.tint_chroma = v;
        }
        if let Some(v) = raw.contrast {
            cfg.contrast = v;
        }
        if let Some(v) = raw.accent_hue {
            cfg.accent_hue = v;
        }
        if let Some(v) = raw.accent_chroma {
            cfg.accent_chroma = v;
        }
        if let Some(light) = raw.light {
            cfg.light = light;
        }
        if let Some(dark) = raw.dark {
            cfg.dark = dark;
        }
        if let Some(lightness) = raw.lightness {
            let mode = ThemeMode::from_legacy_lightness(lightness);
            let slot_missing = match mode {
                ThemeMode::Light => raw.light.is_none(),
                ThemeMode::Dark => raw.dark.is_none(),
            };
            if slot_missing {
                let canvas = raw
                    .canvas_lightness
                    .filter(|&canvas| (canvas - lightness).abs() >= 0.002);
                let slot = cfg.slot_mut(mode);
                slot.lightness = lightness;
                slot.canvas_lightness = canvas;
            }
        }
        Ok(cfg)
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
            assert!(cfg.light.lightness > 0.68 && cfg.light.lightness <= LIGHTNESS_MAX);
            assert!(
                cfg.dark.lightness >= LIGHTNESS_MIN && cfg.dark.lightness <= DARK_LIGHTNESS_MAX
            );
            assert_eq!(cfg.light.canvas_lightness, None);
            assert_eq!(cfg.dark.canvas_lightness, None);
        }
        assert_eq!(
            ThemeConfig::preset_by_name("ink-wash"),
            Some(ThemeConfig::GRAPHITE)
        );
        assert_eq!(ThemeConfig::preset_by_name("nope"), None);
    }

    #[test]
    fn sanitize_clamps_and_normalizes_both_modes() {
        let cfg = ThemeConfig {
            tint_hue: -30.0,
            tint_chroma: -1.0,
            contrast: 9.0,
            accent_hue: 400.0,
            accent_chroma: 5.0,
            light: ThemeLightness {
                lightness: 0.1,
                canvas_lightness: Some(2.0),
            },
            dark: ThemeLightness {
                lightness: 0.9,
                canvas_lightness: Some(-1.0),
            },
        }
        .sanitize();
        assert_eq!(cfg.tint_hue, 330.0);
        assert_eq!(cfg.tint_chroma, 0.0);
        assert_eq!(cfg.contrast, CONTRAST_MAX);
        assert_eq!(cfg.accent_hue, 40.0);
        assert_eq!(cfg.accent_chroma, ACCENT_CHROMA_MAX);
        assert_eq!(cfg.light.lightness, LIGHT_LIGHTNESS_MIN);
        assert_eq!(cfg.light.canvas_lightness, Some(CANVAS_LIGHTNESS_MAX));
        assert_eq!(cfg.dark.lightness, DARK_LIGHTNESS_MAX);
        assert_eq!(cfg.dark.canvas_lightness, Some(CANVAS_LIGHTNESS_MIN));
    }

    #[test]
    fn from_base_preserves_bg_lightness_and_accent_family() {
        for base in [BaseColors::DARK, BaseColors::LIGHT, BaseColors::LIGHT_COOL] {
            let cfg = ThemeConfig::from_base(base);
            let bg = Oklch::from_rgba(base.bg);
            let accent = Oklch::from_rgba(base.accent);
            let mode = ThemeMode::from_legacy_bg(base.bg);
            let slot = cfg.slot(mode);
            assert!((slot.lightness - bg.l.clamp(0.10, 0.95)).abs() < 1e-6);
            assert_eq!(slot.canvas_lightness, None, "画布迁移为跟随界面");
            assert!((cfg.tint_chroma - bg.c.clamp(0.0, TINT_CHROMA_MAX)).abs() < 1e-6);
            assert!((cfg.accent_chroma - accent.c.clamp(0.0, ACCENT_CHROMA_MAX)).abs() < 1e-6);
            if accent.c > 0.01 {
                assert!((cfg.accent_hue - accent.h).abs() < 1e-3);
            }
            // 另一模式保留石墨默认明度
            let other = match mode {
                ThemeMode::Dark => cfg.light.lightness,
                ThemeMode::Light => cfg.dark.lightness,
            };
            let expected = match mode {
                ThemeMode::Dark => ThemeConfig::GRAPHITE.light.lightness,
                ThemeMode::Light => ThemeConfig::GRAPHITE.dark.lightness,
            };
            assert_eq!(other, expected);
        }
    }

    #[test]
    fn serde_default_and_partial_new_fields() {
        let cfg: ThemeConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(cfg, ThemeConfig::GRAPHITE);
        let partial: ThemeConfig = serde_json::from_str(r#"{"tint_hue":100.0}"#).unwrap();
        assert_eq!(partial.tint_hue, 100.0);
        assert_eq!(partial.dark, ThemeConfig::GRAPHITE.dark);
        assert_eq!(partial.light, ThemeConfig::GRAPHITE.light);
    }

    #[test]
    fn new_config_roundtrips_with_both_modes_and_canvas() {
        let cfg = ThemeConfig {
            contrast: 1.2,
            light: ThemeLightness {
                lightness: 0.9,
                canvas_lightness: None,
            },
            dark: ThemeLightness {
                lightness: 0.25,
                canvas_lightness: Some(0.8),
            },
            ..ThemeConfig::FOREST
        };
        let json = serde_json::to_string(&cfg).unwrap();
        let back: ThemeConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(back, cfg);
        assert_eq!(back.slot(ThemeMode::Light).canvas_lightness, None);
        assert_eq!(back.slot(ThemeMode::Dark).canvas_lightness, Some(0.8));
    }

    #[test]
    fn legacy_light_config_migrates_to_light_slot() {
        let old = r#"{
            "lightness": 0.925,
            "tint_hue": 85.0,
            "tint_chroma": 0.016,
            "contrast": 1.0,
            "accent_hue": 250.0,
            "accent_chroma": 0.12,
            "canvas_lightness": 0.925
        }"#;
        let cfg: ThemeConfig = serde_json::from_str(old).unwrap();
        assert_eq!(ThemeMode::from_legacy_lightness(0.925), ThemeMode::Light);
        assert_eq!(cfg.light.lightness, 0.925);
        assert_eq!(cfg.light.canvas_lightness, None, "旧跟随值迁移为显式 None");
        assert_eq!(cfg.dark, ThemeConfig::GRAPHITE.dark);
        assert_eq!(cfg.tint_hue, 85.0);
    }

    #[test]
    fn legacy_dark_config_keeps_explicit_canvas() {
        let old = r#"{
            "lightness": 0.2,
            "tint_hue": 260.0,
            "tint_chroma": 0.0,
            "contrast": 1.0,
            "accent_hue": 252.0,
            "accent_chroma": 0.13,
            "canvas_lightness": 0.8
        }"#;
        let cfg: ThemeConfig = serde_json::from_str(old).unwrap();
        assert_eq!(ThemeMode::from_legacy_lightness(0.2), ThemeMode::Dark);
        assert_eq!(cfg.dark.lightness, 0.2);
        assert_eq!(cfg.dark.canvas_lightness, Some(0.8));
        assert_eq!(cfg.light, ThemeConfig::GRAPHITE.light);
    }

    #[test]
    fn neutral_base_gets_default_hue_without_tint() {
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
