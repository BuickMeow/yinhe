//! 从 `redesign.css` 提取的 Yinhe Studio 设计令牌（深/浅两套）。

use eframe::egui::Color32;

/// 与 `redesign.css` 的 CSS 变量一一对应；不引用旧主题派生色，避免两套语义混用。
#[derive(Clone, Copy, Debug)]
pub(crate) struct Palette {
    pub bg: Color32,
    pub bg_elevated: Color32,
    pub surface: Color32,
    pub surface_2: Color32,
    pub surface_3: Color32,
    pub surface_hover: Color32,
    pub border: Color32,
    pub border_strong: Color32,
    pub text: Color32,
    pub text_2: Color32,
    pub text_3: Color32,
    pub accent: Color32,
    pub accent_strong: Color32,
    pub accent_soft: Color32,
    pub accent_border: Color32,
    pub on_accent: Color32,
    pub danger: Color32,
    pub warning: Color32,
}

const fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

const fn rgba_unmultiplied(r: u8, g: u8, b: u8, a: u8) -> Color32 {
    Color32::from_rgba_premultiplied(
        (r as u16 * a as u16 / 255) as u8,
        (g as u16 * a as u16 / 255) as u8,
        (b as u16 * a as u16 / 255) as u8,
        a,
    )
}

impl Palette {
    /// 从当前主题派生 UI Kit 色板：新控件跟随主题切换（不再写死暗/亮两套色号）。
    ///
    /// 语义映射：背景/主文字/强调色直接取主题；表面层级按明暗方向混合主文字；
    /// 描边与半透明强调底色由主文字/强调色带 alpha 派生。
    pub(crate) fn from_theme(t: &yinhe_theme::egui_colors::Theme) -> Self {
        use yinhe_theme::egui_colors::{contrast_text, mix};
        let bg = t.app_bg;
        let dark = t.dark_mode;
        let mix_bg = |toward: Color32, k: f32| mix(bg, toward, k);
        // 层级不变量：主体/卡片比外围亮。
        // 暗色向主文字提亮；亮色向白提亮（不写死纯白，仍随各主题 bg 变化：
        // LIGHT / LIGHT_COOL / LIGHT_WARM 各有不同表面色，且 surface > bg_elevated > bg）。
        let bg_elevated = if dark {
            mix_bg(t.text_primary, 0.02)
        } else {
            mix_bg(Color32::WHITE, 0.35)
        };
        let surface = if dark {
            mix_bg(t.text_primary, 0.045)
        } else {
            mix_bg(Color32::WHITE, 0.62)
        };
        let surface_2 = if dark {
            mix_bg(t.text_primary, 0.08)
        } else {
            mix_bg(Color32::BLACK, 0.035)
        };
        let surface_3 = if dark {
            mix_bg(t.text_primary, 0.13)
        } else {
            mix_bg(Color32::BLACK, 0.075)
        };
        let surface_hover = if dark {
            mix_bg(t.text_primary, 0.10)
        } else {
            mix_bg(Color32::BLACK, 0.03)
        };
        let text = t.text_primary;
        let text_2 = if dark { t.text_secondary } else { t.text_muted };
        let text_3 = if dark {
            mix(t.text_muted, t.text_label, 0.55)
        } else {
            t.text_label
        };
        let accent = t.accent_active;
        let accent_strong = mix(accent, Color32::BLACK, if dark { 0.12 } else { 0.10 });
        let rgba = |c: Color32, a: u8| Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a);
        Self {
            bg,
            bg_elevated,
            surface,
            surface_2,
            surface_3,
            surface_hover,
            border: rgba(text, if dark { 17 } else { 20 }),
            border_strong: rgba(text, if dark { 33 } else { 41 }),
            text,
            text_2,
            text_3,
            accent,
            accent_strong,
            accent_soft: rgba(accent, if dark { 36 } else { 26 }),
            accent_border: rgba(accent, if dark { 140 } else { 133 }),
            on_accent: contrast_text(accent),
            danger: t.danger,
            warning: t.warning_gold,
        }
    }

    pub(crate) fn dark() -> Self {
        Self {
            bg: rgb(25, 25, 28),
            bg_elevated: rgb(28, 28, 32),
            surface: rgb(33, 33, 38),
            surface_2: rgb(40, 40, 47),
            surface_3: rgb(50, 51, 60),
            surface_hover: rgb(44, 45, 53),
            border: rgba_unmultiplied(255, 255, 255, 17),
            border_strong: rgba_unmultiplied(255, 255, 255, 33),
            text: rgb(220, 220, 220),
            text_2: rgb(180, 180, 188),
            text_3: rgb(143, 144, 153),
            accent: rgb(100, 180, 255),
            accent_strong: rgb(61, 150, 230),
            accent_soft: rgba_unmultiplied(100, 180, 255, 36),
            accent_border: rgba_unmultiplied(100, 180, 255, 140),
            on_accent: rgb(11, 27, 41),
            danger: rgb(255, 107, 116),
            warning: rgb(242, 193, 78),
        }
    }

    pub(crate) fn light() -> Self {
        Self {
            bg: rgb(240, 240, 244),
            bg_elevated: rgb(245, 245, 248),
            // 亮色基础色板也不留纯白卡片（与 from_theme 的亮色表面方向一致）。
            surface: rgb(250, 250, 253),
            surface_2: rgb(232, 232, 236),
            surface_3: rgb(222, 222, 227),
            surface_hover: rgb(233, 233, 238),
            border: rgba_unmultiplied(25, 30, 40, 20),
            border_strong: rgba_unmultiplied(25, 30, 40, 41),
            text: rgb(30, 30, 34),
            text_2: rgb(82, 82, 90),
            text_3: rgb(113, 113, 122),
            accent: rgb(30, 110, 220),
            accent_strong: rgb(22, 92, 192),
            accent_soft: rgba_unmultiplied(30, 110, 220, 26),
            accent_border: rgba_unmultiplied(30, 110, 220, 133),
            on_accent: rgb(255, 255, 255),
            danger: rgb(255, 107, 116),
            warning: rgb(242, 193, 78),
        }
    }
}

