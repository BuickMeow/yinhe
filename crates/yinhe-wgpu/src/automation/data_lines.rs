use crate::vertex::CurveInstance;
use yinhe_theme::GpuTheme;
use yinhe_types::AutomationPanelView;
use yinhe_types::{AnchorSelection, AutomationEvent, AutomationLane, SegmentShape, TRACK_PALETTE};

/// 选中锚点的放大倍数与提亮比例：保留轨道色，通过明度与尺寸表达选中。
const SELECTED_ANCHOR_SCALE: f32 = 1.35;
const SELECTED_ANCHOR_LIFT: f32 = 0.55;

fn selected_anchor_color(color: [f32; 3], dark_mode: bool) -> [f32; 4] {
    let target = if dark_mode { 1.0 } else { 0.0 };
    [
        color[0] + (target - color[0]) * SELECTED_ANCHOR_LIFT,
        color[1] + (target - color[1]) * SELECTED_ANCHOR_LIFT,
        color[2] + (target - color[2]) * SELECTED_ANCHOR_LIFT,
        1.0,
    ]
}

/// 自动化曲线的线宽（SDF 半宽，像素）。视觉宽度 ≈ 2×thickness + 1px AA。
/// 移动端触屏需要更明显的曲线：比原 0.5 翻倍。
const LINE_THICKNESS: f32 = 1.0;
/// Step 锚点（实心方块）的半边长，像素。移动端默认显示，做大方便手指命中。
const ANCHOR_SQUARE_HALF: f32 = 5.0;
/// 缓动锚点（实心菱形）的半对角线，像素。
const ANCHOR_DIAMOND_RADIUS: f32 = 6.0;
/// 桌面端锚点缩放：恢复移动端放大前的视觉尺寸（3px 半径档）。
pub const ANCHOR_SCALE_DESKTOP: f32 = 0.5;
/// 触屏端（Flutter）锚点缩放：手指命中友好。
pub const ANCHOR_SCALE_TOUCH: f32 = 1.0;
/// 贝塞尔控制点（空心圆）外半径，像素。
const CTRL_POINT_RADIUS: f32 = 4.0;
/// 控制点到锚点的连线线宽。
const CTRL_HANDLE_THICKNESS: f32 = 0.5;
/// 控制点连线的不透明度（比锚点淡）。
const CTRL_HANDLE_ALPHA: f32 = 0.5;
/// 自动化线段的不透明度（展开 lane）。
pub(crate) const LINE_ALPHA: f32 = 0.85;
/// 折叠预览曲线的不透明度：比展开时更淡，避免压过音符。
pub(crate) const FOLDED_ALPHA: f32 = 0.35;

/// 一个需要绘制的线段（panel 局部像素坐标）。
///
/// `shape` 描述 `(x1,y1) → (x2,y2)` 的插值方式。
struct SegSpan {
    x1: f32,
    y1: f32,
    shape: SegmentShape,
    x2: f32,
    y2: f32,
    /// Curve 段采样所需（Step/chase/right 段填 0，不用）
    tick1: u32,
    tick2: u32,
    v1: f32,
    v2: f32,
}

