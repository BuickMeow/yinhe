use eframe::egui;
use yinhe_types::{
    Orientation, TimeSigEvent, build_time_sig_segments, compute_measure_divisor, measure_ticks,
};

// ── Constants ──

use crate::theme;
use crate::widgets::relative_drag::RelativeDrag;
const MIN_LABEL_SPACING: f32 = 38.0;
const SUB_BEAT_DIV: u32 = 4;
/// 暂停时标尺上的播放起点三角：半宽 / 高度（沿内容方向）。
const PLAY_MARKER_HALF_W: f32 = 5.0;
const PLAY_MARKER_H: f32 = 8.0;

/// 标尺交互结果。
pub(crate) struct RulerOutcome {
    /// 本帧标尺被点击/拖动（用于清除选框）。
    pub jumped: bool,
}

/// 一次标尺拖动在首次判定后固定到松手的意图。
#[derive(Clone, Copy)]
enum RulerDragMode {
    /// 跳转播放位置（绝对坐标，沿用普通指针行为）。
    Seek,
    /// 时间缩放（相对拖动并锁定指针），锚定首次按下时的固定主轴位置。
    Zoom { anchor_main: f32 },
}

// ── TimeRulerView trait ──

/// View information needed by the time ruler.
/// Both `PianoRollView` and `ArrangementView` implement this.
pub(crate) trait TimeRulerView {
    fn tick_to_x(&self, tick: f64) -> f32;
    fn x_to_tick(&self, x: f32) -> f64;
    fn pixels_per_tick(&self) -> f64;
    /// Minimum x where content (and ruler labels) should appear.
    fn content_left(&self) -> f32;
    /// 水平缩放（围绕指定 x，x 已转换为 view 局部坐标）。
    fn zoom_around_x(&mut self, pointer_x: f32, factor: f32);
    /// 标记 view 为 dirty，触发重绘。
    fn mark_dirty(&mut self);

    // ── 主轴（时间轴）语义访问器 ──
    // 默认实现 = 横向（AR 不覆写，行为完全不变）；PianoRollView 覆写以支持纵向瀑布流。
    // 主轴像素均相对 ruler 起点：横向 = X 偏移、纵向 = Y 偏移。

    /// 时间轴方向。
    fn orientation(&self) -> Orientation {
        Orientation::Horizontal
    }

    /// 主轴像素 → tick。
    fn main_px_to_tick(&self, px: f32) -> f64 {
        self.x_to_tick(px + self.content_left())
    }

    /// tick → 主轴像素（相对内容区左缘 / 顶部）。
    fn tick_to_main_px(&self, tick: f64) -> f32 {
        self.tick_to_x(tick) - self.content_left()
    }

    /// 沿主轴（时间轴）缩放，main_px 相对 ruler 起点；view_size = 主轴视口长度。
    fn zoom_main_around(&mut self, main_px: f32, factor: f32, _view_size: f32) {
        self.zoom_around_x(main_px + self.content_left(), factor);
    }

    /// 主轴滚动位置的可变引用（时间轴：横向=scroll_x，纵向=scroll_y）。
    fn scroll_main_mut(&mut self) -> &mut f64;

    /// CLIP 模式立即夹紧（默认无操作；AR 无 scope）。
    fn clamp_scope(&mut self) {}
}

impl TimeRulerView for yinhe_types::PianoRollView {
    fn tick_to_x(&self, tick: f64) -> f32 {
        self.tick_to_x(tick)
    }
    fn x_to_tick(&self, x: f32) -> f64 {
        self.x_to_tick(x)
    }
    fn pixels_per_tick(&self) -> f64 {
        self.base.pixels_per_tick
    }
    fn content_left(&self) -> f32 {
        self.base.left_panel_width
    }
    fn zoom_around_x(&mut self, pointer_x: f32, factor: f32) {
        self.zoom_around_x(pointer_x, factor);
    }
    fn mark_dirty(&mut self) {
        self.base.dirty = true;
    }

    // 覆写主轴语义：委托给 PianoRollView 固有访问器（横向 = X / 纵向 = Y）。
    fn orientation(&self) -> Orientation {
        self.orientation
    }

    fn main_px_to_tick(&self, px: f32) -> f64 {
        self.main_px_to_tick(px)
    }

    fn tick_to_main_px(&self, tick: f64) -> f32 {
        self.tick_to_main_px(tick)
    }

    fn zoom_main_around(&mut self, main_px: f32, factor: f32, view_size: f32) {
        if self.is_vertical() {
            // 纵向：时间沿 Y，沿 Y 缩放（zoom_around_y 纵向 = 主轴时间缩放）。
            self.zoom_around_y(main_px, factor, view_size);
        } else {
            // 横向：时间沿 X（与默认实现一致，main_px 换算回全局 x）。
            self.zoom_around_x(main_px + self.content_left(), factor);
        }
    }

    fn scroll_main_mut(&mut self) -> &mut f64 {
        if self.is_vertical() {
            &mut self.base.scroll_y
        } else {
            &mut self.base.scroll_x
        }
    }

    fn clamp_scope(&mut self) {
        yinhe_types::PianoRollView::clamp_scope(self);
    }
}

impl TimeRulerView for yinhe_types::ArrangementView {
    fn tick_to_x(&self, tick: f64) -> f32 {
        self.tick_to_x(tick)
    }
    fn x_to_tick(&self, x: f32) -> f64 {
        self.x_to_tick(x)
    }
    fn pixels_per_tick(&self) -> f64 {
        self.base.pixels_per_tick
    }
    fn content_left(&self) -> f32 {
        self.base.left_panel_width
    }
    fn zoom_around_x(&mut self, pointer_x: f32, factor: f32) {
        self.zoom_around_x(pointer_x, factor);
    }
    fn mark_dirty(&mut self) {
        self.base.dirty = true;
    }

