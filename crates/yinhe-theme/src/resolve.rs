//! `ThemeConfig -> ResolvedTheme`：唯一的主题派生入口。
//!
//! 明度与层级用 OKLCH `L` 算，可读性用 WCAG 对比度反解墨色 L；
//! 强调原色固定来自配置，不再根据背景反求；网格/八度线只从画布派生，
//! 与界面分隔线、强调色、界面对比度相互独立。

use crate::base::{FIXED_DANGER, FIXED_SUCCESS, FIXED_WARNING, Rgba};
use crate::color::{
    Oklch, contrast_ratio_y, contrast_text_rgba, light_ink_wins, mix_oklab, relative_luminance,
};
use crate::config::{ThemeConfig, ThemeMode};

// ── 表面阶梯（相对面板底色 app_bg 的 OKLCH L 偏移，按对比度倍率连续缩放）──
//
// 两套模式都遵循同一方向：外围 < 工具栏 < 面板 < 卡片 < 控件 < 悬停；
// 输入框单独反向：暗色下沉、亮色更亮。
#[derive(Clone, Copy)]
struct SurfaceOffsets {
    workspace: f32,
    bg_elevated: f32,
    surface: f32,
    control: f32,
    surface_3: f32,
    hover: f32,
    input: f32,
    stripe: f32,
    track: f32,
}

const DARK_OFFSETS: SurfaceOffsets = SurfaceOffsets {
    workspace: -0.0504,
    bg_elevated: 0.0163,
    surface: 0.0323,
    control: 0.0638,
    surface_3: 0.0909,
    hover: 0.1211,
    input: -0.0678,
    stripe: 0.0163,
    track: -0.0678,
};

const LIGHT_OFFSETS: SurfaceOffsets = SurfaceOffsets {
    workspace: -0.1342,
    bg_elevated: -0.0728,
    surface: 0.0466,
    control: 0.0895,
    surface_3: 0.1100,
    hover: 0.1319,
    input: 0.1500,
    stripe: 0.0200,
    track: 0.0350,
};

/// 自动画布相对面板底色的明度偏移：暗色下沉、亮色抬升。
const DARK_CANVAS_OFFSET: f32 = -0.0811;
const LIGHT_CANVAS_OFFSET: f32 = 0.0681;

/// 画布白键行/黑键行相对画布底色的 OKLCH L 偏移（按画布极性选择）。
const DARK_CANVAS_WHITE_OFFSET: f32 = 0.0045;
const DARK_CANVAS_BLACK_OFFSET: f32 = -0.0319;
const LIGHT_CANVAS_WHITE_OFFSET: f32 = 0.0275;
const LIGHT_CANVAS_BLACK_OFFSET: f32 = -0.0215;

/// 实体钢琴键盘：不跟随画布，按明暗模式保持现实黑白键关系（所有预设/自定义画布一致）。
const DARK_PIANO_KEY_WHITE: Rgba = Rgba::new(0xC8, 0xC8, 0xC8, 255);
const DARK_PIANO_KEY_BLACK: Rgba = Rgba::new(0x28, 0x28, 0x28, 255);
const DARK_PIANO_KEY_SEPARATOR: Rgba = Rgba::new(0x70, 0x70, 0x70, 255);
const LIGHT_PIANO_KEY_WHITE: Rgba = Rgba::new(0xF2, 0xF2, 0xF2, 255);
const LIGHT_PIANO_KEY_BLACK: Rgba = Rgba::new(0x30, 0x30, 0x30, 255);
const LIGHT_PIANO_KEY_SEPARATOR: Rgba = Rgba::new(0x99, 0x99, 0x99, 255);

/// 中灰吸附的可行性下限：最坏承载面上主文字至少要达到的对比度（AA 4.5 留余量）。
const MIN_PRIMARY_CONTRAST: f32 = 4.6;

// ── 对比度目标（按 `ThemeConfig::contrast` 缩放，关键文字保留 AA 下限）──
const TARGET_BRIGHT: f32 = 7.0;
const TARGET_PRIMARY: f32 = 7.7;
const TARGET_SECONDARY: f32 = 4.75;
const TARGET_MUTED: f32 = 4.6;
const TARGET_LABEL: f32 = 4.6;
const TARGET_DISABLED: f32 = 2.5;
const TARGET_FAINT: f32 = 1.6;
const TARGET_STATUS: f32 = 4.75;
const TARGET_MEASURE: f32 = 4.75;
const TARGET_TICK: f32 = 3.0;
const TARGET_LINE: f32 = 1.6;
const TARGET_ACCENT_TEXT: f32 = 4.6;
const TARGET_DANGER_TEXT: f32 = 4.6;
const TARGET_DANGER_BRIGHT: f32 = 6.0;
const TARGET_WARNING_TEXT: f32 = 4.6;
const TARGET_SUCCESS_TEXT: f32 = 4.6;
/// 语义色悬停/按下的混色比例（随对比度连续缩放）。
const SEMANTIC_HOVER_MIX: f32 = 0.14;
const SEMANTIC_STRONG_MIX: f32 = 0.10;
/// 统一选中/强调浅底：面板底色与固定强调原色混合比例（灰色可见，克制不抢音符）。
const ACCENT_SOFT_MIX: f32 = 0.30;
/// 语义色浅底：界面底色与语义原色各半。
const SEMANTIC_SOFT_MIX: f32 = 0.50;

/// 墨色/强调色求解的二分次数（24 次约 0.1 L 的 1/1600 精度，足够 8-bit 输出）。
const SOLVE_ITERS: usize = 24;
/// 不可达目标时钳到极端墨色（保留少量环境染色，色域裁剪会自动去色）。
const INK_CHROMA_MUL: f32 = 0.35;
const MAX_INK_CHROMA: f32 = 0.02;