/// 把 lane.events 转换成需要绘制的段列表。
///
/// # 段的类型
/// - **chase 段**：从 grid 左边缘到第一个可见事件（Step shape，保持 chase 值）
/// - **event 段**：从一个事件到下一个事件（用前一个事件的 shape）
/// - **right 段**：从最后一个事件到右边界（Step shape，保持最后值）
///
/// 单锚点情况下，visible_events 只有 1 个事件，循环第一次迭代产生
/// dx=0 的竖直跳变段（chase_y → evt.value），render_segment 走 dx<=0 分支
/// 正确画竖线；right 段从锚点画到右边界，保持锚点值。
#[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
fn collect_segments(
    lane: &AutomationLane,
    view: &AutomationPanelView,
    max_val: f32,
    w: f32,
    pad_start: u32,
    pad_end: u32,
    x_offset: f32,
    grid_left_x: f32,
) -> Vec<SegSpan> {
    let ppu = view.base.pixels_per_tick;
    let visible_events = lane.events_in_range(pad_start, pad_end);
    let mut segs = Vec::new();

    // 无可见事件：在 chase 值处画一条横贯网格的横线
    if visible_events.is_empty() {
        let idx = lane.events.partition_point(|e| e.tick < pad_start);
        let val = if idx > 0 {
            lane.events[idx - 1].value
        } else {
            0.0
        };
        let y = view.value_to_y(val, max_val);
        if w > grid_left_x {
            segs.push(SegSpan {
                x1: grid_left_x,
                y1: y,
                shape: SegmentShape::Step,
                x2: w,
                y2: y,
                tick1: 0,
                tick2: 0,
                v1: 0.0,
                v2: 0.0,
            });
        }
        return segs;
    }

    // chase 值（第一个可见事件之前的值）
    let prev_idx = lane
        .events
        .partition_point(|e| e.tick < visible_events[0].tick);
    let chase_val = if prev_idx > 0 {
        lane.events[prev_idx - 1].value
    } else {
        0.0
    };
    let first_tick = visible_events[0].tick;
    let first_x = x_offset + first_tick as f32 * ppu;
    let chase_y = view.value_to_y(chase_val, max_val);

    // chase 段：grid_left → first_event
    if first_x > grid_left_x {
        segs.push(SegSpan {
            x1: grid_left_x,
            y1: chase_y,
            shape: SegmentShape::Step,
            x2: first_x,
            y2: chase_y,
            tick1: 0,
            tick2: 0,
            v1: 0.0,
            v2: 0.0,
        });
    }

    // 事件段：prev → cur（prev 从虚拟 chase 段尾端开始，每次迭代后 prev = evt）
    // x 坐标 clamp 到 [grid_left_x, w]：combo 列（面板左侧选择器）由 egui 层
    // 绘制，曲线段/锚点不画到其下方（与 PR 音符在键盘列不绘制的规则一致）。
    let mut prev_x = first_x.clamp(grid_left_x, w);
    let mut prev_y = chase_y;
    let mut prev_shape = SegmentShape::Step;
    let mut prev_tick: u32 = 0;
    let mut prev_value = chase_val;

    for evt in visible_events {
        let x2 = (x_offset + evt.tick as f32 * ppu).clamp(grid_left_x, w);
        let y2 = view.value_to_y(evt.value, max_val);
        segs.push(SegSpan {
            x1: prev_x,
            y1: prev_y,
            shape: prev_shape,
            x2,
            y2,
            tick1: prev_tick,
            tick2: evt.tick,
            v1: prev_value,
            v2: evt.value,
        });
        prev_shape = evt.shape;
        prev_x = x2;
        prev_y = y2;
        prev_tick = evt.tick;
        prev_value = evt.value;
    }

    // right 段：last_event → right_bound
    let last_visible_tick = visible_events[visible_events.len() - 1].tick;
    let next_idx = lane.events.partition_point(|e| e.tick <= last_visible_tick);
    let right_bound = if next_idx < lane.events.len() {
        (x_offset + lane.events[next_idx].tick as f32 * ppu).clamp(grid_left_x, w)
    } else {
        w
    };
    if right_bound > prev_x {
        segs.push(SegSpan {
            x1: prev_x,
            y1: prev_y,
            shape: SegmentShape::Step,
            x2: right_bound,
            y2: prev_y,
            tick1: prev_tick,
            tick2: 0,
            v1: prev_value,
            v2: 0.0,
        });
    }

    segs
}

/// lane 的曲线 RGB 颜色（按轨道色；越界回退调色板）。
fn lane_rgb(lane: &AutomationLane, track_color: &[[f32; 4]]) -> [f32; 3] {
    let idx = lane.track as usize;
    let c = track_color.get(idx).copied().unwrap_or_else(|| {
        let p = TRACK_PALETTE[idx % TRACK_PALETTE.len()];
        [p[0], p[1], p[2], 1.0]
    });
    [c[0], c[1], c[2]]
}