/// D5 桌面密度规格（逻辑像素，未缩放；由 `Tokens::px` 或 `control::h` 统一缩放）。
pub(crate) mod density {
    /// 标准控件高度：弹窗、下拉、设置页。
    pub(crate) const CONTROL_H: f32 = 24.0;
    /// 右侧属性栏/紧凑列表控件高度。
    pub(crate) const COMPACT_CONTROL_H: f32 = 20.0;
    /// 右侧属性栏/紧凑列表行步长。
    pub(crate) const COMPACT_ROW_STEP: f32 = 24.0;
    /// 右侧属性栏分组间距（由布局测试与图册间距断言使用）。
    #[cfg(test)]
    pub(crate) const COMPACT_GROUP_GAP: f32 = 8.0;
    /// 普通弹窗控件高度。
    pub(crate) const DIALOG_CONTROL_H: f32 = 24.0;
    /// 普通弹窗行步长（由图册列表间距断言使用）。
    #[cfg(test)]
    pub(crate) const DIALOG_ROW_STEP: f32 = 28.0;
    /// 设置页控件高度（由密度测试使用）。
    #[cfg(test)]
    pub(crate) const SETTINGS_CONTROL_H: f32 = 24.0;
    /// 设置页行步长。
    pub(crate) const SETTINGS_ROW_STEP: f32 = 32.0;
    /// macOS 子窗口标题栏高度。
    pub(crate) const TITLE_BAR_H: f32 = 32.0;
}

/// 文字语义色；由具体控件决定特殊态（如禁用或按钮主色）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ColorRole {
    Text,
    Text2,
    Text3,
    Accent,
    Disabled,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Tokens {
    pub palette: Palette,
    /// 字体缩放因子（现有设置的 font scale，UI 缩放由 egui zoom 统一处理）。
    pub factor: f32,
}

impl Tokens {
    pub(crate) fn new(ctx: &eframe::egui::Context, dark: bool) -> Self {
        // 与当前主题同明暗时按主题派生（生产路径全部传 `theme::dark_mode()`）；
        // 显式指定相反明暗仅用于测试/预览，回落到固定基础色板。
        let palette = if dark == crate::theme::dark_mode() {
            Palette::from_theme(&crate::theme::current())
        } else if dark {
            Palette::dark()
        } else {
            Palette::light()
        };
        let factor = crate::scaling::scaled_font(ctx, 1.0);
        Self { palette, factor }
    }

    pub(crate) fn active(ctx: &eframe::egui::Context) -> Self {
        Self::new(ctx, crate::theme::dark_mode())
    }

