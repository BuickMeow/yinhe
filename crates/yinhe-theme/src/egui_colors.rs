//! Egui-facing theme: 全部派生色 + `derive_theme`（从 `BaseColors` 标准色计算）。
//! Only available when the `egui` feature is enabled.

#[cfg(feature = "egui")]
use egui::Color32;

/// [f32;3] 元组（0..1，如 GpuTheme 字段）→ Color32（alpha=255）。
/// 替代散落各处的 `Color32::from_rgb((r*255.0) as u8, ...)` 手写转换。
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

/// 完整主题：所有派生色。由 [`derive_theme`] 从标准色计算得出，
/// 用户改可调标准色即可生成整套主题，无需逐个调色（danger/warning 为固定语义色）。
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Theme {
    // ── 背景 / 面板 ──
    pub app_bg: Color32,
    pub control_bg: Color32,
    pub control_selected_bg: Color32,
    // ── 文字灰阶（从 text 标准色派生） ──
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
    // ── 强调 / 选中 / hover ──
    pub accent_active: Color32,
    /// 稍淡的强调色（背景混强调色 50%）：用于需要比 `selected_bg` 更醒目的
    /// 大面积填充（如旋钮扇形），仍跟随主题亮暗与色相。
    pub accent_soft: Color32,
    pub selected_bg: Color32,
    pub contrast_fg: Color32,
    // ── 按钮 / 边框 ──
    pub btn_bg: Color32,
    // ── 语义色 ──
    pub danger: Color32,
    pub danger_text: Color32,
    pub danger_text_bright: Color32,
    pub danger_hover: Color32,
    pub warning_gold: Color32,
    pub mute_active: Color32,
    pub solo_active: Color32,
    // ── 标尺 / 网格线 ──
    pub measure_label: Color32,
    pub tick_label: Color32,
    pub grid_sub_beat: Color32,
    /// 网格 1tick 最浅档（bg+3%）。
    pub grid_tick: Color32,
    /// 标尺/滚动条轨道底色（bg-20%，最初 RULER_BG 的 (20,20,24)）。
    pub track_bg: Color32,
    pub stripe_bg: Color32,
    /// 线条统一色（egui 原生控件描边、分割条、网格、滑块、八度线；bg+15%）。
    pub line_fg: Color32,
    // ── 光标 / 选框 ──
    pub marquee_fill_alpha: f32,
    pub marquee_stroke_alpha: f32,
    /// 背景偏亮时（浅色主题）为 true（egui Visuals 选 light）。
    pub dark_mode: bool,
}

impl Theme {
    /// 统一悬浮色：暗色主题向主文字混 12%（提亮）；亮色主题向黑混 6%（压暗）。
    pub fn hovered(&self, base: Color32) -> Color32 {
        if self.dark_mode {
            mix(base, self.text_primary, 0.12)
        } else {
            mix(base, Color32::BLACK, 0.06)
        }
    }

    /// 统一按下色：暗色主题向主文字混 24%；亮色主题向黑混 10%。
    pub fn pressed(&self, base: Color32) -> Color32 {
        if self.dark_mode {
            mix(base, self.text_primary, 0.24)
        } else {
            mix(base, Color32::BLACK, 0.10)
        }
    }
}

// ── 颜色工具（sRGB 空间近似，够主题派生用） ──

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

/// 相对亮度（Rec.601 近似），用于"对比文字/线条"方向判断。
fn luminance(c: Color32) -> f32 {
    (0.299 * c.r() as f32 + 0.587 * c.g() as f32 + 0.114 * c.b() as f32) / 255.0
}

/// 与背景对比的"高对比"颜色：暗底白字、亮底深字（对比度惯例）。
///
/// 供任意"叠在给定底色上的文字/图标"选取可读颜色（如轨道色带上的 +/chevron、
/// 拖动条轨道内的数值）。
pub fn contrast_text(bg: Color32) -> Color32 {
    if luminance(bg) > 0.5 {
        Color32::from_gray(20)
    } else {
        Color32::WHITE
    }
}

/// 保持 alpha 的 RGB 缩放（gamma_multiply 会把 alpha 一起乘，不适合文字灰阶）。
fn shade(c: Color32, f: f32) -> Color32 {
    Color32::from_rgba_premultiplied(
        (c.r() as f32 * f) as u8,
        (c.g() as f32 * f) as u8,
        (c.b() as f32 * f) as u8,
        c.a(),
    )
}

