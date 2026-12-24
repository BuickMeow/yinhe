//! MIRINAE 区域工具：闭合轮廓的绘制与编辑。
//!
//! 唯一数据是 [`Region`]（一个或多个闭合轮廓），不再区分基准线/附属线。
//!
//! 交互：
//! - 未在绘制时拖拽空白：按当前量化/gate 快速扫出一条带状区域，松手后成为普通区域。
//! - 未在绘制时点击空白：新建轮廓并把该点作为首个锚点，之后点击继续加角点。
//! - 绘制中点击并拖拽空白：追加平滑点，拖出对称手柄。
//! - 拖拽锚点：移动锚点；拖拽手柄：调整曲线（Alt 只动一侧）。
//! - 单击锚点（非首个）：删除；绘制中单击首个锚点：闭合轮廓。
//! - Alt + 单击锚点：角点 / 平滑点互转；单击线段：插入锚点。
//! - Enter：结束绘制并闭合；Esc：丢弃当前区域/拖动。

use eframe::egui;

use yinhe_editor_core::quantize::QuantizePreset;
use yinhe_editor_core::region::{Anchor, Contour, Pt, Region};
use yinhe_types::{PianoRollView, TimeSigEvent};

use super::drag;

/// 锚点 / 手柄命中半径（px）。
const HIT_PX: f32 = 7.0;
/// 绘制中首锚点的闭合命中半径（px，更大以提升可发现性）。
const CLOSE_HIT_PX: f32 = 11.0;
/// 单击判定：释放时鼠标位移小于此值视为单击（而非拖拽）。
const CLICK_PX: f32 = 4.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum HandleSide {
    In,
    Out,
}

#[derive(Clone, Copy, Debug)]
enum RegionDrag {
    /// 拖动锚点（记录起始鼠标，用于区分单击删除）。
    Anchor {
        index: usize,
        start_mouse: (f32, f32),
    },
    /// 拖动某锚点的方向手柄。
    Handle { index: usize, side: HandleSide },
    /// 绘制中追加的锚点（尚未确定是否拖出手柄）。
    NewAnchor { index: usize },
    /// 未在绘制时按下的空白：移动超过阈值后变成快速区域，否则松手视为单击起点。
    Quick {
        start: Pt,
        start_mouse: (f32, f32),
        active: bool,
    },
}

#[derive(Clone, Copy, Default, Debug)]
struct RegionMemory {
    drag: Option<RegionDrag>,
    drawing: bool,
}

enum RegionHit {
    Handle(usize, HandleSide),
    Anchor(usize),
    /// 命中线段：`(段索引, 线上精确逻辑坐标)`，用于插入锚点。
    Segment(usize, Pt),
}

// ── 坐标转换（content-local） ──

/// 单个 key 行的副轴中心像素（折叠时按 row_units 压缩）。
fn row_center_px(view: &PianoRollView, key: u8) -> f32 {
    view.key_to_cross_px(key) + view.key_height * 0.5
}

/// key（f64）→ 副轴像素（行中心之间线性插值）。
fn key_px(view: &PianoRollView, key: f64) -> f32 {
    let key = key.clamp(0.0, 127.0);
    let k0 = key.floor() as u8;
    let k1 = (k0 + 1).min(127);
    let f = (key - f64::from(k0)) as f32;
    let c0 = row_center_px(view, k0);
    let c1 = row_center_px(view, k1);
    c0 + (c1 - c0) * f
}

/// `(tick, key)` → content-local 像素。
pub(crate) fn point_px(view: &PianoRollView, tick: f64, key: f64) -> egui::Pos2 {
    let main_px = drag::tick_to_main_px_dir(view, tick);
    let cross_px = key_px(view, key);
    if view.is_vertical() {
        egui::pos2(cross_px, main_px)
    } else {
        egui::pos2(main_px, cross_px)
    }
}

fn screen(content_rect: egui::Rect, p: egui::Pos2) -> egui::Pos2 {
    egui::pos2(content_rect.min.x + p.x, content_rect.min.y + p.y)
}