/// Build data line instances (layer 1, curve pipeline).
///
/// 渲染每条 lane 的线段和锚点。被 ghost 覆盖的 lane 由调用方通过 `skip_lane`
/// 跳过，本函数只画未被覆盖的 lane。
///
/// `max_val` 由调用方传入：Tempo 时为实际事件的最大值（动态），其他 target
/// 时为其值域上限。所有 lane 必须共享同一 max_val。
#[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
pub fn build_data_lines(
    out: &mut Vec<CurveInstance>,
    w: f32,
    _h: f32,
    view: &AutomationPanelView,
    lanes: &[&AutomationLane],
    max_val: f32,
    track_visible: &[bool],
    track_color: &[[f32; 4]],
    show_anchors: bool,
    anchor_scale: f32,
    skip_lane: Option<&AutomationLane>,
    selection: AnchorSelection<'_>,
    alpha: f32,
    theme: &GpuTheme,
) {
    if lanes.is_empty() || max_val <= 0.0 {
        return;
    }

    let ppu = view.base.pixels_per_tick;
    let (tick_start, tick_end) = view.base.visible_tick_range(w);
    let pad_start = tick_start.max(0.0) as u32;
    let pad_end = tick_end.max(0.0) as u32;
    let x_offset = view.base.left_panel_width - view.base.scroll_x;
    let grid_left_x = view.base.left_panel_width;

    let mut selected_anchors: Vec<CurveInstance> = Vec::new();
    for lane in lanes {
        // 跳过被 ghost 覆盖的 lane（通过 track + target 匹配）
        if skip_lane
            .map(|sl| sl.track == lane.track && sl.target == lane.target)
            .unwrap_or(false)
        {
            continue;
        }

        let trk_idx = lane.track as usize;
        if !track_visible.get(trk_idx).copied().unwrap_or(true) {
            continue;
        }
        let color = lane_rgb(lane, track_color); // 曲线用 RGB，alpha 由 CurveInstance 打包时固定

        // 收集并绘制所有段
        let segs = collect_segments(
            lane,
            view,
            max_val,
            w,
            pad_start,
            pad_end,
            x_offset,
            grid_left_x,
        );
        for seg in &segs {
            render_segment(out, seg, view, max_val, color, alpha);
        }

        // 画锚点 + 曲线段的控制点
        if show_anchors {
            let visible_events = lane.events_in_range(pad_start, pad_end);
            // 锚点形状按插值类型分派：Step → 方块，缓动 → 菱形。
            for evt in visible_events {
                // clamp 到 [grid_left_x, w]：锚点不画到 combo 列下方
                let x = (x_offset + evt.tick as f32 * ppu).clamp(grid_left_x, w);
                let y = view.value_to_y(evt.value, max_val);
                let selected = selection.is_selected(evt);
                let (anchor_color, scale, target) = if selected {
                    (
                        selected_anchor_color(color, theme.dark_mode),
                        anchor_scale * SELECTED_ANCHOR_SCALE,
                        &mut selected_anchors,
                    )
                } else {
                    ([color[0], color[1], color[2], 1.0], anchor_scale, &mut *out)
                };
                match evt.shape {
                    SegmentShape::Step => target.push(CurveInstance::square(
                        x,
                        y,
                        ANCHOR_SQUARE_HALF * scale,
                        anchor_color,
                    )),
                    SegmentShape::Curve { .. } => target.push(CurveInstance::diamond(
                        x,
                        y,
                        ANCHOR_DIAMOND_RADIUS * scale,
                        anchor_color,
                    )),
                }
            }
            // 曲线段中间的空心控制点（仅 Curve 段，非直线时才画）
            push_curve_control_points(
                out,
                lane,
                visible_events,
                view,
                max_val,
                x_offset,
                ppu,
                grid_left_x,
                w,
                color,
            );
        }
    }

    out.extend(selected_anchors);
}

/// 画单条 lane 的线段和锚点（用于 ghost 层）。
#[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
pub(crate) fn build_lane_instances(
    out: &mut Vec<CurveInstance>,
    w: f32,
    view: &AutomationPanelView,
    lane: &AutomationLane,
    max_val: f32,
    color: [f32; 3],
    show_anchors: bool,
    anchor_scale: f32,
) {
    if max_val <= 0.0 {
        return;
    }

    let (tick_start, tick_end) = view.base.visible_tick_range(w);
    let pad_start = tick_start.max(0.0) as u32;
    let pad_end = tick_end.max(0.0) as u32;
    let x_offset = view.base.left_panel_width - view.base.scroll_x;
    let grid_left_x = view.base.left_panel_width;
    let ppu = view.base.pixels_per_tick;

    let segs = collect_segments(
        lane,
        view,
        max_val,
        w,
        pad_start,
        pad_end,
        x_offset,
        grid_left_x,
    );
    for seg in &segs {
        render_segment(out, seg, view, max_val, color, LINE_ALPHA);
    }

    if show_anchors {
        let visible_events = lane.events_in_range(pad_start, pad_end);
        for evt in visible_events {
            // clamp 到 [grid_left_x, w]：锚点不画到 combo 列下方
            let x = (x_offset + evt.tick as f32 * ppu).clamp(grid_left_x, w);
            let y = view.value_to_y(evt.value, max_val);
            let anchor_color = [color[0], color[1], color[2], 1.0];
            match evt.shape {
                SegmentShape::Step => out.push(CurveInstance::square(
                    x,
                    y,
                    ANCHOR_SQUARE_HALF * anchor_scale,
                    anchor_color,
                )),
                SegmentShape::Curve { .. } => out.push(CurveInstance::diamond(
                    x,
                    y,
                    ANCHOR_DIAMOND_RADIUS * anchor_scale,
                    anchor_color,
                )),
            }
        }
        push_curve_control_points(
            out,
            lane,
            visible_events,
            view,
            max_val,
            x_offset,
            ppu,
            grid_left_x,
            w,
            color,
        );
    }
}