    fn scroll_main_mut(&mut self) -> &mut f64 {
        &mut self.base.scroll_x
    }
}

// ── Public API ──

/// Paint a horizontal time ruler into the given rect.
///
/// Labels are aligned with the measure/beat/sub-beat grid lines rendered by wgpu.
/// Density adapts to `pixels_per_tick`:
/// - sparse → measure numbers only
/// - medium → `bar.beat`
/// - dense  → `bar.beat.sub_beat`
/// - very dense → `bar.beat.tick` (e.g. `1.1.234`)
///
/// Paint the ruler background and bottom divider.
fn paint_background(painter: &egui::Painter, rect: egui::Rect) {
    painter.rect_filled(rect, 0.0, theme::island_bg());
}

/// Paint an interactive time ruler that also jumps the cursor when clicked or dragged.
///
/// `snap` receives the raw tick under the pointer and should return the snapped tick.
/// `id_salt` must be unique for each ruler in the same UI scope (e.g. "piano_ruler"
/// vs "arrange_ruler").
///
/// Returns [`RulerOutcome`]：是否点击/拖动（调用方据此清除选框），
/// 以及本帧触发的标签编辑动作。
///
/// `is_playing == false` 时在标尺上绘制强调色播放起点小三角，尖角对齐
/// 当前光标（将要开始播放的位置）；播放中隐藏，避免和播放头重复。
#[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
pub(crate) fn interactive_ruler(
    ui: &mut egui::Ui,
    ruler_rect: egui::Rect,
    view: &mut impl TimeRulerView,
    tpb: u32,
    default_num: u8,
    default_den: u8,
    time_sig_events: &[TimeSigEvent],
    snap: impl Fn(f64) -> f64,
    id_salt: &str,
    cursor_tick: &mut Option<f64>,
    is_playing: bool,
) -> RulerOutcome {
    let painter = ui.painter_at(ruler_rect);
    paint_background(&painter, ruler_rect);

    // 主轴方向与两带中心：上行标签、下行小节号（纵向：外标签、内小节号）。
    // 横向的副轴是 Y（取中心 y），纵向的副轴是 X（取中心 x）。
    let orientation = view.orientation();
    let numbers_center = match orientation {
        Orientation::Horizontal => ruler_rect.center().y,
        Orientation::Vertical => ruler_rect.center().x,
    };
    paint_labels(
        &painter,
        ruler_rect,
        view,
        tpb,
        default_num,
        default_den,
        time_sig_events,
        numbers_center,
    );

    // 相对主轴起点的主轴像素：横向 = 距左缘 X；纵向 = 距顶缘 Y
    //（PianoRollView 纵向换算已内建时间轴镜像：tick 0 在底、越大越靠上）。
    let main_px = |pos: egui::Pos2| -> f32 {
        match orientation {
            Orientation::Horizontal => pos.x - ruler_rect.min.x,
            Orientation::Vertical => pos.y - ruler_rect.min.y,
        }
    };
    // 主轴视口长度：横向为宽、纵向为高（供 zoom_main_around 锚定计算）。
    let view_size = match orientation {
        Orientation::Horizontal => ruler_rect.width(),
        Orientation::Vertical => ruler_rect.height(),
    };

    let ruler_id = ui.scope_id().with(id_salt);
    let ruler_resp = ui.interact(ruler_rect, ruler_id, egui::Sense::click_and_drag());
    let mode_id = ruler_id.with("drag_mode");
    let zoom_relative = RelativeDrag::new(ruler_id);

    let pointer_over_label = false;
    let mut jumped = false;

    // ── 按下标尺后拖动：首次移动决定一次意图，直到松手都不再切换 ──
    // 副轴位移主导 → 时间缩放；否则 → 跳转播放位置。
    // 参考 scrollbar 的 press_origin 守卫，避免别处按下拖到标尺上误操作。
    let press_on_ruler = ui
        .input(|i| i.pointer.press_origin())
        .is_some_and(|p| ruler_rect.contains(p));
    let pointer_down = ui.input(|i| i.pointer.primary_down());
    let escape_requested = ui.input(|i| i.key_pressed(egui::Key::Escape))
        || crate::app::escape::gesture_cancel_requested(ui.ctx());

    if press_on_ruler && ruler_resp.dragged() {
        let existing = ui.data_mut(|d| d.get_temp::<RulerDragMode>(mode_id));
        if existing.is_none() {
            let total = ruler_resp.total_drag_delta().unwrap_or_default();
            let (main, cross) = match orientation {
                Orientation::Horizontal => (total.x, total.y),
                Orientation::Vertical => (total.y, total.x),
            };
            let mode = if cross.abs() > 1.0 && cross.abs() > main.abs() {
                let anchor_pos = ui
                    .input(|i| i.pointer.press_origin())
                    .or_else(|| ruler_resp.interact_pointer_pos())
                    .unwrap_or(ruler_rect.min);
                RulerDragMode::Zoom {
                    anchor_main: main_px(anchor_pos),
                }
            } else {
                RulerDragMode::Seek
            };
            ui.data_mut(|d| d.insert_temp(mode_id, mode));
        }
    }

    let drag_mode = ui.data_mut(|d| d.get_temp::<RulerDragMode>(mode_id));
    let mut is_zoom_drag = false;
    if let Some(RulerDragMode::Zoom { anchor_main }) = drag_mode {
        if let Some(delta) = zoom_relative.update(ui, &ruler_resp, press_on_ruler) {
            let cross = match orientation {
                Orientation::Horizontal => delta.y,
                Orientation::Vertical => delta.x,
            };
            // 倒转：上拖缩小、下拖放大（与之前相反）
            let factor = 1.0 + cross * 0.005;
            if factor.is_finite() && factor > 0.0 && factor != 1.0 {
                view.zoom_main_around(anchor_main, factor, view_size);
                view.mark_dirty();
                ui.ctx().request_repaint();
            }
            is_zoom_drag = true;
        } else if zoom_relative.is_active(ui) {
            is_zoom_drag = true;
        }
    }

    if !is_zoom_drag
        && !matches!(drag_mode, Some(RulerDragMode::Zoom { .. }))
        && !pointer_over_label
        && (ruler_resp.clicked() || ruler_resp.dragged())
        && let Some(pos) = ruler_resp.interact_pointer_pos()
    {
        let tick = view.main_px_to_tick(main_px(pos));
        *cursor_tick = Some(snap(tick).max(0.0));
        ui.ctx().request_repaint();
        jumped = true;
    }

    // ── 拖出窗口边缘自动滚动（主轴）──
    // 仅跳转手势可以边缘自动滚动；缩放手势固定锚点，不触发自动滚动。
    // 仅当起点在标尺内才生效，避免别处按下拖入误触发。
    if press_on_ruler
        && matches!(drag_mode, Some(RulerDragMode::Seek))
        && ruler_resp.dragged()
        && let Some(pos) = ui.input(|i| i.pointer.hover_pos())
    {
        let delta = crate::widgets::auto_scroll::auto_scroll_main(ui, ruler_rect, pos, orientation);
        if delta != 0.0 {
            let scroll = view.scroll_main_mut();
            *scroll += f64::from(delta);
            // 左边界 clamp：拖出第一小节最左时不得产生负滚动（PR/AR 网格已 clamp，但
            // AM 面板在同一帧 ruler 之后绘制，会透传负值导致网格/GPU 一起右移）。
            *scroll = scroll.max(0.0);
            view.mark_dirty();
            ui.ctx().request_repaint();
        }
    }

    if drag_mode.is_some()
        && (!pointer_down
            || escape_requested
            || !ui.input(|i| i.focused)
            || ruler_resp.drag_stopped()
            || (!ruler_resp.dragged() && !zoom_relative.is_active(ui)))
    {
        ui.data_mut(|d| d.remove::<RulerDragMode>(mode_id));
    }

    // ── 滚轮 / 触摸板上下滑动 → 沿主轴缩放 ──
    // 时间标尺专属：纯滚轮即可触发时间缩放（无需 Cmd 修饰键），
    // 与内容区的 Cmd+滚轮 缩放语义分离，避免冲突。
    // pinch（zoom_delta）也联动时间缩放。
    let pointer_in_ruler = crate::view_interaction::pointer_hits(ui, ruler_rect);
    if pointer_in_ruler {
        let hover = ui.input(|i| i.pointer.hover_pos().unwrap_or_default());
        let pointer_main = main_px(hover);

        // pinch → 时间缩放
        let zoom_delta = ui.input(|i| i.zoom_delta());
        if (zoom_delta - 1.0).abs() > 0.001 {
            view.zoom_main_around(pointer_main, zoom_delta, view_size);
            view.mark_dirty();
            ui.ctx().request_repaint();
        }

        // 滚轮 / 触摸板上下滑动 → 时间缩放（无需 Cmd）
        // 方向：上滚 = 放大，下滚 = 缩小（与内容区一致）
        let scroll = ui.input(|i| i.smooth_scroll_delta);
        if scroll.y.abs() > 0.5 {
            let factor = if scroll.y > 0.0 { 1.0 / 1.1 } else { 1.1 };
            view.zoom_main_around(pointer_main, factor, view_size);
            view.mark_dirty();
            ui.ctx().request_repaint();
        }
    }

    view.clamp_scope();

    if !is_playing {
        let tick = cursor_tick.unwrap_or(0.0).max(0.0);
        let main_size = match orientation {
            Orientation::Horizontal => ruler_rect.width(),
            Orientation::Vertical => ruler_rect.height(),
        };
        let main_px = view.tick_to_main_px(tick);
        if let Some(points) = play_marker_points(ruler_rect, main_px, main_size, orientation) {
            painter.add(egui::Shape::convex_polygon(
                points.to_vec(),
                theme::accent(),
                egui::Stroke::NONE,
            ));
        }
    }

    RulerOutcome { jumped }
}

