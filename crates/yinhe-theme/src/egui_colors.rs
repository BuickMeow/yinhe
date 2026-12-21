//! Egui-facing theme: 全部派生色，由 [`crate::resolve::ResolvedTheme`] 投影而来。
//! Only available when the `egui` feature is enabled.
//!
//! 这里不再包含任何颜色派生算术：`ThemeConfig -> ResolvedTheme` 是唯一入口，
//! [`derive_theme`] 仅为旧 `BaseColors` 调用点保留的兼容入口。

#[cfg(feature = "egui")]
use egui::Color32;

use crate::base::Rgba;
use crate::config::{ThemeConfig, ThemeMode};
use crate::resolve::{GridLevel, ResolvedTheme};

/// [f32;3] 元组（0..1，如 GpuTheme 字段）→ Color32（alpha=255）。
pub fn rgb_to_color32(c: (f32, f32, f32)) -> Color32 {
    Color32::from_rgb(
        (c.0 * 255.0) as u8,
        (c.1 * 255.0) as u8,
        (c.2 * 255.0) as u8,
    )
}

/// [f32;4] 元组（0..1，非预乘 alpha，如 GpuTheme 字段）→ Color32。
pub fn rgba_to_color32(c: (f32, f32, f32, f32)) -> Color32 {
    Color32::from_rgba_unmultiplied(
        (c.0 * 255.0) as u8,
        (c.1 * 255.0) as u8,
        (c.2 * 255.0) as u8,
        (c.3 * 255.0) as u8,
    )
}

fn c32(c: Rgba) -> Color32 {
    c.to_color32()
}

/// 完整主题：所有派生色（egui 侧投影）。由 [`derive_theme`] / [`derive_theme_config`]
/// 从统一解析器计算得出；字段语义与旧版保持一致，新增字段供 UI Kit / 主题卡读取。
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Theme {
    // ── 背景 / 面板 ──
    pub app_bg: Color32,
    /// 岛间间隙/窗口外围。
    pub workspace_bg: Color32,
    pub control_bg: Color32,
    pub input_bg: Color32,
    // ── 表面阶梯（外围 < 工具栏 < 面板 < 卡片 < 控件 < 悬停）──
    pub bg_elevated: Color32,
    pub surface: Color32,
    pub surface_2: Color32,
    pub surface_3: Color32,
    pub surface_hover: Color32,
    pub border: Color32,
    pub border_strong: Color32,
    // ── 文字灰阶 ──
    pub text_primary: Color32,
    pub text_bright: Color32,
    pub text_secondary: Color32,
    pub tab_dirty_dot: Color32,
    pub text_muted: Color32,
    pub text_label: Color32,
    pub text_disabled: Color32,
    /// 最浅的装饰性文字色（水印级：底图标等"只一点点可见"的元素）。
    pub text_faint: Color32,
    pub status_bar_text: Color32,
    /// UI Kit 次级/三级文字（分别为 secondary 与 label 档）。
    pub text_2: Color32,
    pub text_3: Color32,
    // ── 强调 / 选中 / hover ──
    /// 原色/指示器/实色按钮用强调色。
    pub accent: Color32,
    /// 强调色文字档（满足 AA）。
    pub accent_text: Color32,
    /// 统一的大面积浅色选中底（面板底色混固定强调原色），
    /// UI Kit 与旧组件共用同一份颜色语义。
    pub accent_soft: Color32,
    /// 实色强调按钮悬停色。
    pub accent_hover: Color32,
    /// 强调色强调/按下档。
    pub accent_strong: Color32,
    pub accent_border: Color32,
    pub on_accent: Color32,
    pub contrast_fg: Color32,
    // ── 按钮 / 边框 ──
    pub btn_bg: Color32,
    // ── 语义色 ──
    pub danger: Color32,
    pub danger_text: Color32,
    pub danger_text_bright: Color32,
    pub danger_hover: Color32,
    pub danger_soft: Color32,
    pub on_danger: Color32,
    pub warning: Color32,
    pub warning_text: Color32,
    pub warning_hover: Color32,
    pub warning_soft: Color32,
    pub on_warning: Color32,
    pub success: Color32,
    pub success_text: Color32,
    pub on_success: Color32,
    pub mute_active: Color32,
    pub solo_active: Color32,
    // ── 标尺 / 网格线 ──
    pub measure_label: Color32,
    pub tick_label: Color32,
    /// 网格线明暗阶梯（索引见 [`GridLevel`]）。
    pub grid: [Color32; GridLevel::COUNT],
    /// 标尺/滚动条轨道底色（比背景更暗）。
    pub track_bg: Color32,
    pub stripe_bg: Color32,
    /// 界面线条统一色（egui 原生控件描边、分割条、滑块）；网格/八度线不再引用它。
    pub line_fg: Color32,
    // ── 实体钢琴键盘（独立于画布）──
    pub piano_key_white: Color32,
    pub piano_key_black: Color32,
    pub piano_key_separator: Color32,
    // ── 独立画布 / 网格 ──
    pub canvas_bg: Color32,
    pub canvas_stripe: Color32,
    pub canvas_white_row: Color32,
    pub canvas_black_row: Color32,
    pub canvas_octave_line: Color32,
    // ── 光标 / 选框 ──
    pub marquee_fill_alpha: f32,
    pub marquee_stroke_alpha: f32,
    /// 统一悬停混合比例（由主题对比度缩放）。
    pub hover_mix: f32,
    /// 统一按下混合比例（由主题对比度缩放）。
    pub pressed_mix: f32,
    /// 背景偏暗（亮墨色胜出）时为 true（egui Visuals 选 dark）。
    pub dark_mode: bool,
}

