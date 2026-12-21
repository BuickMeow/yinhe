//! 主题配置：主题身份共享的连续色相/染色/对比度、固定强调原色与网格强度，
//! 以及亮/暗两套独立记忆的界面亮度与画布颜色。
//!
//! `ThemeConfig` 是主题的唯一输入；解析成完整色板由 [`crate::resolve`] 完成，
//! 明暗模式由独立的 [`ThemeMode`] 选择。强调色以完整 sRGB 原色保存，界面亮度、
//! 对比度、明暗切换与画布调整都不会改写它。旧 JSON 中的 `accent_hue` /
//! `accent_chroma`、`canvas_lightness` 与单明度 `lightness` 由自定义反序列化迁移。

use serde::{Deserialize, Deserializer, Serialize};

use crate::base::{BaseColors, DEFAULT_ACCENT, Rgba};
use crate::color::{Oklch, light_ink_wins, relative_luminance};

/// 页面底色 OKLCH L 下限（极暗近黑）。
pub const LIGHTNESS_MIN: f32 = 0.10;
/// 页面底色 OKLCH L 上限。
pub const LIGHTNESS_MAX: f32 = 0.95;
/// 暗色模式页面明度范围（保持暗基底与白字可读）。
pub const DARK_LIGHTNESS_MIN: f32 = LIGHTNESS_MIN;
pub const DARK_LIGHTNESS_MAX: f32 = 0.36;
/// 亮色模式页面明度范围（保持亮基底与深字可读）。
pub const LIGHT_LIGHTNESS_MIN: f32 = 0.68;
pub const LIGHT_LIGHTNESS_MAX: f32 = LIGHTNESS_MAX;
/// 旧画布明度范围（仅用于旧配置迁移）。
pub const CANVAS_LIGHTNESS_MIN: f32 = 0.10;
pub const CANVAS_LIGHTNESS_MAX: f32 = 0.96;
/// 环境染色强度上限（OKLCH C）。
pub const TINT_CHROMA_MAX: f32 = 0.08;
/// 旧强调色彩度上限（仅用于旧配置迁移）。
pub const ACCENT_CHROMA_MAX: f32 = 0.24;
/// 对比度倍率范围。
pub const CONTRAST_MIN: f32 = 0.75;
pub const CONTRAST_MAX: f32 = 1.35;
/// 网格强度范围：1 = 设计基准；0 = 完全隐藏；连续缩放网格线对比度。
pub const GRID_STRENGTH_MIN: f32 = 0.0;
pub const GRID_STRENGTH_MAX: f32 = 1.0;
pub const GRID_STRENGTH_DEFAULT: f32 = 1.0;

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

/// 单一明暗模式下的表面参数。
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ThemeLightness {
    /// 面板底色 OKLCH L（界面亮度）。
    pub lightness: f32,
    /// 自定义画布底色；`None` 表示跟随主题/界面自动派生。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canvas_color: Option<Rgba>,
}

impl ThemeLightness {
    /// 画布自动跟随的明度配置。
    pub const fn follow(lightness: f32) -> Self {
        Self {
            lightness,
            canvas_color: None,
        }
    }
}

/// 主题配置（可持久化）。强调色保存完整 sRGB 原色，两套明暗模式共用；
/// 界面亮度与画布颜色按模式分别记忆。
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct ThemeConfig {
    /// 环境色相（度，0..360）。
    pub tint_hue: f32,
    /// 环境染色强度（OKLCH C，0..=0.08；0 = 纯中性灰）。
    pub tint_chroma: f32,
    /// 界面对比度倍率（0.75..=1.35，1.0 默认）。
    pub contrast: f32,
    /// 强调原色（固定 sRGB 色号，不随背景/明暗/亮度/对比度变化）。
    pub accent: Rgba,
    /// 网格强度（0..=1，默认 1.0）；只影响画布网格，不影响界面分隔线。
    pub grid_strength: f32,
    /// 亮色模式参数。
    pub light: ThemeLightness,
    /// 暗色模式参数。
    pub dark: ThemeLightness,
}

impl ThemeConfig {
    /// 默认：专业石墨暗色（窗口底层 #1C1C1C，岛主体 #282828，强调 #0078D4）。
    pub const GRAPHITE: Self = Self {
        tint_hue: 260.0,
        tint_chroma: 0.0,
        contrast: 1.0,
        accent: DEFAULT_ACCENT,
        grid_strength: GRID_STRENGTH_DEFAULT,
        light: ThemeLightness::follow(0.8172),
        dark: ThemeLightness::follow(0.2768),
    };