fn local_of(content_rect: egui::Rect, pos: egui::Pos2) -> egui::Pos2 {
    egui::pos2(pos.x - content_rect.min.x, pos.y - content_rect.min.y)
}

/// 副轴像素 → key（f64，连续，行中心之间线性插值）。
fn key_at_px(view: &PianoRollView, cross_px: f32) -> f64 {
    let key = view.cross_px_to_key(cross_px);
    let center = row_center_px(view, key);
    // 指针在行中心哪一侧，就向相邻键插值；折叠时相邻行高不同也能正确落位。
    let neighbor = if view.is_vertical() {
        if cross_px >= center {
            (key + 1).min(127)
        } else {
            key.saturating_sub(1)
        }
    } else if cross_px >= center {
        key.saturating_sub(1)
    } else {
        (key + 1).min(127)
    };
    let neighbor_center = row_center_px(view, neighbor);
    let denom = neighbor_center - center;
    let f = if denom.abs() < 1e-4 {
        0.0
    } else {
        ((cross_px - center) / denom).clamp(0.0, 1.0)
    };
    (f64::from(key) + (f64::from(neighbor) - f64::from(key)) * f64::from(f)).clamp(0.0, 127.0)
}

/// 吸附后的 `(tick, key)`（锚点用：tick 走量化，key 取整数行）。
fn snapped_point(
    view: &PianoRollView,
    content_rect: egui::Rect,
    quantize: QuantizePreset,
    ppq: u32,
    bar_line_data: Option<(u32, u8, u8, &[TimeSigEvent])>,
    pos: egui::Pos2,
) -> Pt {
    let local = local_of(content_rect, pos);
    let (main_px, cross_px) = drag::main_cross_x_y(view, (local.x, local.y));
    let raw_tick = drag::main_px_to_tick_dir(view, main_px);
    let tick = crate::view_interaction::snap_tick(raw_tick, quantize, ppq, bar_line_data).max(0.0);
    (tick, view.cross_px_to_key(cross_px) as f64)
}

/// 自由的 `(tick, key)`（手柄用：不吸附）。
fn free_point(view: &PianoRollView, content_rect: egui::Rect, pos: egui::Pos2) -> Pt {
    let local = local_of(content_rect, pos);
    let (main_px, cross_px) = drag::main_cross_x_y(view, (local.x, local.y));
    let tick = drag::main_px_to_tick_dir(view, main_px).max(0.0);
    (tick, key_at_px(view, cross_px))
}

/// 点到线段的距离。
fn dist_seg(p: egui::Pos2, a: egui::Pos2, b: egui::Pos2) -> f32 {
    let ab = b - a;
    let len2 = ab.length_sq();
    if len2 <= f32::EPSILON {
        return p.distance(a);
    }
    let t = ((p - a).dot(ab) / len2).clamp(0.0, 1.0);
    p.distance(a + ab * t)
}

/// 命中检测：手柄 > 锚点 > 线段。
fn hit_test(view: &PianoRollView, contour: &Contour, local: egui::Pos2) -> Option<RegionHit> {
    for (i, a) in contour.anchors.iter().enumerate() {
        for (side, h) in [
            (HandleSide::Out, a.out_handle),
            (HandleSide::In, a.in_handle),
        ] {
            if let Some(h) = h {
                let p = point_px(view, a.tick + h.0, a.key + h.1);
                if local.distance(p) <= HIT_PX {
                    return Some(RegionHit::Handle(i, side));
                }
            }
        }
    }
    for (i, a) in contour.anchors.iter().enumerate() {
        if local.distance(point_px(view, a.tick, a.key)) <= HIT_PX {
            return Some(RegionHit::Anchor(i));
        }
    }
    // 线段：逐段采样折线，找最近点。
    let mut best: Option<(f32, usize, Pt)> = None;
    for i in 0..contour.segment_count() {
        let Some((p0, c0, c1, p1)) = contour.segment(i) else {
            continue;
        };
        let n = 24;
        let mut prev = point_px(view, p0.0, p0.1);
        for j in 1..=n {
            let t = j as f64 / n as f64;
            let q = sample_cubic(p0, c0, c1, p1, t);
            let cur = point_px(view, q.0, q.1);
            let d = dist_seg(local, prev, cur);
            if best.as_ref().is_none_or(|(bd, _, _)| d < *bd) {
                best = Some((d, i, q));
            }
            prev = cur;
        }
    }
    if let Some((d, seg, point)) = best
        && d <= HIT_PX
    {
        return Some(RegionHit::Segment(seg, point));
    }
    None
}