impl Theme {
    /// 从统一解析结果投影出 egui 主题（纯字段映射）。
    pub fn from_resolved(res: &ResolvedTheme) -> Self {
        Self {
            app_bg: c32(res.app_bg),
            workspace_bg: c32(res.workspace_bg),
            control_bg: c32(res.control_bg),
            input_bg: c32(res.input_bg),
            bg_elevated: c32(res.bg_elevated),
            surface: c32(res.surface),
            surface_2: c32(res.surface_2),
            surface_3: c32(res.surface_3),
            surface_hover: c32(res.surface_hover),
            border: c32(res.border),
            border_strong: c32(res.border_strong),
            text_primary: c32(res.text_primary),
            text_bright: c32(res.text_bright),
            text_secondary: c32(res.text_secondary),
            tab_dirty_dot: c32(res.text_bright),
            text_muted: c32(res.text_muted),
            text_label: c32(res.text_label),
            text_disabled: c32(res.text_disabled),
            text_faint: c32(res.text_faint),
            status_bar_text: c32(res.status_bar_text),
            text_2: c32(res.text_secondary),
            text_3: c32(res.text_label),
            accent: c32(res.accent),
            accent_text: c32(res.accent_text),
            accent_soft: c32(res.accent_soft),
            accent_hover: c32(res.accent_hover),
            accent_strong: c32(res.accent_strong),
            accent_border: c32(res.accent_border),
            on_accent: c32(res.on_accent),
            contrast_fg: c32(res.contrast_fg),
            btn_bg: c32(res.btn_bg),
            danger: c32(res.danger),
            danger_text: c32(res.danger_text),
            danger_text_bright: c32(res.danger_text_bright),
            danger_hover: c32(res.danger_hover),
            danger_soft: c32(res.danger_soft),
            on_danger: c32(res.on_danger),
            warning: c32(res.warning),
            warning_text: c32(res.warning_text),
            warning_hover: c32(res.warning_hover),
            warning_soft: c32(res.warning_soft),
            on_warning: c32(res.on_warning),
            success: c32(res.success),
            success_text: c32(res.success_text),
            on_success: c32(res.on_success),
            mute_active: c32(res.mute_active),
            solo_active: c32(res.solo_active),
            measure_label: c32(res.measure_label),
            tick_label: c32(res.tick_label),
            grid: res.grid.map(c32),
            track_bg: c32(res.track_bg),
            stripe_bg: c32(res.stripe_bg),
            line_fg: c32(res.line_fg),
            piano_key_white: c32(res.piano_key_white),
            piano_key_black: c32(res.piano_key_black),
            piano_key_separator: c32(res.piano_key_separator),
            canvas_bg: c32(res.canvas_bg),
            canvas_stripe: c32(res.canvas_stripe),
            canvas_white_row: c32(res.canvas_white_row),
            canvas_black_row: c32(res.canvas_black_row),
            canvas_octave_line: c32(res.canvas_octave_line),
            marquee_fill_alpha: res.marquee_fill_alpha,
            marquee_stroke_alpha: res.marquee_stroke_alpha,
            hover_mix: res.hover_mix,
            pressed_mix: res.pressed_mix,
            dark_mode: res.dark_mode,
        }
    }

