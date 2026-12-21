//! `ThemeConfig -> ResolvedTheme`：唯一的主题派生入口。
//!
//! 明度与层级用 OKLCH `L` 算，可读性用 WCAG 对比度反解墨色 L；
//! 所有投影（egui `Theme`、`ui_kit::Palette`、`GpuTheme`、画布）只读这里的结果。

use crate::base::{FIXED_DANGER, FIXED_WARNING, Rgba};
use crate::color::{
    Oklch, contrast_ratio_y, contrast_text_rgba, light_ink_wins, mix_oklab, relative_luminance,
};
use crate::config::{CANVAS_LIGHTNESS_MAX, CANVAS_LIGHTNESS_MIN, ThemeConfig};

// ── 表面阶梯（相对页面底色的 OKLCH L 偏移，按对比度倍率连续缩放）──
//
// 岛（卡片/浮层）永远比外围亮；控件不强制朝同一方向：亮色模式控件压暗、
// 暗色模式控件提亮，让亮色卡片向白靠近时仍有足够的内部明度空间。
#[derive(Clone, Copy)]
struct SurfaceOffsets {
    workspace: f32,
    track: f32,
    stripe: f32,
    bg_elevated: f32,
    btn_bg: f32,
    control_bg: f32,
    surface: f32,
    surface_2: f32,
    surface_3: f32,
    surface_hover: f32,
}

const DARK_OFFSETS: SurfaceOffsets = SurfaceOffsets {
    workspace: -0.040,
    track: -0.048,
    stripe: -0.015,
    bg_elevated: 0.020,
    btn_bg: 0.120,
    control_bg: 0.120,
    surface: 0.047,
    surface_2: 0.120,
    surface_3: 0.145,
    surface_hover: 0.177,
};

const LIGHT_OFFSETS: SurfaceOffsets = SurfaceOffsets {
    workspace: -0.064,
    track: -0.078,
    stripe: -0.015,
    bg_elevated: 0.015,
    btn_bg: -0.024,
    control_bg: -0.024,
    surface: 0.042,
    surface_2: -0.024,
    surface_3: -0.050,
    surface_hover: -0.067,
};

/// 中灰吸附的可行性下限：最坏承载面上主文字至少要达到的对比度（AA 4.5 留余量）。
const MIN_PRIMARY_CONTRAST: f32 = 4.6;

// ── 对比度目标（按 `ThemeConfig::contrast` 缩放，关键文字保留 AA 下限）──
const TARGET_BRIGHT: f32 = 10.5;
const TARGET_PRIMARY: f32 = 12.0;
const TARGET_SECONDARY: f32 = 8.5;
const TARGET_MUTED: f32 = 6.5;
const TARGET_LABEL: f32 = 4.5;
const TARGET_DISABLED: f32 = 2.5;
const TARGET_FAINT: f32 = 1.6;
const TARGET_STATUS: f32 = 6.5;
const TARGET_MEASURE: f32 = 7.0;
const TARGET_TICK: f32 = 3.0;
const TARGET_LINE: f32 = 1.6;
/// 网格墨色目标对比度（比界面分隔线更强一档，给多级透明度留出衰减空间）。
const TARGET_GRID: f32 = 2.0;
/// 原色/指示器强调色目标（非文字只需 ≥3:1，保留更完整的彩度与明度）。
const TARGET_ACCENT_RAW: f32 = 3.2;
const TARGET_ACCENT_TEXT: f32 = 5.0;
const TARGET_DANGER_TEXT: f32 = 4.5;
const TARGET_DANGER_BRIGHT: f32 = 7.0;
const TARGET_WARNING_TEXT: f32 = 4.5;
/// 语义色悬停/按下的混色比例（随对比度连续缩放）。
const SEMANTIC_HOVER_MIX: f32 = 0.14;
const SEMANTIC_STRONG_MIX: f32 = 0.10;
/// 语义色浅底：界面底色与语义原色各半（与 accent_soft 同构）。
const SEMANTIC_SOFT_MIX: f32 = 0.50;

/// 墨色/强调色求解的二分次数（24 次约 0.1 L 的 1/1600 精度，足够 8-bit 输出）。
const SOLVE_ITERS: usize = 24;
/// 不可达目标时钳到极端墨色（保留少量环境染色，色域裁剪会自动去色）。
const INK_CHROMA_MUL: f32 = 0.35;
const MAX_INK_CHROMA: f32 = 0.02;

fn with_alpha(c: Rgba, a: u8) -> Rgba {
    Rgba::new(c.r, c.g, c.b, a)
}

/// 网格线明暗档位（0 = 小节最强，越大越细越淡；最低档仍保证最大缩放的
/// 单 tick 线可辨认）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum GridLevel {
    Measure = 0,
    Half = 1,
    Quarter = 2,
    Eighth = 3,
    Sixteenth = 4,
    ThirtySecond = 5,
    SixtyFourth = 6,
    OneTwentyEighth = 7,
    Tick = 8,
}

impl GridLevel {
    pub const COUNT: usize = 9;
    pub const ALL: [Self; Self::COUNT] = [
        Self::Measure,
        Self::Half,
        Self::Quarter,
        Self::Eighth,
        Self::Sixteenth,
        Self::ThirtySecond,
        Self::SixtyFourth,
        Self::OneTwentyEighth,
        Self::Tick,
    ];
    /// 各档相对网格墨色的 alpha：单调递减，最低档（tick）仍高于背景可辨阈值。
    pub const ALPHA: [u8; Self::COUNT] = [255, 214, 176, 143, 116, 94, 77, 64, 52];

    pub const fn index(self) -> usize {
        self as usize
    }