fn sample_cubic(p0: Pt, c0: Pt, c1: Pt, p1: Pt, t: f64) -> Pt {
    let u = 1.0 - t;
    let (uu, tt) = (u * u, t * t);
    (
        uu * u * p0.0 + 3.0 * uu * t * c0.0 + 3.0 * u * tt * c1.0 + tt * t * p1.0,
        uu * u * p0.1 + 3.0 * uu * t * c0.1 + 3.0 * u * tt * c1.1 + tt * t * p1.1,
    )
}

/// 角点 ↔ 平滑点互转（平滑点取相邻锚点连线的 1/3 作为手柄）。
fn convert_anchor(anchors: &mut [Anchor], i: usize, closed: bool) {
    if anchors[i].is_smooth() {
        anchors[i].in_handle = None;
        anchors[i].out_handle = None;
        return;
    }
    let n = anchors.len();
    let cur = anchors[i].pos();
    let prev = if i > 0 {
        anchors[i - 1].pos()
    } else if closed {
        anchors[n - 1].pos()
    } else {
        cur
    };
    let next = if i + 1 < n {
        anchors[i + 1].pos()
    } else if closed {
        anchors[0].pos()
    } else {
        cur
    };
    anchors[i].in_handle = Some(((prev.0 - cur.0) / 3.0, (prev.1 - cur.1) / 3.0));
    anchors[i].out_handle = Some(((next.0 - cur.0) / 3.0, (next.1 - cur.1) / 3.0));
}

/// 区域的像素包围盒（含锚点/手柄），用于浮动条定位（content-local）。
pub(crate) fn pixel_bbox(view: &PianoRollView, region: &Region) -> egui::Rect {
    let mut rect: Option<egui::Rect> = None;
    let mut extend = |p: egui::Pos2| {
        let r = egui::Rect::from_center_size(p, egui::Vec2::ZERO).expand(HIT_PX);
        rect = Some(match rect {
            Some(r0) => r0.union(r),
            None => r,
        });
    };
    for contour in &region.contours {
        for a in &contour.anchors {
            extend(point_px(view, a.tick, a.key));
            for h in [a.in_handle, a.out_handle].into_iter().flatten() {
                extend(point_px(view, a.tick + h.0, a.key + h.1));
            }
        }
    }
    rect.unwrap_or(egui::Rect::NOTHING)
}

/// 当前是否处于连续绘制状态（供渲染层画橡皮筋）。
pub(crate) fn is_drawing(ui: &egui::Ui) -> bool {
    let mem_id = ui.scope_id().with("region_tool");
    ui.data_mut(|d| d.get_persisted::<RegionMemory>(mem_id))
        .map(|m| m.drawing)
        .unwrap_or(false)
}

/// 快速拖拽默认厚度（tick）：优先当前量化间隔；Off/未解析时回退 1/16 音符。
fn quick_gate_ticks(quantize: QuantizePreset, ppq: u32) -> f64 {
    let interval = quantize.tick_interval(ppq);
    let gate = if interval > 0 {
        interval
    } else {
        (ppq.max(1) / 4).max(1)
    };
    f64::from(gate)
}

fn primary_contour(region: &Option<Region>) -> Option<&Contour> {
    region.as_ref().and_then(Region::primary_contour)
}

fn primary_contour_mut(region: &mut Option<Region>) -> Option<&mut Contour> {
    region.as_mut().and_then(Region::primary_contour_mut)
}

fn clear_if_empty(region: &mut Option<Region>) {
    if region.as_ref().is_some_and(Region::is_empty) {
        *region = None;
    }
}