    /// 统一悬浮色：两套模式都向白端轻微提亮（符合亮色控件「抬升」层级）。
    pub fn hovered(&self, base: Color32) -> Color32 {
        mix(base, Color32::WHITE, self.hover_mix)
    }

    /// 统一按下色：比悬浮更重一档，同样随对比度缩放。
    pub fn pressed(&self, base: Color32) -> Color32 {
        if self.dark_mode {
            mix(base, self.text_primary, self.pressed_mix)
        } else {
            mix(base, Color32::BLACK, self.pressed_mix)
        }
    }
}

// ── 颜色工具（sRGB 空间近似，UI 揉色与兼容用） ──

/// 线性插值（sRGB 编码空间近似）。
pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    Color32::from_rgba_premultiplied(
        (a.r() as f32 * (1.0 - t) + b.r() as f32 * t) as u8,
        (a.g() as f32 * (1.0 - t) + b.g() as f32 * t) as u8,
        (a.b() as f32 * (1.0 - t) + b.b() as f32 * t) as u8,
        (a.a() as f32 * (1.0 - t) + b.a() as f32 * t) as u8,
    )
}

/// 与任意底色对比的可读前景色（纯白或纯黑，按 WCAG 对比度取更高者）。
///
/// 供"叠在给定底色上的文字/图标"选取可读颜色（轨道色带上的 +/chevron、
/// 拖动条轨道内的数值、强调色色块上的对勾等）。
pub fn contrast_text(bg: Color32) -> Color32 {
    let rgba = Rgba::from_color32(bg);
    if crate::color::light_ink_wins(crate::color::relative_luminance(rgba)) {
        Color32::WHITE
    } else {
        Color32::BLACK
    }
}

/// 旧兼容入口：`BaseColors` 迁移为 `ThemeConfig` 后按其原极性经统一解析器派生。
pub fn derive_theme(base: crate::base::BaseColors) -> Theme {
    let mode = ThemeMode::from_legacy_bg(base.bg);
    derive_theme_config(&ThemeConfig::from_base(base), mode)
}

