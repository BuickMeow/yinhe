use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(not(test))]
use std::sync::{OnceLock, RwLock};

use yinhe_theme::base::BaseColors;
use yinhe_theme::egui_colors::Theme;
use yinhe_theme::{ThemeConfig, ThemeMode};

pub use yinhe_theme::egui_colors::{contrast_text, derive_theme, rgba_to_color32};

/// 当前应用主题（阶段 2 运行时层）。启动/设置页通过 [`set_theme_config`] 更新。
#[cfg(not(test))]
static CURRENT: OnceLock<RwLock<Theme>> = OnceLock::new();

/// 字体 Hinting 开关（默认开启，与 egui 默认一致）。
///
/// [`apply_to_ctx`] 每帧都会用 `Visuals::dark()/light()` 重建主题（默认
/// `font_hinting = true`），所以开关状态必须独立保存，由它写回
/// `visuals.text_options.font_hinting`，否则切换主题或换帧就会把它冲掉。
static FONT_HINTING: AtomicBool = AtomicBool::new(true);

/// 设置字体微调（Hinting）开关；下一次 [`apply_to_ctx`] 起生效。
pub fn set_font_hinting(enabled: bool) {
    FONT_HINTING.store(enabled, Ordering::Relaxed);
}

/// 当前字体微调（Hinting）开关。
pub fn font_hinting() -> bool {
    FONT_HINTING.load(Ordering::Relaxed)
}

// 测试隔离：单元测试并行运行时各线程独立持有主题，避免 A 测试临时切亮色
// 被 B 测试读到；未设置时同样回落到默认暗色，与生产初始状态一致。
#[cfg(test)]
thread_local! {
    static TEST_CURRENT: std::cell::RefCell<Option<Theme>> = const { std::cell::RefCell::new(None) };
}

/// 切换主题（旧 `BaseColors` 入口，仅测试用）：迁移为 `ThemeConfig` 后按原极性解析。
#[cfg(test)]
pub fn set_theme(base: BaseColors) {
    let mode = ThemeMode::from_legacy_bg(base.bg);
    set_theme_config(&ThemeConfig::from_base(base), mode);
}

/// 切换主题（配置 + 明暗模式入口）：解析一次，同时写入 egui 主题与 GPU 主题（同一份 `ResolvedTheme`）。
pub fn set_theme_config(config: &ThemeConfig, mode: ThemeMode) {
    let resolved = config.resolve(mode);
    let theme = Theme::from_resolved(&resolved);
    yinhe_theme::set_current_gpu_theme(yinhe_theme::GpuTheme::from_resolved(&resolved));
    #[cfg(not(test))]
    match CURRENT.get() {
        Some(lock) => {
            let mut guard = lock.write().unwrap_or_else(|e| e.into_inner());
            *guard = theme;
        }
        None => {
            let _ = CURRENT.set(RwLock::new(theme));
        }
    }
    #[cfg(test)]
    TEST_CURRENT.with(|c| *c.borrow_mut() = Some(theme));
}

/// 当前主题（未初始化时按默认暗色派生，避免 panic）。
pub fn current() -> Theme {
    #[cfg(not(test))]
    {
        match CURRENT.get() {
            Some(lock) => lock
                .read()
                .map(|t| *t)
                .unwrap_or_else(|_| derive_theme(BaseColors::DARK)),
            None => derive_theme(BaseColors::DARK),
        }
    }
    #[cfg(test)]
    {
        TEST_CURRENT.with(|c| c.borrow().unwrap_or_else(|| derive_theme(BaseColors::DARK)))
    }
}

/// 为每个 Theme 颜色字段生成 `pub fn field() -> Color32` getter，
/// 调用点保持 `crate::theme::xxx()` 风格，主题切换后所有读取自动跟随。
macro_rules! theme_getters {
    ($($getter:ident => $field:ident),* $(,)?) => {
        $(
            pub fn $getter() -> egui::Color32 {
                current().$field
            }
        )*
    };
}

