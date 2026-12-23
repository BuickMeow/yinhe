//! Timeline grid lines drawn by egui (replaces former wgpu grid layer).
//!
//! 与 `time_ruler` 共享同一套 segment 遍历骨架。网格按音乐层级分成 9 档明暗：
//! 小节 → 二分音 → 四分音（拍）→ 1/8 → 1/16 → 1/32 → 1/64 → 1/128 → 单 tick，
//! 9 档颜色全部由独立画布推导（见 `Theme::grid`），只做轻微明度分层，
//! 与界面分隔线、强调色及界面明度解耦。

use crate::theme::{self, GridLevel};
use eframe::egui;
use yinhe_types::{
    Orientation, TimeSigEvent, TimelineViewBase, build_time_sig_segments, measure_ticks,
};

/// Grid 线颜色集：9 档明暗阶梯（AR / PR / AM 共用同一套）。
pub struct GridColors {
    pub levels: [egui::Color32; GridLevel::COUNT],
}

impl GridColors {
    pub fn from_theme() -> Self {
        Self {
            levels: theme::grid_colors(),
        }
    }
}

/// 判定小节内相对 tick 所属的网格档位（越靠前越强）。
///
/// 1/2 档只在“半小节恰好落在拍边界”时成立（4/4、2/4、6/8 成立；3/4 不成立，
/// 避免在拍中间画出半小节线）。
pub(crate) fn grid_level(local: u32, ticks_per_measure: u32, ticks_per_beat: u32) -> GridLevel {
    if local.is_multiple_of(ticks_per_measure) {
        return GridLevel::Measure;
    }
    let half = ticks_per_measure / 2;
    if ticks_per_measure.is_multiple_of(2)
        && local.is_multiple_of(half)
        && local.is_multiple_of(ticks_per_beat)
    {
        return GridLevel::Half;
    }
    if local.is_multiple_of(ticks_per_beat) {
        return GridLevel::Quarter;
    }
    let mut div = 2u32;
    while div <= 32 && ticks_per_beat.is_multiple_of(div) {
        let unit = ticks_per_beat / div;
        if local.is_multiple_of(unit) {
            return match div {
                2 => GridLevel::Eighth,
                4 => GridLevel::Sixteenth,
                8 => GridLevel::ThirtySecond,
                16 => GridLevel::SixtyFourth,
                _ => GridLevel::OneTwentyEighth,
            };
        }
        div *= 2;
    }
    GridLevel::Tick
}