/// 每帧交互：编辑 `region`（None 表示无区域）。
#[allow(clippy::too_many_arguments)]
pub(crate) fn frame(
    ui: &mut egui::Ui,
    content_rect: egui::Rect,
    music_rect: egui::Rect,
    view: &mut PianoRollView,
    region: &mut Option<Region>,
    quantize: QuantizePreset,
    ppq: u32,
    bar_line_data: Option<(u32, u8, u8, &[TimeSigEvent])>,
    total_ticks: f64,
    write_track: Option<u16>,
) -> Vec<(u32, u32, u8, u16, u8)> {
    let mem_id = ui.scope_id().with("region_tool");
    let mut mem: RegionMemory = ui.data_mut(|d| d.get_persisted(mem_id)).unwrap_or_default();

    if crate::view_interaction::pointer_over_popup(ui.ctx()) {
        return Vec::new();
    }
    let pointer = ui.input(|i| i.pointer.clone());
    let alt = ui.input(|i| i.modifiers.alt);

    if mem.drag.is_some() && !pointer.primary_down() && !pointer.primary_released() {
        mem.drag = None;
    }

    // 结束绘制并闭合轮廓。
    if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
        mem.drawing = false;
        if let Some(c) = primary_contour_mut(region)
            && c.anchors.len() >= 2
        {
            c.closed = true;
        }
    }
    // Esc 取消绘制手势：丢弃尚未确认的区域与拖动状态。
    if crate::app::escape::cancel_gesture_if_requested(
        ui.ctx(),
        mem.drawing || mem.drag.is_some() || region.is_some(),
    ) {
        mem.drawing = false;
        mem.drag = None;
        *region = None;
        ui.data_mut(|d| d.insert_persisted(mem_id, mem));
        return Vec::new();
    }

    // 浮动条上按下不启动拖拽。
    let press_on_bar = region.as_ref().is_some_and(|r| {
        let bbox = pixel_bbox(view, r);
        crate::widgets::selection_actions::bar_rect(music_rect, bbox, 1)
            .is_some_and(|bar| pointer.hover_pos().is_some_and(|q| bar.contains(q)))
    });

    if pointer.primary_pressed()
        && !press_on_bar
        && let Some(pos) = pointer.hover_pos()
        && music_rect.contains(pos)
    {
        let local = local_of(content_rect, pos);
        // 绘制中点击首锚点附近（较大命中半径）→ 闭合轮廓。
        let close_hit = mem.drawing
            && primary_contour(region).is_some_and(|c| {
                c.len() >= 2
                    && local.distance(point_px(view, c.anchors[0].tick, c.anchors[0].key))
                        <= CLOSE_HIT_PX
            });
        if close_hit {
            if let Some(c) = primary_contour_mut(region) {
                c.closed = true;
            }
            mem.drawing = false;
        } else {
            let hit = primary_contour(region).and_then(|c| hit_test(view, c, local));
            match hit {
                Some(RegionHit::Handle(index, side)) => {
                    mem.drag = Some(RegionDrag::Handle { index, side });
                }
                Some(RegionHit::Anchor(index)) => {
                    if alt {
                        if let Some(c) = primary_contour_mut(region) {
                            convert_anchor(&mut c.anchors, index, c.closed);
                        }
                    } else {
                        mem.drag = Some(RegionDrag::Anchor {
                            index,
                            start_mouse: (pos.x, pos.y),
                        });
                    }
                }
                Some(RegionHit::Segment(seg, point)) => {
                    // 只插入锚点，不进入拖拽态：避免原地松手被当成单击而删除。
                    if let Some(c) = primary_contour_mut(region) {
                        c.anchors.insert(seg + 1, Anchor::new(point.0, point.1));
                    }
                }
                None => {
                    let p = snapped_point(view, content_rect, quantize, ppq, bar_line_data, pos);
                    if mem.drawing {
                        let c = region
                            .get_or_insert_with(Region::default)
                            .ensure_primary_contour_mut();
                        c.anchors.push(Anchor::new(p.0, p.1));
                        let index = c.anchors.len() - 1;
                        mem.drag = Some(RegionDrag::NewAnchor { index });
                    } else {
                        mem.drag = Some(RegionDrag::Quick {
                            start: p,
                            start_mouse: (pos.x, pos.y),
                            active: false,
                        });
                    }
                }
            }
        }
        clear_if_empty(region);
        ui.data_mut(|d| d.insert_persisted(mem_id, mem));
    }

    let gate = quick_gate_ticks(quantize, ppq);
    if let Some(drag_kind) = mem.drag {
        if pointer.primary_down()
            && !pointer.primary_pressed()
            && let Some(pos) = pointer.hover_pos()
        {
            drag::drag_scroll_and_clamp(ui, view, content_rect, music_rect, total_ticks, pos);
            let clamped = pos.clamp(music_rect.min, music_rect.max);
            match drag_kind {
                RegionDrag::Anchor { index, .. } => {
                    let p =
                        snapped_point(view, content_rect, quantize, ppq, bar_line_data, clamped);
                    if let Some(a) =
                        primary_contour_mut(region).and_then(|c| c.anchors.get_mut(index))
                    {
                        a.tick = p.0;
                        a.key = p.1;
                    }
                }
                RegionDrag::Handle { index, side } => {
                    let f = free_point(view, content_rect, clamped);
                    if let Some(a) =
                        primary_contour_mut(region).and_then(|c| c.anchors.get_mut(index))
                    {
                        let off = (f.0 - a.tick, f.1 - a.key);
                        match side {
                            HandleSide::Out => {
                                a.out_handle = Some(off);
                                if !alt && a.in_handle.is_some() {
                                    a.in_handle = Some((-off.0, -off.1));
                                }
                            }
                            HandleSide::In => {
                                a.in_handle = Some(off);
                                if !alt && a.out_handle.is_some() {
                                    a.out_handle = Some((-off.0, -off.1));
                                }
                            }
                        }
                    }
                }
                RegionDrag::NewAnchor { index } => {
                    let f = free_point(view, content_rect, clamped);
                    if let Some(a) =
                        primary_contour_mut(region).and_then(|c| c.anchors.get_mut(index))
                    {
                        let off = (f.0 - a.tick, f.1 - a.key);
                        a.out_handle = Some(off);
                        a.in_handle = Some((-off.0, -off.1));
                    }
                }
                RegionDrag::Quick {
                    start,
                    start_mouse,
                    active,
                } => {
                    let moved = active
                        || ((pos.x - start_mouse.0).powi(2) + (pos.y - start_mouse.1).powi(2))
                            .sqrt()
                            > CLICK_PX;
                    if moved {
                        let cur = snapped_point(
                            view,
                            content_rect,
                            quantize,
                            ppq,
                            bar_line_data,
                            clamped,
                        );
                        *region = Some(Region::swept_line(start, cur, gate));
                        mem.drawing = false;
                        mem.drag = Some(RegionDrag::Quick {
                            start,
                            start_mouse,
                            active: true,
                        });
                    }
                }
            }
        }
        if pointer.primary_released() {
            match drag_kind {
                RegionDrag::Anchor { index, start_mouse } => {
                    let moved = pointer.hover_pos().is_none_or(|pos| {
                        ((pos.x - start_mouse.0).powi(2) + (pos.y - start_mouse.1).powi(2)).sqrt()
                            > CLICK_PX
                    });
                    if !moved && index != 0 {
                        if let Some(c) = primary_contour_mut(region) {
                            c.anchors.remove(index);
                        }
                        clear_if_empty(region);
                        if region.is_none() {
                            mem.drawing = false;
                        }
                    }
                }
                RegionDrag::Quick {
                    start,
                    start_mouse,
                    active,
                } => {
                    let moved = active
                        || pointer.hover_pos().is_some_and(|pos| {
                            ((pos.x - start_mouse.0).powi(2) + (pos.y - start_mouse.1).powi(2))
                                .sqrt()
                                > CLICK_PX
                        });
                    if moved {
                        if let Some(pos) = pointer.hover_pos() {
                            let clamped = pos.clamp(music_rect.min, music_rect.max);
                            let cur = snapped_point(
                                view,
                                content_rect,
                                quantize,
                                ppq,
                                bar_line_data,
                                clamped,
                            );
                            *region = Some(Region::swept_line(start, cur, gate));
                        }
                        mem.drawing = false;
                    } else {
                        *region = Some(Region {
                            contours: vec![Contour {
                                anchors: vec![Anchor::new(start.0, start.1)],
                                closed: false,
                            }],
                        });
                        mem.drawing = true;
                    }
                }
                _ => {}
            }
            mem.drag = None;
        }
    }
    ui.data_mut(|d| d.insert_persisted(mem_id, mem));

    // 预览音符：与生成共用 Region::note_slots，保证落盘一致。
    match (region.as_ref(), write_track) {
        (Some(r), Some(track)) => r
            .note_slots(ppq)
            .into_iter()
            .map(|(key, start, end)| (start, end, key, track, 100u8))
            .collect(),
        _ => Vec::new(),
    }
}