/// 折叠预览：只在每个事件 tick 处画一条从基线到值的竖线（无横线、无锚点），
/// 类似 Cubase 的折叠自动化显示。
///
/// 基线按参数极性区分：有中心线的目标（Pan / Pitch Bend 等双极参数）从中心
/// 默认值出发；其余单极参数（如 Volume、Expression）从底部（值 0）出发。
/// 竖线采用叠加层（预乘 alpha + Max 混合）：同一轨道多条 lane 重叠不加深。
#[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
pub(crate) fn build_folded_stems(
    out: &mut Vec<CurveInstance>,
    w: f32,
    view: &AutomationPanelView,
    lane: &AutomationLane,
    max_val: f32,
    track_visible: &[bool],
    track_color: &[[f32; 4]],
    alpha: f32,
    skip_ticks: &[u32],
) {
    if max_val <= 0.0 {
        return;
    }
    let trk_idx = lane.track as usize;
    if !track_visible.get(trk_idx).copied().unwrap_or(true) {
        return;
    }

    let ppu = view.base.pixels_per_tick;
    let (tick_start, tick_end) = view.base.visible_tick_range(w);
    let pad_start = tick_start.max(0.0) as u32;
    let pad_end = tick_end.max(0.0) as u32;
    let x_offset = view.base.left_panel_width - view.base.scroll_x;
    let grid_left_x = view.base.left_panel_width;

    let base_val = if lane.target.has_center_line() {
        lane.target.default_value()
    } else {
        0.0
    };
    let y_base = view.value_to_y(base_val, max_val);
    let color = lane_rgb(lane, track_color);
    let line_color = [color[0], color[1], color[2], alpha];

    for evt in lane.events_in_range(pad_start, pad_end) {
        if skip_ticks.binary_search(&evt.tick).is_ok() {
            continue;
        }
        let x = (x_offset + evt.tick as f32 * ppu).clamp(grid_left_x, w);
        let y = view.value_to_y(evt.value, max_val);
        // 与基线几乎重合：零长竖线不画。
        if (y - y_base).abs() < 0.5 {
            continue;
        }
        out.push(CurveInstance::line(
            x,
            y_base,
            x,
            y,
            LINE_THICKNESS,
            line_color,
        ));
    }
}

/// 为 lane 中每个 Curve 段（前一个事件 → 当前事件，shape=Curve 且非直线）
/// 在两个控制点位置各画一个空心圆，并从锚点画线段连接到对应控制点（CSS 风格 handle）。
///
/// 段的 shape 取自前一个事件。前驱从 `visible_events[0]` 在 `lane.events` 中的
/// 前一个事件开始（可能是窗口外的 chase 事件，控制点位置可能在窗口外但会被
/// GPU 裁剪）。偏移量参数化（内部 *4 放大）：
///   c1 = P0 + (P3 - P0) · (x1·4, y1·4)  — P1 相对 P0（起点出）
///   c2 = P3 + (P3 - P0) · (x2·4, y2·4)  — P2 相对 P3（终点入）
#[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
fn push_curve_control_points(
    out: &mut Vec<CurveInstance>,
    lane: &AutomationLane,
    visible_events: &[AutomationEvent],
    view: &AutomationPanelView,
    max_val: f32,
    x_offset: f32,
    ppu: f32,
    grid_left_x: f32,
    w: f32,
    color: [f32; 3],
) {
    let ctrl_color = [color[0], color[1], color[2], 1.0];
    let handle_color = [color[0], color[1], color[2], CTRL_HANDLE_ALPHA];
    // 前驱事件（visible 之前最后一个事件，作为 chase 段的起点）
    let first_tick = visible_events.first().map(|e| e.tick).unwrap_or(0);
    let prev_idx = lane.events.partition_point(|e| e.tick < first_tick);
    let mut prev: Option<&AutomationEvent> = if prev_idx > 0 {
        Some(&lane.events[prev_idx - 1])
    } else {
        None
    };
    for evt in visible_events {
        if let Some(p) = prev
            && let SegmentShape::Curve { x1, y1, x2, y2 } = p.shape
            && !p.shape.is_linear()
        {
            // 段 p → evt：P0=p, P3=evt。端点 clamp 到 [grid_left_x, w]
            // （控制点/手柄不画到 combo 列下方）。
            let px0 = (x_offset + p.tick as f32 * ppu).clamp(grid_left_x, w);
            let py0 = view.value_to_y(p.value, max_val);
            let px3 = (x_offset + evt.tick as f32 * ppu).clamp(grid_left_x, w);
            let py3 = view.value_to_y(evt.value, max_val);
            // 两个控制点屏幕坐标（偏移量 *4 放大）
            let c1x = (px0 + (px3 - px0) * x1 * 4.0).clamp(grid_left_x, w);
            let c1y = py0 + (py3 - py0) * y1 * 4.0;
            let c2x = (px3 + (px3 - px0) * x2 * 4.0).clamp(grid_left_x, w);
            let c2y = py3 + (py3 - py0) * y2 * 4.0;
            // 锚点 → 控制点的连线（handle）
            out.push(CurveInstance::line(
                px0,
                py0,
                c1x,
                c1y,
                CTRL_HANDLE_THICKNESS,
                handle_color,
            ));
            out.push(CurveInstance::line(
                px3,
                py3,
                c2x,
                c2y,
                CTRL_HANDLE_THICKNESS,
                handle_color,
            ));
            // 两个空心圆控制点
            out.push(CurveInstance::hollow_circle(
                c1x,
                c1y,
                CTRL_POINT_RADIUS,
                ctrl_color,
            ));
            out.push(CurveInstance::hollow_circle(
                c2x,
                c2y,
                CTRL_POINT_RADIUS,
                ctrl_color,
            ));
        }
        prev = Some(evt);
    }
}