theme_getters! {
    app_bg => app_bg,
    workspace_bg => workspace_bg,
    control_bg => control_bg,
    input_bg => input_bg,
    text_primary => text_primary,
    text_bright => text_bright,
    text_secondary => text_secondary,
    tab_dirty_dot => tab_dirty_dot,
    text_muted => text_muted,
    text_label => text_label,
    text_disabled => text_disabled,
    status_bar_text => status_bar_text,
    accent => accent,
    accent_text => accent_text,
    accent_hover => accent_hover,
    accent_strong => accent_strong,
    accent_soft => accent_soft,
    contrast_fg => contrast_fg,
    btn_bg => btn_bg,
    danger_text_bright => danger_text_bright,
    danger_hover => danger_hover,
    danger_soft => danger_soft,
    warning => warning,
    warning_text => warning_text,
    measure_label => measure_label,
    tick_label => tick_label,
    track_bg => track_bg,
    stripe_bg => stripe_bg,
    line_fg => line_fg,
    piano_key_white => piano_key_white,
    piano_key_black => piano_key_black,
    piano_key_separator => piano_key_separator,
    canvas_bg => canvas_bg,
    canvas_stripe => canvas_stripe,
    canvas_white_row => canvas_white_row,
    canvas_black_row => canvas_black_row,
    canvas_octave_line => canvas_octave_line,
}

/// 网格线明暗阶梯（索引见 [`crate::theme::GridLevel`]）。
pub fn grid_colors() -> [egui::Color32; yinhe_theme::GridLevel::COUNT] {
    current().grid
}

/// 单档网格线颜色。
pub fn grid_color(level: yinhe_theme::GridLevel) -> egui::Color32 {
    current().grid[level.index()]
}

/// 岛表面：和 `app_bg` 同色。岛内部件也统一用它，避免子控件边缘
/// 露出 1px 更亮的“厚度”。
pub fn island_bg() -> egui::Color32 {
    app_bg()
}

pub fn marquee_fill_alpha() -> f32 {
    current().marquee_fill_alpha
}

/// 统一悬浮色：基色向主文字混入 12%（暗色主题变亮、亮色主题变暗）。
pub fn hover_color(base: egui::Color32) -> egui::Color32 {
    current().hovered(base)
}

/// 统一按下色：基色向主文字混入 24%（比悬浮更重一档）。
pub fn pressed_color(base: egui::Color32) -> egui::Color32 {
    current().pressed(base)
}

/// 当前主题是否暗基底（egui 原生控件 Visuals 选型用）。
pub fn dark_mode() -> bool {
    current().dark_mode
}

pub fn marquee_stroke_alpha() -> f32 {
    current().marquee_stroke_alpha
}

/// Conductor 曲线/轨道指示色：主文字色系（跟随主题 `text_primary`，而非固定黑白）。
pub fn conductor_color() -> egui::Color32 {
    text_primary()
}

pub fn conductor_color_f32() -> [f32; 4] {
    let c = conductor_color();
    [
        c.r() as f32 / 255.0,
        c.g() as f32 / 255.0,
        c.b() as f32 / 255.0,
        c.a() as f32 / 255.0,
    ]
}

/// 危险色（关闭按钮/窗口按钮 hover 等）。
/// macOS 无窗口按钮，getter 在该平台为死代码。
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub fn danger() -> egui::Color32 {
    current().danger
}

pub fn success() -> egui::Color32 {
    current().success
}