    pub const fn alpha(self) -> u8 {
        Self::ALPHA[self.index()]
    }
}

fn carrier_ys(carriers: &[Rgba], dark: bool) -> f32 {
    let ys = carriers.iter().map(|&c| relative_luminance(c));
    if dark {
        ys.fold(0.0_f32, f32::max)
    } else {
        ys.fold(1.0_f32, f32::min)
    }
}

/// 各中性表面（强调色着色前）的 OKLCH 布局。
struct NeutralLayout {
    app_bg: Rgba,
    workspace_bg: Rgba,
    track_bg: Rgba,
    stripe_bg: Rgba,
    bg_elevated: Rgba,
    btn_bg: Rgba,
    control_bg: Rgba,
    surface: Rgba,
    surface_2: Rgba,
    surface_3: Rgba,
    surface_hover: Rgba,
}

impl NeutralLayout {
    fn new(l_bg: f32, hue: f32, chroma: f32, dark: bool, contrast: f32) -> Self {
        let o = if dark { DARK_OFFSETS } else { LIGHT_OFFSETS };
        let n = |offset: f32| {
            Oklch::new((l_bg + offset * contrast).clamp(0.0, 1.0), chroma, hue).to_rgba()
        };
        Self {
            app_bg: n(0.0),
            workspace_bg: n(o.workspace),
            track_bg: n(o.track),
            stripe_bg: n(o.stripe),
            bg_elevated: n(o.bg_elevated),
            btn_bg: n(o.btn_bg),
            control_bg: n(o.control_bg),
            surface: n(o.surface),
            surface_2: n(o.surface_2),
            surface_3: n(o.surface_3),
            surface_hover: n(o.surface_hover),
        }
    }

    fn carriers(&self) -> [Rgba; 8] {
        [
            self.app_bg,
            self.bg_elevated,
            self.surface,
            self.surface_2,
            self.surface_3,
            self.surface_hover,
            self.control_bg,
            self.btn_bg,
        ]
    }
}

/// 表面与强调色派生结果（不含文字墨色）：供可行性判断与最终解析共用，避免两套口径。
struct SurfaceDerivation {
    layout: NeutralLayout,
    dark: bool,
    accent: Rgba,
    accent_text: Rgba,
    selected_bg: Rgba,
    control_selected_bg: Rgba,
    accent_soft: Rgba,
    accent_hover: Rgba,
    accent_strong: Rgba,
    on_accent: Rgba,
    contrast_fg: Rgba,
    /// 所有文字承载面（含强调色着色表面）中最坏的相对亮度。
    worst: f32,
}

fn scaled_target(contrast: f32, target: f32, floor: f32) -> f32 {
    (1.0 + (target - 1.0) * contrast).max(floor)
}

fn derive_surfaces(cfg: &ThemeConfig, l_bg: f32) -> SurfaceDerivation {
    let probe = Oklch::new(l_bg, cfg.tint_chroma, cfg.tint_hue).to_rgba();
    let dark = light_ink_wins(relative_luminance(probe));
    let layout = NeutralLayout::new(l_bg, cfg.tint_hue, cfg.tint_chroma, dark, cfg.contrast);
    let neutral_worst = carrier_ys(&layout.carriers(), dark);
    // 原色只服务于按钮/填充/指示器（非文字最低 3:1），保留更满的彩度与明度。
    let accent = solve_ink(
        cfg.accent_hue,
        cfg.accent_chroma,
        dark,
        neutral_worst,
        scaled_target(cfg.contrast, TARGET_ACCENT_RAW, 3.0),
    );
    // 恢复大面积选中底的强调色存在感，同时保留中性表面主导。
    let selected_bg = mix_oklab(layout.app_bg, accent, 0.32);
    let control_selected_bg = mix_oklab(layout.app_bg, accent, 0.28);
    let contrast_fg = contrast_text_rgba(layout.app_bg);
    let mut carriers = layout.carriers().to_vec();
    carriers.push(selected_bg);
    carriers.push(control_selected_bg);
    let worst = carrier_ys(&carriers, dark);
    // 文字档在全部承载面（含选中底）上满足 AA。
    let accent_text = solve_ink(
        cfg.accent_hue,
        cfg.accent_chroma,
        dark,
        worst,
        scaled_target(cfg.contrast, TARGET_ACCENT_TEXT, 4.5),
    );
    let accent_soft = mix_oklab(layout.app_bg, accent, 0.50);
    let accent_hover = mix_oklab(accent, contrast_fg, SEMANTIC_HOVER_MIX * cfg.contrast);
    let accent_strong = mix_oklab(
        accent_hover,
        contrast_fg,
        SEMANTIC_STRONG_MIX * cfg.contrast,
    );
    let on_accent = contrast_text_rgba(accent);
    SurfaceDerivation {
        layout,
        dark,
        accent,
        accent_text,
        selected_bg,
        control_selected_bg,
        accent_soft,
        accent_hover,
        accent_strong,
        on_accent,
        contrast_fg,
        worst,
    }
}

/// 给定底色 L，是否能以某一极性让最坏承载面（含选中底）上的主文字达到 AA 下限。
fn viable_lightness(l: f32, cfg: &ThemeConfig) -> bool {
    let s = derive_surfaces(cfg, l);
    let extreme = if s.dark { 1.0 } else { 0.0 };
    contrast_ratio_y(extreme, s.worst) >= MIN_PRIMARY_CONTRAST
}

