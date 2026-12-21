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

    // ── Automation ──
    pub center_line: (f32, f32, f32, f32),
}

impl GpuTheme {
    /// 从旧标准色迁移（内部经 `ThemeConfig::from_base` 按其原极性解析）。
    pub fn from_base(base: crate::base::BaseColors) -> Self {
        let mode = crate::config::ThemeMode::from_legacy_bg(base.bg);
        Self::from_resolved(&crate::config::ThemeConfig::from_base(base).resolve(mode))
    }

    /// 从统一解析结果投影：center_line 来自画布子主题，
    /// `dark_mode` 为画布极性（供音符渲染方向使用）。实体键盘色由 egui 主题投影读取。
    pub fn from_resolved(res: &crate::resolve::ResolvedTheme) -> Self {
        let cl = res.center_line;
        Self {
            dark_mode: res.canvas_dark,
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