/// 渲染从 `(x1, y1)` 到 `(x2, y2)` 的一段自动化曲线，按 shape 决定形状。
///
/// - `Step` → push 两个 line instance：水平段 + 竖直跳变段
/// - `Curve` → 按 DAW 标准做法 CPU 采样生成折线（render_curve_polyline）
fn render_segment(
    out: &mut Vec<CurveInstance>,
    seg: &SegSpan,
    view: &AutomationPanelView,
    max_val: f32,
    color: [f32; 3],
    alpha: f32,
) {
    let line_color = [color[0], color[1], color[2], alpha];
    let dx = seg.x2 - seg.x1;
    if dx <= 0.0 {
        // 同一 tick 的多事件：只画竖直跳变
        let dy = seg.y2 - seg.y1;
        if dy.abs() > 0.0 {
            out.push(CurveInstance::line(
                seg.x1,
                seg.y1,
                seg.x2,
                seg.y2,
                LINE_THICKNESS,
                line_color,
            ));
        }
        return;
    }

    match seg.shape {
        SegmentShape::Step => {
            // 横线（保持 v1）+ 竖直跳变
            out.push(CurveInstance::line(
                seg.x1,
                seg.y1,
                seg.x2,
                seg.y1,
                LINE_THICKNESS,
                line_color,
            ));
            let dy = seg.y2 - seg.y1;
            if dy.abs() > 0.0 {
                out.push(CurveInstance::line(
                    seg.x2,
                    seg.y1,
                    seg.x2,
                    seg.y2,
                    LINE_THICKNESS,
                    line_color,
                ));
            }
        }
        SegmentShape::Curve { .. } => {
            render_curve_polyline(out, seg, view, max_val, line_color);
        }
    }
}