    pub(crate) fn px(&self, css_px: f32) -> f32 {
        css_px * self.factor
    }

    pub(crate) fn color(&self, role: ColorRole) -> Color32 {
        match role {
            ColorRole::Text => self.palette.text,
            ColorRole::Text2 => self.palette.text_2,
            ColorRole::Text3 => self.palette.text_3,
            ColorRole::Accent => self.palette.accent,
            ColorRole::Disabled => Color32::from_rgba_unmultiplied(
                self.palette.text_3.r(),
                self.palette.text_3.g(),
                self.palette.text_3.b(),
                150,
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use yinhe_theme::base::BaseColors;

    /// UI Kit 色板跟随当前主题预设（不再写死暗/亮两套色号）。
    #[test]
    fn tokens_follow_active_theme_preset() {
        let ctx = eframe::egui::Context::default();
        crate::theme::set_theme(BaseColors::DARK);
        let dark = Tokens::new(&ctx, true).palette;
        assert_eq!(dark.bg, crate::theme::app_bg());
        assert_eq!(dark.accent, crate::theme::accent_active());
        assert_eq!(dark.text, crate::theme::text_primary());

        crate::theme::set_theme(BaseColors::DRACULA);
        let preset = Tokens::new(&ctx, true).palette;
        assert_eq!(preset.bg, crate::theme::app_bg());
        assert_eq!(preset.accent, crate::theme::accent_active());
        assert_ne!(preset.bg, dark.bg, "主题切换后色板背景应跟随");
        assert_ne!(preset.surface, dark.surface, "主题切换后表面色应跟随");
        assert_ne!(preset.accent, dark.accent, "主题切换后强调色应跟随");

        // 显式指定与当前主题相反的模式时仍提供对应明暗的基础色板（测试/预览用）。
        let light = Tokens::new(&ctx, false).palette;
        assert_eq!(light.bg, Palette::light().bg);
        assert_ne!(light.surface, Color32::WHITE, "亮色预览色板也不应是纯白");

        // 回归：亮色卡片应比背景更亮（向白提亮），但仍是随主题底色的柔和白，
        // 不写死纯白；不同亮色预设的表面色应彼此不同。
        let lum = |c: Color32| 0.299 * c.r() as f32 + 0.587 * c.g() as f32 + 0.114 * c.b() as f32;
        let mut light_surfaces = Vec::new();
        for base in [
            BaseColors::LIGHT,
            BaseColors::LIGHT_COOL,
            BaseColors::LIGHT_WARM,
        ] {
            crate::theme::set_theme(base);
            let p = Tokens::new(&ctx, false).palette;
            assert_ne!(p.surface, Color32::WHITE, "亮色表面不应是写死的纯白");
            assert!(
                lum(p.surface) > lum(p.bg_elevated) && lum(p.bg_elevated) > lum(p.bg),
                "{base:?} 层级应为 surface({}) > bg_elevated({}) > bg({})",
                lum(p.surface),
                lum(p.bg_elevated),
                lum(p.bg)
            );
            light_surfaces.push(p.surface);
        }
        assert_ne!(light_surfaces[0], light_surfaces[1], "亮色预设表面色应不同");
        assert_ne!(light_surfaces[1], light_surfaces[2], "亮色预设表面色应不同");

        crate::theme::set_theme(BaseColors::DARK);
    }

    /// DTOKENS：D5 密度表的唯一来源，改规格必须先改这里并同步测试。
    #[test]
    fn density_tokens_match_d5() {
        assert_eq!(density::CONTROL_H, 24.0);
        assert_eq!(density::COMPACT_CONTROL_H, 20.0);
        assert_eq!(density::COMPACT_ROW_STEP, 24.0);
        assert_eq!(density::COMPACT_GROUP_GAP, 8.0);
        assert_eq!(density::DIALOG_CONTROL_H, 24.0);
        assert_eq!(density::DIALOG_ROW_STEP, 28.0);
        assert_eq!(density::SETTINGS_CONTROL_H, 24.0);
        assert_eq!(density::SETTINGS_ROW_STEP, 32.0);
        assert_eq!(density::TITLE_BAR_H, 32.0);
        assert_eq!(density::COMPACT_ROW_STEP - density::COMPACT_CONTROL_H, 4.0);
    }
}
