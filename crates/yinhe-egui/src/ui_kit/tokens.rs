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
    pub success: Color32,
    pub selected: Color32,
    pub shadow: Color32,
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
            success: rgb(91, 211, 167),
            selected: rgba_unmultiplied(103, 194, 255, 36),
            shadow: rgba_unmultiplied(0, 0, 0, 140),
        }
    }

    pub(crate) fn light() -> Self {
        Self {
            bg: rgb(240, 240, 244),
            bg_elevated: rgb(245, 245, 248),
            surface: rgb(255, 255, 255),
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
            success: rgb(91, 211, 167),
            selected: rgba_unmultiplied(29, 112, 232, 26),
            shadow: rgba_unmultiplied(24, 34, 50, 41),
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
    /// 右侧属性栏分组间距。
    pub(crate) const COMPACT_GROUP_GAP: f32 = 8.0;
    /// 普通弹窗控件高度。
    pub(crate) const DIALOG_CONTROL_H: f32 = 24.0;
    /// 普通弹窗行步长。
    pub(crate) const DIALOG_ROW_STEP: f32 = 28.0;
    /// 设置页控件高度。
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
    OnAccent,
    Danger,
    Warning,
    Success,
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
        let palette = if dark {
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
            ColorRole::OnAccent => self.palette.on_accent,
            ColorRole::Danger => self.palette.danger,
            ColorRole::Warning => self.palette.warning,
            ColorRole::Success => self.palette.success,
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
    use super::density;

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