/// 暂停时标尺播放起点三角的三个顶点；主轴上超出视口范围时返回 None。
///
/// 横向：底边在上、尖角在下并对齐 x；纵向（内容在右）：底边在左、尖角在右。
fn play_marker_points(
    ruler_rect: egui::Rect,
    main_px: f32,
    main_size: f32,
    orientation: Orientation,
) -> Option<[egui::Pos2; 3]> {
    if !main_px.is_finite() || main_px < 0.0 || main_px > main_size {
        return None;
    }
    Some(match orientation {
        Orientation::Horizontal => {
            let x = ruler_rect.min.x + main_px;
            let tip_y = ruler_rect.max.y;
            let base_y = (tip_y - PLAY_MARKER_H).max(ruler_rect.min.y);
            [
                egui::pos2(x - PLAY_MARKER_HALF_W, base_y),
                egui::pos2(x + PLAY_MARKER_HALF_W, base_y),
                egui::pos2(x, tip_y),
            ]
        }
        Orientation::Vertical => {
            let y = ruler_rect.min.y + main_px;
            let tip_x = ruler_rect.max.x;
            let base_x = (tip_x - PLAY_MARKER_H).max(ruler_rect.min.x);
            [
                egui::pos2(base_x, y - PLAY_MARKER_HALF_W),
                egui::pos2(base_x, y + PLAY_MARKER_HALF_W),
                egui::pos2(tip_x, y),
            ]
        }
    })
}

// ── Label painting ──

