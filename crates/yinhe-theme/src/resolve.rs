//! `ThemeConfig -> ResolvedTheme`：唯一的主题派生入口。
//!
//! 明度与层级用 OKLCH `L` 算，可读性用 WCAG 对比度反解墨色 L；
//! 所有投影（egui `Theme`、`ui_kit::Palette`、`GpuTheme`、画布）只读这里的结果。

use crate::base::{FIXED_DANGER, FIXED_WARNING, Rgba};
use crate::color::{
    Oklch, contrast_ratio_y, contrast_text_rgba, light_ink_wins, mix_oklab, relative_luminance,
};
use crate::config::{CANVAS_LIGHTNESS_MAX, CANVAS_LIGHTNESS_MIN, ThemeConfig, ThemeMode};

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

fn derive_surfaces(cfg: &ThemeConfig, l_bg: f32, dark: bool) -> SurfaceDerivation {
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

/// 给定底色 L 与明暗模式，是否能让最坏承载面（含选中底）上的主文字达到 AA 下限。
fn viable_lightness(l: f32, cfg: &ThemeConfig, dark: bool) -> bool {
    let s = derive_surfaces(cfg, l, dark);
    let extreme = if dark { 1.0 } else { 0.0 };
    contrast_ratio_y(extreme, s.worst) >= MIN_PRIMARY_CONTRAST
}

/// 模式内可读性吸附：暗色模式保留 [min, l] 内最高可行点，亮色模式保留 [l, max] 内最低可行点。
fn resolve_viable_lightness(raw: f32, cfg: &ThemeConfig, mode: ThemeMode) -> f32 {
    let (min, max) = mode.lightness_bounds();
    let dark = mode.is_dark();
    let l = raw.clamp(min, max);
    if viable_lightness(l, cfg, dark) {
        return l;
    }
    if dark {
        // 暗色：可行区在偏低端，二分找 [min, l] 内最后一个可行点。
        if !viable_lightness(min, cfg, dark) {
            return min;
        }
        let (mut lo, mut hi) = (min, l);
        for _ in 0..SOLVE_ITERS {
            let mid = (lo + hi) * 0.5;
            if viable_lightness(mid, cfg, dark) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        lo
    } else {
        // 亮色：可行区在偏高端，二分找 [l, max] 内第一个可行点。
        if !viable_lightness(max, cfg, dark) {
            return max;
        }
        let (mut lo, mut hi) = (l, max);
        for _ in 0..SOLVE_ITERS {
            let mid = (lo + hi) * 0.5;
            if viable_lightness(mid, cfg, dark) {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        hi
    }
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
    /// 可读性吸附后的页面底色 OKLCH L（可能与配置输入不同）。
    pub resolved_lightness: f32,
    /// 解析后的画布明度（显式配置或跟随界面）。
    pub resolved_canvas_lightness: f32,
    /// 画布极性（由画布明度独立决定，供音符淡化/选中方向使用）。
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
    /// 从配置与明暗模式解析完整主题。纯函数，只在设置切换时调用。
    pub fn from_config(config: &ThemeConfig, mode: ThemeMode) -> Self {
        let cfg = config.sanitize();
        let hue = cfg.tint_hue;
        let chroma = cfg.tint_chroma;
        let slot = *cfg.slot(mode);
        let l_bg = resolve_viable_lightness(slot.lightness, &cfg, mode);
        let dark = mode.is_dark();
        let surf = derive_surfaces(&cfg, l_bg, dark);
        let layout = &surf.layout;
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

        // 7) 画布子主题：显式明度，None 跟随当前界面解析明度；色调仍取环境染色
        let canvas_l = slot
            .canvas_lightness
            .map(|v| v.clamp(CANVAS_LIGHTNESS_MIN, CANVAS_LIGHTNESS_MAX))
            .unwrap_or(l_bg);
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
            resolved_canvas_lightness: canvas_l,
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
    /// 按明暗模式解析为完整主题。
    pub fn resolve(&self, mode: ThemeMode) -> ResolvedTheme {
        ResolvedTheme::from_config(self, mode)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::contrast_ratio;
    use crate::config::{CONTRAST_MAX, DARK_LIGHTNESS_MAX, LIGHT_LIGHTNESS_MIN, ThemeLightness};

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
        let res = ThemeConfig::GRAPHITE.resolve(ThemeMode::Dark);
        assert!(res.dark_mode);
        assert_eq!(res.resolved_lightness, ThemeConfig::GRAPHITE.dark.lightness);
        // 暗色：岛向亮端展开，控件比所在卡片更亮，悬停继续提亮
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
        let res = ThemeConfig::PAPER.resolve(ThemeMode::Light);
        assert!(!res.dark_mode);
        assert_eq!(res.resolved_lightness, ThemeConfig::PAPER.light.lightness);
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
        let dark = ThemeConfig::GRAPHITE.resolve(ThemeMode::Dark);
        close(dark.workspace_bg, (0x10, 0x10, 0x10), "暗色工作区");
        close(dark.app_bg, (0x19, 0x19, 0x19), "暗色页面");
        close(dark.surface, (0x24, 0x24, 0x24), "暗色卡片");
        close(dark.control_bg, (0x36, 0x36, 0x36), "暗色控件");
        close(dark.surface_hover, (0x45, 0x45, 0x45), "暗色悬停");

        let light_cfg = ThemeConfig {
            light: ThemeLightness::follow(0.937),
            ..ThemeConfig::GRAPHITE
        };
        let light = light_cfg.resolve(ThemeMode::Light);
        close(light.workspace_bg, (0xD5, 0xD5, 0xD5), "亮色工作区");
        close(light.app_bg, (0xEA, 0xEA, 0xEA), "亮色页面");
        close(light.surface, (0xF8, 0xF8, 0xF8), "亮色卡片");
        close(light.control_bg, (0xE2, 0xE2, 0xE2), "亮色控件");
        close(light.surface_hover, (0xD4, 0xD4, 0xD4), "亮色悬停");
    }

    #[test]
    fn theme_mode_separates_polarity_and_remembers_each_slot() {
        let cfg = ThemeConfig {
            light: ThemeLightness {
                lightness: 0.80,
                canvas_lightness: None,
            },
            dark: ThemeLightness {
                lightness: 0.30,
                canvas_lightness: Some(0.15),
            },
            ..ThemeConfig::GRAPHITE
        };
        let light = cfg.resolve(ThemeMode::Light);
        let dark = cfg.resolve(ThemeMode::Dark);
        assert!(!light.dark_mode);
        assert!(dark.dark_mode);
        assert_eq!(light.resolved_lightness, 0.80);
        assert_eq!(dark.resolved_lightness, 0.30);
        // None 明确跟随当前界面；Some 独立于界面
        assert_eq!(light.resolved_canvas_lightness, 0.80);
        assert_eq!(dark.resolved_canvas_lightness, 0.15);
        assert!(!light.canvas_dark);
        assert!(dark.canvas_dark);
        // 同一配置切换模式不需要改动配置本身
        assert_eq!(cfg.light.lightness, 0.80);
        assert_eq!(cfg.dark.lightness, 0.30);
    }

    #[test]
    fn mode_ranges_exclude_middle_gray_and_presets_do_not_snap() {
        let cfg = ThemeConfig {
            light: ThemeLightness::follow(0.5),
            dark: ThemeLightness::follow(0.5),
            ..ThemeConfig::GRAPHITE
        }
        .sanitize();
        assert_eq!(cfg.light.lightness, LIGHT_LIGHTNESS_MIN);
        assert_eq!(cfg.dark.lightness, DARK_LIGHTNESS_MAX);
        for (name, preset) in ThemeConfig::PRESETS {
            for mode in [ThemeMode::Light, ThemeMode::Dark] {
                let r = preset.resolve(mode);
                assert_eq!(
                    r.resolved_lightness,
                    preset.slot(mode).lightness,
                    "{name} {mode:?} 预设不应被吸附"
                );
            }
        }
    }

    #[test]
    fn unviable_extreme_lightness_snaps_inside_mode() {
        let dark_cfg = ThemeConfig {
            contrast: CONTRAST_MAX,
            dark: ThemeLightness::follow(DARK_LIGHTNESS_MAX),
            ..ThemeConfig::GRAPHITE
        };
        let dark = dark_cfg.resolve(ThemeMode::Dark);
        assert!(dark.resolved_lightness < DARK_LIGHTNESS_MAX - 0.001);
        assert!(min_contrast_on_carriers(dark.text_primary, &dark) >= 4.45);

        let light_cfg = ThemeConfig {
            contrast: CONTRAST_MAX,
            light: ThemeLightness::follow(LIGHT_LIGHTNESS_MIN),
            ..ThemeConfig::GRAPHITE
        };
        let light = light_cfg.resolve(ThemeMode::Light);
        assert!(light.resolved_lightness > LIGHT_LIGHTNESS_MIN + 0.001);
        assert!(min_contrast_on_carriers(light.text_primary, &light) >= 4.45);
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
        let a = low.resolve(ThemeMode::Dark);
        let b = high.resolve(ThemeMode::Dark);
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
            dark: ThemeLightness {
                lightness: 0.2134,
                canvas_lightness: Some(0.90),
            },
            ..ThemeConfig::GRAPHITE
        };
        let res = cfg.resolve(ThemeMode::Dark);
        assert!(res.dark_mode, "界面仍为暗色");
        assert!(!res.canvas_dark, "画布独立为亮色");
        assert_eq!(res.resolved_canvas_lightness, 0.90);
        let l = |c: Rgba| Oklch::from_rgba(c).l;
        assert!(l(res.key_white) > l(res.key_black));

        let cfg = ThemeConfig {
            light: ThemeLightness {
                lightness: 0.925,
                canvas_lightness: Some(0.14),
            },
            ..ThemeConfig::PAPER
        };
        let res = cfg.resolve(ThemeMode::Light);
        assert!(!res.dark_mode, "界面仍为亮色");
        assert!(res.canvas_dark, "画布独立为暗色");
        assert_eq!(res.resolved_canvas_lightness, 0.14);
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
        let a = Oklch::from_rgba(blue.resolve(ThemeMode::Dark).accent);
        let b = Oklch::from_rgba(red.resolve(ThemeMode::Dark).accent);
        assert!((a.h - 250.0).abs() < 12.0, "blue hue {}", a.h);
        assert!((b.h - 25.0).abs() < 12.0, "red hue {}", b.h);
        assert!(a.c > 0.05 && b.c > 0.05);
    }

    #[test]
    fn accent_reference_ratios_and_text_separation() {
        for (cfg, mode) in [
            (ThemeConfig::GRAPHITE, ThemeMode::Dark),
            (ThemeConfig::PAPER, ThemeMode::Light),
        ] {
            let r = cfg.resolve(mode);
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
        for (cfg, mode) in [
            (ThemeConfig::GRAPHITE, ThemeMode::Dark),
            (ThemeConfig::PAPER, ThemeMode::Light),
        ] {
            let r = cfg.resolve(mode);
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
        let dark = ThemeConfig::GRAPHITE.resolve(ThemeMode::Dark);
        assert_ne!(dark.danger_text, dark.danger);
        assert_ne!(dark.warning_text, dark.warning);
        // 电平表等指示器使用的原色在深/浅主题都相同
        let light_cfg = ThemeConfig {
            light: ThemeLightness::follow(0.937),
            ..ThemeConfig::GRAPHITE
        };
        let light = light_cfg.resolve(ThemeMode::Light);
        assert_eq!(light.danger, dark.danger);
        assert_eq!(light.warning, dark.warning);
    }

    /// 参数扫描：任意明度/色相/染色/对比度组合都必须在显式模式下满足不变量。
    #[test]
    fn parameter_sweep_invariants() {
        let lightnesses = [0.10, 0.20, 0.36, 0.50, 0.68, 0.80, 0.937, 0.95];
        let hues = [0.0, 110.0, 250.0, 330.0];
        let chromas = [0.0, 0.03, 0.08];
        let contrasts = [0.8, 1.0, 1.3];
        let mut checked = 0;
        for l in lightnesses {
            for h in hues {
                for c in chromas {
                    for k in contrasts {
                        for mode in [ThemeMode::Light, ThemeMode::Dark] {
                            let cfg = ThemeConfig {
                                tint_hue: h,
                                tint_chroma: c,
                                contrast: k,
                                accent_hue: (h + 140.0) % 360.0,
                                accent_chroma: 0.16,
                                light: ThemeLightness::follow(l),
                                dark: ThemeLightness::follow(l),
                            };
                            let r = cfg.resolve(mode);
                            checked += 1;
                            let (min_l, max_l) = mode.lightness_bounds();
                            assert!((min_l..=max_l).contains(&r.resolved_lightness));
                            assert_eq!(r.dark_mode, mode.is_dark());
                            assert_eq!(r.resolved_canvas_lightness, r.resolved_lightness);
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
                                "L={l} h={h} c={c} k={k} {mode:?} primary contrast {}",
                                min_contrast_on_carriers(r.text_primary, &r)
                            );
                            assert!(
                                min_contrast_on_carriers(r.text_label, &r) >= 4.3,
                                "L={l} h={h} c={c} k={k} {mode:?} label contrast {}",
                                min_contrast_on_carriers(r.text_label, &r)
                            );
                            assert!(
                                min_contrast_on_neutral(r.accent, &r) >= 2.85,
                                "L={l} h={h} c={c} k={k} {mode:?} accent contrast {}",
                                min_contrast_on_neutral(r.accent, &r)
                            );
                            assert!(
                                min_contrast_on_carriers(r.accent_text, &r) >= 4.4,
                                "L={l} h={h} c={c} k={k} {mode:?} accent_text contrast {}",
                                min_contrast_on_carriers(r.accent_text, &r)
                            );
                            assert!(
                                contrast_ratio(r.on_accent, r.accent) >= 4.3,
                                "L={l} h={h} c={c} k={k} {mode:?} on_accent {}",
                                contrast_ratio(r.on_accent, r.accent)
                            );
                            assert!(
                                min_contrast_on_carriers(r.danger_text, &r) >= 4.4,
                                "L={l} h={h} c={c} k={k} {mode:?} danger_text {}",
                                min_contrast_on_carriers(r.danger_text, &r)
                            );
                            assert!(
                                min_contrast_on_carriers(r.warning_text, &r) >= 4.4,
                                "L={l} h={h} c={c} k={k} {mode:?} warning_text {}",
                                min_contrast_on_carriers(r.warning_text, &r)
                            );
                            // 岛永远比外围亮；控件方向随极性：暗色更亮、亮色更暗
                            let lv = |x: Rgba| Oklch::from_rgba(x).l;
                            assert!(
                                lv(r.surface) > lv(r.app_bg) - 0.004,
                                "L={l} h={h} c={c} {mode:?}"
                            );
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
                                "L={l} h={h} c={c} k={k} {mode:?} keys"
                            );
                            assert!(r.marquee_fill_alpha > 0.0 && r.marquee_stroke_alpha > 0.0);
                        }
                    }
                }
            }
        }
        assert_eq!(checked, 8 * 4 * 3 * 3 * 2);
    }
}
