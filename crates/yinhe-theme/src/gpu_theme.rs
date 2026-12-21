/// All GPU rendering colors for the application.
///
/// Each field corresponds to a previously hardcoded color constant.
/// `from_base` derives them from the standard colors (`BaseColors`),
/// so a user theme change recolors the GPU-rendered views too.
#[derive(Clone, Debug)]
pub struct GpuTheme {
    /// 当前主题是否暗基底。音符力度淡化/选中高对比方向据此翻转
    /// （暗色：向黑淡化、选中偏白；亮色：向白淡化、选中偏黑）。
    pub dark_mode: bool,

    // ── Pianoroll ──
    pub key_white: (f32, f32, f32),
    pub key_black: (f32, f32, f32),

    // ── Automation ──
    pub center_line: (f32, f32, f32, f32),
}

impl GpuTheme {
    /// 从旧标准色迁移（内部经 `ThemeConfig::from_base` 按其原极性解析）。
    pub fn from_base(base: crate::base::BaseColors) -> Self {
        let mode = crate::config::ThemeMode::from_legacy_bg(base.bg);
        Self::from_resolved(&crate::config::ThemeConfig::from_base(base).resolve(mode))
    }

    /// 从统一解析结果投影：key_white/key_black/center_line 来自独立画布子主题，
    /// `dark_mode` 为画布极性（与界面极性同一判据，不再由 RGB 均值反推）。
    pub fn from_resolved(res: &crate::resolve::ResolvedTheme) -> Self {
        let rgb =
            |c: crate::base::Rgba| (c.r as f32 / 255.0, c.g as f32 / 255.0, c.b as f32 / 255.0);
        let cl = res.center_line;
        Self {
            dark_mode: res.canvas_dark,
            key_white: rgb(res.key_white),
            key_black: rgb(res.key_black),
            center_line: (
                cl.r as f32 / 255.0,
                cl.g as f32 / 255.0,
                cl.b as f32 / 255.0,
                cl.a as f32 / 255.0,
            ),
        }
    }
}

impl Default for GpuTheme {
    fn default() -> Self {
        Self::from_resolved(
            &crate::config::ThemeConfig::GRAPHITE.resolve(crate::config::ThemeMode::Dark),
        )
    }
}

// ── 当前 GPU 主题（全局，随用户主题切换更新；wgpu 侧读取） ──

use std::sync::{OnceLock, RwLock};

static CURRENT: OnceLock<RwLock<GpuTheme>> = OnceLock::new();

/// 更新全局 GPU 主题（由 yinhe-egui 的 set_theme 在切换时同步调用）。
pub fn set_current_gpu_theme(theme: GpuTheme) {
    match CURRENT.get() {
        Some(lock) => {
            let mut guard = lock.write().unwrap_or_else(|e| e.into_inner());
            *guard = theme;
        }
        None => {
            let _ = CURRENT.set(RwLock::new(theme));
        }
    }
}

/// 当前 GPU 主题（未初始化时按暗色派生，避免 panic）。
pub fn current_gpu_theme() -> GpuTheme {
    match CURRENT.get() {
        Some(lock) => lock
            .read()
            .map(|t| t.clone())
            .unwrap_or_else(|_| GpuTheme::default()),
        None => GpuTheme::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 回归测试：所有预设下白键必须比黑键亮（亮色主题曾因单套派生逻辑
    /// 把白键算成深色、黑键算成浅色，黑白颠倒），且黑键不能接近纯黑
    /// （亮色下曾对调到 text×0.81 ≈ 24，纯黑刺眼）。
    #[test]
    fn key_colors_white_always_lighter_than_black() {
        let lum = |c: (f32, f32, f32)| c.0 + c.1 + c.2;
        for base in [
            crate::base::BaseColors::DARK,
            crate::base::BaseColors::LIGHT,
            crate::base::BaseColors::LIGHT_COOL,
            crate::base::BaseColors::LIGHT_WARM,
        ] {
            let t = GpuTheme::from_base(base);
            assert!(
                lum(t.key_white) > lum(t.key_black),
                "{:?} 下白键应亮于黑键: white={:?} black={:?}",
                base,
                t.key_white,
                t.key_black
            );
            // 亮色下黑键不能接近纯黑；暗色下按设计目标可以是深灰 #10 附近
            let bg = (
                base.bg.r as f32 / 255.0,
                base.bg.g as f32 / 255.0,
                base.bg.b as f32 / 255.0,
            );
            let bg_lum = lum(bg);
            if bg_lum > 1.5 {
                assert!(
                    lum(t.key_black) >= 0.4,
                    "{:?} 下亮色黑键不应接近纯黑: {:?}",
                    base,
                    t.key_black
                );
            } else {
                assert!(
                    lum(t.key_black) >= 0.12,
                    "{:?} 下暗色黑键应保留可辨层次: {:?}",
                    base,
                    t.key_black
                );
            }
            // 亮色下白键应与背景几乎同亮（不显脏）；暗色白键远离背景是设计如此
            if bg_lum > 1.5 {
                assert!(
                    bg_lum - lum(t.key_white) < 0.3,
                    "{:?} 下亮色白键应接近背景: white={:?}",
                    base,
                    t.key_white
                );
            }
        }
    }

    /// `dark_mode` 决定音符力度淡化/选中高对比方向，必须与基底明暗一致
    /// （否则亮色主题会被当成暗色 → 低力度音符向黑、选中向白，全部反了）。
    #[test]
    fn dark_mode_matches_base() {
        for base in [
            crate::base::BaseColors::DARK,
            crate::base::BaseColors::LIGHT,
            crate::base::BaseColors::LIGHT_COOL,
            crate::base::BaseColors::LIGHT_WARM,
        ] {
            let t = GpuTheme::from_base(base);
            assert_eq!(t.dark_mode, base.is_dark(), "preset={base:?}");
        }
    }

    /// 回归：`#709070` 这类中灰偏绿底色，旧 GPU 实现用 RGB 均值 (0.481) 判暗、
    /// egui 用 Rec.601 (0.513) 判亮导致两套方向相反。现在 GPU 与解析器同源。
    #[test]
    fn gray_green_borderline_matches_resolved_polarity() {
        let base = crate::base::BaseColors {
            bg: crate::base::Rgba::new(112, 144, 112, 255),
            text: crate::base::Rgba::new(230, 230, 230, 255),
            accent: crate::base::Rgba::new(100, 180, 255, 255),
            selection: crate::base::Rgba::new(60, 70, 60, 255),
            danger: crate::base::FIXED_DANGER,
            border: crate::base::Rgba::new(90, 100, 90, 255),
            warning: crate::base::FIXED_WARNING,
        };
        let mode = crate::config::ThemeMode::from_legacy_bg(base.bg);
        let resolved = crate::config::ThemeConfig::from_base(base).resolve(mode);
        let gpu = GpuTheme::from_base(base);
        assert_eq!(gpu.dark_mode, resolved.dark_mode);
        assert_eq!(gpu.dark_mode, base.is_dark(), "极性一致");
        // 该底色 WCAG 相对亮度偏亮：应选暗墨色（light 基底）
        assert!(
            !gpu.dark_mode,
            "Y={}",
            crate::color::relative_luminance(base.bg)
        );
    }
}