    pub const MOONLIGHT: Self = Self {
        tint_hue: 245.0,
        tint_chroma: 0.015,
        contrast: 1.0,
        accent: Rgba::new(63, 140, 255, 255),
        grid_strength: GRID_STRENGTH_DEFAULT,
        light: ThemeLightness::follow(0.790),
        dark: ThemeLightness::follow(0.235),
    };

    pub const PAPER: Self = Self {
        tint_hue: 85.0,
        tint_chroma: 0.018,
        contrast: 1.0,
        accent: Rgba::new(27, 110, 156, 255),
        grid_strength: GRID_STRENGTH_DEFAULT,
        light: ThemeLightness::follow(0.815),
        dark: ThemeLightness::follow(0.270),
    };

    pub const FOREST: Self = Self {
        tint_hue: 150.0,
        tint_chroma: 0.025,
        contrast: 1.0,
        accent: Rgba::new(46, 157, 110, 255),
        grid_strength: GRID_STRENGTH_DEFAULT,
        light: ThemeLightness::follow(0.800),
        dark: ThemeLightness::follow(0.255),
    };

    pub const SAKURA: Self = Self {
        tint_hue: 350.0,
        tint_chroma: 0.020,
        contrast: 1.0,
        accent: Rgba::new(214, 90, 134, 255),
        grid_strength: GRID_STRENGTH_DEFAULT,
        light: ThemeLightness::follow(0.810),
        dark: ThemeLightness::follow(0.270),
    };

    pub const LAVENDER: Self = Self {
        tint_hue: 300.0,
        tint_chroma: 0.025,
        contrast: 1.0,
        accent: Rgba::new(122, 107, 224, 255),
        grid_strength: GRID_STRENGTH_DEFAULT,
        light: ThemeLightness::follow(0.800),
        dark: ThemeLightness::follow(0.275),
    };