/// 绘制区域轮廓、锚点、手柄与橡皮筋（预览音符走 ghost，由 GPU 层渲染）。
pub(crate) fn paint(
    painter: &egui::Painter,
    content_rect: egui::Rect,
    view: &PianoRollView,
    region: &Region,
    drawing: bool,
    mouse_pos: Option<egui::Pos2>,
) {
    let color = crate::theme::accent();
    let s = |p: Pt| screen(content_rect, point_px(view, p.0, p.1));

    for (ci, contour) in region.contours.iter().enumerate() {
        // 轮廓段（逐段贝塞尔）。
        for i in 0..contour.segment_count() {
            let Some((p0, c0, c1, p1)) = contour.segment(i) else {
                continue;
            };
            painter.add(egui::epaint::CubicBezierShape::from_points_stroke(
                [s(p0), s(c0), s(c1), s(p1)],
                false,
                egui::Color32::TRANSPARENT,
                egui::Stroke::new(1.5, color),
            ));
        }
        // 区域语义下轮廓始终闭合：未显式闭合且不在绘制时，补画闭合段。
        if !contour.closed
            && !drawing
            && contour.anchors.len() >= 3
            && let Some((p0, c0, c1, p1)) = contour.closed_segment(contour.anchors.len() - 1)
        {
            painter.add(egui::epaint::CubicBezierShape::from_points_stroke(
                [s(p0), s(c0), s(c1), s(p1)],
                false,
                egui::Color32::TRANSPARENT,
                egui::Stroke::new(1.5, color.gamma_multiply(0.6)),
            ));
        }

        // 手柄。
        for a in &contour.anchors {
            let ap = screen(content_rect, point_px(view, a.tick, a.key));
            for h in [a.in_handle, a.out_handle].into_iter().flatten() {
                let hp = screen(content_rect, point_px(view, a.tick + h.0, a.key + h.1));
                painter.line_segment([ap, hp], egui::Stroke::new(1.0, color.gamma_multiply(0.6)));
                painter.circle_filled(hp, 3.5, color);
            }
        }

        // 锚点：平滑点画圆、角点画方。
        for a in &contour.anchors {
            let p = screen(content_rect, point_px(view, a.tick, a.key));
            if a.is_smooth() {
                painter.circle_filled(p, 4.0, color);
            } else {
                painter.rect_filled(
                    egui::Rect::from_center_size(p, egui::vec2(7.0, 7.0)),
                    0.0,
                    color,
                );
            }
        }

        // 绘制中高亮首锚点，提示可点击闭合。
        if drawing
            && ci == 0
            && let Some(first) = contour.anchors.first()
        {
            let p = screen(content_rect, point_px(view, first.tick, first.key));
            painter.circle_stroke(p, 8.0, egui::Stroke::new(1.5, color));
        }
    }

    // 橡皮筋：绘制中从末锚点到鼠标。
    if drawing
        && let Some(mouse) = mouse_pos
        && let Some(last) = region.primary_contour().and_then(|c| c.anchors.last())
    {
        let a = screen(content_rect, point_px(view, last.tick, last.key));
        let f = free_point(view, content_rect, mouse);
        let b = screen(content_rect, point_px(view, f.0, f.1));
        painter.line_segment([a, b], egui::Stroke::new(1.0, color.gamma_multiply(0.5)));
    }
}