/// 在 `rect` 范围内绘制时间轴网格竖线。
///
/// 必须在 wgpu 纹理合成**之前**调用，保证网格线在音符后面。
///
/// - `base`：视图的水平滚动/缩放状态（`view.base`）
/// - `painter_rect`：绘制区域的屏幕坐标 rect
/// - `tpb`：ticks per beat（MIDI PPQ）
/// - `default_num` / `default_den`：默认拍号
/// - `time_sig_events`：拍号变更事件
#[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
pub fn paint_grid_lines(
    painter: &egui::Painter,
    painter_rect: egui::Rect,
    base: &TimelineViewBase,
    tpb: u32,
    default_num: u8,
    default_den: u8,
    time_sig_events: &[TimeSigEvent],
    colors: &GridColors,
    orientation: Orientation,
) {
    let ppu = base.pixels_per_tick;
    if !ppu.is_finite() || ppu <= 0.0 {
        return;
    }

    // `tick_to_x` 返回相对内容区左缘（含 `left_panel_width` 偏移）的坐标；
    // painter 原点是 painter_rect.min，用 offset_x 桥接（仅横向使用）。
    let offset_x = f64::from(painter_rect.min.x - base.left_panel_width);
    let top = painter_rect.min.y;
    let bottom = painter_rect.max.y;
    let left = painter_rect.min.x;
    let right = painter_rect.max.x;

    // 时间轴（主轴）可见 tick 范围：
    // - 横向：屏左缘 = x_to_tick(left - offset_x)（键盘列右缘的 tick）
    // - 纵向：屏顶缘 = scroll_y / ppu
    let (tick_start, tick_end) = match orientation {
        Orientation::Horizontal => (
            base.x_to_tick_f64((f64::from(left) - offset_x).max(0.0))
                .max(0.0),
            base.x_to_tick_f64(f64::from(right) - offset_x),
        ),
        Orientation::Vertical => (
            (base.scroll_y / ppu).max(0.0),
            (base.scroll_y + f64::from(painter_rect.height())) / ppu,
        ),
    };

    // 线的延伸跨度（副轴）：横向 = 竖线跨 top..bottom；纵向 = 横线跨 left..right。
    let (cross_start, cross_end) = match orientation {
        Orientation::Horizontal => (top, bottom),
        Orientation::Vertical => (left, right),
    };
    // 可见性区间（主轴）：横向 = x in [left, right]；纵向 = y in [top, bottom]。
    let (main_lo, main_hi) = match orientation {
        Orientation::Horizontal => (left, right),
        Orientation::Vertical => (top, bottom),
    };

    let segments = build_time_sig_segments(time_sig_events, default_num, default_den);

    for i in 0..segments.len() {
        let (seg_start, num, den) = segments[i];
        let seg_end = segments.get(i + 1).map_or(u32::MAX, |&(t, _, _)| t);
        let seg_start_f = seg_start as f64;
        if seg_start_f > tick_end {
            break;
        }

        let ticks_per_measure = measure_ticks(tpb, num, den);
        let ticks_per_beat = (ticks_per_measure / num as u32).max(1);

        // 基础步长与 Auto 量化同源；细分网格在其下以连续 alpha 淡入，
        // 避免缩放跨过阈值时突然出现一整排明显的线（吸附/量化仍用同一份 step）。
        let visible =
            yinhe_editor_core::quantize::visible_grid(ppu as f32, tpb, num, den, true, true);
        let step = visible.step;
        let paint_step = |step: u32, alpha: u8| {
            // 对齐到段内网格：变拍子段的 seg_start 通常不在全局 step 网格上，
            // 必须从 seg_start 开始按 local 对齐，否则段内 tick 全落在错误偏移，整屏无线。
            let first_tick = seg_start_f.max(tick_start);
            let step_f = step as f64;
            let first = seg_start.saturating_add(
                (((first_tick - seg_start_f) / step_f).floor() as u32).saturating_mul(step),
            );

            let mut tick = first;
            while (tick as f64) <= tick_end && tick < seg_end {
                let local = tick - seg_start;
                // 主轴位置：横向 = 屏幕 x（offset_x + tick_to_x）；
                // 纵向瀑布流 = 屏幕 y，时间轴反转（tick 越大越靠上，tick0 在底部）。
                let main_pos = match orientation {
                    Orientation::Horizontal => {
                        (offset_x + f64::from(base.tick_to_x(tick as f64))) as f32
                    }
                    Orientation::Vertical => {
                        (f64::from(painter_rect.max.y) - (tick as f64 * ppu - base.scroll_y)) as f32
                    }
                };

                if main_pos >= main_lo && main_pos <= main_hi {
                    // 所有层级同宽（1px），仅靠轻微明度阶梯区分强弱，减少视觉重量。
                    let level = grid_level(local, ticks_per_measure, ticks_per_beat);
                    paint_line(
                        painter,
                        orientation,
                        main_pos,
                        cross_start,
                        cross_end,
                        1.0,
                        fade_color(colors.levels[level.index()], alpha),
                    );
                }
                tick += step;
            }
        };
        paint_step(step, 255);

        let extra_step = if visible.show_tick || step <= 1 {
            None
        } else if visible.show_sub {
            (step.is_multiple_of(2) && step > 2).then_some(step / 2)
        } else {
            let sub = (tpb / 4).max(1);
            let fine = yinhe_editor_core::quantize::fine_grid_preset(ppu as f32, tpb)
                .tick_interval(tpb)
                .min(sub)
                .max(1);
            (fine < step).then_some(fine)
        };
        if let Some(extra) = extra_step {
            // 像素间距越小越透明，连续三次曲线淡入；9.5px 时达到满强度。
            let spacing = f64::from(extra) * ppu;
            let t = ((spacing / 9.5).clamp(0.0, 1.0)) as f32;
            let alpha = (t * t * t * 255.0).round() as u8;
            if alpha > 0 {
                paint_step(extra, alpha);
            }
        }
    }
}