fn with_alpha(c: Rgba, a: u8) -> Rgba {
    Rgba::new(c.r, c.g, c.b, a)
}

/// 网格线明暗档位（0 = 小节最强，越大越细越淡）。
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
    /// 各档相对画布白键行（#191919 基准）的 WCAG 对比度基准：
    /// 小节 1.594 → 最细 tick 1.055，单调递减；实际强度再由 `grid_strength` 连续缩放。
    pub const CONTRAST_BASE: [f32; Self::COUNT] = [
        1.594, 1.412, 1.332, 1.225, 1.177, 1.133, 1.105, 1.079, 1.055,
    ];

    pub const fn index(self) -> usize {
        self as usize
    }
}

/// 八度线基准对比度（暗色设计目标 #303030 对白键行 #191919 = 1.332），不随网格强度消失。
const OCTAVE_CONTRAST_BASE: f32 = 1.332;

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
    bg_elevated: Rgba,
    surface: Rgba,
    surface_2: Rgba,
    surface_3: Rgba,
    surface_hover: Rgba,
    control_bg: Rgba,
    btn_bg: Rgba,
    input_bg: Rgba,
    stripe_bg: Rgba,
    track_bg: Rgba,
}

impl NeutralLayout {
    fn new(l_bg: f32, hue: f32, chroma: f32, dark: bool, contrast: f32) -> Self {
        let o = if dark { DARK_OFFSETS } else { LIGHT_OFFSETS };
        let n = |offset: f32| {
            Oklch::new((l_bg + offset * contrast).clamp(0.0, 1.0), chroma, hue).to_rgba()
        };
        let control = n(o.control);
        Self {
            app_bg: n(0.0),
            workspace_bg: n(o.workspace),
            bg_elevated: n(o.bg_elevated),
            surface: n(o.surface),
            surface_2: control,
            surface_3: n(o.surface_3),
            surface_hover: n(o.hover),
            control_bg: control,
            btn_bg: control,
            input_bg: n(o.input),
            stripe_bg: n(o.stripe),
            track_bg: n(o.track),
        }
    }

    fn carriers(&self) -> [Rgba; 11] {
        [
            self.app_bg,
            self.bg_elevated,
            self.surface,
            self.surface_2,
            self.surface_3,
            self.surface_hover,
            self.control_bg,
            self.btn_bg,
            self.input_bg,
            self.stripe_bg,
            self.track_bg,
        ]
    }
}