/// 把统一主题应用到 egui Context（主界面与启动页共用同一 Context）。
///
/// 必须用 `set_theme(ThemePreference)` 而非直接 SetTheme，
/// 否则下一帧被窗口深浅同步逻辑覆写。
pub fn apply_to_ctx(ctx: &egui::Context) {
    ctx.set_theme(if dark_mode() {
        egui::ThemePreference::Dark
    } else {
        egui::ThemePreference::Light
    });
    ctx.set_visuals({
        let mut visuals = if dark_mode() {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        };
        // 弹窗/面板背景色统一为程序背景色（egui 默认 gray(27) 与主题不符）
        visuals.window_fill = app_bg();
        visuals.panel_fill = app_bg();
        // 选中高亮统一为唯一的 accent_soft 浅底。
        // `selection.stroke` 在 egui 里同时充当「选中文字色」与「聚焦 TextEdit 外框色」，
        // 取主文字色才能保证选中文字可见。
        visuals.selection.bg_fill = accent_soft();
        visuals.selection.stroke = egui::Stroke::new(1.5, text_primary());
        // 闪烁竖线（光标）与 IME 下划线改用强调色
        let accent = accent();
        visuals.text_cursor.stroke = egui::Stroke::new(2.0, accent);
        visuals.text_cursor.preview = false;
        visuals.ime_composition.active_underline_stroke = egui::Stroke::new(2.0, accent);
        visuals.ime_composition.inactive_underline_stroke =
            egui::Stroke::new(2.0, accent.linear_multiply(0.5));
        // 输入框/TextEdit 背景呼应主题（egui 默认灰色与主题不搭）
        // 表格斑马纹跟随主题（事件表等数据密集列表）。
        visuals.table.stripe_fill = Some(stripe_bg());
        visuals.extreme_bg_color = input_bg();
        // egui 原生控件（Button/ComboBox/Slider/Checkbox 等）三态统一：
        // inactive = btn_bg，hover/active 用统一增益；描边统一 line_fg
        let btn = btn_bg();
        visuals.widgets.inactive.bg_fill = btn;
        visuals.widgets.inactive.weak_bg_fill = app_bg();
        visuals.widgets.hovered.bg_fill = hover_color(btn);
        visuals.widgets.hovered.weak_bg_fill = hover_color(app_bg());
        visuals.widgets.active.bg_fill = pressed_color(btn);
        visuals.widgets.active.weak_bg_fill = pressed_color(app_bg());
        // 控件一律无边框（按钮/分段/下拉/输入都靠填充明度区分，悬停只提亮填充）；
        // 描边只留给浮层轮廓与结构分隔线，避免控件出现“硬框”。
        let line = line_fg();
        visuals.widgets.inactive.fg_stroke = egui::Stroke::new(1.5, text_primary());
        visuals.widgets.inactive.bg_stroke = egui::Stroke::NONE;
        visuals.widgets.hovered.fg_stroke = egui::Stroke::new(1.5, text_primary());
        visuals.widgets.hovered.bg_stroke = egui::Stroke::NONE;
        visuals.widgets.active.fg_stroke = egui::Stroke::new(1.5, text_primary());
        visuals.widgets.active.bg_stroke = egui::Stroke::NONE;
        visuals.widgets.noninteractive.fg_stroke = egui::Stroke::new(1.5, text_disabled());
        // 原生控件文字统一用主题主文字色（egui 默认灰与主题不协调）
        visuals.override_text_color = Some(text_primary());
        // Noninteractive 态（disabled 按钮等）背景也统一为 app_bg：
        // 缺省会回落到 egui 默认灰，与主题背景不一致（亮色主题下差异明显）
        visuals.widgets.noninteractive.weak_bg_fill = app_bg();
        // 弹窗/菜单统一外观：主题描边 + 8px 圆角 + 轻阴影。
        // egui 的 `Popup`、`Frame::menu`、`Frame::popup` 默认都读取这三个字段，
        // 在这里设一次即可让所有弹窗共享同一套边框/圆角，不必逐处手写。
        visuals.window_stroke = egui::Stroke::new(1.0, line);
        visuals.menu_corner_radius = egui::CornerRadius::same(8);
        visuals.window_corner_radius = egui::CornerRadius::same(8);
        visuals.popup_shadow = egui::Shadow {
            offset: [0, 4],
            blur: 16,
            spread: 0,
            color: egui::Color32::from_black_alpha(if dark_mode() { 96 } else { 32 }),
        };
        // 字体微调（Hinting）保持独立于主题：每次重建 Visuals 时写回当前开关，
        // 否则切换主题/下一帧重跑本函数会把用户关闭的 Hinting 又打开。
        visuals.text_options.font_hinting = font_hinting();
        visuals
    });
    ctx.all_styles_mut(|style| {
        // 全局关闭 Label 文字选择：历史记录/设置项等点击行时不会误拖选文字。
        // TextEdit 仍可正常选择输入内容（由 TextEdit 自己处理）。
        style.interaction.selectable_labels = false;
        // 所有弹窗四边统一 8px 内边距（默认 6 过窄），左右/上下各自对称；
        // 配合行内 `(行高-字高)/2` 的左右/上下对称边距 → 首行文字左=上=下。
        style.spacing.menu_margin = egui::Margin::same(8);
        // 所有弹层必须通过 `widgets::popup` 按内容测量并显式给出宽度：默认宽度设 0，
        // 未显式给宽的 justified 弹层会收缩而非铺满 4096 像素。高度保持放大，
        // 让首轮测量的 ScrollArea 由视口约束而不是 egui 默认 400 截断。
        style.spacing.default_area_size = egui::vec2(0.0, 4096.0);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use yinhe_theme::base::BaseColors;

    /// 回归：Conductor 必须使用主文字色系（text_primary），而非固定白/黑
    #[test]
    fn conductor_equals_text_primary() {
        // 只切两套代表性主题，减少并行测试观察到中间主题的窗口
        for base in [BaseColors::DARK, BaseColors::LIGHT] {
            set_theme(base);
            assert_eq!(
                conductor_color(),
                text_primary(),
                "Conductor 应等于 text_primary"
            );
            assert_eq!(conductor_color_f32()[3], 1.0);
        }
        set_theme(BaseColors::DARK);
    }

    /// 所有 popup 共用同一套主题外观：主题描边 + 统一圆角/阴影/对称内边距。
    #[test]
    fn apply_to_ctx_unifies_popup_frame_and_margins() {
        for base in [BaseColors::DARK, BaseColors::LIGHT] {
            set_theme(base);
            let ctx = egui::Context::default();
            apply_to_ctx(&ctx);
            let style = ctx.global_style();
            let stroke = style.visuals.window_stroke;
            assert_eq!(stroke.width, 1.0, "弹窗描边宽度");
            assert_eq!(stroke.color, line_fg(), "弹窗描边应跟随主题 line_fg");
            assert_eq!(
                style.visuals.menu_corner_radius,
                egui::CornerRadius::same(8)
            );
            assert_eq!(
                style.visuals.window_corner_radius,
                egui::CornerRadius::same(8)
            );
            assert!(
                style.visuals.popup_shadow.blur > 0 && style.visuals.popup_shadow.color.a() > 0,
                "弹窗阴影应可见"
            );
            let margin = style.spacing.menu_margin;
            assert_eq!(margin.left, margin.right, "弹窗左右内边距对称");
            assert_eq!(margin.top, margin.bottom, "弹窗上下内边距对称");
            assert!(margin.left >= 8, "弹窗内边距不应过窄，实际 {}", margin.left);
            assert_eq!(
                style.spacing.default_area_size.x, 0.0,
                "Area 默认宽度必须为 0，弹层宽度必须显式测量，防止无约束铺满"
            );
            assert!(
                style.spacing.default_area_size.y > 400.0,
                "Area 默认高度不能仍是 400，否则弹窗内 ScrollArea 会被迫滚动"
            );
        }
        set_theme(BaseColors::DARK);
    }

    /// 字体微调开关：写入 Visuals，且切换主题重跑 `apply_to_ctx` 后仍然保持。
    #[test]
    fn font_hinting_flag_survives_theme_reapply() {
        set_font_hinting(false);
        for base in [BaseColors::DARK, BaseColors::LIGHT, BaseColors::DARK] {
            set_theme(base);
            let ctx = egui::Context::default();
            apply_to_ctx(&ctx);
            assert!(
                !ctx.global_style().visuals.text_options.font_hinting,
                "关闭 Hinting 后主题重建不应把它恢复成默认开启"
            );
        }
        set_font_hinting(true);
        let ctx = egui::Context::default();
        apply_to_ctx(&ctx);
        assert!(
            ctx.global_style().visuals.text_options.font_hinting,
            "默认应保持 Hinting 开启"
        );
    }

    /// 新增预设全部派生成功且 dark_mode 正确（100 套，含热门移植）
    #[test]
    fn all_presets_have_consistent_dark_mode() {
        for (name, base) in BaseColors::PRESETS {
            let t = derive_theme(base);
            assert_eq!(
                t.dark_mode,
                base.is_dark(),
                "preset {name} dark_mode 与 bg 亮度不一致"
            );
            // 所有主题文字与背景必须可区分
            assert_ne!(t.text_primary, t.app_bg, "preset {name}");
        }
    }
}