#[allow(clippy::too_many_arguments)]
fn paint_labels(
    painter: &egui::Painter,
    rect: egui::Rect,
    view: &impl TimeRulerView,
    tpb: u32,
    default_num: u8,
    default_den: u8,
    time_sig_events: &[TimeSigEvent],
    numbers_center: f32,
) {
    let orientation = view.orientation();
    let ppu = view.pixels_per_tick();
    if !ppu.is_finite() || ppu <= 0.0 {
        return;
    }

    // 主轴参数按方向取：横向 = X（rect 宽）、纵向 = Y（rect 高）。
    // 标签位置统一换算为「相对 ruler 起点」的主轴像素 main_px：
    // - 横向：屏幕 x = rect.min.x + main_px（与原 offset_x + tick_to_x 严格等价：
    //   offset_x + tick_to_x = rect.min.x - content_left + tick_to_x = rect.min.x + tick_to_main_px）
    // - 纵向：屏幕 y = rect.min.y + main_px（main_px = tick*ppu - scroll_y）。
    let main_size = match orientation {
        Orientation::Horizontal => rect.width(),
        Orientation::Vertical => rect.height(),
    };
    // 纵向时间轴反转后 main_px_to_tick(0) 是最大 tick，故取 min/max 排序。
    let ta = view.main_px_to_tick(0.0);
    let tb = view.main_px_to_tick(main_size);
    let tick_start = ta.min(tb).max(0.0);
    let tick_end = ta.max(tb);
    // 小节号文字中线：落在「小节号带」（下行 / 内列），标签（marker）占另一带。
    let text_cross_center = numbers_center;

    let ticks_per_sub = (tpb / SUB_BEAT_DIV).max(1);

    let segments = build_time_sig_segments(time_sig_events, default_num, default_den);

    let bar_offsets = cumulative_bar_offsets(tpb, &segments);

    let min_spacing = f64::from(MIN_LABEL_SPACING);
    let pixels_per_beat = f64::from(tpb) * ppu;
    let pixels_per_sub = f64::from(ticks_per_sub) * ppu;
    let pixels_per_tick = ppu;

    let show_beat = pixels_per_beat >= min_spacing;
    let show_sub = pixels_per_sub >= min_spacing;
    let show_tick = pixels_per_tick >= min_spacing;

    let tick_step = if show_tick {
        (min_spacing / ppu).ceil() as u32
    } else {
        0
    };

    let font_id = egui::FontId::new(
        crate::theme::SMALL_LABEL_FONT,
        egui::FontFamily::Proportional,
    );

    for i in 0..segments.len() {
        let (seg_start, num, den) = segments[i];
        let seg_end = segments.get(i + 1).map_or(u32::MAX, |&(t, _, _)| t);
        let seg_start_f = seg_start as f64;
        if seg_start_f > tick_end {
            break;
        }

        let ticks_per_measure = measure_ticks(tpb, num, den);
        let ticks_per_beat = ticks_per_measure / num as u32;
        let bar_offset = bar_offsets[i];

        // 多小节合并：缩很小时 measure label 太密，按 2/4/8… 小节合并，
        // 只在合并后的边界显示小节号（如 4 小节一条线时显示 1, 5, 9…）。
        let pixels_per_measure = f64::from(ticks_per_measure) * ppu;
        let measure_divisor = compute_measure_divisor(pixels_per_measure as f32, MIN_LABEL_SPACING);
        let merged_measure_ticks = ticks_per_measure.saturating_mul(measure_divisor);

        // 主循环步长：显示 beat/sub 时仍用 ticks_per_sub 遍历，
        // 否则用合并步长以减少遍历量。
        let main_step = if show_beat || show_sub {
            ticks_per_sub
        } else {
            merged_measure_ticks.max(1)
        };

        // ── Main label loop ──
        // 对齐到段内网格：变拍子段的 seg_start 通常不在全局步长网格上，
        // 必须从 seg_start 起按 local 对齐，否则标签全落在错误的网格偏移。
        let first_tick_f = seg_start_f.max(tick_start);
        let step_f = main_step as f64;
        let first = seg_start.saturating_add(
            (((first_tick_f - seg_start_f) / step_f).floor() as u32).saturating_mul(main_step),
        );

        let mut tick = first;
        while (tick as f64) <= tick_end && tick < seg_end {
            let local = tick - seg_start;
            let main_px = view.tick_to_main_px(tick as f64);

            if main_px >= 0.0 && main_px <= main_size {
                let is_measure = local % merged_measure_ticks == 0;
                let is_beat = if !is_measure {
                    (local % ticks_per_measure).is_multiple_of(ticks_per_beat)
                } else {
                    false
                };

                let (label, color) = if is_measure {
                    let bar = bar_offset + (local / ticks_per_measure) + 1;
                    (format!("{}", bar), theme::measure_label())
                } else if is_beat && show_beat {
                    let bar = bar_offset + (local / ticks_per_measure) + 1;
                    let beat = (local % ticks_per_measure) / ticks_per_beat + 1;
                    (format!("{}.{}", bar, beat), theme::text_label())
                } else if show_sub {
                    let bar = bar_offset + (local / ticks_per_measure) + 1;
                    let beat = (local % ticks_per_measure) / ticks_per_beat + 1;
                    if show_tick {
                        let tick_in_beat = local % ticks_per_beat;
                        (
                            format!("{}.{}.{:03}", bar, beat, tick_in_beat),
                            theme::tick_label(),
                        )
                    } else {
                        let sub = (local % ticks_per_beat) / ticks_per_sub;
                        (format!("{}.{}.{}", bar, beat, sub), theme::text_disabled())
                    }
                } else {
                    tick += main_step;
                    continue;
                };

                let label_pos = match orientation {
                    Orientation::Horizontal => egui::pos2(rect.min.x + main_px, text_cross_center),
                    Orientation::Vertical => egui::pos2(text_cross_center, rect.min.y + main_px),
                };
                draw_label(painter, &font_id, label_pos, &label, color, orientation);
            }

            tick += main_step;
        }

        // ── Fine-tick loop: label individual ticks between sub-beat lines ──
        if tick_step > 0 && tick_step < ticks_per_sub {
            let first_tick_u = seg_start.max(tick_start as u32);
            let first_aligned = seg_start.saturating_add(
                (first_tick_u - seg_start)
                    .div_ceil(tick_step)
                    .saturating_mul(tick_step),
            );

            let mut ft = first_aligned;
            while (ft as f64) <= tick_end && ft < seg_end {
                let local = ft - seg_start;

                let is_measure = local % ticks_per_measure == 0;
                let is_beat_line = if !is_measure {
                    (local % ticks_per_measure).is_multiple_of(ticks_per_beat)
                } else {
                    false
                };
                let is_sub_line = local % ticks_per_sub == 0;

                if !is_measure && !is_beat_line && !is_sub_line {
                    let main_px = view.tick_to_main_px(ft as f64);
                    if main_px >= 0.0 && main_px <= main_size {
                        let bar = bar_offset + (local / ticks_per_measure) + 1;
                        let beat = (local % ticks_per_measure) / ticks_per_beat + 1;
                        let tick_in_beat = local % ticks_per_beat;
                        let label = format!("{}.{}.{:03}", bar, beat, tick_in_beat);
                        let label_pos = match orientation {
                            Orientation::Horizontal => {
                                egui::pos2(rect.min.x + main_px, text_cross_center)
                            }
                            Orientation::Vertical => {
                                egui::pos2(text_cross_center, rect.min.y + main_px)
                            }
                        };
                        draw_label(
                            painter,
                            &font_id,
                            label_pos,
                            &label,
                            theme::tick_label(),
                            orientation,
                        );
                    }
                }

                ft += tick_step;
            }
        }
    }
}