/// 中灰吸附：若给定 L 落在“最坏承载面达不到 AA”的区间，吸附到最近的可通过边界。
fn resolve_viable_lightness(raw: f32, cfg: &ThemeConfig) -> f32 {
    use crate::config::{LIGHTNESS_MAX, LIGHTNESS_MIN};
    let l = raw.clamp(LIGHTNESS_MIN, LIGHTNESS_MAX);
    if viable_lightness(l, cfg) {
        return l;
    }
    // 下方（偏暗）边界：找 [MIN, l] 内最后一个可行点（区间内单调：可行 → 不可行）
    let below = if viable_lightness(LIGHTNESS_MIN, cfg) {
        let (mut lo, mut hi) = (LIGHTNESS_MIN, l);
        for _ in 0..SOLVE_ITERS {
            let mid = (lo + hi) * 0.5;
            if viable_lightness(mid, cfg) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        lo
    } else {
        LIGHTNESS_MIN
    };
    // 上方（偏亮）边界：找 [l, MAX] 内第一个可行点（不可行 → 可行）
    let above = if viable_lightness(LIGHTNESS_MAX, cfg) {
        let (mut lo, mut hi) = (l, LIGHTNESS_MAX);
        for _ in 0..SOLVE_ITERS {
            let mid = (lo + hi) * 0.5;
            if viable_lightness(mid, cfg) {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        hi
    } else {
        LIGHTNESS_MAX
    };
    if l - below <= above - l { below } else { above }
}

/// 在固定色相/彩度下反解墨色 L：`dark` 为真求亮墨色（暗底），否则求暗墨色（亮底）。
/// `worst_y` 是所有承载面中最坏（离墨色最近）的相对亮度；不可达时钳到极端墨色。
fn solve_ink(hue: f32, chroma: f32, dark: bool, worst_y: f32, target: f32) -> Rgba {
    let contrast_at = |l: f32| {
        let c = Oklch::new(l, chroma, hue).to_rgba();
        contrast_ratio_y(relative_luminance(c), worst_y)
    };
    if dark {
        if contrast_at(1.0) < target {
            return Oklch::new(1.0, chroma, hue).to_rgba();
        }
        // 亮墨色：对比度随 L 增大 → 找最小可行 L
        let (mut lo, mut hi) = (0.0_f32, 1.0_f32);
        for _ in 0..SOLVE_ITERS {
            let mid = (lo + hi) * 0.5;
            if contrast_at(mid) >= target {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        Oklch::new(hi, chroma, hue).to_rgba()
    } else {
        if contrast_at(0.0) < target {
            return Oklch::new(0.0, chroma, hue).to_rgba();
        }
        // 暗墨色：对比度随 L 增大而下降 → 找最大可行 L
        let (mut lo, mut hi) = (0.0_f32, 1.0_f32);
        for _ in 0..SOLVE_ITERS {
            let mid = (lo + hi) * 0.5;
            if contrast_at(mid) >= target {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        Oklch::new(lo, chroma, hue).to_rgba()
    }
}

fn ink_chroma(tint_chroma: f32) -> f32 {
    (tint_chroma * INK_CHROMA_MUL).min(MAX_INK_CHROMA)
}

/// 完整解析后的主题（所有 token 都是最终 8-bit 颜色；各渲染层只做字段投影）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResolvedTheme {
    /// 界面极性：真 = 亮墨色（暗基底）。
    pub dark_mode: bool,
    /// 中灰吸附后的页面底色 OKLCH L（可能与配置输入不同）。
    pub resolved_lightness: f32,
    /// 画布极性（由 `canvas_lightness` 独立决定，供音符淡化/选中方向使用）。
    pub canvas_dark: bool,

    // ── 中性表面（岛阶梯：全部比 app_bg 亮）──
    pub app_bg: Rgba,
    pub workspace_bg: Rgba,
    pub bg_elevated: Rgba,
    pub surface: Rgba,
    pub surface_2: Rgba,
    pub surface_3: Rgba,
    pub surface_hover: Rgba,
    pub control_bg: Rgba,
    pub control_selected_bg: Rgba,
    pub btn_bg: Rgba,
    pub selected_bg: Rgba,
    pub track_bg: Rgba,
    pub stripe_bg: Rgba,
    pub line_fg: Rgba,
    pub border: Rgba,
    pub border_strong: Rgba,

    // ── 文字灰阶 ──
    pub text_primary: Rgba,
    pub text_bright: Rgba,
    pub text_secondary: Rgba,
    pub text_muted: Rgba,
    pub text_label: Rgba,
    pub text_disabled: Rgba,
    pub text_faint: Rgba,
    pub status_bar_text: Rgba,
    pub tick_label: Rgba,
    pub measure_label: Rgba,

    // ── 强调 / 选中 ──
    /// 原色/指示器/实色按钮用（非文字场景）。
    pub accent: Rgba,
    /// 强调色文字档（全部承载面满足 AA）。
    pub accent_text: Rgba,
    /// 实心强调填充（bg 混 accent 50%，供老 Theme.accent_soft 语义）。
    pub accent_soft: Rgba,
    /// 实色强调按钮悬停色。
    pub accent_hover: Rgba,
    /// 强调色强强调/按下档。
    pub accent_strong: Rgba,
    /// 半透明强调底（Palette accent_soft 语义）。
    pub accent_soft_tint: Rgba,
    pub accent_border: Rgba,
    pub on_accent: Rgba,
    pub contrast_fg: Rgba,

    // ── 语义色 ──
    /// 危险原色（指示器/实色按钮/填充）。
    pub danger: Rgba,
    /// 危险色文字档（满足 AA）。
    pub danger_text: Rgba,
    pub danger_text_bright: Rgba,
    /// 实色危险按钮悬停色。
    pub danger_hover: Rgba,
    /// 危险色浅底。
    pub danger_soft: Rgba,
    pub on_danger: Rgba,
    /// 警告原色（指示器/标记）。
    pub warning: Rgba,
    /// 警告色文字档（满足 AA）。
    pub warning_text: Rgba,
    /// 实色警告按钮悬停色。
    pub warning_hover: Rgba,
    /// 警告色浅底。
    pub warning_soft: Rgba,
    pub on_warning: Rgba,
    pub mute_active: Rgba,
    pub solo_active: Rgba,

    // ── 标尺 / 网格 ──
    /// 网格线明暗阶梯（索引见 [`GridLevel`]）。
    pub grid: [Rgba; GridLevel::COUNT],
    pub marquee_fill_alpha: f32,
    pub marquee_stroke_alpha: f32,
    /// 统一悬停混合比例（由 `contrast` 连续缩放）。
    pub hover_mix: f32,
    /// 统一按下混合比例（由 `contrast` 连续缩放）。
    pub pressed_mix: f32,

    // ── 编辑画布（独立明度）──
    pub key_white: Rgba,
    pub key_black: Rgba,
    pub center_line: Rgba,
}

impl ResolvedTheme {
    /// 从配置解析完整主题。纯函数，只在设置切换时调用。
    pub fn from_config(config: &ThemeConfig) -> Self {
        let cfg = config.sanitize();
        let hue = cfg.tint_hue;
        let chroma = cfg.tint_chroma;
        let l_bg = resolve_viable_lightness(cfg.lightness, &cfg);
        let surf = derive_surfaces(&cfg, l_bg);
        let layout = &surf.layout;
        let dark = surf.dark;
        let accent = surf.accent;
        let accent_text = surf.accent_text;
        let selected_bg = surf.selected_bg;
        let control_selected_bg = surf.control_selected_bg;
        let accent_soft = surf.accent_soft;
        let accent_hover = surf.accent_hover;
        let accent_strong = surf.accent_strong;
        let on_accent = surf.on_accent;
        let contrast_fg = surf.contrast_fg;
        let worst = surf.worst;

        let scaled = |t: f32| 1.0 + (t - 1.0) * cfg.contrast;
        // 关键文字不低于 AA 4.5:1
        let scaled_floor = |t: f32, floor: f32| scaled(t).max(floor);

        // 3) 文字灰阶：带少量环境染色的墨色按目标对比度反解
        let ink_c = ink_chroma(chroma);
        let ink = |target: f32| solve_ink(hue, ink_c, dark, worst, target);
        let text_primary = ink(scaled_floor(TARGET_PRIMARY, 4.5));
        let text_bright = ink(scaled_floor(TARGET_BRIGHT, 4.5));
        let text_secondary = ink(scaled_floor(TARGET_SECONDARY, 4.5));
        let text_muted = ink(scaled_floor(TARGET_MUTED, 4.5));
        let text_label = ink(scaled_floor(TARGET_LABEL, 4.5));
        let text_disabled = ink(scaled(TARGET_DISABLED));
        let text_faint = ink(scaled(TARGET_FAINT));
        let status_bar_text = ink(scaled_floor(TARGET_STATUS, 4.5));
        let measure_label = ink(scaled_floor(TARGET_MEASURE, 4.5));
        let tick_label = ink(scaled(TARGET_TICK));

        // 4) 线条：低对比墨色（方向跟随极性），网格用同色不同 alpha
        let line_fg = solve_ink(
            hue,
            (ink_c * 0.7).min(MAX_INK_CHROMA),
            dark,
            worst,
            scaled(TARGET_LINE),
        );
        let grid_ink = solve_ink(
            hue,
            (ink_c * 0.7).min(MAX_INK_CHROMA),
            dark,
            worst,
            scaled(TARGET_GRID),
        );
        let grid = GridLevel::ALL.map(|level| with_alpha(grid_ink, level.alpha()));

        // 5) 边框 / 半透明强调色（RGB 取主文字/强调色，alpha 随极性两档并按对比度缩放）
        let scale_alpha = |a: u8| (a as f32 * cfg.contrast).round().clamp(0.0, 255.0) as u8;
        let border = with_alpha(text_primary, scale_alpha(if dark { 17 } else { 20 }));
        let border_strong = with_alpha(text_primary, scale_alpha(if dark { 33 } else { 41 }));
        let accent_soft_tint = with_alpha(accent, scale_alpha(if dark { 36 } else { 26 }));
        let accent_border = with_alpha(accent, scale_alpha(if dark { 140 } else { 133 }));

        // 6) 语义色：原色固定，按用途拆出文字/悬停/浅底/实底文字；文字档按对比度反解
        let danger_ok = Oklch::from_rgba(FIXED_DANGER);
        let warning_ok = Oklch::from_rgba(FIXED_WARNING);
        let danger_text = solve_ink(
            danger_ok.h,
            danger_ok.c,
            dark,
            worst,
            scaled_floor(TARGET_DANGER_TEXT, 4.5),
        );
        let danger_text_bright = solve_ink(
            danger_ok.h,
            danger_ok.c,
            dark,
            worst,
            scaled_floor(TARGET_DANGER_BRIGHT, 4.5),
        );
        let warning_text = solve_ink(
            warning_ok.h,
            warning_ok.c,
            dark,
            worst,
            scaled_floor(TARGET_WARNING_TEXT, 4.5),
        );
        let hover_mix = SEMANTIC_HOVER_MIX * cfg.contrast;
        let danger_hover = mix_oklab(FIXED_DANGER, contrast_fg, hover_mix);
        let warning_hover = mix_oklab(FIXED_WARNING, contrast_fg, hover_mix);
        let danger_soft = mix_oklab(layout.app_bg, FIXED_DANGER, SEMANTIC_SOFT_MIX);
        let warning_soft = mix_oklab(layout.app_bg, FIXED_WARNING, SEMANTIC_SOFT_MIX);
        let on_danger = contrast_text_rgba(FIXED_DANGER);
        let on_warning = contrast_text_rgba(FIXED_WARNING);

        // 7) 画布子主题：只由 canvas_lightness + 染色/色相决定
        let canvas_l = cfg
            .canvas_lightness
            .clamp(CANVAS_LIGHTNESS_MIN, CANVAS_LIGHTNESS_MAX);
        let canvas_bg = Oklch::new(canvas_l, chroma, hue).to_rgba();
        let canvas_dark = light_ink_wins(relative_luminance(canvas_bg));
        let (key_white_l, key_black_l, center_l) = if canvas_dark {
            (
                canvas_l + (1.0 - canvas_l) * 0.78,
                (canvas_l + (1.0 - canvas_l) * 0.08).max(0.26),
                canvas_l + (1.0 - canvas_l) * 0.28,
            )
        } else {
            // 亮色画布：白键贴亮底、黑键用中深灰（不刺眼）
            (
                canvas_l + (1.0 - canvas_l) * 0.55,
                canvas_l * 0.42,
                canvas_l + (0.10 - canvas_l) * 0.28,
            )
        };
        let canvas_c = (chroma * 0.7).min(0.03);
        let key_white = Oklch::new(key_white_l.clamp(0.0, 1.0), chroma, hue).to_rgba();
        let key_black = Oklch::new(key_black_l.clamp(0.0, 1.0), chroma, hue).to_rgba();
        let center_line = with_alpha(
            Oklch::new(center_l.clamp(0.0, 1.0), canvas_c, hue).to_rgba(),
            153,
        );

        Self {
            dark_mode: dark,
            resolved_lightness: l_bg,
            canvas_dark,
            app_bg: layout.app_bg,
            workspace_bg: layout.workspace_bg,
            bg_elevated: layout.bg_elevated,
            surface: layout.surface,
            surface_2: layout.surface_2,
            surface_3: layout.surface_3,
            surface_hover: layout.surface_hover,
            control_bg: layout.control_bg,
            control_selected_bg,
            btn_bg: layout.btn_bg,
            selected_bg,
            track_bg: layout.track_bg,
            stripe_bg: layout.stripe_bg,
            line_fg,
            border,
            border_strong,
            text_primary,
            text_bright,
            text_secondary,
            text_muted,
            text_label,
            text_disabled,
            text_faint,
            status_bar_text,
            tick_label,
            measure_label,
            accent,
            accent_text,
            accent_soft,
            accent_hover,
            accent_strong,
            accent_soft_tint,
            accent_border,
            on_accent,
            contrast_fg,
            danger: FIXED_DANGER,
            danger_text,
            danger_text_bright,
            danger_hover,
            danger_soft,
            on_danger,
            warning: FIXED_WARNING,
            warning_text,
            warning_hover,
            warning_soft,
            on_warning,
            mute_active: FIXED_WARNING,
            solo_active: FIXED_DANGER,
            grid,
            marquee_fill_alpha: 0.15,
            marquee_stroke_alpha: 0.40,
            hover_mix: (if dark { 0.12 } else { 0.06 }) * cfg.contrast,
            pressed_mix: (if dark { 0.24 } else { 0.10 }) * cfg.contrast,
            key_white,
            key_black,
            center_line,
        }
    }
}

impl ThemeConfig {
    /// 解析为完整主题（等价于 `ResolvedTheme::from_config(self)`）。
    pub fn resolve(&self) -> ResolvedTheme {
        ResolvedTheme::from_config(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::contrast_ratio;

    fn carriers(res: &ResolvedTheme) -> [Rgba; 10] {
        [
            res.app_bg,
            res.bg_elevated,
            res.surface,
            res.surface_2,
            res.surface_3,
            res.surface_hover,
            res.control_bg,
            res.btn_bg,
            res.selected_bg,
            res.control_selected_bg,
        ]
    }

    fn min_contrast_on_carriers(fg: Rgba, res: &ResolvedTheme) -> f32 {
        carriers(res)
            .iter()
            .map(|&bg| contrast_ratio(fg, bg))
            .fold(f32::INFINITY, f32::min)
    }

    fn neutral_carriers(res: &ResolvedTheme) -> [Rgba; 8] {
        [
            res.app_bg,
            res.bg_elevated,
            res.surface,
            res.surface_2,
            res.surface_3,
            res.surface_hover,
            res.control_bg,
            res.btn_bg,
        ]
    }

    fn min_contrast_on_neutral(fg: Rgba, res: &ResolvedTheme) -> f32 {
        neutral_carriers(res)
            .iter()
            .map(|&bg| contrast_ratio(fg, bg))
            .fold(f32::INFINITY, f32::min)
    }

    #[test]
    fn graphite_defaults_are_dark_with_aa_text_and_islands() {
        let res = ResolvedTheme::from_config(&ThemeConfig::GRAPHITE);
        assert!(res.dark_mode);
        assert_eq!(res.resolved_lightness, ThemeConfig::GRAPHITE.lightness);
        // 岛阶梯：全部朝亮端
        let l = |c: Rgba| Oklch::from_rgba(c).l;
        assert!(l(res.workspace_bg) < l(res.app_bg));
        assert!(l(res.bg_elevated) > l(res.app_bg));
        assert!(l(res.surface) > l(res.bg_elevated));
        assert!(l(res.surface_2) > l(res.surface));
        assert!(l(res.surface_3) > l(res.surface_2));
        assert!(l(res.surface_hover) > l(res.surface_3));
        assert_eq!(res.control_bg, res.surface_2);
        // 文字可读性
        assert!(
            min_contrast_on_carriers(res.text_primary, &res) >= 4.45,
            "primary {:?}",
            min_contrast_on_carriers(res.text_primary, &res)
        );
        assert!(min_contrast_on_carriers(res.text_label, &res) >= 4.4);
        assert!(
            min_contrast_on_neutral(res.accent, &res) >= 2.9,
            "raw accent contrast {}",
            min_contrast_on_neutral(res.accent, &res)
        );
        assert!(min_contrast_on_carriers(res.accent_text, &res) >= 4.4);
        assert!(contrast_ratio(res.on_accent, res.accent) >= 4.4);
        assert_eq!(res.contrast_fg, Rgba::new(255, 255, 255, 255));
    }

    #[test]
    fn paper_light_theme_has_dark_ink_and_lighter_cards() {
        let res = ResolvedTheme::from_config(&ThemeConfig::PAPER);
        assert!(!res.dark_mode);
        let l = |c: Rgba| Oklch::from_rgba(c).l;
        assert!(l(res.workspace_bg) < l(res.app_bg));
        assert!(l(res.surface) > l(res.app_bg));
        // 亮色：卡片向白靠近，控件压暗，悬停继续压暗
        assert!(l(res.surface_2) < l(res.app_bg));
        assert!(l(res.surface_3) < l(res.surface_2));
        assert!(l(res.surface_hover) < l(res.surface_3));
        assert!(l(res.surface_3) <= 1.0);
        assert!(min_contrast_on_carriers(res.text_primary, &res) >= 4.45);
        assert_eq!(res.contrast_fg, Rgba::new(0, 0, 0, 255));
    }

    #[test]
    fn graphite_reference_hierarchy_matches_light_and_dark_targets() {
        let close = |actual: Rgba, target: (u8, u8, u8), name: &str| {
            let ok = (actual.r as i16 - target.0 as i16).abs() <= 2
                && (actual.g as i16 - target.1 as i16).abs() <= 2
                && (actual.b as i16 - target.2 as i16).abs() <= 2;
            assert!(
                ok,
                "{name}: 期望 #{:02X}{:02X}{:02X}，实际 #{:02X}{:02X}{:02X}",
                target.0, target.1, target.2, actual.r, actual.g, actual.b
            );
        };
        let dark = ResolvedTheme::from_config(&ThemeConfig::GRAPHITE);
        close(dark.workspace_bg, (0x10, 0x10, 0x10), "暗色工作区");
        close(dark.app_bg, (0x19, 0x19, 0x19), "暗色页面");
        close(dark.surface, (0x24, 0x24, 0x24), "暗色卡片");
        close(dark.control_bg, (0x36, 0x36, 0x36), "暗色控件");
        close(dark.surface_hover, (0x45, 0x45, 0x45), "暗色悬停");

        let light_cfg = ThemeConfig {
            lightness: 0.937,
            canvas_lightness: 0.937,
            ..ThemeConfig::GRAPHITE
        };
        let light = ResolvedTheme::from_config(&light_cfg);
        close(light.workspace_bg, (0xD5, 0xD5, 0xD5), "亮色工作区");
        close(light.app_bg, (0xEA, 0xEA, 0xEA), "亮色页面");
        close(light.surface, (0xF8, 0xF8, 0xF8), "亮色卡片");
        close(light.control_bg, (0xE2, 0xE2, 0xE2), "亮色控件");
        close(light.surface_hover, (0xD4, 0xD4, 0xD4), "亮色悬停");
    }

    #[test]
    fn mid_gray_lightness_snaps_out_of_dead_band() {
        for raw in [0.52, 0.54, 0.56] {
            let cfg = ThemeConfig {
                lightness: raw,
                ..ThemeConfig::GRAPHITE
            };
            let res = ResolvedTheme::from_config(&cfg);
            assert!(
                (res.resolved_lightness - raw).abs() > 0.01,
                "中灰 {raw} 应被吸附，实际 {}",
                res.resolved_lightness
            );
            assert!(min_contrast_on_carriers(res.text_primary, &res) >= 4.45);
            assert!(min_contrast_on_carriers(res.text_label, &res) >= 4.4);
        }
        // 可行业远离中灰时不吸附
        for ok in [0.20, 0.35, 0.70, 0.90] {
            let cfg = ThemeConfig {
                lightness: ok,
                ..ThemeConfig::GRAPHITE
            };
            let res = ResolvedTheme::from_config(&cfg);
            assert!((res.resolved_lightness - ok).abs() < 1e-4, "L={ok}");
        }
    }

    #[test]
    fn contrast_multiplier_changes_hierarchy_but_not_aa_floor() {
        let low = ThemeConfig {
            contrast: 0.75,
            ..ThemeConfig::GRAPHITE
        };
        let high = ThemeConfig {
            contrast: 1.35,
            ..ThemeConfig::GRAPHITE
        };
        let a = ResolvedTheme::from_config(&low);
        let b = ResolvedTheme::from_config(&high);
        assert!(min_contrast_on_carriers(a.text_primary, &a) >= 4.45);
        assert!(
            contrast_ratio(b.text_primary, b.app_bg) >= contrast_ratio(a.text_primary, a.app_bg)
        );
        assert!(contrast_ratio(a.text_label, a.app_bg) < contrast_ratio(b.text_label, b.app_bg));
        // 对比度同时拉开背景层级、控件与悬停间隙
        let lv = |x: Rgba| Oklch::from_rgba(x).l;
        let gaps = |r: &ResolvedTheme| {
            (
                (lv(r.surface) - lv(r.app_bg)).abs(),
                (lv(r.surface_2) - lv(r.app_bg)).abs(),
                (lv(r.surface_hover) - lv(r.surface_2)).abs(),
            )
        };
        let (a_surface, a_control, a_hover) = gaps(&a);
        let (b_surface, b_control, b_hover) = gaps(&b);
        assert!(b_surface > a_surface, "卡片层级应随对比度拉开");
        assert!(b_control > a_control, "控件层级应随对比度拉开");
        assert!(b_hover > a_hover, "悬停间隙应随对比度拉开");
        assert!(a.hover_mix < b.hover_mix && a.pressed_mix < b.pressed_mix);
        // 层级顺序仍保持：primary >= bright >= secondary >= muted >= label >= disabled >= faint
        for r in [a, b] {
            let c = |x: Rgba| contrast_ratio(x, r.app_bg);
            assert!(c(r.text_primary) >= c(r.text_bright) - 0.05);
            assert!(c(r.text_bright) >= c(r.text_secondary) - 0.05);
            assert!(c(r.text_secondary) >= c(r.text_muted) - 0.05);
            assert!(c(r.text_muted) >= c(r.text_label) - 0.05);
            assert!(c(r.text_label) >= c(r.text_disabled) - 0.05);
            assert!(c(r.text_disabled) >= c(r.text_faint) - 0.05);
        }
    }

    #[test]
    fn canvas_lightness_is_independent_from_ui_polarity() {
        let cfg = ThemeConfig {
            canvas_lightness: 0.90,
            ..ThemeConfig::GRAPHITE
        };
        let res = ResolvedTheme::from_config(&cfg);
        assert!(res.dark_mode, "界面仍为暗色");
        assert!(!res.canvas_dark, "画布独立为亮色");
        let l = |c: Rgba| Oklch::from_rgba(c).l;
        assert!(l(res.key_white) > l(res.key_black));

        let cfg = ThemeConfig {
            canvas_lightness: 0.14,
            ..ThemeConfig::PAPER
        };
        let res = ResolvedTheme::from_config(&cfg);
        assert!(!res.dark_mode, "界面仍为亮色");
        assert!(res.canvas_dark, "画布独立为暗色");
        let l = |c: Rgba| Oklch::from_rgba(c).l;
        assert!(l(res.key_white) > l(res.key_black));
        // 黑键不能接近纯黑（柔和深灰）
        assert!(relative_luminance(res.key_black) > 0.01);
    }

    #[test]
    fn accent_family_follows_config_hue() {
        let blue = ThemeConfig {
            accent_hue: 250.0,
            accent_chroma: 0.15,
            ..ThemeConfig::GRAPHITE
        };
        let red = ThemeConfig {
            accent_hue: 25.0,
            accent_chroma: 0.15,
            ..ThemeConfig::GRAPHITE
        };
        let a = Oklch::from_rgba(ResolvedTheme::from_config(&blue).accent);
        let b = Oklch::from_rgba(ResolvedTheme::from_config(&red).accent);
        assert!((a.h - 250.0).abs() < 12.0, "blue hue {}", a.h);
        assert!((b.h - 25.0).abs() < 12.0, "red hue {}", b.h);
        assert!(a.c > 0.05 && b.c > 0.05);
    }

    #[test]
    fn accent_reference_ratios_and_text_separation() {
        for cfg in [ThemeConfig::GRAPHITE, ThemeConfig::PAPER] {
            let r = ResolvedTheme::from_config(&cfg);
            assert_eq!(
                r.selected_bg,
                mix_oklab(r.app_bg, r.accent, 0.32),
                "普通选中底染色应为 32%"
            );
            assert_eq!(
                r.control_selected_bg,
                mix_oklab(r.app_bg, r.accent, 0.28),
                "控件选中底染色应为 28%"
            );
            assert_eq!(
                r.accent_soft,
                mix_oklab(r.app_bg, r.accent, 0.50),
                "强调色实心填充应为 50%"
            );
            assert!(
                min_contrast_on_neutral(r.accent, &r) >= 2.9,
                "原色/指示器至少满足 3:1 非文字对比度"
            );
            assert!(
                min_contrast_on_carriers(r.accent_text, &r) >= 4.4,
                "强调文字在全部承载面（含选中底）上满足 AA"
            );
            assert!(contrast_ratio(r.on_accent, r.accent) >= 4.4);
        }
    }

    #[test]
    fn semantic_families_keep_raw_colors_and_readable_text() {
        for cfg in [ThemeConfig::GRAPHITE, ThemeConfig::PAPER] {
            let r = ResolvedTheme::from_config(&cfg);
            assert_eq!(r.danger, FIXED_DANGER, "危险原色保持固定鲜红");
            assert_eq!(r.warning, FIXED_WARNING, "警告原色保持固定鲜金");
            assert_eq!(r.mute_active, FIXED_WARNING);
            assert_eq!(r.solo_active, FIXED_DANGER);
            for (name, text) in [
                ("danger_text", r.danger_text),
                ("danger_text_bright", r.danger_text_bright),
                ("warning_text", r.warning_text),
            ] {
                assert!(
                    min_contrast_on_carriers(text, &r) >= 4.4,
                    "{name} 在全部承载面应满足 AA，实际 {}",
                    min_contrast_on_carriers(text, &r)
                );
            }
            assert!(contrast_ratio(r.on_danger, r.danger) >= 4.4);
            assert!(contrast_ratio(r.on_warning, r.warning) >= 4.4);
            assert_eq!(r.danger_soft, mix_oklab(r.app_bg, r.danger, 0.50));
            assert_eq!(r.warning_soft, mix_oklab(r.app_bg, r.warning, 0.50));
            assert_ne!(r.danger_hover, r.danger, "悬停色应区别于原色");
            assert_ne!(r.warning_hover, r.warning);
        }
        // 同色相下文字档不再是高饱和原色本身
        let dark = ResolvedTheme::from_config(&ThemeConfig::GRAPHITE);
        assert_ne!(dark.danger_text, dark.danger);
        assert_ne!(dark.warning_text, dark.warning);
        // 电平表等指示器使用的原色在深/浅主题都相同
        let light_cfg = ThemeConfig {
            lightness: 0.937,
            canvas_lightness: 0.937,
            ..ThemeConfig::GRAPHITE
        };
        let light = ResolvedTheme::from_config(&light_cfg);
        assert_eq!(light.danger, dark.danger);
        assert_eq!(light.warning, dark.warning);
    }

    /// 参数扫描：任意明度/色相/染色/对比度组合都必须满足不变量。
    #[test]
    fn parameter_sweep_invariants() {
        let lightnesses = [
            0.10, 0.18, 0.26, 0.34, 0.42, 0.50, 0.62, 0.70, 0.80, 0.937, 0.95,
        ];
        let hues = [0.0, 110.0, 250.0, 330.0];
        let chromas = [0.0, 0.03, 0.08];
        let contrasts = [0.8, 1.0, 1.3];
        let mut checked = 0;
        for l in lightnesses {
            for h in hues {
                for c in chromas {
                    for k in contrasts {
                        let cfg = ThemeConfig {
                            lightness: l,
                            tint_hue: h,
                            tint_chroma: c,
                            contrast: k,
                            accent_hue: (h + 140.0) % 360.0,
                            accent_chroma: 0.16,
                            canvas_lightness: l,
                        };
                        let r = ResolvedTheme::from_config(&cfg);
                        checked += 1;
                        assert!((0.10..=0.95).contains(&r.resolved_lightness));
                        assert!(r.dark_mode == light_ink_wins(relative_luminance(r.app_bg)));
                        // 极性一致的前景色
                        assert_eq!(
                            r.contrast_fg,
                            if r.dark_mode {
                                Rgba::new(255, 255, 255, 255)
                            } else {
                                Rgba::new(0, 0, 0, 255)
                            }
                        );
                        assert!(
                            min_contrast_on_carriers(r.text_primary, &r) >= 4.4,
                            "L={l} h={h} c={c} k={k} primary contrast {}",
                            min_contrast_on_carriers(r.text_primary, &r)
                        );
                        assert!(
                            min_contrast_on_carriers(r.text_label, &r) >= 4.3,
                            "L={l} h={h} c={c} k={k} label contrast {}",
                            min_contrast_on_carriers(r.text_label, &r)
                        );
                        assert!(
                            min_contrast_on_neutral(r.accent, &r) >= 2.85,
                            "L={l} h={h} c={c} k={k} accent contrast {}",
                            min_contrast_on_neutral(r.accent, &r)
                        );
                        assert!(
                            min_contrast_on_carriers(r.accent_text, &r) >= 4.4,
                            "L={l} h={h} c={c} k={k} accent_text contrast {}",
                            min_contrast_on_carriers(r.accent_text, &r)
                        );
                        assert!(
                            contrast_ratio(r.on_accent, r.accent) >= 4.3,
                            "L={l} h={h} c={c} k={k} on_accent {}",
                            contrast_ratio(r.on_accent, r.accent)
                        );
                        assert!(
                            min_contrast_on_carriers(r.danger_text, &r) >= 4.4,
                            "L={l} h={h} c={c} k={k} danger_text {}",
                            min_contrast_on_carriers(r.danger_text, &r)
                        );
                        assert!(
                            min_contrast_on_carriers(r.warning_text, &r) >= 4.4,
                            "L={l} h={h} c={c} k={k} warning_text {}",
                            min_contrast_on_carriers(r.warning_text, &r)
                        );
                        // 岛永远比外围亮；控件方向随极性：暗色更亮、亮色更暗
                        let lv = |x: Rgba| Oklch::from_rgba(x).l;
                        assert!(lv(r.surface) > lv(r.app_bg) - 0.004, "L={l} h={h} c={c}");
                        assert!(lv(r.bg_elevated) > lv(r.app_bg) - 0.004);
                        assert!(lv(r.workspace_bg) < lv(r.app_bg) + 0.002);
                        if r.dark_mode {
                            assert!(lv(r.surface_2) > lv(r.surface) - 0.004);
                            assert!(lv(r.surface_3) >= lv(r.surface_2) - 0.004);
                            assert!(lv(r.surface_hover) >= lv(r.surface_3) - 0.004);
                        } else {
                            assert!(lv(r.surface_2) < lv(r.app_bg) + 0.004);
                            assert!(lv(r.surface_3) <= lv(r.surface_2) + 0.004);
                            assert!(lv(r.surface_hover) <= lv(r.surface_3) + 0.004);
                        }
                        // 画布键色白 > 黑
                        assert!(
                            relative_luminance(r.key_white) > relative_luminance(r.key_black),
                            "L={l} h={h} c={c} k={k} keys"
                        );
                        assert!(r.marquee_fill_alpha > 0.0 && r.marquee_stroke_alpha > 0.0);
                    }
                }
            }
        }
        assert_eq!(checked, 11 * 4 * 3 * 3);
    }
}