/// 表面与强调色派生结果（不含文字墨色）：供可行性判断与最终解析共用，避免两套口径。
struct SurfaceDerivation {
    layout: NeutralLayout,
    accent: Rgba,
    accent_text: Rgba,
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
    // 强调原色固定来自用户配置：不随界面明度、对比度、环境染色或明暗模式变化。
    let accent = cfg.accent.opaque();
    // 统一的大面积浅色选中底：同一份 token 供 UI Kit 与旧组件使用。
    let accent_soft = mix_oklab(layout.app_bg, accent, ACCENT_SOFT_MIX);
    let contrast_fg = contrast_text_rgba(layout.app_bg);
    let mut carriers = layout.carriers().to_vec();
    carriers.push(accent_soft);
    let worst = carrier_ys(&carriers, dark);
    // 强调文字：原色已可读时原样使用；只有不可读时做最小必要明度修正。
    let accent_text = minimal_readable_ink(
        accent,
        worst,
        scaled_target(cfg.contrast, TARGET_ACCENT_TEXT, 4.5),
    );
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

/// 以给定底色为基准反解一条对比度 `target` 的墨色（用于独立画布网格/八度线）。
///
/// 暗色画布向白端抬升、亮色画布向黑端压暗，保持最小视觉改动并保留少量画布染色。
fn solve_canvas_ink(hue: f32, chroma: f32, base: Rgba, target: f32, canvas_dark: bool) -> Rgba {
    let base_y = relative_luminance(base);
    if target <= 1.0 {
        return base;
    }
    let contrast_at = |l: f32| {
        let c = Oklch::new(l, chroma, hue).to_rgba();
        contrast_ratio_y(relative_luminance(c), base_y)
    };
    let base_l = Oklch::from_rgba(base).l;
    if canvas_dark {
        if contrast_at(1.0) < target {
            return Oklch::new(1.0, chroma, hue).to_rgba();
        }
        let (mut lo, mut hi) = (base_l, 1.0_f32);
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
        let (mut lo, mut hi) = (0.0_f32, base_l);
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

/// 原色可读时保持原样；否则只在需要的方向做最小明度修正（保留色相/彩度）。
fn minimal_readable_ink(raw: Rgba, worst_y: f32, target: f32) -> Rgba {
    let raw_y = relative_luminance(raw);
    if contrast_ratio_y(raw_y, worst_y) >= target {
        return raw;
    }
    let base = Oklch::from_rgba(raw);
    let contrast_at = |l: f32| {
        let c = Oklch::new(l, base.c, base.h).to_rgba();
        contrast_ratio_y(relative_luminance(c), worst_y)
    };
    let lighter_feasible = contrast_at(1.0) >= target;
    let darker_feasible = contrast_at(0.0) >= target;
    if lighter_feasible {
        let (mut lo, mut hi) = (base.l, 1.0_f32);
        for _ in 0..SOLVE_ITERS {
            let mid = (lo + hi) * 0.5;
            if contrast_at(mid) >= target {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        let lighter = Oklch::new(hi, base.c, base.h).to_rgba();
        if !darker_feasible {
            return lighter;
        }
        let (mut lo, mut hi) = (0.0_f32, base.l);
        for _ in 0..SOLVE_ITERS {
            let mid = (lo + hi) * 0.5;
            if contrast_at(mid) >= target {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        let darker = Oklch::new(lo, base.c, base.h).to_rgba();
        let dl = (hi - base.l).abs();
        let dd = (lo - base.l).abs();
        if dl <= dd { lighter } else { darker }
    } else if darker_feasible {
        let (mut lo, mut hi) = (0.0_f32, base.l);
        for _ in 0..SOLVE_ITERS {
            let mid = (lo + hi) * 0.5;
            if contrast_at(mid) >= target {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        Oklch::new(lo, base.c, base.h).to_rgba()
    } else if contrast_at(1.0) >= contrast_at(0.0) {
        Oklch::new(1.0, base.c, base.h).to_rgba()
    } else {
        Oklch::new(0.0, base.c, base.h).to_rgba()
    }
}

/// 完整解析后的主题（所有 token 都是最终 8-bit 颜色；各渲染层只做字段投影）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResolvedTheme {
    /// 界面极性：真 = 亮墨色（暗基底）。
    pub dark_mode: bool,
    /// 可读性吸附后的面板底色 OKLCH L（可能与配置输入不同）。
    pub resolved_lightness: f32,
    /// 解析后的画布明度。
    pub resolved_canvas_lightness: f32,
    /// 画布极性（由画布明度独立决定，供音符淡化/选中方向使用）。
    pub canvas_dark: bool,

    // ── 中性表面（统一层级：外围 < 工具栏 < 面板 < 卡片 < 控件 < 悬停）──
    pub app_bg: Rgba,
    pub workspace_bg: Rgba,
    pub bg_elevated: Rgba,
    pub surface: Rgba,
    pub surface_2: Rgba,
    pub surface_3: Rgba,
    pub surface_hover: Rgba,
    pub control_bg: Rgba,
    pub btn_bg: Rgba,
    pub input_bg: Rgba,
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
    /// 固定强调原色（实色按钮/开启状态/指示器）。
    pub accent: Rgba,
    /// 强调文字档（原色可读时原样使用，不可读时最小修正到 AA）。
    pub accent_text: Rgba,
    /// 统一的大面积浅色选中底（面板底色混固定原色）。
    pub accent_soft: Rgba,
    pub accent_hover: Rgba,
    pub accent_strong: Rgba,
    pub accent_border: Rgba,
    pub on_accent: Rgba,
    pub contrast_fg: Rgba,

    // ── 语义色 ──
    pub danger: Rgba,
    pub danger_text: Rgba,
    pub danger_text_bright: Rgba,
    pub danger_hover: Rgba,
    pub danger_soft: Rgba,
    pub on_danger: Rgba,
    pub warning: Rgba,
    pub warning_text: Rgba,
    pub warning_hover: Rgba,
    pub warning_soft: Rgba,
    pub on_warning: Rgba,
    pub success: Rgba,
    pub success_text: Rgba,
    pub success_soft: Rgba,
    pub on_success: Rgba,
    pub mute_active: Rgba,
    pub solo_active: Rgba,

    // ── 标尺 / 网格 ──
    /// 网格线明暗阶梯（只从画布派生，索引见 [`GridLevel`]）。
    pub grid: [Rgba; GridLevel::COUNT],
    pub marquee_fill_alpha: f32,
    pub marquee_stroke_alpha: f32,
    pub hover_mix: f32,
    pub pressed_mix: f32,

    // ── 实体钢琴键盘（独立于画布）──
    pub piano_key_white: Rgba,
    pub piano_key_black: Rgba,
    pub piano_key_separator: Rgba,

    // ── 编辑画布（独立的画布子主题）──
    pub canvas_bg: Rgba,
    pub canvas_stripe: Rgba,
    pub canvas_white_row: Rgba,
    pub canvas_black_row: Rgba,
    pub canvas_octave_line: Rgba,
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
        let accent_soft = surf.accent_soft;
        let accent_hover = surf.accent_hover;
        let accent_strong = surf.accent_strong;
        let on_accent = surf.on_accent;
        let contrast_fg = surf.contrast_fg;
        let worst = surf.worst;

        let scaled = |t: f32| 1.0 + (t - 1.0) * cfg.contrast;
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

        // 4) 界面线条：只服务 UI 分隔/焦点/滑块，与画布网格完全独立
        let line_fg = solve_ink(
            hue,
            (ink_c * 0.7).min(MAX_INK_CHROMA),
            dark,
            worst,
            scaled(TARGET_LINE),
        );

        // 5) 边框 / 半透明强调色
        let scale_alpha = |a: u8| (a as f32 * cfg.contrast).round().clamp(0.0, 255.0) as u8;
        let border = with_alpha(text_primary, scale_alpha(if dark { 17 } else { 20 }));
        let border_strong = with_alpha(text_primary, scale_alpha(if dark { 33 } else { 41 }));
        let accent_border = with_alpha(accent, scale_alpha(if dark { 140 } else { 133 }));

        // 6) 语义色：原色固定，按用途拆出文字/悬停/浅底/实底文字
        let danger_ok = Oklch::from_rgba(FIXED_DANGER);
        let warning_ok = Oklch::from_rgba(FIXED_WARNING);
        let success_ok = Oklch::from_rgba(FIXED_SUCCESS);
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
        let success_text = solve_ink(
            success_ok.h,
            success_ok.c,
            dark,
            worst,
            scaled_floor(TARGET_SUCCESS_TEXT, 4.5),
        );
        let hover_mix_target = SEMANTIC_HOVER_MIX * cfg.contrast;
        let danger_hover = mix_oklab(FIXED_DANGER, contrast_fg, hover_mix_target);
        let warning_hover = mix_oklab(FIXED_WARNING, contrast_fg, hover_mix_target);
        let danger_soft = mix_oklab(layout.app_bg, FIXED_DANGER, SEMANTIC_SOFT_MIX);
        let warning_soft = mix_oklab(layout.app_bg, FIXED_WARNING, SEMANTIC_SOFT_MIX);
        let success_soft = mix_oklab(layout.app_bg, FIXED_SUCCESS, SEMANTIC_SOFT_MIX);
        let on_danger = contrast_text_rgba(FIXED_DANGER);
        let on_warning = contrast_text_rgba(FIXED_WARNING);
        let on_success = contrast_text_rgba(FIXED_SUCCESS);

        // 7) 独立画布子主题：跟随当前模式时保持「暗色下沉 / 亮色抬升」，自定义则使用用户色号
        let canvas_bg = slot.canvas_color.map(Rgba::opaque).unwrap_or_else(|| {
            let offset = if dark {
                DARK_CANVAS_OFFSET
            } else {
                LIGHT_CANVAS_OFFSET
            };
            let l = if dark {
                (l_bg + offset).clamp(0.16, 1.0)
            } else {
                (l_bg + offset).clamp(0.0, 0.94)
            };
            Oklch::new(l, chroma, hue).to_rgba()
        });
        let canvas_dark = light_ink_wins(relative_luminance(canvas_bg));
        let canvas_l = Oklch::from_rgba(canvas_bg).l;
        let (canvas_white_l, canvas_black_l) = if canvas_dark {
            (
                canvas_l + DARK_CANVAS_WHITE_OFFSET,
                canvas_l + DARK_CANVAS_BLACK_OFFSET,
            )
        } else {
            (
                canvas_l + LIGHT_CANVAS_WHITE_OFFSET,
                canvas_l + LIGHT_CANVAS_BLACK_OFFSET,
            )
        };
        let canvas_c = (chroma * 0.7).min(0.03);
        let canvas_white_l = canvas_white_l.clamp(0.0, 1.0);
        let canvas_black_l = if canvas_dark {
            canvas_black_l
                .max(0.155)
                .min((canvas_white_l - 0.015).max(0.0))
        } else {
            canvas_black_l.clamp(0.0, 1.0)
        };
        let canvas_white_row = Oklch::new(canvas_white_l, chroma, hue).to_rgba();
        let canvas_black_row = Oklch::new(canvas_black_l, chroma, hue).to_rgba();
        let canvas_stripe = mix_oklab(canvas_bg, canvas_white_row, 0.35);
        let (piano_key_white, piano_key_black, piano_key_separator) = if dark {
            (
                DARK_PIANO_KEY_WHITE,
                DARK_PIANO_KEY_BLACK,
                DARK_PIANO_KEY_SEPARATOR,
            )
        } else {
            (
                LIGHT_PIANO_KEY_WHITE,
                LIGHT_PIANO_KEY_BLACK,
                LIGHT_PIANO_KEY_SEPARATOR,
            )
        };
        // 网格与八度线只以画布白键行为基准，不读取界面明度/对比度/强调色/分隔线。
        let grid = GridLevel::ALL.map(|level| {
            let ratio = 1.0 + (GridLevel::CONTRAST_BASE[level.index()] - 1.0) * cfg.grid_strength;
            solve_canvas_ink(hue, canvas_c, canvas_white_row, ratio, canvas_dark)
        });
        let canvas_octave_line = solve_canvas_ink(
            hue,
            canvas_c,
            canvas_white_row,
            OCTAVE_CONTRAST_BASE,
            canvas_dark,
        );
        let center_line = with_alpha(canvas_octave_line, 153);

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
            btn_bg: layout.btn_bg,
            input_bg: layout.input_bg,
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
            success: FIXED_SUCCESS,
            success_text,
            success_soft,
            on_success,
            mute_active: FIXED_WARNING,
            solo_active: FIXED_DANGER,
            grid,
            marquee_fill_alpha: 0.15,
            marquee_stroke_alpha: 0.40,
            hover_mix: (if dark { 0.12 } else { 0.06 }) * cfg.contrast,
            pressed_mix: (if dark { 0.24 } else { 0.10 }) * cfg.contrast,
            piano_key_white,
            piano_key_black,
            piano_key_separator,
            canvas_bg,
            canvas_stripe,
            canvas_white_row,
            canvas_black_row,
            canvas_octave_line,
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

    fn carriers(res: &ResolvedTheme) -> [Rgba; 12] {
        [
            res.app_bg,
            res.bg_elevated,
            res.surface,
            res.surface_2,
            res.surface_3,
            res.surface_hover,
            res.control_bg,
            res.btn_bg,
            res.input_bg,
            res.stripe_bg,
            res.track_bg,
            res.accent_soft,
        ]
    }

    fn min_contrast_on_carriers(fg: Rgba, res: &ResolvedTheme) -> f32 {
        carriers(res)
            .iter()
            .map(|&bg| contrast_ratio(fg, bg))
            .fold(f32::INFINITY, f32::min)
    }

    #[test]
    fn graphite_defaults_are_dark_with_aa_text_and_hierarchy() {
        let res = ThemeConfig::GRAPHITE.resolve(ThemeMode::Dark);
        assert!(res.dark_mode);
        assert_eq!(res.resolved_lightness, ThemeConfig::GRAPHITE.dark.lightness);
        let l = |c: Rgba| Oklch::from_rgba(c).l;
        // 两套模式统一：外围 < 工具栏 < 面板 < 卡片 < 控件 < 悬停
        assert!(l(res.workspace_bg) < l(res.app_bg));
        assert!(
            l(res.app_bg) - l(res.workspace_bg) >= 0.045,
            "岛与连续窗口底层之间应有明确明度差"
        );
        assert!(l(res.bg_elevated) > l(res.app_bg));
        assert!(l(res.surface) > l(res.bg_elevated));
        assert!(l(res.surface_2) > l(res.surface));
        assert!(l(res.surface_3) > l(res.surface_2));
        assert!(l(res.surface_hover) > l(res.surface_3));
        assert_eq!(res.control_bg, res.surface_2);
        assert!(l(res.input_bg) < l(res.app_bg), "暗色输入区下沉");
        assert_eq!(res.accent, ThemeConfig::GRAPHITE.accent, "强调原色固定");
        assert!(
            min_contrast_on_carriers(res.text_primary, &res) >= 4.45,
            "primary {:?}",
            min_contrast_on_carriers(res.text_primary, &res)
        );
        assert!(min_contrast_on_carriers(res.text_label, &res) >= 4.4);
        assert!(min_contrast_on_carriers(res.accent_text, &res) >= 4.4);
        assert!(contrast_ratio(res.on_accent, res.accent) >= 4.4);
        assert_eq!(res.contrast_fg, Rgba::new(255, 255, 255, 255));
    }

    #[test]
    fn graphite_light_hierarchy_uses_brighter_inner_surfaces() {
        let res = ThemeConfig::GRAPHITE.resolve(ThemeMode::Light);
        assert!(!res.dark_mode);
        assert_eq!(
            res.resolved_lightness,
            ThemeConfig::GRAPHITE.light.lightness
        );
        let l = |c: Rgba| Oklch::from_rgba(c).l;
        assert!(l(res.workspace_bg) < l(res.bg_elevated));
        assert!(l(res.bg_elevated) < l(res.app_bg));
        assert!(l(res.surface) > l(res.app_bg));
        assert!(l(res.surface_2) > l(res.surface));
        assert!(l(res.surface_3) > l(res.surface_2));
        assert!(l(res.surface_hover) > l(res.surface_3));
        assert!(l(res.input_bg) > l(res.app_bg), "亮色输入区提亮");
        assert!(l(res.surface_hover) <= 0.96);
        assert!(min_contrast_on_carriers(res.text_primary, &res) >= 4.45);
        assert!(min_contrast_on_carriers(res.text_label, &res) >= 4.4);
        assert_eq!(res.contrast_fg, Rgba::new(0, 0, 0, 255));
    }

    #[test]
    fn graphite_reference_hierarchy_matches_design_targets() {
        let close = |actual: Rgba, target: (u8, u8, u8), name: &str, tol: i16| {
            let ok = (actual.r as i16 - target.0 as i16).abs() <= tol
                && (actual.g as i16 - target.1 as i16).abs() <= tol
                && (actual.b as i16 - target.2 as i16).abs() <= tol;
            assert!(
                ok,
                "{name}: 期望 #{:02X}{:02X}{:02X}（±{tol}），实际 #{}",
                target.0,
                target.1,
                target.2,
                actual.to_hex_rgb()
            );
        };
        let dark = ThemeConfig::GRAPHITE.resolve(ThemeMode::Dark);
        close(dark.workspace_bg, (0x1C, 0x1C, 0x1C), "暗色窗口底层", 2);
        close(dark.app_bg, (0x28, 0x28, 0x28), "暗色岛主体", 2);
        close(dark.bg_elevated, (0x2C, 0x2C, 0x2C), "暗色浮起面", 2);
        close(dark.surface, (0x30, 0x30, 0x30), "暗色岛内卡片", 2);
        close(dark.control_bg, (0x38, 0x38, 0x38), "暗色控件", 2);
        close(dark.surface_hover, (0x47, 0x47, 0x47), "暗色悬停", 2);
        close(dark.input_bg, (0x18, 0x18, 0x18), "暗色输入区", 2);
        close(dark.canvas_bg, (0x15, 0x15, 0x15), "暗色 AR 画布", 2);
        close(
            dark.canvas_white_row,
            (0x16, 0x16, 0x16),
            "暗色 PR 白键行",
            2,
        );
        close(
            dark.canvas_black_row,
            (0x0E, 0x0E, 0x0E),
            "暗色 PR 黑键行",
            2,
        );
        close(dark.piano_key_white, (0xC8, 0xC8, 0xC8), "暗色实体白键", 1);
        close(dark.piano_key_black, (0x28, 0x28, 0x28), "暗色实体黑键", 1);
        close(
            dark.piano_key_separator,
            (0x70, 0x70, 0x70),
            "暗色琴键分隔",
            1,
        );
        close(dark.accent, (0x00, 0x78, 0xD4), "默认强调色", 0);

        let light = ThemeConfig::GRAPHITE.resolve(ThemeMode::Light);
        close(light.workspace_bg, (0x99, 0x99, 0x99), "亮色窗口外围", 2);
        close(light.bg_elevated, (0xAC, 0xAC, 0xAC), "亮色顶部工具栏", 2);
        close(light.app_bg, (0xC3, 0xC3, 0xC3), "亮色面板", 2);
        close(light.surface, (0xD2, 0xD2, 0xD2), "亮色卡片", 2);
        close(light.control_bg, (0xE0, 0xE0, 0xE0), "亮色控件", 2);
        close(light.surface_hover, (0xEE, 0xEE, 0xEE), "亮色悬停", 2);
        close(light.input_bg, (0xF4, 0xF4, 0xF4), "亮色输入区", 2);
        close(light.canvas_bg, (0xD9, 0xD9, 0xD9), "亮色 AR 画布", 2);
        close(
            light.canvas_white_row,
            (0xE2, 0xE2, 0xE2),
            "亮色 PR 白键行",
            2,
        );
        close(
            light.canvas_black_row,
            (0xD2, 0xD2, 0xD2),
            "亮色 PR 黑键行",
            2,
        );
        close(light.piano_key_white, (0xF2, 0xF2, 0xF2), "亮色实体白键", 1);
        close(light.piano_key_black, (0x30, 0x30, 0x30), "亮色实体黑键", 1);
        close(
            light.piano_key_separator,
            (0x99, 0x99, 0x99),
            "亮色琴键分隔",
            1,
        );
        close(light.accent, (0x00, 0x78, 0xD4), "亮色强调色与暗色相同", 0);
    }

    #[test]
    fn grid_and_octave_follow_canvas_and_ignore_ui_separator() {
        let base = ThemeConfig::GRAPHITE;
        let r = base.resolve(ThemeMode::Dark);
        for (level, base_ratio) in GridLevel::ALL.into_iter().zip(GridLevel::CONTRAST_BASE) {
            let ratio = contrast_ratio(r.grid[level.index()], r.canvas_white_row);
            assert!(
                (ratio - base_ratio).abs() < 0.03,
                "{level:?} 保持画布对比度基准 {base_ratio}，实际 {ratio}"
            );
        }
        let octave_ratio = contrast_ratio(r.canvas_octave_line, r.canvas_white_row);
        assert!(
            (octave_ratio - OCTAVE_CONTRAST_BASE).abs() < 0.03,
            "八度线保持独立基准对比度 {OCTAVE_CONTRAST_BASE}，实际 {octave_ratio}"
        );
        // 网格透镜递增强度，且全为不透明色
        for i in 1..GridLevel::COUNT {
            let prev = r.grid[i - 1];
            let cur = r.grid[i];
            assert_eq!(cur.a, 255);
            assert!(
                contrast_ratio(prev, r.canvas_white_row) > contrast_ratio(cur, r.canvas_white_row),
                "第 {i} 档应弱于上一档"
            );
        }
        // 只改强调色/对比度/界面亮度，网格与八度线不变；line_fg 与八度线分属不同来源。
        let accent_changed = ThemeConfig {
            accent: Rgba::new(220, 40, 160, 255),
            contrast: CONTRAST_MAX,
            ..base
        };
        let r2 = accent_changed.resolve(ThemeMode::Dark);
        assert_eq!(r2.grid, r.grid);
        assert_eq!(r2.canvas_octave_line, r.canvas_octave_line);
        let light = base.resolve(ThemeMode::Light);
        assert_ne!(light.grid, r.grid);
        assert_ne!(
            light.canvas_octave_line, light.line_fg,
            "八度线不再复用界面分隔线"
        );
        // 调整画布颜色只影响画布/网格/八度线，不动界面工具栏。
        let custom_canvas = ThemeConfig {
            dark: ThemeLightness {
                lightness: base.dark.lightness,
                canvas_color: Some(Rgba::new(30, 40, 70, 255)),
            },
            ..base
        };
        let r3 = custom_canvas.resolve(ThemeMode::Dark);
        assert_eq!(r3.app_bg, r.app_bg);
        assert_eq!(r3.bg_elevated, r.bg_elevated);
        assert_eq!(r3.line_fg, r.line_fg);
        assert_ne!(r3.canvas_bg, r.canvas_bg);
        assert_ne!(r3.grid, r.grid);
        // 网格强度为 0 时网格退化为白键行底色，但八度线仍保持定位能力。
        let no_grid = ThemeConfig {
            grid_strength: 0.0,
            ..base
        }
        .resolve(ThemeMode::Dark);
        assert_eq!(no_grid.grid, [no_grid.canvas_white_row; GridLevel::COUNT]);
        assert_eq!(no_grid.line_fg, r.line_fg, "网格强度不得改变界面分隔线");
        assert_ne!(no_grid.canvas_octave_line, no_grid.canvas_white_row);
        assert_ne!(no_grid.line_fg, no_grid.canvas_octave_line);
    }

    #[test]
    fn accent_is_fixed_across_mode_brightness_contrast_tint_and_canvas() {
        let base = ThemeConfig::GRAPHITE;
        let accent = Rgba::new(0, 120, 212, 255);
        let variants = [
            base,
            ThemeConfig {
                dark: ThemeLightness::follow(0.15),
                light: ThemeLightness::follow(0.94),
                ..base
            },
            ThemeConfig {
                contrast: 1.35,
                tint_hue: 140.0,
                tint_chroma: 0.08,
                ..base
            },
            ThemeConfig {
                contrast: 0.75,
                tint_hue: 20.0,
                tint_chroma: 0.05,
                ..base
            },
            ThemeConfig {
                dark: ThemeLightness {
                    lightness: 0.2,
                    canvas_color: Some(Rgba::new(90, 30, 30, 255)),
                },
                ..base
            },
        ];
        for cfg in variants {
            for mode in [ThemeMode::Dark, ThemeMode::Light] {
                let r = cfg.resolve(mode);
                assert_eq!(r.accent, accent, "强调原色必须原样保留 {mode:?}");
                assert_eq!(r.on_accent, contrast_text_rgba(accent));
            }
        }
        // 原色可读时 accent_text 直接等于原色（不主动反解改变它）。
        let raw = Rgba::new(230, 230, 230, 255);
        let white_cfg = ThemeConfig {
            accent: raw,
            ..base
        };
        let dark = white_cfg.resolve(ThemeMode::Dark);
        assert_eq!(dark.accent_text, raw, "可读原色不应被改写");
        // 接近背景的原色仍保留实心原色，只修正文字档。
        let near_bg = Rgba::new(40, 40, 40, 255);
        let near_cfg = ThemeConfig {
            accent: near_bg,
            ..ThemeConfig::GRAPHITE
        };
        let dark = near_cfg.resolve(ThemeMode::Dark);
        assert_eq!(dark.accent, near_bg);
        assert_ne!(dark.accent_text, near_bg);
    }

    #[test]
    fn theme_mode_separates_polarity_and_remembers_each_slot() {
        let cfg = ThemeConfig {
            light: ThemeLightness {
                lightness: 0.80,
                canvas_color: None,
            },
            dark: ThemeLightness {
                lightness: 0.30,
                canvas_color: Some(Rgba::new(24, 24, 24, 255)),
            },
            ..ThemeConfig::GRAPHITE
        };
        let light = cfg.resolve(ThemeMode::Light);
        let dark = cfg.resolve(ThemeMode::Dark);
        assert!(!light.dark_mode);
        assert!(dark.dark_mode);
        assert_eq!(light.resolved_lightness, 0.80);
        assert_eq!(dark.resolved_lightness, 0.30);
        assert!(!light.canvas_dark);
        assert!(dark.canvas_dark);
        assert_eq!(dark.canvas_bg, Rgba::new(24, 24, 24, 255));
        assert_ne!(light.canvas_bg, dark.canvas_bg);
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
        assert!(dark.resolved_lightness <= DARK_LIGHTNESS_MAX);
        assert!(min_contrast_on_carriers(dark.text_primary, &dark) >= 4.45);

        let light_cfg = ThemeConfig {
            contrast: CONTRAST_MAX,
            accent: Rgba::new(0, 0, 0, 255),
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
                canvas_color: Some(Rgba::new(236, 236, 236, 255)),
            },
            ..ThemeConfig::GRAPHITE
        };
        let res = cfg.resolve(ThemeMode::Dark);
        assert!(res.dark_mode, "界面仍为暗色");
        assert!(!res.canvas_dark, "画布独立为亮色");
        assert_eq!(res.canvas_bg, Rgba::new(236, 236, 236, 255));
        assert!(
            relative_luminance(res.canvas_white_row) > relative_luminance(res.canvas_black_row),
            "白键始终亮于黑键"
        );

        let cfg = ThemeConfig {
            light: ThemeLightness {
                lightness: 0.925,
                canvas_color: Some(Rgba::new(30, 30, 30, 255)),
            },
            ..ThemeConfig::GRAPHITE
        };
        let res = cfg.resolve(ThemeMode::Light);
        assert!(!res.dark_mode, "界面仍为亮色");
        assert!(res.canvas_dark, "画布独立为暗色");
        assert_eq!(res.canvas_bg, Rgba::new(30, 30, 30, 255));
        assert!(
            relative_luminance(res.canvas_white_row) > relative_luminance(res.canvas_black_row)
        );
    }

    #[test]
    fn accent_reference_ratios_and_text_separation() {
        for (cfg, mode) in [
            (ThemeConfig::GRAPHITE, ThemeMode::Dark),
            (ThemeConfig::GRAPHITE, ThemeMode::Light),
        ] {
            let r = cfg.resolve(mode);
            assert_eq!(
                r.accent_soft,
                mix_oklab(r.app_bg, r.accent, ACCENT_SOFT_MIX),
                "统一选中浅底应为面板底色与原色 30% 混合"
            );
            assert!(
                min_contrast_on_carriers(r.accent_text, &r) >= 4.4,
                "强调文字在全部承载面（含选中底）上满足 AA"
            );
            assert!(contrast_ratio(r.on_accent, r.accent) >= 4.4);
            assert_eq!(r.dark_mode, mode.is_dark());
        }
    }

    #[test]
    fn semantic_families_keep_raw_colors_and_readable_text() {
        for (cfg, mode) in [
            (ThemeConfig::GRAPHITE, ThemeMode::Dark),
            (ThemeConfig::GRAPHITE, ThemeMode::Light),
        ] {
            let r = cfg.resolve(mode);
            assert_eq!(r.danger, FIXED_DANGER);
            assert_eq!(r.warning, FIXED_WARNING);
            assert_eq!(r.success, FIXED_SUCCESS);
            assert_eq!(r.mute_active, FIXED_WARNING);
            assert_eq!(r.solo_active, FIXED_DANGER);
            for (name, text) in [
                ("danger_text", r.danger_text),
                ("danger_text_bright", r.danger_text_bright),
                ("warning_text", r.warning_text),
                ("success_text", r.success_text),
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
            assert_ne!(r.danger_hover, r.danger);
            assert_ne!(r.warning_hover, r.warning);
        }
        let dark = ThemeConfig::GRAPHITE.resolve(ThemeMode::Dark);
        let light = ThemeConfig::GRAPHITE.resolve(ThemeMode::Light);
        assert_eq!(light.danger, dark.danger);
        assert_eq!(light.warning, dark.warning);
        assert_eq!(light.success, dark.success);
    }

    #[test]
    fn piano_keys_follow_mode_not_canvas_color() {
        let base = ThemeConfig::GRAPHITE;
        let dark = base.resolve(ThemeMode::Dark);
        let light = base.resolve(ThemeMode::Light);
        let custom_dark = ThemeConfig {
            dark: ThemeLightness {
                lightness: base.dark.lightness,
                canvas_color: Some(Rgba::new(250, 250, 250, 255)),
            },
            ..base
        }
        .resolve(ThemeMode::Dark);
        let custom_light = ThemeConfig {
            light: ThemeLightness {
                lightness: base.light.lightness,
                canvas_color: Some(Rgba::new(5, 5, 5, 255)),
            },
            ..base
        }
        .resolve(ThemeMode::Light);
        for (a, b) in [(&dark, &custom_dark), (&light, &custom_light)] {
            assert_eq!(a.piano_key_white, b.piano_key_white);
            assert_eq!(a.piano_key_black, b.piano_key_black);
            assert_eq!(a.piano_key_separator, b.piano_key_separator);
            assert_ne!(
                a.canvas_white_row, a.piano_key_white,
                "琴键色与画布行必须拆分"
            );
            assert_ne!(a.canvas_black_row, a.piano_key_black);
        }
        assert_eq!(dark.piano_key_white, Rgba::new(0xC8, 0xC8, 0xC8, 255));
        assert_eq!(dark.piano_key_black, Rgba::new(0x28, 0x28, 0x28, 255));
        assert_eq!(light.piano_key_white, Rgba::new(0xF2, 0xF2, 0xF2, 255));
        assert_eq!(light.piano_key_black, Rgba::new(0x30, 0x30, 0x30, 255));
        for (name, preset) in ThemeConfig::PRESETS {
            let d = preset.resolve(ThemeMode::Dark);
            let l = preset.resolve(ThemeMode::Light);
            assert_eq!(d.piano_key_white, dark.piano_key_white, "{name} 暗色白键");
            assert_eq!(d.piano_key_black, dark.piano_key_black, "{name} 暗色黑键");
            assert_eq!(l.piano_key_white, light.piano_key_white, "{name} 亮色白键");
            assert_eq!(l.piano_key_black, light.piano_key_black, "{name} 亮色黑键");
            assert!(relative_luminance(d.piano_key_white) > relative_luminance(d.piano_key_black));
            assert!(relative_luminance(l.piano_key_white) > relative_luminance(l.piano_key_black));
        }
    }

    /// 参数扫描：任意明度/色相/染色/对比度/强调色组合都必须在显式模式下满足不变量。
    #[test]
    fn parameter_sweep_invariants() {
        let lightnesses = [0.10, 0.20, 0.36, 0.50, 0.68, 0.80, 0.937, 0.95];
        let hues = [0.0, 110.0, 250.0, 330.0];
        let chromas = [0.0, 0.03, 0.08];
        let contrasts = [0.8, 1.0, 1.3];
        let accents = [
            Rgba::new(0, 120, 212, 255),
            Rgba::new(255, 60, 60, 255),
            Rgba::new(200, 200, 200, 255),
        ];
        let mut checked = 0;
        for l in lightnesses {
            for h in hues {
                for c in chromas {
                    for k in contrasts {
                        for accent in accents {
                            for mode in [ThemeMode::Light, ThemeMode::Dark] {
                                let cfg = ThemeConfig {
                                    tint_hue: h,
                                    tint_chroma: c,
                                    contrast: k,
                                    accent,
                                    grid_strength: 1.0,
                                    light: ThemeLightness::follow(l),
                                    dark: ThemeLightness::follow(l),
                                };
                                let r = cfg.resolve(mode);
                                checked += 1;
                                let (min_l, max_l) = mode.lightness_bounds();
                                assert!((min_l..=max_l).contains(&r.resolved_lightness));
                                assert_eq!(r.dark_mode, mode.is_dark());
                                assert_eq!(r.accent, accent, "可见原色不得被算法改写");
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
                                // 两套模式统一：外围 < 工具栏 < 面板 < 卡片 < 控件 < 悬停
                                let lv = |x: Rgba| Oklch::from_rgba(x).l;
                                assert!(lv(r.workspace_bg) < lv(r.app_bg) + 0.002);
                                if r.dark_mode {
                                    assert!(lv(r.bg_elevated) > lv(r.app_bg) - 0.004);
                                } else {
                                    assert!(lv(r.bg_elevated) < lv(r.app_bg) + 0.004);
                                }
                                assert!(lv(r.surface) > lv(r.app_bg) - 0.004);
                                assert!(lv(r.surface_2) > lv(r.surface) - 0.004);
                                assert!(lv(r.surface_3) >= lv(r.surface_2) - 0.004);
                                assert!(lv(r.surface_hover) >= lv(r.surface_3) - 0.004);
                                // 画布键色白 > 黑
                                assert!(
                                    relative_luminance(r.canvas_white_row)
                                        > relative_luminance(r.canvas_black_row),
                                    "L={l} h={h} c={c} k={k} {mode:?} keys"
                                );
                                // 网格不透明且强档比弱档更远离白键底色
                                for i in 1..GridLevel::COUNT {
                                    assert_eq!(r.grid[i].a, 255);
                                    assert!(
                                        contrast_ratio(r.grid[i - 1], r.canvas_white_row)
                                            >= contrast_ratio(r.grid[i], r.canvas_white_row),
                                        "L={l} h={h} c={c} k={k} {mode:?} grid {i}"
                                    );
                                }
                                assert!(r.marquee_fill_alpha > 0.0 && r.marquee_stroke_alpha > 0.0);
                            }
                        }
                    }
                }
            }
        }
        assert_eq!(checked, 8 * 4 * 3 * 3 * 3 * 2);
    }
}