// ── Label drawing ──

fn draw_label(
    painter: &egui::Painter,
    font_id: &egui::FontId,
    pos: egui::Pos2,
    text: &str,
    color: egui::Color32,
    orientation: Orientation,
) {
    match orientation {
        // 横向：横排标签（保持原逐像素行为：右偏 2px、LEFT_CENTER、无旋转）。
        Orientation::Horizontal => {
            painter.text(
                egui::pos2(pos.x + 2.0, pos.y),
                egui::Align2::LEFT_CENTER,
                text,
                font_id.clone(),
                color,
            );
        }
        // 纵向：竖排标签（逆时针 90°，时间自下而上递增 → 阅读方向向上；
        // 与 keyboard.rs 的 -FRAC_PI_2 约定一致）。
        Orientation::Vertical => {
            let galley = painter.layout_no_wrap(text.to_owned(), font_id.clone(), color);
            let anchor_pos = egui::Align2::CENTER_CENTER
                .anchor_size(pos, galley.size())
                .min;
            painter.add(
                egui::epaint::TextShape::new(anchor_pos, galley, color).with_angle_and_anchor(
                    -std::f32::consts::FRAC_PI_2,
                    egui::Align2::CENTER_CENTER,
                ),
            );
        }
    }
}

// ── Bar offset computation ──

/// Compute cumulative bar counts before each segment starts.
///
/// `offsets[i]` = total number of complete bars in segments 0..i.
/// Segment 0 always starts at offset 0.
fn cumulative_bar_offsets(tpb: u32, segments: &[(u32, u8, u8)]) -> Vec<u32> {
    let mut offsets = Vec::with_capacity(segments.len());
    let mut acc = 0u32;
    for i in 0..segments.len() {
        offsets.push(acc);
        if i + 1 < segments.len() {
            let (start, num, den) = segments[i];
            let end = segments[i + 1].0;
            let tm = measure_ticks(tpb, num, den);
            if tm > 0 && end > start {
                acc += (end - start) / tm;
            }
        }
    }
    offsets
}

#[cfg(test)]
mod tests {
    use super::*;
    use yinhe_types::TimelineViewBase;

    struct FakeRuler {
        base: TimelineViewBase,
    }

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

    impl TimeRulerView for FakeRuler {
        fn tick_to_x(&self, tick: f64) -> f32 {
            self.base.tick_to_x(tick)
        }
        fn x_to_tick(&self, x: f32) -> f64 {
            self.base.x_to_tick(x)
        }
        fn pixels_per_tick(&self) -> f64 {
            self.base.pixels_per_tick
        }
        fn content_left(&self) -> f32 {
            self.base.left_panel_width
        }
        fn zoom_around_x(&mut self, _pointer_x: f32, _factor: f32) {}
        fn mark_dirty(&mut self) {}
        fn scroll_main_mut(&mut self) -> &mut f64 {
            &mut self.base.scroll_x
        }
    }

    struct RecordingRuler {
        base: TimelineViewBase,
        zooms: Vec<(f32, f32)>,
    }

    impl TimeRulerView for RecordingRuler {
        fn tick_to_x(&self, tick: f64) -> f32 {
            self.base.tick_to_x(tick)
        }
        fn x_to_tick(&self, x: f32) -> f64 {
            self.base.x_to_tick(x)
        }
        fn pixels_per_tick(&self) -> f64 {
            self.base.pixels_per_tick
        }
        fn content_left(&self) -> f32 {
            self.base.left_panel_width
        }
        fn zoom_around_x(&mut self, pointer_x: f32, factor: f32) {
            self.zooms.push((pointer_x, factor));
        }
        fn mark_dirty(&mut self) {
            self.base.dirty = true;
        }
        fn scroll_main_mut(&mut self) -> &mut f64 {
            &mut self.base.scroll_x
        }
    }