/// 文字灰阶两套 token：暗色 = 主文字 × 系数（变暗）；
/// 亮色 = 主文字向背景插值（变浅）。
/// 亮色不能用乘法：主文字本身是深色，乘系数会坍缩成黑，灰阶失去层次
/// （与主文字几乎无法区分）。亮色系数语义 = 向背景靠拢的比例。
fn gray_tone(text: Color32, bg: Color32, dark: bool, f: f32) -> Color32 {
    if dark {
        shade(text, f)
    } else {
        mix(text, bg, f)
    }
}

/// 从标准色计算完整主题。纯函数：相同输入 → 相同输出。
/// danger/warning 为固定语义色（`FIXED_DANGER`/`FIXED_WARNING`），忽略 `base` 中的旧值。
pub fn derive_theme(base: crate::base::BaseColors) -> Theme {
    let bg = base.bg.to_color32();
    let text = base.text.to_color32();
    let accent = base.accent.to_color32();
    let danger = crate::base::FIXED_DANGER.to_color32();
    let warning = crate::base::FIXED_WARNING.to_color32();
    let contrast = contrast_text(bg);
    let dark = luminance(bg) <= 0.5;

    // 文字灰阶两套 token（暗色乘法衰减；亮色向背景插值变浅，避免坍缩成黑）
    let text_primary = text;
    let text_bright = gray_tone(text, bg, dark, if dark { 0.90 } else { 0.06 });
    let text_secondary = gray_tone(text, bg, dark, if dark { 0.82 } else { 0.14 });
    let text_muted = gray_tone(text, bg, dark, if dark { 0.73 } else { 0.22 });
    let text_label = gray_tone(text, bg, dark, if dark { 0.58 } else { 0.36 });
    let text_disabled = gray_tone(text, bg, dark, if dark { 0.36 } else { 0.66 });
    // 水印级：比 disabled 再淡一档（"只一点点可见"的装饰性元素用）。
    let text_faint = gray_tone(text, bg, dark, if dark { 0.2 } else { 0.9 });

    // ── 表面层级：两套 token（暗色提亮、亮色压暗，幅度各自感知校准）──
    // 暗色主题在深底上用"提亮"表达层级；亮色主题在浅底上用"压暗"表达层级。
    // 亮色压暗幅度刻意小于暗色提亮幅度：人眼感知绝对色差，亮底上的大色差
    // 比暗底上更刺眼（成熟主题系统两套 token 的做法，方向各自独立）。
    let mix_surface = |t: f32| {
        if dark {
            mix(bg, text, t)
        } else {
            mix(bg, Color32::BLACK, t)
        }
    };
    let mix_darken = |t: f32| mix(bg, Color32::BLACK, t);
    // (control, control_selected, btn, line, track, stripe) — sub/tick 已改为 line_fg 的 alpha 变体，整体加深（仅暗色加深）
    let (t_control, t_ctl_sel, t_btn, t_line, t_track, t_stripe) = if dark {
        (0.05, 0.15, 0.10, 0.18, 0.20, 0.15)
    } else {
        (0.03, 0.08, 0.05, 0.07, 0.12, 0.06)
    };
    let mix_control = mix_surface(t_control);
    let mix_control_selected = mix_surface(t_ctl_sel);
    let mix_btn_bg = mix_surface(t_btn);
    let mix_line = mix_surface(t_line);
    // 网格次级线用同一 line_fg 的不同透明度，四档 255/140/110/60 整体加深且拉大差距。
    let mix_grid_sub_beat =
        Color32::from_rgba_unmultiplied(mix_line.r(), mix_line.g(), mix_line.b(), 110);
    let mix_grid_tick =
        Color32::from_rgba_unmultiplied(mix_line.r(), mix_line.g(), mix_line.b(), 60);
    // 条纹/轨道恒为"比背景更黑"（亮暗都压暗，幅度分表）
    let mix_track = mix_darken(t_track);
    let mix_stripe = mix_darken(t_stripe);
    let mix_tick_label = mix(bg, text, 0.22);
    let mix_measure_label = gray_tone(text, bg, dark, if dark { 0.77 } else { 0.12 });

    // 危险系：危险色与文字/对比色混合得到浅红/暗红档位（同色相）
    let danger_text = mix(danger, text, 0.28);
    let danger_text_bright = mix(danger, contrast, 0.30);
    let danger_hover = mix(danger, text_label, 0.30);
    let warning_gold = mix(warning, text, 0.25);

    // 色系设计：选中底 = 强调色混背景（暗主题深蓝、亮主题中浅蓝，同色相）
    let selected_bg = mix(bg, accent, 0.30);
    // 稍强的大面积强调填充：比 selected_bg 更接近 accent，但仍保留背景底。
    let accent_soft = mix(bg, accent, 0.50);

    Theme {
        app_bg: bg,
        control_bg: mix_control,
        control_selected_bg: mix_control_selected,
        text_primary,
        text_bright,
        text_secondary,
        tab_dirty_dot: text_bright,
        text_muted,
        text_label,
        text_disabled,
        text_faint,
        status_bar_text: text_label,
        accent_active: accent,
        accent_soft,
        selected_bg,
        contrast_fg: contrast,
        btn_bg: mix_btn_bg,
        danger,
        danger_text,
        danger_text_bright,
        danger_hover,
        warning_gold,
        mute_active: warning,
        solo_active: danger_text,
        measure_label: mix_measure_label,
        tick_label: mix_tick_label,
        grid_sub_beat: mix_grid_sub_beat,
        grid_tick: mix_grid_tick,
        track_bg: mix_track,
        stripe_bg: mix_stripe,
        line_fg: mix_line,
        marquee_fill_alpha: 0.15,
        marquee_stroke_alpha: 0.40,
        // 与 contrast_text 同一把尺子：背景偏亮 → 亮基底（egui Visuals::light）
        dark_mode: dark,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 派生是纯函数：固定输入 → 固定输出（黄金值，防回归）。
    #[test]
    fn derive_dark_golden_values() {
        let t = derive_theme(crate::base::BaseColors::DARK);
        assert_eq!(t.app_bg, Color32::from_rgb(25, 25, 28));
        assert_eq!(t.text_primary, Color32::from_gray(220));
        assert_eq!(t.text_disabled, Color32::from_gray(79));
        // 水印级：220 × 0.2 = 44
        assert_eq!(t.text_faint, Color32::from_gray(44));
        assert_eq!(t.accent_active, Color32::from_rgb(100, 180, 255));
        // 选中底 = 背景混强调色（同色相）：25,25,28 混 (100,180,255) 30%
        assert_eq!(t.selected_bg, Color32::from_rgb(47, 71, 96));
        // 大面积强调填充：同一混合 50%，比 selected_bg 更醒目
        assert_eq!(t.accent_soft, Color32::from_rgb(62, 102, 141));
        assert_eq!(t.danger, Color32::from_rgb(232, 17, 35));
        // 线条统一色 = 背景混主文字 18%：25 + (220-25)×0.18 ≈ 60
        assert_eq!(t.line_fg, Color32::from_rgb(60, 60, 62));
        // hover/选中文字在暗底上应为白
        assert_eq!(t.contrast_fg, Color32::WHITE);
        assert!(t.dark_mode);
    }

    /// 亮色主题：对比色方向、灰阶方向、网格线方向全部正确。
    #[test]
    fn derive_light_directions() {
        let t = derive_theme(crate::base::BaseColors::LIGHT);
        assert!(!t.dark_mode);
        // 亮底上的对比文字应为深色
        assert_eq!(t.contrast_fg, Color32::from_gray(20));
        // 灰阶比主文字浅（亮色主题灰阶 = 主文字向背景插值，而非乘法变暗）
        assert!(t.text_label.r() > t.text_primary.r());
        assert!(t.text_disabled.r() > t.text_label.r());
        assert!(t.text_faint.r() > t.text_disabled.r());
        // 线条色比背景亮/暗方向随主题（亮色主题线条比背景暗）
        assert!(t.line_fg.r() < t.app_bg.r());
        let dark = derive_theme(crate::base::BaseColors::DARK);
        assert!(dark.line_fg.r() > dark.app_bg.r());
    }

    /// 亮色灰阶单调：主文字 → disabled 逐档变浅（与主文字拉开层次，不坍缩成黑）。
    #[test]
    fn derive_light_gray_ladder_monotonic() {
        let lum = |c: Color32| c.r() as i32; // 无彩色系下 r 即亮度
        for (_, base) in crate::base::BaseColors::PRESETS
            .iter()
            .filter(|(_, b)| !derive_theme(*b).dark_mode)
        {
            let t = derive_theme(*base);
            let ladder = [
                t.text_primary,
                t.text_bright,
                t.text_secondary,
                t.text_muted,
                t.text_label,
                t.text_disabled,
                t.text_faint,
            ];
            assert!(
                ladder.windows(2).all(|w| lum(w[0]) <= lum(w[1])),
                "亮色灰阶应单调变浅: {:?} base={:?}",
                ladder,
                base
            );
            // 最弱档与主文字拉开足够差距（>= 40 级），否则亮色下灰字≈黑字
            assert!(lum(ladder[6]) - lum(ladder[0]) >= 40, "base={:?}", base);
        }
    }

    /// 两套 token：亮/暗各自的表面层级阶梯单调（无交叉、无反转）。
    #[test]
    fn derive_surface_ladder_monotonic() {
        let lum = |c: Color32| c.r() as i32; // 无彩色系下 r 即亮度
        let dark = derive_theme(crate::base::BaseColors::DARK);
        // 暗色：压暗两档 < 基底 < 提亮梯度（5/10/15% 单调）；网格次级线为 line_fg 的 alpha 变体，不参与不透明 ladder
        let d = [
            dark.track_bg,
            dark.stripe_bg,
            dark.app_bg,
            dark.control_bg,
            dark.btn_bg,
            dark.line_fg,
        ];
        assert!(d.windows(2).all(|w| lum(w[0]) <= lum(w[1])));
        assert!(dark.line_fg.r() > dark.control_selected_bg.r());
        // 网格次级线与 line_fg 同色相不同 alpha（premultiplied 存储需用 to_srgba_unmultiplied 比较，低 alpha 允许 ±3 舍入）
        let [r, g, b, a] = dark.grid_sub_beat.to_srgba_unmultiplied();
        assert!((r as i16 - dark.line_fg.r() as i16).abs() <= 2);
        assert!((g as i16 - dark.line_fg.g() as i16).abs() <= 2);
        assert!((b as i16 - dark.line_fg.b() as i16).abs() <= 2);
        assert_eq!(a, 110);
        let [r, g, b, a] = dark.grid_tick.to_srgba_unmultiplied();
        assert!((r as i16 - dark.line_fg.r() as i16).abs() <= 3);
        assert!((g as i16 - dark.line_fg.g() as i16).abs() <= 3);
        assert!((b as i16 - dark.line_fg.b() as i16).abs() <= 3);
        assert_eq!(a, 60);

        let light = derive_theme(crate::base::BaseColors::LIGHT);
        // 亮色：全部压暗，幅度阶梯单调（3/5/8/12% 单调），网格线为 alpha 变体
        let l = [
            light.track_bg,
            light.control_selected_bg,
            light.line_fg,
            light.stripe_bg,
            light.btn_bg,
            light.control_bg,
            light.app_bg,
        ];
        assert!(l.windows(2).all(|w| lum(w[0]) <= lum(w[1])));
        let [r, g, b, _] = light.grid_sub_beat.to_srgba_unmultiplied();
        assert!((r as i16 - light.line_fg.r() as i16).abs() <= 2);
        assert!((g as i16 - light.line_fg.g() as i16).abs() <= 2);
        assert!((b as i16 - light.line_fg.b() as i16).abs() <= 2);
        let [r, g, b, _] = light.grid_tick.to_srgba_unmultiplied();
        assert!((r as i16 - light.line_fg.r() as i16).abs() <= 3);
        assert!((g as i16 - light.line_fg.g() as i16).abs() <= 3);
        assert!((b as i16 - light.line_fg.b() as i16).abs() <= 3);
    }

    /// 新增的亮色预设：亮基底、深对比字、网格线压暗方向全部正确。
    #[test]
    fn derive_light_presets_directions() {
        for (_, base) in crate::base::BaseColors::PRESETS
            .iter()
            .filter(|(_, b)| !derive_theme(*b).dark_mode)
        {
            let t = derive_theme(*base);
            assert!(!t.dark_mode, "base={:?}", base);
            assert_eq!(t.contrast_fg, Color32::from_gray(20), "base={:?}", base);
            assert!(t.line_fg.r() < t.app_bg.r(), "base={:?}", base);
        }
    }

    /// 所有预设（涵盖 DJ/影视/开源热门）方向正确：暗底白字、亮底深字， سطح阶梯单调
    #[test]
    fn derive_all_presets_directions() {
        for (name, base) in crate::base::BaseColors::PRESETS {
            let t = derive_theme(base);
            // dark_mode 与背景亮度一致
            if t.dark_mode {
                assert_eq!(t.contrast_fg, Color32::WHITE, "dark preset {name}");
                assert!(t.line_fg.r() > t.app_bg.r(), "dark {name} line_fg > bg");
            } else {
                assert_eq!(t.contrast_fg, Color32::from_gray(20), "light {name}");
                assert!(t.line_fg.r() < t.app_bg.r(), "light {name} line_fg < bg");
            }
            // 主文字灰阶不坍缩
            assert_ne!(t.text_primary, t.text_disabled, "preset {name}");
        }
        assert_eq!(
            crate::base::BaseColors::PRESETS.len(),
            100,
            "预设数量应为 100（18 原有 + 82 新增，参考 GitHub 热门主题）"
        );
    }

    /// Rgba ↔ Color32 往返无损。
    #[test]
    fn rgba_roundtrip() {
        let c = Color32::from_rgb(12, 34, 56);
        assert_eq!(crate::base::Rgba::from_color32(c).to_color32(), c);
    }
}