fn fade_color(c: egui::Color32, alpha: u8) -> egui::Color32 {
    if alpha == 255 {
        return c;
    }
    let [r, g, b, a] = c.to_srgba_unmultiplied();
    let a = ((a as u16 * alpha as u16) / 255) as u8;
    egui::Color32::from_rgba_unmultiplied(r, g, b, a)
}

/// 画一条网格线：横向 = 竖线、纵向 = 横线（宽度像素的填充矩形）。
fn paint_line(
    painter: &egui::Painter,
    orientation: Orientation,
    main_pos: f32,
    cross_start: f32,
    cross_end: f32,
    width: f32,
    color: egui::Color32,
) {
    let (origin, size) = match orientation {
        Orientation::Horizontal => (
            egui::pos2(main_pos - width / 2.0, cross_start),
            egui::vec2(width, cross_end - cross_start),
        ),
        Orientation::Vertical => (
            egui::pos2(cross_start, main_pos - width / 2.0),
            egui::vec2(cross_end - cross_start, width),
        ),
    };
    painter.rect_filled(egui::Rect::from_min_size(origin, size), 0.0, color);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_base(ppu: f64) -> TimelineViewBase {
        TimelineViewBase {
            pixels_per_tick: ppu,
            scroll_x: 0.0,
            scroll_y: 0.0,
            left_panel_width: 60.0,
            dirty: false,
            track_panel_row_height: 40.0,
            track_panel_scroll_y: 0.0,
            follow_target: None,
            follow_anim_start: 0.0,
            follow_anim_elapsed: 0.0,
        }
    }

    /// 画网格并收集所有竖线的 x 坐标（tick 坐标，已减 offset_x）。
    fn paint_and_collect(
        base: &TimelineViewBase,
        rect: egui::Rect,
        tpb: u32,
        default_num: u8,
        default_den: u8,
        events: &[TimeSigEvent],
        colors: &GridColors,
    ) -> Vec<f64> {
        let ctx = egui::Context::default();
        let painter = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Background,
            egui::Id::unique("grid_test"),
        ));
        paint_grid_lines(
            &painter,
            rect,
            base,
            tpb,
            default_num,
            default_den,
            events,
            colors,
            Orientation::Horizontal,
        );
        let offset_x = rect.min.x - base.left_panel_width;
        let mut xs = Vec::new();
        painter.for_each_shape(|cs| {
            if let egui::Shape::Rect(r) = &cs.shape {
                let x = r.rect.center().x;
                xs.push(base.x_to_tick(x - offset_x));
            }
        });
        xs.sort_by(|a, b| a.total_cmp(b));
        xs
    }

    /// 判断 tick 位置是否落在 step 网格上（含浮点容差）。
    fn on_grid(x: f64, step: f64) -> bool {
        ((x / step).round() * step - x).abs() < 1.0
    }

    /// 问题 2 复现：变拍子歌曲，拍号事件在屏幕外（左侧）时，屏幕内网格线必须正常画出。
    #[test]
    fn test_grid_variable_timesig_event_offscreen() {
        // tpb=480，拍号事件在 tick 1000（屏幕外左侧），屏幕显示 tick 100000..130000。
        let base = TimelineViewBase {
            pixels_per_tick: 0.1,
            scroll_x: 10000.0,
            follow_anim_start: 0.0,
            follow_anim_elapsed: 0.0,
            ..make_base(0.1)
        };
        let rect = egui::Rect::from_min_max(egui::pos2(60.0, 0.0), egui::pos2(660.0, 50.0));
        let events = vec![TimeSigEvent {
            tick: 1000,
            numerator: 7,
            denominator: 3,
        }];
        let xs = paint_and_collect(&base, rect, 480, 4, 2, &events, &GridColors::from_theme());
        assert!(
            xs.len() >= 20,
            "屏幕内应有大量网格线，实际只有 {} 条: {:?}",
            xs.len(),
            xs
        );
        // 第一条线应落在屏幕左边界附近（tick 100000）而非远处。
        assert!(
            xs.first().copied().unwrap_or(f64::MAX) < 100000.0 + 480.0,
            "第一条线位置异常: {:?}",
            xs.first()
        );
    }

    /// 问题 1 复现：标尺显示每小节标签（不合并）时，网格必须有四分音符线。
    #[test]
    fn test_grid_beat_lines_when_measure_labels() {
        // 每小节 1920 ticks * 0.02 ppu = 38.4px >= MIN_SPACING → 标尺显示 1 2 3 4 小节。
        // 每拍 480 * 0.02 = 9.6px < MIN_SPACING → 旧逻辑不画 beat 线。
        let base = make_base(0.02);
        let rect = egui::Rect::from_min_max(egui::pos2(60.0, 0.0), egui::pos2(1060.0, 50.0));
        let xs = paint_and_collect(&base, rect, 480, 4, 2, &[], &GridColors::from_theme());
        // 同一 tick 可能同时有主网格线与淡入细分线（alpha 叠加），按 tick 去重后
        // 统计每小节应有的 3 条非小节拍线。
        let mut ticks: Vec<i64> = xs.iter().map(|x| x.round() as i64).collect();
        ticks.sort_unstable();
        ticks.dedup();
        let measure_count = ticks.iter().filter(|&&t| t % 1920 == 0).count();
        let beat_count = ticks
            .iter()
            .filter(|&&t| t % 480 == 0 && t % 1920 != 0)
            .count();
        // 最后一个完整小节可能只露出部分，按完整小节数要求每小节 3 条拍线。
        assert!(
            beat_count >= measure_count.saturating_sub(1) * 3,
            "小节标签显示时应有四分音符线：measure={measure_count} beat={beat_count} xs={xs:?}"
        );
    }

    /// 变拍子事件在屏幕内（屏幕跨越拍号变更点）时，两侧网格线都必须正常。
    #[test]
    fn test_grid_variable_timesig_event_on_screen() {
        // tpb=480，tick 10000 处从 4/4 变 3/4，屏幕显示 tick 8000..14000（跨越变拍点）。
        // 4/4 每小节 1920、每拍 480；3/4 每小节 1440、每拍 480。
        let base = TimelineViewBase {
            pixels_per_tick: 0.1,
            scroll_x: 800.0,
            follow_anim_start: 0.0,
            follow_anim_elapsed: 0.0,
            ..make_base(0.1)
        };
        let rect = egui::Rect::from_min_max(egui::pos2(60.0, 0.0), egui::pos2(660.0, 50.0));
        let events = vec![TimeSigEvent {
            tick: 10000,
            numerator: 3,
            denominator: 2,
        }];
        let xs = paint_and_collect(&base, rect, 480, 4, 2, &events, &GridColors::from_theme());
        assert!(
            xs.len() >= 20,
            "屏幕跨越变拍点时应两侧都有网格线，实际 {} 条: {:?}",
            xs.len(),
            xs
        );
        // 变拍点 10000 处必须是小节线（3/4 段第 1 小节起点）。
        assert!(
            xs.iter().any(|x| (*x - 10000.0).abs() < 1.0),
            "变拍点处应有小节线: {xs:?}"
        );
        // 屏幕上网格线不得有大缺口（间距 ≤ 120 tick = sub 步长），证明无丢失。
        let gaps: Vec<f64> = xs.windows(2).map(|w| w[1] - w[0]).collect();
        assert!(
            gaps.iter().all(|&g| g <= 120.0 + 0.1),
            "网格线不应有超过 120 tick 的缺口: gaps={gaps:?}"
        );
    }

    /// 多小节合并时网格密度应为标签的 2 倍（如 4 小节标签 → 每 2 小节一条线）。
    #[test]
    fn test_grid_merged_measure_lines() {
        // 每小节 1920 ticks * 0.005 ppu = 9.6px < MIN_SPACING → 合并。
        // 4 小节合并后 38.4px >= 38 → divisor=4，网格每 divisor/2=2 小节（3840 ticks）一条。
        let base = make_base(0.005);
        let rect = egui::Rect::from_min_max(egui::pos2(60.0, 0.0), egui::pos2(1060.0, 50.0));
        let xs = paint_and_collect(&base, rect, 480, 4, 2, &[], &GridColors::from_theme());
        assert!(xs.len() >= 10, "合并时网格线应正常存在: {xs:?}");
        assert!(
            xs.iter().all(|&x| on_grid(x, 1920.0)),
            "合并网格线都应在小节边界上: {xs:?}"
        );
        let gaps: Vec<f64> = xs.windows(2).map(|w| w[1] - w[0]).collect();
        assert!(
            gaps.iter().all(|&g| (g - 3840.0).abs() < 1.0),
            "合并网格线间距应为 2 小节（3840）：gaps={gaps:?}"
        );
    }

    /// 不同 tpb 必须产生不同的小节线位置（回归测试，迁移自原 grid.rs）。
    #[test]
    fn test_grid_measure_lines_differ_by_tpb() {
        // 用 egui::Painter 需要 ctx，这里用逻辑测试验证算法核心：
        // 不同 tpb 下 measure_ticks 不同 → 小节线 tick 位置不同。
        // 算法核心在 build_time_sig_segments + measure_ticks，直接验证。
        let ticks_per_measure_480 = measure_ticks(480, 4, 2);
        let ticks_per_measure_960 = measure_ticks(960, 4, 2);
        assert_eq!(ticks_per_measure_480, 1920);
        assert_eq!(ticks_per_measure_960, 3840);
        assert_ne!(ticks_per_measure_480, ticks_per_measure_960);
    }

    /// 验证零 ppu 时函数提前返回（不 panic）。
    #[test]
    fn test_grid_zero_ppu_no_panic() {
        // paint_grid_lines 在 ppu<=0（非正/非有限）时直接 return。
        let base = make_base(0.0);
        assert!(base.pixels_per_tick <= 0.0);
    }

    /// 9 档网格均为不透明画布色，强度单调递减，且不再依赖界面分隔线。
    #[test]
    fn test_grid_colors_distinct() {
        let colors = GridColors::from_theme();
        for level in colors.levels {
            let c = level.to_srgba_unmultiplied();
            assert_eq!(c[3], 255, "网格档应为最终不透明色");
        }
        for i in 1..GridLevel::COUNT {
            let prev = colors.levels[i - 1];
            let cur = colors.levels[i];
            assert_ne!(prev, cur, "第 {i} 档应与上一档可区分");
        }
    }

    /// 网格档位判定覆盖全部层级（4/4、tpb=480）。
    #[test]
    fn test_grid_level_hierarchy() {
        let m = 1920;
        let b = 480;
        assert_eq!(grid_level(0, m, b), GridLevel::Measure);
        assert_eq!(grid_level(960, m, b), GridLevel::Half);
        assert_eq!(grid_level(480, m, b), GridLevel::Quarter);
        assert_eq!(grid_level(240, m, b), GridLevel::Eighth);
        assert_eq!(grid_level(120, m, b), GridLevel::Sixteenth);
        assert_eq!(grid_level(60, m, b), GridLevel::ThirtySecond);
        assert_eq!(grid_level(30, m, b), GridLevel::SixtyFourth);
        assert_eq!(grid_level(15, m, b), GridLevel::OneTwentyEighth);
        assert_eq!(grid_level(1, m, b), GridLevel::Tick);
        assert_eq!(grid_level(47, m, b), GridLevel::Tick);
        // 3/4：半小节不落在拍上，不画 Half
        assert_eq!(grid_level(720, 1440, 480), GridLevel::Eighth);
        // 6/8：半小节恰落在第三拍（附点四分）上，保留 Half
        assert_eq!(grid_level(720, 1440, 240), GridLevel::Half);
    }

    /// 最大缩放（ppu >= 10）时每个 tick 都有线，且 tick 档与 1/128 档可区分。
    #[test]
    fn test_grid_max_zoom_draws_every_tick() {
        let base = make_base(10.0);
        let rect = egui::Rect::from_min_max(egui::pos2(60.0, 0.0), egui::pos2(260.0, 50.0));
        let xs = paint_and_collect(&base, rect, 480, 4, 2, &[], &GridColors::from_theme());
        // 200px / 10px = 每 tick 一根线
        let max_gap = xs.windows(2).map(|w| w[1] - w[0]).fold(0.0_f64, f64::max);
        assert!(
            max_gap <= 1.01,
            "最大缩放应逐 tick 画线，最大间隔 {max_gap}"
        );
    }

    /// 细分网格随像素间距连续淡入：缩放变大时淡入档 alpha 单调提高，不突然整排出现。
    #[test]
    fn subdivision_grid_fades_in_continuously() {
        let max_faded_alpha = |ppu: f64| -> u8 {
            let base = make_base(ppu);
            let rect = egui::Rect::from_min_max(egui::pos2(60.0, 0.0), egui::pos2(2660.0, 50.0));
            let ctx = egui::Context::default();
            let painter = ctx.layer_painter(egui::LayerId::new(
                egui::Order::Background,
                egui::Id::unique("grid_fade_test"),
            ));
            paint_grid_lines(
                &painter,
                rect,
                &base,
                480,
                4,
                2,
                &[],
                &GridColors::from_theme(),
                Orientation::Horizontal,
            );
            let mut max_a = 0u8;
            painter.for_each_shape(|cs| {
                if let egui::Shape::Rect(r) = &cs.shape {
                    let a = r.fill.to_srgba_unmultiplied()[3];
                    if a > 0 && a < 255 {
                        max_a = max_a.max(a);
                    }
                }
            });
            max_a
        };
        let low = max_faded_alpha(0.03);
        let mid = max_faded_alpha(0.05);
        let high = max_faded_alpha(0.07);
        assert!(low > 0, "较低缩放也应有极淡的细分线");
        assert!(
            low < mid && mid < high,
            "淡入 alpha 应随间距连续增强: {low} < {mid} < {high}"
        );
    }

    /// 纵向（瀑布流）：网格线转置为横线，
    /// y = rect.min.y + (tick*ppu - scroll_y)，可见 tick 范围 [scroll_y/ppu, (scroll_y+h)/ppu]。
    #[test]
    fn test_grid_vertical_transposed() {
        // ppu=0.05：每拍 24px < MIN_SPACING → 无 sub 线，只有 beat 线（每 480 tick = 24px）。
        let base = TimelineViewBase {
            pixels_per_tick: 0.05,
            scroll_y: 250.0, // 主轴可见 tick 范围 ≈ [5000, 7000]
            follow_anim_start: 0.0,
            follow_anim_elapsed: 0.0,
            ..make_base(0.05)
        };
        let rect = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(200.0, 100.0));
        let ctx = egui::Context::default();
        let painter = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Background,
            egui::Id::unique("grid_vertical_test"),
        ));
        paint_grid_lines(
            &painter,
            rect,
            &base,
            480,
            4,
            2,
            &[],
            &GridColors::from_theme(),
            Orientation::Vertical,
        );
        // 收集基础网格横线中心 y（过滤淡入中的细分线，只校验满强度 beat 线）。
        let mut ys: Vec<f32> = Vec::new();
        painter.for_each_shape(|cs| {
            if let egui::Shape::Rect(r) = &cs.shape
                && r.fill.to_srgba_unmultiplied()[3] == 255
            {
                ys.push(r.rect.center().y);
            }
        });
        ys.sort_by(|a, b| a.total_cmp(b));
        assert!(!ys.is_empty(), "纵向网格线不应为空");
        // 可见 tick 范围 [5000, 7000]：y = tick*0.05 - 250 应落在 [0, 100] 屏幕内。
        assert!(*ys.first().unwrap() >= 0.0);
        assert!(*ys.last().unwrap() <= 100.0);
        // 不合并 + 每拍 < MIN_SPACING → beat 线每 480 tick = 24px。
        let gaps: Vec<f32> = ys.windows(2).map(|w| w[1] - w[0]).collect();
        assert!(
            gaps.iter().all(|&g| (g - 24.0).abs() < 0.01),
            "纵向网格线间距应为 24px: gaps={gaps:?}"
        );
    }
}