/// 从主题配置与明暗模式派生 egui 主题。
pub fn derive_theme_config(config: &ThemeConfig, mode: ThemeMode) -> Theme {
    Theme::from_resolved(&config.resolve(mode))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::base::BaseColors;
    use crate::color::{contrast_ratio, relative_luminance};

    fn rgba(c: Color32) -> Rgba {
        Rgba::from_color32(c)
    }

    fn lum(c: Color32) -> f32 {
        relative_luminance(rgba(c))
    }

    #[test]
    fn graphite_defaults_directions_and_readability() {
        let t = derive_theme_config(&ThemeConfig::GRAPHITE, ThemeMode::Dark);
        assert!(t.dark_mode);
        assert!(lum(t.text_primary) > lum(t.app_bg));
        assert!(lum(t.bg_elevated) > lum(t.app_bg), "顶部工具栏比面板亮");
        assert!(lum(t.surface) > lum(t.bg_elevated), "卡片继续向亮端展开");
        assert!(lum(t.workspace_bg) < lum(t.app_bg), "间隙露出更暗底色");
        assert!(lum(t.line_fg) > lum(t.app_bg), "暗底线条应比背景亮");
        assert_eq!(t.contrast_fg, Color32::WHITE);
        assert!(contrast_ratio(rgba(t.text_primary), rgba(t.app_bg)) >= 4.5);
        assert_eq!(t.tab_dirty_dot, t.text_bright);
        assert_eq!(t.text_2, t.text_secondary);
        assert_eq!(t.text_3, t.text_label);
    }

    #[test]
    fn paper_light_theme_directions_and_readability() {
        let t = derive_theme_config(&ThemeConfig::PAPER, ThemeMode::Light);
        assert!(!t.dark_mode);
        assert!(lum(t.text_primary) < lum(t.app_bg));
        assert!(lum(t.surface) > lum(t.app_bg), "亮色卡片比面板亮");
        assert!(
            lum(t.surface_hover) > lum(t.surface_2) && lum(t.surface_2) > lum(t.surface),
            "亮色控件层级也向亮端展开"
        );
        assert!(lum(t.workspace_bg) < lum(t.app_bg));
        assert!(lum(t.line_fg) < lum(t.app_bg), "亮底线条应比背景暗");
        assert_eq!(t.contrast_fg, Color32::BLACK);
        assert!(contrast_ratio(rgba(t.text_primary), rgba(t.app_bg)) >= 4.5);
        assert!(
            lum(t.text_label) < lum(t.text_primary),
            "亮色灰阶应单调变浅"
        );
        assert!(lum(t.text_disabled) > lum(t.text_label));
    }

    #[test]
    fn all_legacy_presets_still_derive_consistently() {
        for (name, base) in BaseColors::PRESETS {
            let t = derive_theme(base);
            assert_eq!(
                t.dark_mode,
                base.is_dark(),
                "preset {name} 极性应与底色一致"
            );
            assert_ne!(t.text_primary, t.app_bg, "preset {name}");
            assert!(
                contrast_ratio(rgba(t.text_primary), rgba(t.app_bg)) >= 4.4,
                "preset {name} 主文字对比度不足"
            );
            if t.dark_mode {
                assert_eq!(t.contrast_fg, Color32::WHITE, "preset {name}");
                assert!(lum(t.line_fg) > lum(t.app_bg), "dark {name} line_fg > bg");
            } else {
                assert_eq!(t.contrast_fg, Color32::BLACK, "preset {name}");
                assert!(lum(t.line_fg) < lum(t.app_bg), "light {name} line_fg < bg");
            }
            assert!(t.marquee_fill_alpha > 0.0 && t.marquee_stroke_alpha > 0.0);
        }
    }

    #[test]
    fn grid_ladder_is_monotonic_and_visible() {
        for (cfg, mode) in [
            (ThemeConfig::GRAPHITE, ThemeMode::Dark),
            (ThemeConfig::PAPER, ThemeMode::Light),
        ] {
            let t = derive_theme_config(&cfg, mode);
            let mut last_alpha = 255u8;
            let base = t.grid[0].to_srgba_unmultiplied();
            for (i, c) in t.grid.iter().enumerate() {
                let [r, g, b, a] = c.to_srgba_unmultiplied();
                assert_eq!([r, g, b], [base[0], base[1], base[2]], "阶梯 {i} 同色相");
                assert!(a <= last_alpha, "阶梯 {i} alpha 应单调递减");
                last_alpha = a;
                if i + 1 < t.grid.len() {
                    assert!(
                        a > t.grid[i + 1].to_srgba_unmultiplied()[3],
                        "阶梯 {i} 需可区分"
                    );
                }
            }
            let tick_a = t.grid[GridLevel::Tick.index()].to_srgba_unmultiplied()[3];
            assert!(tick_a >= 48, "最细 tick 线 alpha 不能过低，实际 {tick_a}");
            // 网格墨色强于旧 line_fg（给多级衰减留空间）
            // `lum` 走 sRGB 相对亮度；最强档不透明，直接与底色算对比度
            let old_c = crate::color::contrast_ratio_y(lum(t.line_fg), lum(t.app_bg));
            let new_c = crate::color::contrast_ratio_y(lum(t.grid[0]), lum(t.app_bg));
            assert!(
                new_c > old_c + 0.2,
                "网格最强档应强于旧线色: {new_c} vs {old_c}"
            );
        }
    }

    /// Rgba ↔ Color32 往返无损。
    #[test]
    fn rgba_roundtrip() {
        let c = Color32::from_rgb(12, 34, 56);
        assert_eq!(Rgba::from_color32(c).to_color32(), c);
    }

    /// 回归：`#709070` 一类中灰偏绿底色的极性在 egui 与统一解析器间一致。
    #[test]
    fn gray_green_polarity_consistent() {
        let base = BaseColors {
            bg: Rgba::new(112, 144, 112, 255),
            text: Rgba::new(230, 230, 230, 255),
            accent: Rgba::new(100, 180, 255, 255),
            selection: Rgba::new(60, 70, 60, 255),
            danger: crate::base::FIXED_DANGER,
            border: Rgba::new(90, 100, 90, 255),
            warning: crate::base::FIXED_WARNING,
        };
        let mode = ThemeMode::from_legacy_bg(base.bg);
        let resolved = ThemeConfig::from_base(base).resolve(mode);
        let t = derive_theme(base);
        assert_eq!(t.dark_mode, resolved.dark_mode);
        // WCAG 相对亮度 0.246 > 0.179 → 暗墨色（light）
        assert!(!t.dark_mode);
    }
}