    fn ruler_raw(events: Vec<egui::Event>) -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 600.0),
            )),
            events,
            ..Default::default()
        }
    }

    fn ruler_pointer(pos: egui::Pos2) -> egui::Event {
        egui::Event::PointerMoved(pos)
    }

    fn ruler_button(pos: egui::Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn run_recording_ruler(
        ctx: &egui::Context,
        raw: egui::RawInput,
        view: &mut RecordingRuler,
        rect: egui::Rect,
        cursor_tick: &mut Option<f64>,
        salt: &str,
    ) -> egui::FullOutput {
        let mut out = ctx.run_ui(raw, |ui| {
            let _ = interactive_ruler(
                ui,
                rect,
                view,
                480,
                4,
                2,
                &[],
                |t| t,
                salt,
                cursor_tick,
                false,
            );
        });
        out.textures_delta.clear();
        out
    }

    fn ruler_commands(out: &egui::FullOutput) -> Vec<egui::ViewportCommand> {
        out.viewport_output
            .values()
            .flat_map(|v| v.commands.iter().cloned())
            .collect()
    }

    /// 缩放意图一经判定就保持到松手：之后主轴位移占优也不跳转光标；
    /// 缩放围绕固定初始锚点，且不触发标尺边缘自动滚动。
    #[test]
    fn ruler_zoom_gesture_locks_intent_anchor_and_skips_auto_scroll() {
        let ctx = egui::Context::default();
        let rect = egui::Rect::from_min_max(egui::pos2(100.0, 0.0), egui::pos2(500.0, 30.0));
        let mut view = RecordingRuler {
            base: TimelineViewBase {
                scroll_x: 50.0,
                ..make_base(0.25)
            },
            zooms: Vec::new(),
        };
        let mut cursor_tick = None;

        // 起点贴近左边缘（margin 20px 内）：若触发边缘自动滚动，scroll_x 会变化。
        let press_pos = egui::pos2(105.0, 10.0);
        let _ = run_recording_ruler(
            &ctx,
            ruler_raw(vec![ruler_pointer(press_pos)]),
            &mut view,
            rect,
            &mut cursor_tick,
            "ruler_zoom_lock_test",
        );
        let _ = run_recording_ruler(
            &ctx,
            ruler_raw(vec![ruler_button(press_pos, true)]),
            &mut view,
            rect,
            &mut cursor_tick,
            "ruler_zoom_lock_test",
        );

        // 副轴下拖 18px → 锁定为缩放；锚点 = 按下位置主轴 5px（+content_left 60 = 65）
        let out = run_recording_ruler(
            &ctx,
            ruler_raw(vec![ruler_pointer(egui::pos2(105.0, 28.0))]),
            &mut view,
            rect,
            &mut cursor_tick,
            "ruler_zoom_lock_test",
        );
        assert_eq!(view.zooms.len(), 1, "首次副轴拖动应缩放");
        assert!(
            (view.zooms[0].0 - 65.0).abs() < 0.01,
            "锚点错误: {:?}",
            view.zooms
        );
        assert!(
            (view.zooms[0].1 - 1.09).abs() < 0.001,
            "系数错误: {:?}",
            view.zooms
        );
        assert!(cursor_tick.is_none(), "缩放手势不得跳转播放位置");
        assert_eq!(view.base.scroll_x, 50.0, "缩放期间不得触发边缘自动滚动");
        let cmds = ruler_commands(&out);
        assert!(cmds.iter().any(|c| matches!(
            c,
            egui::ViewportCommand::CursorGrab(egui::CursorGrab::Locked)
        )));
        assert!(
            cmds.iter()
                .any(|c| matches!(c, egui::ViewportCommand::CursorVisible(false)))
        );

        // 下一帧主轴移动 75px、副轴仅 -3px：仍保持缩放，不切换为跳转，锚点不变。
        let out = run_recording_ruler(
            &ctx,
            ruler_raw(vec![ruler_pointer(egui::pos2(180.0, 25.0))]),
            &mut view,
            rect,
            &mut cursor_tick,
            "ruler_zoom_lock_test",
        );
        assert_eq!(view.zooms.len(), 2, "意图应固定为缩放直到松手");
        assert!(
            (view.zooms[1].0 - 65.0).abs() < 0.01,
            "缩放锚点应固定: {:?}",
            view.zooms
        );
        assert!(cursor_tick.is_none(), "缩放期间主轴拖动不得跳转光标");
        assert_eq!(view.base.scroll_x, 50.0, "缩放期间不得自动滚动");
        let cmds = ruler_commands(&out);
        assert!(
            cmds.iter()
                .all(|c| !matches!(c, egui::ViewportCommand::CursorPosition(_)))
        );

        // 松手：解锁、显示、恢复到按下位置。
        let out = run_recording_ruler(
            &ctx,
            ruler_raw(vec![ruler_button(egui::pos2(180.0, 25.0), false)]),
            &mut view,
            rect,
            &mut cursor_tick,
            "ruler_zoom_lock_test",
        );
        let cmds = ruler_commands(&out);
        let unlock = cmds
            .iter()
            .position(|c| matches!(c, egui::ViewportCommand::CursorGrab(egui::CursorGrab::None)))
            .expect("应解除锁定");
        let visible = cmds
            .iter()
            .position(|c| matches!(c, egui::ViewportCommand::CursorVisible(true)))
            .expect("应显示指针");
        let restore = cmds
            .iter()
            .position(|c| matches!(c, egui::ViewportCommand::CursorPosition(p) if *p == press_pos))
            .expect("应恢复按下位置");
        assert!(
            unlock < visible && visible < restore,
            "恢复顺序错误: {cmds:?}"
        );
    }

    /// 一旦判定为跳转播放位置，后续副轴大幅移动也不能切到缩放。
    #[test]
    fn ruler_seek_gesture_never_switches_to_zoom() {
        let ctx = egui::Context::default();
        let rect = egui::Rect::from_min_max(egui::pos2(100.0, 0.0), egui::pos2(500.0, 30.0));
        let mut view = RecordingRuler {
            base: make_base(0.25),
            zooms: Vec::new(),
        };
        let mut cursor_tick = None;
        let press_pos = egui::pos2(200.0, 10.0);
        let _ = run_recording_ruler(
            &ctx,
            ruler_raw(vec![ruler_pointer(press_pos)]),
            &mut view,
            rect,
            &mut cursor_tick,
            "ruler_seek_lock_test",
        );
        let _ = run_recording_ruler(
            &ctx,
            ruler_raw(vec![ruler_button(press_pos, true)]),
            &mut view,
            rect,
            &mut cursor_tick,
            "ruler_seek_lock_test",
        );

        // 主轴位移主导：判定为跳转。
        let out = run_recording_ruler(
            &ctx,
            ruler_raw(vec![ruler_pointer(egui::pos2(220.0, 12.0))]),
            &mut view,
            rect,
            &mut cursor_tick,
            "ruler_seek_lock_test",
        );
        assert!(cursor_tick.is_some(), "跳转手势应设置光标");
        assert!(view.zooms.is_empty(), "跳转手势不应缩放");
        let cmds = ruler_commands(&out);
        assert!(
            cmds.iter()
                .all(|c| !matches!(c, egui::ViewportCommand::CursorGrab(_))),
            "跳转不应锁定指针: {cmds:?}"
        );

        // 后续副轴大移动：仍保持跳转，不再切到缩放。
        let out = run_recording_ruler(
            &ctx,
            ruler_raw(vec![ruler_pointer(egui::pos2(220.0, 45.0))]),
            &mut view,
            rect,
            &mut cursor_tick,
            "ruler_seek_lock_test",
        );
        assert!(
            view.zooms.is_empty(),
            "已判定跳转后不得改判缩放: {:?}",
            view.zooms
        );
        let cmds = ruler_commands(&out);
        assert!(
            cmds.iter()
                .all(|c| !matches!(c, egui::ViewportCommand::CursorGrab(_)))
        );
    }

    /// 变拍子段（seg_start 不在主步长网格上）的标签必须正常显示：
    /// 段内对齐保证小节/拍标签不丢失。
    #[test]
    fn test_ruler_labels_align_within_segment() {
        // tpb=480，拍号事件在 tick 1000（非 480 倍数）变 3/4，屏幕显示 tick 8000..14000。
        // 3/4 段每小节 1440、每拍 480；seg_start=1000 不在 480/120 网格上。
        let ruler = FakeRuler {
            base: TimelineViewBase {
                pixels_per_tick: 0.1,
                scroll_x: 800.0,
                follow_anim_start: 0.0,
                follow_anim_elapsed: 0.0,
                ..make_base(0.1)
            },
        };
        let rect = egui::Rect::from_min_max(egui::pos2(60.0, 0.0), egui::pos2(660.0, 30.0));
        let ctx = egui::Context::default();
        ctx.begin_pass(egui::RawInput::default()); // 初始化字体系统（测试环境）
        let painter = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Background,
            egui::Id::unique("ruler_test"),
        ));
        let events = vec![TimeSigEvent {
            tick: 1000,
            numerator: 3,
            denominator: 2,
        }];
        paint_labels(
            &painter,
            rect,
            &ruler,
            480,
            4,
            2,
            &events,
            rect.min.y + rect.height() * 0.72,
        );

        let offset_x = rect.min.x - ruler.content_left();
        let mut label_ticks = Vec::new();
        painter.for_each_shape(|cs| {
            if let egui::Shape::Text(t) = &cs.shape {
                let x = t.pos.x - 2.0; // draw_label 在 x+2 处绘制
                label_ticks.push(ruler.x_to_tick(x - offset_x));
            }
        });
        label_ticks.sort_by(|a, b| a.total_cmp(b));

        // 4/4 段与 3/4 段都应有标签（修复前 3/4 段因全局对齐全部丢失）。
        assert!(label_ticks.len() >= 10, "标签数量过少: {label_ticks:?}");
        let in_34 = label_ticks.iter().filter(|&&t| t >= 10000.0 - 1.0).count();
        assert!(
            in_34 >= 3,
            "3/4 段应有标签，实际 {in_34} 个: {label_ticks:?}"
        );
        // 3/4 段所有标签都必须落在拍网格上（段内 local 是 480 的倍数）。
        let on_beat_grid = |t: f64| {
            let local = t - 1000.0;
            ((local / 480.0).round() * 480.0 - local).abs() < 1.0
        };
        assert!(
            label_ticks
                .iter()
                .all(|&t| t < 10000.0 - 1.0 || on_beat_grid(t)),
            "3/4 段标签应落在拍网格上: {label_ticks:?}"
        );
    }

    #[test]
    fn cumulative_bar_offsets_single_segment() {
        // 4/4 at 480tpb, one segment from tick 0
        let segs = vec![(0u32, 4u8, 2u8)];
        let offsets = cumulative_bar_offsets(480, &segs);
        assert_eq!(offsets, vec![0]);
    }

    #[test]
    fn cumulative_bar_offsets_two_segments() {
        // 4/4 from tick 0, then 3/4 from tick 1920
        let segs = vec![(0, 4, 2), (1920, 3, 2)];
        let offsets = cumulative_bar_offsets(480, &segs);
        assert_eq!(offsets.len(), 2);
        assert_eq!(offsets[0], 0);
        // 1920 ticks / (480*4=1920 ticks/bar) = 1 bar
        assert_eq!(offsets[1], 1);
    }

    #[test]
    fn cumulative_bar_offsets_empty() {
        let segs: Vec<(u32, u8, u8)> = vec![];
        let offsets = cumulative_bar_offsets(480, &segs);
        assert!(offsets.is_empty());
    }

    #[test]
    fn cumulative_bar_offsets_starts_at_zero() {
        let segs = vec![(0, 4, 2), (960, 4, 2), (1920, 3, 2)];
        let offsets = cumulative_bar_offsets(480, &segs);
        assert_eq!(offsets[0], 0);
    }

    /// 回归：纵向瀑布流的时间标尺必须画在左侧竖条内（副轴中心 = rect.center().x），
    /// 不能沿用横向的 center().y 把标签甩到右侧被裁剪掉，导致整列标尺空白。
    #[test]
    fn vertical_ruler_labels_stay_inside_ruler_column() {
        let ctx = egui::Context::default();
        let mut view = yinhe_types::PianoRollView {
            base: make_base(0.25),
            orientation: Orientation::Vertical,
            viewport_h: 800.0,
            main_size: 600.0,
            key_height: 10.0,
            ..Default::default()
        };
        let ruler_rect = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(24.0, 600.0));
        let mut cursor_tick = Some(0.0);
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 600.0),
            )),
            ..Default::default()
        };
        let mut out = ctx.run_ui(raw, |ui| {
            let _ = interactive_ruler(
                ui,
                ruler_rect,
                &mut view,
                480,
                4,
                2,
                &[],
                |t| t,
                "vertical_ruler_visibility_test",
                &mut cursor_tick,
                false,
            );
        });
        out.textures_delta.clear();
        let mut text_count = 0usize;
        for cs in &out.shapes {
            match &cs.shape {
                egui::Shape::Text(t) => {
                    text_count += 1;
                    assert!(
                        t.pos.x >= ruler_rect.min.x - 12.0 && t.pos.x <= ruler_rect.max.x + 12.0,
                        "纵向标尺标签必须落在左侧标尺列内: pos={:?} rect={ruler_rect:?}",
                        t.pos
                    );
                }
                egui::Shape::Vec(v) => {
                    for s in v {
                        if let egui::Shape::Text(t) = s {
                            text_count += 1;
                            assert!(
                                t.pos.x >= ruler_rect.min.x - 12.0
                                    && t.pos.x <= ruler_rect.max.x + 12.0,
                                "纵向标尺标签必须落在左侧标尺列内: pos={:?} rect={ruler_rect:?}",
                                t.pos
                            );
                        }
                    }
                }
                _ => {}
            }
        }
        assert!(text_count > 0, "纵向标尺应画出至少一个小节/拍标签");
    }

    /// 纵向标尺点击：下方点击应落到较早 tick（靠近 0），上方点击应落到更晚的 tick；
    /// 回归纵向主轴坐标被镜像反的错误（点到下方反而跳到很晚）。
    #[test]
    fn vertical_ruler_click_maps_bottom_to_early_tick_and_top_to_late_tick() {
        let ctx = egui::Context::default();
        let mut view = yinhe_types::PianoRollView {
            base: make_base(0.25),
            orientation: Orientation::Vertical,
            viewport_h: 800.0,
            main_size: 600.0,
            key_height: 10.0,
            ..Default::default()
        };
        let ruler_rect = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(24.0, 600.0));
        let mut cursor_tick: Option<f64> = None;
        let mut run = |events: Vec<egui::Event>, cursor: &mut Option<f64>| {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(raw, |ui| {
                let _ = interactive_ruler(
                    ui,
                    ruler_rect,
                    &mut view,
                    480,
                    4,
                    2,
                    &[],
                    |t| t,
                    "vertical_ruler_click_test",
                    cursor,
                    false,
                );
            });
            out.textures_delta.clear();
        };
        let click = |pos: egui::Pos2,
                     cursor: &mut Option<f64>,
                     run: &mut dyn FnMut(Vec<egui::Event>, &mut Option<f64>)| {
            *cursor = None;
            run(vec![egui::Event::PointerMoved(pos)], cursor);
            run(
                vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                }],
                cursor,
            );
            run(
                vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                cursor,
            );
        };
        click(egui::pos2(12.0, 580.0), &mut cursor_tick, &mut run);
        let low = cursor_tick.expect("底部点击应设置光标");
        click(egui::pos2(12.0, 20.0), &mut cursor_tick, &mut run);
        let high = cursor_tick.expect("顶部点击应设置光标");
        // 纵向时间轴 tick0 在底：y=580 → 距底 20px → 80 tick；y=20 → 距底 580px → 2320 tick。
        assert!(
            (low - 80.0).abs() < 30.0,
            "底部点击应得到较早 tick（约 80），实际 {low}"
        );
        assert!(
            (high - 2320.0).abs() < 30.0,
            "顶部点击应得到较晚 tick（约 2320），实际 {high}"
        );
    }

    /// 标签（marker）绘制：返回命中矩形，位置随 tick 递增；重叠的标签全部绘制
    /// （后绘制者在上层，不再跳过）。
    #[test]
    fn paused_play_marker_points_to_cursor_on_ruler_bottom() {
        let rect = egui::Rect::from_min_max(egui::pos2(40.0, 100.0), egui::pos2(240.0, 120.0));
        let pts = play_marker_points(rect, 30.0, rect.width(), Orientation::Horizontal)
            .expect("光标在视口内应生成三角");
        // 尖角在标尺底边，x 对齐 40 + 30 = 70。
        assert_eq!(pts[2], egui::pos2(70.0, 120.0));
        assert_eq!(pts[0].y, pts[1].y);
        assert!(pts[0].x < pts[2].x && pts[2].x < pts[1].x);
    }

    #[test]
    fn play_marker_hidden_outside_viewport() {
        let rect = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(100.0, 20.0));
        assert!(play_marker_points(rect, -1.0, 100.0, Orientation::Horizontal).is_none());
        assert!(play_marker_points(rect, 101.0, 100.0, Orientation::Horizontal).is_none());
    }
}