    pub const COFFEE: Self = Self {
        tint_hue: 65.0,
        tint_chroma: 0.022,
        contrast: 1.0,
        accent: Rgba::new(176, 122, 62, 255),
        grid_strength: GRID_STRENGTH_DEFAULT,
        light: ThemeLightness::follow(0.815),
        dark: ThemeLightness::follow(0.280),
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

    /// 读取指定模式的参数。
    pub fn slot(&self, mode: ThemeMode) -> &ThemeLightness {
        match mode {
            ThemeMode::Light => &self.light,
            ThemeMode::Dark => &self.dark,
        }
    }

    /// 修改指定模式的参数。
    pub fn slot_mut(&mut self, mode: ThemeMode) -> &mut ThemeLightness {
        match mode {
            ThemeMode::Light => &mut self.light,
            ThemeMode::Dark => &mut self.dark,
        }
    }

    /// 数值收拢到合法范围（色相归一化，明度/彩度/对比度裁剪，强调色强制不透明）。
    pub fn sanitize(mut self) -> Self {
        self.tint_hue = normalize_hue(self.tint_hue);
        self.tint_chroma = self.tint_chroma.clamp(0.0, TINT_CHROMA_MAX);
        self.contrast = self.contrast.clamp(CONTRAST_MIN, CONTRAST_MAX);
        self.accent = self.accent.opaque();
        self.grid_strength = if self.grid_strength.is_finite() {
            self.grid_strength
                .clamp(GRID_STRENGTH_MIN, GRID_STRENGTH_MAX)
        } else {
            GRID_STRENGTH_DEFAULT
        };
        self.light = sanitize_slot(self.light, ThemeMode::Light);
        self.dark = sanitize_slot(self.dark, ThemeMode::Dark);
        self
    }

    /// 从旧 `BaseColors` 迁移：底色取 OKLCH 的 L/色相/染色，强调色取完整原色；
    /// 旧底色的极性决定填入亮/暗哪个槽位，另一模式保留石墨默认；画布自动跟随。
    pub fn from_base(base: BaseColors) -> Self {
        let bg = Oklch::from_rgba(base.bg);
        let neutral = bg.c < 0.001;
        let mode = ThemeMode::from_legacy_bg(base.bg);
        let mut cfg = Self {
            tint_hue: if neutral { 260.0 } else { bg.h },
            tint_chroma: if neutral { 0.0 } else { bg.c },
            accent: base.accent.opaque(),
            ..Self::GRAPHITE
        };
        let slot = cfg.slot_mut(mode);
        slot.lightness = bg.l;
        slot.canvas_color = None;
        cfg.sanitize()
    }

    /// 旧版只保存色相/彩度时的强调色迁移：固定一个可用的中间明度，
    /// 保留色相与彩度，不再随背景反求。
    fn legacy_accent(hue: f32, chroma: f32) -> Rgba {
        Oklch::new(
            0.65,
            chroma.clamp(0.0, ACCENT_CHROMA_MAX),
            normalize_hue(hue),
        )
        .to_rgba()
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
        canvas_color: slot.canvas_color.map(Rgba::opaque),
    }
}

impl Default for ThemeConfig {
    fn default() -> Self {
        Self::GRAPHITE
    }
}

/// 旧 JSON 中 `canvas_lightness` → 新 `canvas_color` 的迁移辅助。
fn migrate_canvas_color(
    canvas_color: Option<Rgba>,
    canvas_lightness: Option<f32>,
    lightness: f32,
    tint_hue: f32,
    tint_chroma: f32,
) -> Option<Rgba> {
    if let Some(c) = canvas_color {
        return Some(c.opaque());
    }
    let cl = canvas_lightness?;
    // 旧版用「与界面明度近似相等」表示跟随界面；迁移后 None 即自动跟随。
    if (cl - lightness).abs() < 0.002 {
        return None;
    }
    Some(
        Oklch::new(
            cl.clamp(CANVAS_LIGHTNESS_MIN, CANVAS_LIGHTNESS_MAX),
            tint_chroma,
            tint_hue,
        )
        .to_rgba()
        .opaque(),
    )
}

impl<'de> Deserialize<'de> for ThemeConfig {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct RawLightness {
            lightness: Option<f32>,
            canvas_color: Option<Rgba>,
            canvas_lightness: Option<f32>,
        }

        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct RawThemeConfig {
            tint_hue: Option<f32>,
            tint_chroma: Option<f32>,
            contrast: Option<f32>,
            accent: Option<Rgba>,
            grid_strength: Option<f32>,
            light: Option<RawLightness>,
            dark: Option<RawLightness>,
            // 旧配置字段（迁移）
            accent_hue: Option<f32>,
            accent_chroma: Option<f32>,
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
        if let Some(v) = raw.grid_strength {
            cfg.grid_strength = v;
        }
        if let Some(accent) = raw.accent {
            cfg.accent = accent.opaque();
        } else if raw.accent_hue.is_some() || raw.accent_chroma.is_some() {
            let hue = raw.accent_hue.unwrap_or(cfg.tint_hue);
            let chroma = raw.accent_chroma.unwrap_or(0.13);
            cfg.accent = Self::legacy_accent(hue, chroma);
        }

        let parse_slot = |slot: RawLightness, default: ThemeLightness| {
            let lightness = slot.lightness.unwrap_or(default.lightness);
            ThemeLightness {
                lightness,
                canvas_color: migrate_canvas_color(
                    slot.canvas_color,
                    slot.canvas_lightness,
                    lightness,
                    cfg.tint_hue,
                    cfg.tint_chroma,
                ),
            }
        };
        let has_light = raw.light.is_some();
        let has_dark = raw.dark.is_some();
        if let Some(light) = raw.light {
            cfg.light = parse_slot(light, cfg.light);
        }
        if let Some(dark) = raw.dark {
            cfg.dark = parse_slot(dark, cfg.dark);
        }
        if let Some(lightness) = raw.lightness {
            let mode = ThemeMode::from_legacy_lightness(lightness);
            let slot_missing = match mode {
                ThemeMode::Light => !has_light,
                ThemeMode::Dark => !has_dark,
            };
            if slot_missing {
                let force_canvas = migrate_canvas_color(
                    None,
                    raw.canvas_lightness,
                    lightness,
                    cfg.tint_hue,
                    cfg.tint_chroma,
                );
                let slot = cfg.slot_mut(mode);
                slot.lightness = lightness;
                slot.canvas_color = force_canvas;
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
            assert!(cfg.light.lightness >= LIGHT_LIGHTNESS_MIN);
            assert!(cfg.light.lightness <= LIGHT_LIGHTNESS_MAX);
            assert!(cfg.dark.lightness >= DARK_LIGHTNESS_MIN);
            assert!(cfg.dark.lightness <= DARK_LIGHTNESS_MAX);
            assert_eq!(cfg.light.canvas_color, None);
            assert_eq!(cfg.dark.canvas_color, None);
            assert_eq!(cfg.accent.a, 255);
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
            accent: Rgba::new(1, 2, 3, 0),
            grid_strength: 5.0,
            light: ThemeLightness {
                lightness: 0.1,
                canvas_color: Some(Rgba::new(10, 20, 30, 0)),
            },
            dark: ThemeLightness {
                lightness: 0.9,
                canvas_color: Some(Rgba::new(40, 50, 60, 128)),
            },
        }
        .sanitize();
        assert_eq!(cfg.tint_hue, 330.0);
        assert_eq!(cfg.tint_chroma, 0.0);
        assert_eq!(cfg.contrast, CONTRAST_MAX);
        assert_eq!(cfg.accent, Rgba::new(1, 2, 3, 255));
        assert_eq!(cfg.grid_strength, GRID_STRENGTH_MAX);
        assert_eq!(cfg.light.lightness, LIGHT_LIGHTNESS_MIN);
        assert_eq!(cfg.light.canvas_color, Some(Rgba::new(10, 20, 30, 255)));
        assert_eq!(cfg.dark.lightness, DARK_LIGHTNESS_MAX);
        assert_eq!(cfg.dark.canvas_color, Some(Rgba::new(40, 50, 60, 255)));
    }

    #[test]
    fn from_base_preserves_bg_lightness_and_exact_accent() {
        for base in [BaseColors::DARK, BaseColors::LIGHT, BaseColors::LIGHT_COOL] {
            let cfg = ThemeConfig::from_base(base);
            let bg = Oklch::from_rgba(base.bg);
            let mode = ThemeMode::from_legacy_bg(base.bg);
            let slot = cfg.slot(mode);
            assert!((slot.lightness - bg.l.clamp(0.10, 0.95)).abs() < 1e-6);
            assert_eq!(slot.canvas_color, None, "画布迁移为自动跟随");
            assert!((cfg.tint_chroma - bg.c.clamp(0.0, TINT_CHROMA_MAX)).abs() < 1e-6);
            assert_eq!(cfg.accent, base.accent.opaque(), "旧强调色完整保留");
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
    fn new_config_roundtrips_with_exact_accent_and_canvas_color() {
        let canvas = Rgba::new(20, 40, 60, 255);
        let cfg = ThemeConfig {
            contrast: 1.2,
            grid_strength: 0.4,
            accent: Rgba::new(18, 200, 120, 255),
            light: ThemeLightness {
                lightness: 0.82,
                canvas_color: None,
            },
            dark: ThemeLightness {
                lightness: 0.25,
                canvas_color: Some(canvas),
            },
            ..ThemeConfig::FOREST
        };
        let json = serde_json::to_string(&cfg).unwrap();
        let back: ThemeConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(back, cfg);
        assert_eq!(back.accent, Rgba::new(18, 200, 120, 255));
        assert_eq!(back.grid_strength, 0.4);
        assert_eq!(back.slot(ThemeMode::Light).canvas_color, None);
        assert_eq!(back.slot(ThemeMode::Dark).canvas_color, Some(canvas));
    }

    #[test]
    fn legacy_light_config_migrates_to_light_slot_and_legacy_accent() {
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
        assert_eq!(cfg.light.canvas_color, None, "旧跟随值迁移为自动跟随");
        assert_eq!(cfg.dark, ThemeConfig::GRAPHITE.dark);
        assert_eq!(cfg.tint_hue, 85.0);
        let migrated = cfg.accent;
        assert_eq!(migrated, ThemeConfig::legacy_accent(250.0, 0.12));
        let ok = Oklch::from_rgba(migrated);
        assert!((ok.h - 250.0).abs() < 12.0, "旧强调色相迁移保留: {ok:?}");
    }

    #[test]
    fn legacy_dark_config_keeps_explicit_canvas_as_color() {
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
        assert!(
            cfg.dark.canvas_color.is_some(),
            "旧独立画布明度迁移为显式画布颜色"
        );
        assert_eq!(cfg.light, ThemeConfig::GRAPHITE.light);
    }

    #[test]
    fn new_accent_overrides_legacy_fields() {
        let json = r#"{
            "accent": {"r": 10, "g": 20, "b": 30, "a": 128},
            "accent_hue": 250.0,
            "accent_chroma": 0.12
        }"#;
        let cfg: ThemeConfig = serde_json::from_str(json).unwrap();
        assert_eq!(cfg.accent, Rgba::new(10, 20, 30, 255));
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