/// 按 DAW 标准做法：对每个屏幕像素列调一次 interpolate，生成折线。
/// 曲线在时间轴上单调（x1/x2 clamp 到 CSS 区间），保证 interpolate 语义正确。
/// 直线段（is_linear）或段宽 < 2px 时退化成单条 line。
fn render_curve_polyline(
    out: &mut Vec<CurveInstance>,
    seg: &SegSpan,
    view: &AutomationPanelView,
    max_val: f32,
    line_color: [f32; 4],
) {
    let px0 = seg.x1;
    let px3 = seg.x2;
    let dx = px3 - px0;
    let span = seg.tick2.saturating_sub(seg.tick1) as f32;
    // 直线或段宽不足：退化成单条 line
    if seg.shape.is_linear() || span <= 0.0 || dx < 2.0 {
        out.push(CurveInstance::line(
            px0,
            seg.y1,
            px3,
            seg.y2,
            LINE_THICKNESS,
            line_color,
        ));
        return;
    }

    // 按屏幕像素列采样 interpolate
    let first_px = px0.floor() as i32;
    let last_px = px3.ceil() as i32;
    let n = (last_px - first_px).max(1);
    let mut prev_x = px0;
    let mut prev_y = seg.y1;
    for i in 1..=n {
        let px = if i == n { px3 } else { (first_px + i) as f32 };
        let t = ((px - px0) / dx).clamp(0.0, 1.0);
        let f = seg.shape.interpolate(t);
        let v = seg.v1 + (seg.v2 - seg.v1) * f;
        let y = view.value_to_y(v, max_val);
        out.push(CurveInstance::line(
            prev_x,
            prev_y,
            px,
            y,
            LINE_THICKNESS,
            line_color,
        ));
        prev_x = px;
        prev_y = y;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vertex::unpack_rgba;
    use yinhe_theme::GpuTheme;
    use yinhe_theme::base::BaseColors;
    use yinhe_types::AutomationTarget;

    fn panel_view() -> AutomationPanelView {
        let mut v = AutomationPanelView {
            show_velocity: false,
            panel_height: 40.0,
            ..Default::default()
        };
        v.base.pixels_per_tick = 0.1;
        v
    }

    fn step_lane() -> AutomationLane {
        AutomationLane {
            target: AutomationTarget::CC { controller: 7 },
            track: 0,
            events: vec![
                AutomationEvent {
                    id: 0,
                    tick: 0,
                    value: 0.0,
                    shape: SegmentShape::Step,
                },
                AutomationEvent {
                    id: 1,
                    tick: 1000,
                    value: 1.0,
                    shape: SegmentShape::Step,
                },
            ],
        }
    }

    /// 折叠预览依赖传入的 alpha：曲线颜色必须采用给定不透明度，
    /// 且比展开时的 LINE_ALPHA 更淡。
    #[test]
    fn segment_alpha_is_applied() {
        let view = panel_view();
        let seg = SegSpan {
            x1: 60.0,
            y1: 10.0,
            shape: SegmentShape::Step,
            x2: 200.0,
            y2: 30.0,
            tick1: 0,
            tick2: 1000,
            v1: 0.0,
            v2: 1.0,
        };
        let mut folded = Vec::new();
        render_segment(&mut folded, &seg, &view, 1.0, [1.0, 0.0, 0.0], FOLDED_ALPHA);
        assert!(!folded.is_empty());
        for inst in &folded {
            let (_, _, _, a) = unpack_rgba(inst.rgba_packed);
            assert!((a - FOLDED_ALPHA).abs() < 0.01, "alpha={a}");
        }

        let mut expanded = Vec::new();
        render_segment(&mut expanded, &seg, &view, 1.0, [1.0, 0.0, 0.0], LINE_ALPHA);
        let (_, _, _, a) = unpack_rgba(expanded[0].rgba_packed);
        assert!(a > FOLDED_ALPHA + 0.1, "展开 alpha 应显著更不透明");
        const { assert!(FOLDED_ALPHA < 0.5, "折叠预览必须足够淡，避免压过音符") };
    }

    /// 折叠预览 show_anchors=false 时纯曲线（无方块/圆形锚点）。
    #[test]
    fn folded_preview_has_no_anchors() {
        let view = panel_view();
        let lane = step_lane();
        let theme = GpuTheme::from_base(BaseColors::default());
        let colors = [[1.0, 0.0, 0.0, 1.0]];

        let mut folded = Vec::new();
        build_data_lines(
            &mut folded,
            400.0,
            40.0,
            &view,
            &[&lane],
            1.0,
            &[true],
            &colors,
            false,
            1.0,
            None,
            AnchorSelection::None,
            FOLDED_ALPHA,
            &theme,
        );
        assert!(!folded.is_empty());
        assert!(
            folded.iter().all(|i| i.shape == 0),
            "折叠预览只应有线段（shape 0）"
        );

        let mut expanded = Vec::new();
        build_data_lines(
            &mut expanded,
            400.0,
            40.0,
            &view,
            &[&lane],
            1.0,
            &[true],
            &colors,
            true,
            1.0,
            None,
            AnchorSelection::None,
            LINE_ALPHA,
            &theme,
        );
        assert!(
            expanded
                .iter()
                .any(|i| i.shape == 2 && (i.thickness - ANCHOR_SQUARE_HALF).abs() < f32::EPSILON),
            "展开时 Step 锚点应为方块（shape 2）"
        );
        assert!(
            expanded
                .iter()
                .filter(|i| i.shape == 0)
                .all(|i| (i.thickness - LINE_THICKNESS).abs() < f32::EPSILON),
            "曲线线宽应使用 LINE_THICKNESS"
        );
    }

    /// 折叠预览只画竖线；单极参数（如 Volume）从底部出发。
    #[test]
    fn folded_stems_unipolar_from_bottom() {
        let view = panel_view();
        let colors = [[1.0, 0.0, 0.0, 1.0]];
        let lane = AutomationLane {
            target: AutomationTarget::CC { controller: 7 },
            track: 0,
            events: vec![
                AutomationEvent {
                    id: 0,
                    tick: 0,
                    value: 0.25,
                    shape: SegmentShape::Step,
                },
                AutomationEvent {
                    id: 1,
                    tick: 1000,
                    value: 0.75,
                    shape: SegmentShape::Step,
                },
            ],
        };
        let mut out = Vec::new();
        build_folded_stems(
            &mut out,
            400.0,
            &view,
            &lane,
            1.0,
            &[true],
            &colors,
            FOLDED_ALPHA,
            &[],
        );
        assert_eq!(out.len(), 2, "每个可见事件一条竖线");
        for inst in &out {
            assert_eq!(inst.shape, 0, "只画线段");
            assert!((inst.x1 - inst.x2).abs() < f32::EPSILON, "必须是竖线");
            assert!(
                (inst.y1 - view.panel_height).abs() < 0.01,
                "单极参数应从底部出发: {}",
                inst.y1
            );
        }
    }

    /// 折叠预览：双极参数（如 Pan）从中心默认值出发。
    #[test]
    fn folded_stems_bipolar_from_center() {
        let view = panel_view();
        let colors = [[1.0, 0.0, 0.0, 1.0]];
        let lane = AutomationLane {
            target: AutomationTarget::CC { controller: 10 },
            track: 0,
            events: vec![AutomationEvent {
                id: 0,
                tick: 0,
                value: 1.0,
                shape: SegmentShape::Step,
            }],
        };
        let mut out = Vec::new();
        build_folded_stems(
            &mut out,
            400.0,
            &view,
            &lane,
            1.0,
            &[true],
            &colors,
            FOLDED_ALPHA,
            &[],
        );
        assert_eq!(out.len(), 1);
        let expected_base = view.panel_height * (1.0 - lane.target.default_value());
        assert!(
            (out[0].y1 - expected_base).abs() < 0.05,
            "双极应从中心出发: y1={} 期望≈{expected_base}",
            out[0].y1
        );
        assert!((out[0].y2 - 0.0).abs() < 0.01, "值 1.0 → 顶部");
    }

    /// 拖动 ghost：skip_ticks 中的原位置竖线不画。
    #[test]
    fn folded_stems_skip_ticks() {
        let view = panel_view();
        let colors = [[1.0, 0.0, 0.0, 1.0]];
        let lane = AutomationLane {
            target: AutomationTarget::CC { controller: 7 },
            track: 0,
            events: vec![
                AutomationEvent {
                    id: 0,
                    tick: 0,
                    value: 0.25,
                    shape: SegmentShape::Step,
                },
                AutomationEvent {
                    id: 1,
                    tick: 100,
                    value: 0.75,
                    shape: SegmentShape::Step,
                },
            ],
        };
        let mut out = Vec::new();
        build_folded_stems(
            &mut out,
            400.0,
            &view,
            &lane,
            1.0,
            &[true],
            &colors,
            FOLDED_ALPHA,
            &[0],
        );
        assert_eq!(out.len(), 1, "skip_ticks 命中的竖线应隐藏");
        assert!(out[0].x1 > 0.0, "保留的应是 tick 100 的竖线");
    }
    /// 缓动（Curve）锚点画菱形：移动端默认显示时据此区分 Step。
    #[test]
    fn easing_anchors_are_diamonds() {
        let view = panel_view();
        let lane = AutomationLane {
            target: AutomationTarget::CC { controller: 7 },
            track: 0,
            events: vec![
                AutomationEvent {
                    id: 0,
                    tick: 0,
                    value: 0.0,
                    shape: SegmentShape::Curve {
                        x1: 0.0,
                        y1: 0.0,
                        x2: 1.0,
                        y2: 1.0,
                    },
                },
                AutomationEvent {
                    id: 1,
                    tick: 1000,
                    value: 1.0,
                    shape: SegmentShape::Step,
                },
            ],
        };
        let theme = GpuTheme::from_base(BaseColors::default());
        let colors = [[1.0, 0.0, 0.0, 1.0]];
        let mut out = Vec::new();
        build_data_lines(
            &mut out,
            400.0,
            40.0,
            &view,
            &[&lane],
            1.0,
            &[true],
            &colors,
            true,
            1.0,
            None,
            AnchorSelection::None,
            LINE_ALPHA,
            &theme,
        );
        assert!(
            out.iter().any(|i| i.shape == 4
                && (i.thickness - ANCHOR_DIAMOND_RADIUS).abs() < f32::EPSILON),
            "缓动锚点应为菱形（shape 4）"
        );
    }

    /// 桌面锚点必须使用 `ANCHOR_SCALE_DESKTOP`：移动端放大曾让桌面也翻倍。
    #[test]
    fn desktop_anchor_scale_halves_anchor_size() {
        let view = panel_view();
        let lane = AutomationLane {
            target: AutomationTarget::CC { controller: 7 },
            track: 0,
            events: vec![
                AutomationEvent {
                    id: 0,
                    tick: 0,
                    value: 0.0,
                    shape: SegmentShape::Step,
                },
                AutomationEvent {
                    id: 1,
                    tick: 1000,
                    value: 1.0,
                    shape: SegmentShape::Curve {
                        x1: 0.0,
                        y1: 0.0,
                        x2: 1.0,
                        y2: 1.0,
                    },
                },
            ],
        };
        let theme = GpuTheme::from_base(BaseColors::default());
        let colors = [[1.0, 0.0, 0.0, 1.0]];
        let mut out = Vec::new();
        build_data_lines(
            &mut out,
            400.0,
            40.0,
            &view,
            &[&lane],
            1.0,
            &[true],
            &colors,
            true,
            ANCHOR_SCALE_DESKTOP,
            None,
            AnchorSelection::None,
            LINE_ALPHA,
            &theme,
        );
        assert!(
            out.iter().any(|i| i.shape == 2
                && (i.thickness - ANCHOR_SQUARE_HALF * ANCHOR_SCALE_DESKTOP).abs() < f32::EPSILON),
            "桌面 Step 锚点应回到半尺寸"
        );
        assert!(
            out.iter().any(|i| i.shape == 4
                && (i.thickness - ANCHOR_DIAMOND_RADIUS * ANCHOR_SCALE_DESKTOP).abs()
                    < f32::EPSILON),
            "桌面缓动锚点应回到半尺寸"
        );
    }

    /// 选中锚点：保留轨道色并提亮放大，最后绘制；同 tick 不同 id 不串选。
    #[test]
    fn selected_anchor_is_lifted_scaled_and_identity_scoped() {
        use yinhe_types::{AnchorSelection, NoteBitset};
        let view = panel_view();
        let lane = AutomationLane {
            target: AutomationTarget::CC { controller: 7 },
            track: 0,
            events: vec![
                AutomationEvent {
                    id: 1,
                    tick: 100,
                    value: 0.5,
                    shape: SegmentShape::Step,
                },
                AutomationEvent {
                    id: 2,
                    tick: 100,
                    value: 0.5,
                    shape: SegmentShape::Step,
                },
            ],
        };
        let theme = GpuTheme::from_base(BaseColors::default());
        let colors = [[0.2f32, 0.4, 0.8, 1.0]];
        let mut bits = NoteBitset::default();
        bits.insert(2);
        let selection = AnchorSelection::Members(&bits);
        let mut out = Vec::new();
        build_data_lines(
            &mut out,
            400.0,
            40.0,
            &view,
            &[&lane],
            1.0,
            &[true],
            &colors,
            true,
            1.0,
            None,
            selection,
            LINE_ALPHA,
            &theme,
        );
        let squares: Vec<&CurveInstance> = out.iter().filter(|i| i.shape == 2).collect();
        assert_eq!(squares.len(), 2, "两个锚点都绘制");
        let small = squares
            .iter()
            .find(|i| (i.thickness - ANCHOR_SQUARE_HALF).abs() < 1e-4)
            .expect("未选中锚点保持原尺寸");
        let big = squares
            .iter()
            .find(|i| i.thickness > ANCHOR_SQUARE_HALF * 1.2)
            .expect("选中锚点应放大");
        assert_ne!(big.rgba_packed, small.rgba_packed, "选中锚点应提亮");
        let (r, g, b, _) = unpack_rgba(big.rgba_packed);
        assert!(!(r > 0.99 && g > 0.99 && b > 0.99), "选中不是纯白");
        assert_eq!(
            out.last().map(|i| i.shape),
            Some(2),
            "选中锚点最后绘制，压在未选中之上"
        );
        let _ = (ANCHOR_SQUARE_HALF, selection);
    }
}
