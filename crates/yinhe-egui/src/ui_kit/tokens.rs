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
    pub input: Color32,
    pub border: Color32,
    pub border_strong: Color32,
    pub text: Color32,
    pub text_2: Color32,
    pub text_3: Color32,
    pub accent: Color32,
    /// 强调色文字档（选中文字/图标、链接等）。
    pub accent_text: Color32,
    pub accent_hover: Color32,
    pub accent_strong: Color32,
    pub accent_soft: Color32,
    pub accent_border: Color32,
    pub on_accent: Color32,
    pub danger: Color32,
    pub danger_text: Color32,
    pub danger_hover: Color32,
    pub on_danger: Color32,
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
    /// 从当前主题投影 UI Kit 色板（纯字段映射，颜色算术统一在 `yinhe_theme::resolve`）。
    pub(crate) fn from_theme(t: &yinhe_theme::egui_colors::Theme) -> Self {
        Self {
            bg: t.app_bg,
            bg_elevated: t.bg_elevated,
            surface: t.surface,
            surface_2: t.surface_2,
            surface_3: t.surface_3,
            surface_hover: t.surface_hover,
            input: t.input_bg,
            border: t.border,
            border_strong: t.border_strong,
            text: t.text_primary,
            text_2: t.text_2,
            text_3: t.text_3,
            accent: t.accent,
            accent_text: t.accent_text,
            accent_hover: t.accent_hover,
            accent_strong: t.accent_strong,
            accent_soft: t.accent_soft,
            accent_border: t.accent_border,
            on_accent: t.on_accent,
            danger: t.danger,
            danger_text: t.danger_text,
            danger_hover: t.danger_hover,
            on_danger: t.on_danger,
            warning: t.warning,
        }
    }

    pub(crate) fn dark() -> Self {
        Self {
            bg: rgb(0x28, 0x28, 0x28),
            bg_elevated: rgb(0x2C, 0x2C, 0x2C),
            surface: rgb(0x30, 0x30, 0x30),
            surface_2: rgb(0x38, 0x38, 0x38),
            surface_3: rgb(0x3F, 0x3F, 0x3F),
            surface_hover: rgb(0x47, 0x47, 0x47),
            input: rgb(0x18, 0x18, 0x18),
            border: rgba_unmultiplied(232, 232, 232, 17),
            border_strong: rgba_unmultiplied(232, 232, 232, 33),
            text: rgb(0xE8, 0xE8, 0xE8),
            text_2: rgb(0xB8, 0xB8, 0xB8),
            text_3: rgb(0xAD, 0xAD, 0xAD),
            accent: rgb(0, 0x78, 0xD4),
            accent_text: rgb(0x2E, 0x98, 0xF0),
            accent_hover: rgb(0x22, 0x8C, 0xE8),
            accent_strong: rgb(0x4A, 0xA6, 0xF2),
            accent_soft: rgb(0x1D, 0x3D, 0x5C),
            accent_border: rgba_unmultiplied(0, 0x78, 0xD4, 140),
            on_accent: rgb(255, 255, 255),
            danger: rgb(0xFF, 0x45, 0x45),
            danger_text: rgb(0xFF, 0x7B, 0x7B),
            danger_hover: rgb(0xFF, 0x5F, 0x5F),
            on_danger: rgb(0, 0, 0),
            warning: rgb(0xFF, 0xB8, 0),
        }
    }

    pub(crate) fn light() -> Self {
        Self {
            bg: rgb(0xC3, 0xC3, 0xC3),
            bg_elevated: rgb(0xAC, 0xAC, 0xAC),
            surface: rgb(0xD2, 0xD2, 0xD2),
            surface_2: rgb(0xE0, 0xE0, 0xE0),
            surface_3: rgb(0xE7, 0xE7, 0xE7),
            surface_hover: rgb(0xEE, 0xEE, 0xEE),
            input: rgb(0xF4, 0xF4, 0xF4),
            border: rgba_unmultiplied(25, 25, 25, 20),
            border_strong: rgba_unmultiplied(25, 25, 25, 41),
            text: rgb(0x19, 0x19, 0x19),
            text_2: rgb(0x38, 0x38, 0x38),
            text_3: rgb(0x51, 0x51, 0x51),
            accent: rgb(0, 0x78, 0xD4),
            accent_text: rgb(0, 0x5F, 0xAA),
            accent_hover: rgb(0, 0x69, 0xBB),
            accent_strong: rgb(0, 0x55, 0x98),
            accent_soft: rgb(0xA9, 0xB9, 0xCC),
            accent_border: rgba_unmultiplied(0, 0x78, 0xD4, 133),
            on_accent: rgb(255, 255, 255),
            danger: rgb(0xFF, 0x45, 0x45),
            danger_text: rgb(0xB8, 0x1C, 0x1C),
            danger_hover: rgb(0xE0, 0x3A, 0x3A),
            on_danger: rgb(0, 0, 0),
            warning: rgb(0xFF, 0xB8, 0),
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
    pub(crate) const TITLE_BAR_H: f32 = crate::theme::TITLE_BAR_H;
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
            ColorRole::Accent => self.palette.accent_text,
            // 禁用控件统一衰减一次，但只读数值仍要可读；alpha 过低会让
            // 区域面板锁定力度/只读字段在亮色底上几乎消失。
            ColorRole::Disabled => Color32::from_rgba_unmultiplied(
                self.palette.text_3.r(),
                self.palette.text_3.g(),
                self.palette.text_3.b(),
                200,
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
        assert_eq!(dark.accent, crate::theme::accent());
        assert_eq!(dark.text, crate::theme::text_primary());

        // 局部派生验证各预设的色板投影：不反复改全局主题，避免并行测试互相观察
        let preset = Tokens::new(&ctx, true).palette; // 仍与当前 DARK 一致
        assert_eq!(preset.bg, dark.bg);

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
            let theme = yinhe_theme::egui_colors::derive_theme(base);
            let p = Palette::from_theme(&theme);
            assert_ne!(p.surface, Color32::WHITE, "亮色表面不应是写死的纯白");
            assert!(
                lum(p.surface) > lum(p.bg) && lum(p.bg) > lum(p.bg_elevated),
                "{base:?} 层级应为 surface({}) > bg({}) > bg_elevated({})",
                lum(p.surface),
                lum(p.bg),
                lum(p.bg_elevated)
            );
            light_surfaces.push(p.surface);
        }
        assert_ne!(light_surfaces[0], light_surfaces[1], "亮色预设表面色应不同");
        assert_ne!(light_surfaces[1], light_surfaces[2], "亮色预设表面色应不同");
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
