//! MIRINAE 区域工具：闭合轮廓的绘制与编辑。
//!
//! 几何数据只有 [`Region`]；联动关系、选中锚点、激活边等放在临时编辑状态中，
//! 不进入工程格式。
//!
//! 交互：
//! - 空白拖拽：按当前量化/gate 快速扫出区域，并建立主线/跟随边联动。
//! - 单击空白：新建轮廓首个锚点；绘制中继续单击加角点。
//! - 绘制中按下并明确拖动：追加平滑点。
//! - 单击锚点只选择，拖动锚点移动；Delete 删除选中锚点。
//! - 双击轮廓插入锚点并保持原曲线；拖动轮廓直接捏弯。
//! - Alt + 单击锚点切换平滑/角点；Alt + 单击线段转为直线段。
//! - 拖动区域内部移动整个区域；单击内部不会覆盖草稿。
//! - 悬停/单击其他边可激活编辑；未激活锚点、手柄默认隐藏。

use eframe::egui;

use yinhe_core::YinModel;
use yinhe_editor_core::quantize::QuantizePreset;
use yinhe_editor_core::region::{Anchor, Contour, Pt, Region};
use yinhe_editor_core::region_edit::{
    self, AnchorRole, EdgeLink, EdgeRole, apply_main_to_followers, insert_anchor_linked,
    quick_link, sync_link_offsets,
};
use yinhe_types::{PianoRollView, RegionId, TimeSigEvent};

use super::drag;
use super::types::PianoViewEvent;

/// 锚点 / 手柄命中半径（px）。
const HIT_PX: f32 = 7.0;
/// 绘制中首锚点的闭合命中半径（px，更大以提升可发现性）。
const CLOSE_HIT_PX: f32 = 11.0;
/// 单击判定：位移小于此值视为单击/未拖动。
const CLICK_PX: f32 = 4.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum HandleSide {
    In,
    Out,
}

#[derive(Clone, Debug)]
enum RegionDrag {
    Anchor {
        index: usize,
        start_mouse: (f32, f32),
        origin: Region,
        links: Vec<EdgeLink>,
    },
    Handle {
        index: usize,
        side: HandleSide,
        start_mouse: (f32, f32),
        press_free: Pt,
        origin: Region,
        links: Vec<EdgeLink>,
    },
    NewAnchor {
        index: usize,
        start_mouse: (f32, f32),
        press_free: Pt,
    },
    Segment {
        seg: usize,
        t: f64,
        start_mouse: (f32, f32),
        press_free: Pt,
        origin: Region,
        links: Vec<EdgeLink>,
    },
    MoveRegion {
        start_mouse: (f32, f32),
        press_free: Pt,
        origin: Region,
        links: Vec<EdgeLink>,
    },
    Quick {
        start: Pt,
        start_mouse: (f32, f32),
        active: bool,
    },
}

impl RegionDrag {
    fn origin(&self) -> Option<(&Region, &Vec<EdgeLink>)> {
        match self {
            Self::Anchor { origin, links, .. }
            | Self::Handle { origin, links, .. }
            | Self::Segment { origin, links, .. }
            | Self::MoveRegion { origin, links, .. } => Some((origin, links)),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HoverKind {
    Anchor(usize),
    Handle(usize, HandleSide),
    Edge(usize),
    Interior,
    Blank,
}

#[derive(Clone, Debug, Default)]
struct RegionMemory {
    drag: Option<RegionDrag>,
    drawing: bool,
    selected_anchor: Option<usize>,
    active_edge: Option<usize>,
    hover: Option<HoverKind>,
    doc_id: u64,
}

enum RegionHit {
    Handle(usize, HandleSide),
    Anchor(usize),
    Segment(usize, f64),
}

// ── 坐标转换（content-local） ──

fn row_center_px(view: &PianoRollView, key: u8) -> f32 {
    view.key_to_cross_px(key) + view.key_height * 0.5
}

fn key_px(view: &PianoRollView, key: f64) -> f32 {
    let key = key.clamp(0.0, 127.0);
    let k0 = key.floor() as u8;
    let k1 = (k0 + 1).min(127);
    let f = (key - f64::from(k0)) as f32;
    let c0 = row_center_px(view, k0);
    let c1 = row_center_px(view, k1);
    c0 + (c1 - c0) * f
}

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

fn key_at_px(view: &PianoRollView, cross_px: f32) -> f64 {
    let key = view.cross_px_to_key(cross_px);
    let center = row_center_px(view, key);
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

fn free_point(view: &PianoRollView, content_rect: egui::Rect, pos: egui::Pos2) -> Pt {
    let local = local_of(content_rect, pos);
    let (main_px, cross_px) = drag::main_cross_x_y(view, (local.x, local.y));
    let tick = drag::main_px_to_tick_dir(view, main_px).max(0.0);
    (tick, key_at_px(view, cross_px))
}

fn sample_cubic(p0: Pt, c0: Pt, c1: Pt, p1: Pt, t: f64) -> Pt {
    let u = 1.0 - t;
    let (uu, tt) = (u * u, t * t);
    (
        uu * u * p0.0 + 3.0 * uu * t * c0.0 + 3.0 * u * tt * c1.0 + tt * t * p1.0,
        uu * u * p0.1 + 3.0 * uu * t * c0.1 + 3.0 * u * tt * c1.1 + tt * t * p1.1,
    )
}

fn edge_count(contour: &Contour, drawing: bool) -> usize {
    let n = contour.anchors.len();
    if n < 2 {
        0
    } else if drawing && !contour.closed {
        n - 1
    } else {
        n
    }
}

fn seg_controls(contour: &Contour, seg: usize) -> Option<(Pt, Pt, Pt, Pt)> {
    contour.closed_segment(seg)
}

/// 最近曲线点：返回 `(像素距离, 参数 t, 逻辑点)`。
fn closest_on_segment(
    view: &PianoRollView,
    seg_controls: (Pt, Pt, Pt, Pt),
    local: egui::Pos2,
) -> (f32, f64, Pt) {
    let (p0, c0, c1, p1) = seg_controls;
    let n = 32usize;
    let mut best_i = 0usize;
    let mut best_d = f32::INFINITY;
    for i in 0..=n {
        let t = i as f64 / n as f64;
        let q = sample_cubic(p0, c0, c1, p1, t);
        let d = local.distance(point_px(view, q.0, q.1));
        if d < best_d {
            best_d = d;
            best_i = i;
        }
    }
    let mut lo = ((best_i as f64 - 1.0) / n as f64).max(0.0);
    let mut hi = ((best_i as f64 + 1.0) / n as f64).min(1.0);
    for _ in 0..12 {
        let m1 = lo + (hi - lo) / 3.0;
        let m2 = hi - (hi - lo) / 3.0;
        let q1 = sample_cubic(p0, c0, c1, p1, m1);
        let q2 = sample_cubic(p0, c0, c1, p1, m2);
        let d1 = local.distance(point_px(view, q1.0, q1.1));
        let d2 = local.distance(point_px(view, q2.0, q2.1));
        if d1 < d2 {
            hi = m2;
        } else {
            lo = m1;
        }
    }
    let t = (lo + hi) * 0.5;
    let q = sample_cubic(p0, c0, c1, p1, t);
    (local.distance(point_px(view, q.0, q.1)), t, q)
}

fn moved_enough(start_mouse: (f32, f32), pos: egui::Pos2) -> bool {
    ((pos.x - start_mouse.0).powi(2) + (pos.y - start_mouse.1).powi(2)).sqrt() > CLICK_PX
}

fn visible_anchor_indices(mem: &RegionMemory, contour: &Contour) -> Vec<usize> {
    let n = contour.anchors.len();
    if mem.drawing {
        return (0..n).collect();
    }
    let mut out = Vec::new();
    if let Some(seg) = mem.active_edge
        && let Some((a, b)) = contour.edge_anchors(seg)
    {
        out.push(a);
        if b != a {
            out.push(b);
        }
    }
    if let Some(i) = mem.selected_anchor
        && i < n
        && !out.contains(&i)
    {
        out.push(i);
    }
    if out.is_empty() {
        out.extend(0..n);
    }
    out
}

/// 命中检测：可见锚点 > 选中锚点的手柄 > 线段。未选中的手柄不参与命中。
fn hit_test(
    view: &PianoRollView,
    contour: &Contour,
    mem: &RegionMemory,
    local: egui::Pos2,
) -> Option<RegionHit> {
    let mut best_anchor: Option<(f32, usize)> = None;
    for i in visible_anchor_indices(mem, contour) {
        let Some(a) = contour.anchors.get(i) else {
            continue;
        };
        let d = local.distance(point_px(view, a.tick, a.key));
        if d <= HIT_PX && best_anchor.is_none_or(|(bd, _)| d < bd) {
            best_anchor = Some((d, i));
        }
    }
    if let Some((_, index)) = best_anchor {
        return Some(RegionHit::Anchor(index));
    }
    if let Some(index) = mem.selected_anchor
        && let Some(a) = contour.anchors.get(index)
    {
        let mut best_handle: Option<(f32, HandleSide)> = None;
        for (side, h) in [
            (HandleSide::Out, a.out_handle),
            (HandleSide::In, a.in_handle),
        ] {
            if let Some(h) = h {
                let d = local.distance(point_px(view, a.tick + h.0, a.key + h.1));
                if d <= HIT_PX && best_handle.is_none_or(|(bd, _)| d < bd) {
                    best_handle = Some((d, side));
                }
            }
        }
        if let Some((_, side)) = best_handle {
            return Some(RegionHit::Handle(index, side));
        }
    }
    let mut best_seg: Option<(f32, usize, Pt, f64)> = None;
    for seg in 0..edge_count(contour, mem.drawing) {
        let Some(ctrl) = seg_controls(contour, seg) else {
            continue;
        };
        let (d, t, q) = closest_on_segment(view, ctrl, local);
        if best_seg.is_none_or(|(bd, _, _, _)| d < bd) {
            best_seg = Some((d, seg, q, t));
        }
    }
    if let Some((d, seg, _, t)) = best_seg
        && d <= HIT_PX
    {
        return Some(RegionHit::Segment(seg, t));
    }
    None
}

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

fn reconcile_anchor_edit(contour: &mut Contour, links: &mut [EdgeLink], anchor: usize) {
    if links.is_empty() {
        return;
    }
    match region_edit::anchor_role(contour, links, anchor) {
        AnchorRole::Main => apply_main_to_followers(contour, links),
        AnchorRole::Follower => sync_link_offsets(contour, links),
        AnchorRole::None => {}
    }
}

fn reconcile_segment_edit(contour: &mut Contour, links: &mut [EdgeLink], seg: usize) {
    if links.is_empty() {
        return;
    }
    match region_edit::edge_role(links, seg) {
        EdgeRole::Main => apply_main_to_followers(contour, links),
        EdgeRole::Follower => sync_link_offsets(contour, links),
        EdgeRole::None => {}
    }
}

fn reconcile_handle_edit(
    contour: &mut Contour,
    links: &mut [EdgeLink],
    index: usize,
    side: HandleSide,
    mirrored: bool,
) {
    if links.is_empty() {
        return;
    }
    let n = contour.anchors.len();
    if n < 2 {
        return;
    }
    let seg = match side {
        HandleSide::Out => index,
        HandleSide::In => (index + n - 1) % n,
    };
    let other_seg = match side {
        HandleSide::Out => (index + n - 1) % n,
        HandleSide::In => index,
    };
    let mut main = false;
    let mut follower = false;
    for s in [Some(seg), mirrored.then_some(other_seg)] {
        let Some(s) = s else { continue };
        match region_edit::edge_role(links, s) {
            EdgeRole::Main => main = true,
            EdgeRole::Follower => follower = true,
            EdgeRole::None => {}
        }
    }
    if follower {
        sync_link_offsets(contour, links);
    } else if main {
        apply_main_to_followers(contour, links);
    }
}

fn mem_id(ui: &egui::Ui) -> egui::Id {
    ui.scope_id().with("region_tool")
}

fn load_mem(ui: &egui::Ui) -> RegionMemory {
    ui.data_mut(|d| d.get_persisted(mem_id(ui)).unwrap_or_default())
}

pub(crate) fn is_drawing(ui: &egui::Ui) -> bool {
    load_mem(ui).drawing
}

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

fn validate_mem(mem: &mut RegionMemory, region: &Option<Region>) {
    let Some(contour) = primary_contour(region) else {
        mem.drawing = false;
        if !matches!(mem.drag, Some(RegionDrag::Quick { .. })) {
            mem.drag = None;
        }
        mem.selected_anchor = None;
        mem.active_edge = None;
        mem.hover = None;
        return;
    };
    let n = contour.anchors.len();
    if mem.selected_anchor.is_some_and(|i| i >= n) {
        mem.selected_anchor = None;
    }
    if mem.active_edge.is_some_and(|e| n < 2 || e >= n) {
        mem.active_edge = None;
    }
}

fn region_step(ppq: u32) -> f64 {
    (f64::from(ppq.max(1)) / 16.0).max(0.5)
}

fn emit_region_create(
    out_event: &mut Option<PianoViewEvent>,
    write_track: Option<u16>,
    region: &Option<Region>,
    region_links: &[EdgeLink],
) {
    if let (Some(track), Some(geometry)) = (write_track, region.as_ref()) {
        *out_event = Some(PianoViewEvent::RegionCreate {
            track,
            geometry: geometry.clone(),
            links: region_links.to_vec(),
        });
    }
}

fn emit_region_update(
    out_event: &mut Option<PianoViewEvent>,
    active_region_id: Option<RegionId>,
    region: &Option<Region>,
    region_links: &[EdgeLink],
) {
    if let (Some(id), Some(geometry)) = (active_region_id, region.as_ref()) {
        *out_event = Some(PianoViewEvent::RegionUpdate {
            id,
            geometry: geometry.clone(),
            links: region_links.to_vec(),
        });
    }
}

fn track_editable(track: u16, track_visible: &[bool], track_locked: &[bool]) -> bool {
    track_visible.get(track as usize).copied().unwrap_or(false)
        && !track_locked.get(track as usize).copied().unwrap_or(false)
}

fn find_permanent_region(
    model: Option<&YinModel>,
    point: Pt,
    step: f64,
    track_visible: &[bool],
    track_locked: &[bool],
) -> Option<(RegionId, Region, Vec<EdgeLink>)> {
    model?
        .regions
        .values()
        .rev()
        .find(|r| {
            track_editable(r.track, track_visible, track_locked)
                && r.geometry.rough_bounds().is_some_and(|(x0, x1, y0, y1)| {
                    point.0 >= x0 && point.0 <= x1 && point.1 >= y0 && point.1 <= y1
                })
                && r.geometry.contains_point(point, step)
        })
        .map(|r| (r.id, r.geometry.clone(), r.links.clone()))
}

/// 每帧交互：编辑 `region`（None 表示无区域）。
#[allow(clippy::too_many_arguments)]
pub(crate) fn frame(
    ui: &mut egui::Ui,
    content_rect: egui::Rect,
    music_rect: egui::Rect,
    view: &mut PianoRollView,
    region: &mut Option<Region>,
    region_links: &mut Vec<EdgeLink>,
    active_region_id: &mut Option<RegionId>,
    model: Option<&YinModel>,
    track_visible: &[bool],
    track_locked: &[bool],
    write_velocity: u8,
    doc_id: u64,
    quantize: QuantizePreset,
    ppq: u32,
    bar_line_data: Option<(u32, u8, u8, &[TimeSigEvent])>,
    total_ticks: f64,
    write_track: Option<u16>,
    out_event: &mut Option<PianoViewEvent>,
) -> Vec<(u32, u32, u8, u16, u8)> {
    let id = mem_id(ui);
    let mut mem: RegionMemory = ui.data_mut(|d| d.get_persisted(id)).unwrap_or_default();
    if mem.doc_id != doc_id {
        mem = RegionMemory {
            doc_id,
            ..Default::default()
        };
        region_links.clear();
    }
    validate_mem(&mut mem, region);

    if crate::view_interaction::pointer_over_popup(ui.ctx()) {
        return Vec::new();
    }
    let pointer = ui.input(|i| i.pointer.clone());
    let alt = ui.input(|i| i.modifiers.alt);

    if mem.drag.is_some() && !pointer.primary_down() && !pointer.primary_released() {
        mem.drag = None;
    }

    // 未拖动/未绘制时，把永久对象的真相同步到当前激活工作副本。
    if mem.drag.is_none()
        && !mem.drawing
        && let Some(id) = *active_region_id
    {
        match model.and_then(|m| m.region(id)).cloned() {
            Some(pr) => {
                if region.as_ref() != Some(&pr.geometry) {
                    *region = Some(pr.geometry);
                }
                if *region_links != pr.links {
                    *region_links = pr.links;
                }
            }
            None => {
                *active_region_id = None;
                *region = None;
                region_links.clear();
                mem.selected_anchor = None;
                mem.active_edge = None;
            }
        }
        if let Some(pr) = active_region_id.and_then(|id| model.and_then(|m| m.region(id)))
            && !track_editable(pr.track, track_visible, track_locked)
        {
            *active_region_id = None;
            *region = None;
            region_links.clear();
            mem.selected_anchor = None;
            mem.active_edge = None;
            mem.hover = None;
        }
    }
    if region.is_none() {
        region_links.clear();
    }
    validate_mem(&mut mem, region);

    // Enter：结束绘制并闭合轮廓；逐点路径闭合后直接提交为永久区域。
    if ui.input(|i| i.key_pressed(egui::Key::Enter)) && mem.drawing {
        mem.drawing = false;
        if let Some(c) = primary_contour_mut(region)
            && c.anchors.len() >= 2
        {
            c.closed = true;
            mem.active_edge = Some(0);
            mem.selected_anchor = None;
            if active_region_id.is_none() {
                emit_region_create(out_event, write_track, region, region_links);
            }
        }
    }

    // Esc：拖动中恢复拖动前状态；否则丢弃草稿。
    if crate::app::escape::cancel_gesture_if_requested(
        ui.ctx(),
        mem.drawing || mem.drag.is_some() || region.is_some(),
    ) {
        if let Some((origin, links)) = mem.drag.as_ref().and_then(RegionDrag::origin) {
            *region = Some(origin.clone());
            *region_links = links.clone();
            mem.drag = None;
            mem.hover = None;
            ui.data_mut(|d| d.insert_persisted(id, mem.clone()));
        } else {
            mem.drawing = false;
            mem.drag = None;
            mem.selected_anchor = None;
            mem.active_edge = None;
            mem.hover = None;
            region_links.clear();
            *active_region_id = None;
            *region = None;
            ui.data_mut(|d| d.insert_persisted(id, mem));
            return Vec::new();
        }
    }

    // Delete / Backspace：只删除选中的锚点；没有选中时不吞键，避免拦截全局删除。
    let delete_key =
        ui.input(|i| i.key_pressed(egui::Key::Delete) || i.key_pressed(egui::Key::Backspace));
    if delete_key
        && mem.drag.is_none()
        && let Some(index) = mem.selected_anchor
    {
        ui.input_mut(|i| {
            i.consume_key(egui::Modifiers::NONE, egui::Key::Delete);
            i.consume_key(egui::Modifiers::NONE, egui::Key::Backspace);
        });
        let mut deleted = false;
        let mut has_contour = false;
        if let Some(c) = primary_contour_mut(region)
            && index < c.anchors.len()
        {
            c.anchors.remove(index);
            // 结构变化后不再猜测联动对应关系，明确解除。
            region_links.clear();
            mem.selected_anchor = None;
            if c.anchors.len() < 2 {
                mem.active_edge = None;
            }
            clear_if_empty(region);
            has_contour = region.is_some();
            deleted = true;
            if region.is_none() {
                mem.drawing = false;
                mem.active_edge = None;
            }
        }
        if deleted && let Some(rid) = *active_region_id {
            if has_contour {
                emit_region_update(out_event, Some(rid), region, region_links);
            } else {
                *out_event = Some(PianoViewEvent::RegionDelete { id: rid });
                *active_region_id = None;
            }
        }
    }

    // 双击轮廓：De Casteljau 插点保持曲线；联动边同步分割。
    if pointer.button_double_clicked(egui::PointerButton::Primary)
        && let Some(pos) = pointer.hover_pos()
        && music_rect.contains(pos)
    {
        let local = local_of(content_rect, pos);
        let hit = primary_contour(region).and_then(|c| hit_test(view, c, &mem, local));
        if let Some(RegionHit::Segment(seg, t)) = hit {
            mem.drag = None;
            let new_idx = if let Some(c) = primary_contour_mut(region) {
                let mut links = std::mem::take(region_links);
                let idx = insert_anchor_linked(c, &mut links, seg, t);
                *region_links = links;
                idx
            } else {
                None
            };
            if let Some(idx) = new_idx {
                mem.selected_anchor = Some(idx);
                mem.active_edge = Some(seg);
                emit_region_update(out_event, *active_region_id, region, region_links);
            }
            ui.data_mut(|d| d.insert_persisted(id, mem.clone()));
            return preview_ghosts(
                region,
                region_links,
                *active_region_id,
                model,
                write_track,
                write_velocity,
                ppq,
                mem.drawing,
            );
        }
    }

    let gate = quick_gate_ticks(quantize, ppq);
    let step = region_step(ppq);

    if pointer.primary_pressed()
        && let Some(pos) = pointer.hover_pos()
        && music_rect.contains(pos)
    {
        let local = local_of(content_rect, pos);
        // 绘制中点击首锚点附近 → 闭合轮廓。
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
            mem.active_edge = Some(0);
            mem.selected_anchor = None;
            if active_region_id.is_none() {
                emit_region_create(out_event, write_track, region, region_links);
            } else {
                emit_region_update(out_event, *active_region_id, region, region_links);
            }
        } else {
            let hit = primary_contour(region).and_then(|c| hit_test(view, c, &mem, local));
            let press_free = free_point(view, content_rect, pos);
            match hit {
                Some(RegionHit::Anchor(index)) => {
                    if alt {
                        if let Some(c) = primary_contour_mut(region) {
                            convert_anchor(&mut c.anchors, index, c.closed);
                            reconcile_anchor_edit(c, region_links, index);
                        }
                        mem.selected_anchor = Some(index);
                        mem.active_edge = primary_contour(region)
                            .and_then(|c| c.edge_anchors(index).map(|(s, _)| s));
                        emit_region_update(out_event, *active_region_id, region, region_links);
                    } else if let Some(origin) = region.clone() {
                        mem.selected_anchor = Some(index);
                        mem.drag = Some(RegionDrag::Anchor {
                            index,
                            start_mouse: (pos.x, pos.y),
                            origin,
                            links: region_links.clone(),
                        });
                    }
                }
                Some(RegionHit::Handle(index, side)) => {
                    if let Some(origin) = region.clone() {
                        mem.selected_anchor = Some(index);
                        mem.drag = Some(RegionDrag::Handle {
                            index,
                            side,
                            start_mouse: (pos.x, pos.y),
                            press_free,
                            origin,
                            links: region_links.clone(),
                        });
                    }
                }
                Some(RegionHit::Segment(seg, t)) => {
                    if alt {
                        if let Some(c) = primary_contour_mut(region) {
                            c.clear_segment_handles(seg);
                            reconcile_segment_edit(c, region_links, seg);
                        }
                        mem.active_edge = Some(seg);
                        mem.selected_anchor = None;
                        emit_region_update(out_event, *active_region_id, region, region_links);
                    } else if let Some(origin) = region.clone() {
                        mem.active_edge = Some(seg);
                        mem.selected_anchor = None;
                        mem.drag = Some(RegionDrag::Segment {
                            seg,
                            t,
                            start_mouse: (pos.x, pos.y),
                            press_free,
                            origin,
                            links: region_links.clone(),
                        });
                    }
                }
                None => {
                    if mem.drawing {
                        let p =
                            snapped_point(view, content_rect, quantize, ppq, bar_line_data, pos);
                        let c = region
                            .get_or_insert_with(Region::default)
                            .ensure_primary_contour_mut();
                        c.anchors.push(Anchor::new(p.0, p.1));
                        let index = c.anchors.len() - 1;
                        mem.selected_anchor = Some(index);
                        mem.drag = Some(RegionDrag::NewAnchor {
                            index,
                            start_mouse: (pos.x, pos.y),
                            press_free,
                        });
                    } else if let Some(r) = region.as_ref() {
                        if r.contains_point(press_free, step) {
                            // 点区域内部：整体移动，绝不覆盖草稿。
                            mem.selected_anchor = None;
                            mem.hover = Some(HoverKind::Interior);
                            mem.drag = Some(RegionDrag::MoveRegion {
                                start_mouse: (pos.x, pos.y),
                                press_free,
                                origin: r.clone(),
                                links: region_links.clone(),
                            });
                        } else if active_region_id.is_some() {
                            if let Some((rid, geometry, links)) = find_permanent_region(
                                model,
                                press_free,
                                step,
                                track_visible,
                                track_locked,
                            ) {
                                *active_region_id = Some(rid);
                                *region = Some(geometry);
                                *region_links = links;
                                mem.active_edge = Some(0);
                                mem.selected_anchor = None;
                                mem.drawing = false;
                            } else {
                                // 连续绘制：在空白处开始下一条，旧区域保留在工程里。
                                *active_region_id = None;
                                *region = None;
                                region_links.clear();
                                mem.active_edge = None;
                                mem.selected_anchor = None;
                                mem.drawing = false;
                                let p = snapped_point(
                                    view,
                                    content_rect,
                                    quantize,
                                    ppq,
                                    bar_line_data,
                                    pos,
                                );
                                mem.drag = Some(RegionDrag::Quick {
                                    start: p,
                                    start_mouse: (pos.x, pos.y),
                                    active: false,
                                });
                            }
                        } else {
                            // 未提交草稿受保护：空白点击不新建也不覆盖。
                            mem.selected_anchor = None;
                        }
                    } else if let Some((rid, geometry, links)) =
                        find_permanent_region(model, press_free, step, track_visible, track_locked)
                    {
                        *active_region_id = Some(rid);
                        *region = Some(geometry);
                        *region_links = links;
                        mem.active_edge = Some(0);
                        mem.selected_anchor = None;
                        mem.drawing = false;
                    } else {
                        let p =
                            snapped_point(view, content_rect, quantize, ppq, bar_line_data, pos);
                        mem.drag = Some(RegionDrag::Quick {
                            start: p,
                            start_mouse: (pos.x, pos.y),
                            active: false,
                        });
                    }
                }
            }
        }
        ui.data_mut(|d| d.insert_persisted(id, mem.clone()));
    }

    // 拖动更新（按下移动帧与松手帧都根据最终指针位置重新计算）。
    if let Some(kind) = mem.drag.clone() {
        let release = pointer.primary_released();
        let dragging = pointer.primary_down() && !pointer.primary_pressed();
        if (dragging || release)
            && let Some(pos) = pointer.hover_pos()
        {
            if dragging {
                drag::drag_scroll_and_clamp(ui, view, content_rect, music_rect, total_ticks, pos);
            }
            let clamped = pos.clamp(music_rect.min, music_rect.max);
            update_drag(
                &kind,
                clamped,
                &mut mem,
                region,
                region_links,
                view,
                content_rect,
                quantize,
                ppq,
                bar_line_data,
                gate,
                alt,
            );
        }
        if release {
            finalize_release(
                &kind,
                pointer.hover_pos(),
                &mut mem,
                region,
                region_links,
                *active_region_id,
                write_track,
                out_event,
            );
            mem.drag = None;
        }
    }

    // 更新悬停目标与光标。
    if let Some(pos) = pointer.hover_pos()
        && music_rect.contains(pos)
        && popup_not_over(ui)
    {
        let local = local_of(content_rect, pos);
        let contour = primary_contour(region);
        let mut hover = HoverKind::Blank;
        if let Some(c) = contour {
            if let Some(hit) = hit_test(view, c, &mem, local) {
                hover = match hit {
                    RegionHit::Anchor(i) => HoverKind::Anchor(i),
                    RegionHit::Handle(i, s) => HoverKind::Handle(i, s),
                    RegionHit::Segment(seg, _) => HoverKind::Edge(seg),
                };
            } else if !mem.drawing
                && region
                    .as_ref()
                    .is_some_and(|r| r.contains_point(free_point(view, content_rect, pos), step))
            {
                hover = HoverKind::Interior;
            }
        }
        if mem.drag.is_some() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        } else {
            let icon = match hover {
                HoverKind::Anchor(_) | HoverKind::Handle(_, _) | HoverKind::Edge(_) => {
                    egui::CursorIcon::Grab
                }
                HoverKind::Interior => egui::CursorIcon::Move,
                HoverKind::Blank => {
                    if region.is_some() && active_region_id.is_none() && !mem.drawing {
                        egui::CursorIcon::Default
                    } else {
                        egui::CursorIcon::Crosshair
                    }
                }
            };
            ui.ctx().set_cursor_icon(icon);
        }
        mem.hover = Some(hover);
    } else {
        mem.hover = None;
    }

    ui.data_mut(|d| d.insert_persisted(id, mem.clone()));
    preview_ghosts(
        region,
        region_links,
        *active_region_id,
        model,
        write_track,
        write_velocity,
        ppq,
        mem.drawing,
    )
}

fn popup_not_over(ui: &egui::Ui) -> bool {
    !crate::view_interaction::pointer_over_popup(ui.ctx())
}

#[allow(clippy::too_many_arguments)]
fn update_drag(
    kind: &RegionDrag,
    pos: egui::Pos2,
    mem: &mut RegionMemory,
    region: &mut Option<Region>,
    region_links: &mut Vec<EdgeLink>,
    view: &PianoRollView,
    content_rect: egui::Rect,
    quantize: QuantizePreset,
    ppq: u32,
    bar_line_data: Option<(u32, u8, u8, &[TimeSigEvent])>,
    gate: f64,
    alt: bool,
) {
    match kind {
        RegionDrag::Anchor {
            index,
            start_mouse,
            origin,
            links,
            ..
        } => {
            if !moved_enough(*start_mouse, pos) {
                return;
            }
            let target = snapped_point(view, content_rect, quantize, ppq, bar_line_data, pos);
            let mut next = origin.clone();
            let Some(c) = next.primary_contour_mut() else {
                return;
            };
            let Some(anchor) = c.anchors.get_mut(*index) else {
                return;
            };
            let old = anchor.pos();
            anchor.tick = target.0;
            anchor.key = target.1;
            let mut next_links = links.clone();
            if (target.0 - old.0).abs() > 1e-9 || (target.1 - old.1).abs() > 1e-9 {
                reconcile_anchor_edit(c, &mut next_links, *index);
            }
            *region = Some(next);
            *region_links = next_links;
        }
        RegionDrag::Handle {
            index,
            side,
            start_mouse,
            press_free,
            origin,
            links,
        } => {
            if !moved_enough(*start_mouse, pos) {
                return;
            }
            let Some(origin_c) = origin.primary_contour() else {
                return;
            };
            let Some(origin_anchor) = origin_c.anchors.get(*index) else {
                return;
            };
            let old_off = match side {
                HandleSide::Out => origin_anchor.out_handle,
                HandleSide::In => origin_anchor.in_handle,
            };
            let Some(old_off) = old_off else {
                return;
            };
            let cur = free_point(view, content_rect, pos);
            let delta = (cur.0 - press_free.0, cur.1 - press_free.1);
            let world = (
                origin_anchor.tick + old_off.0 + delta.0,
                origin_anchor.key + old_off.1 + delta.1,
            );
            let mut next = origin.clone();
            let Some(c) = next.primary_contour_mut() else {
                return;
            };
            let Some(a) = c.anchors.get_mut(*index) else {
                return;
            };
            let off = (world.0 - a.tick, world.1 - a.key);
            let mut mirrored = false;
            let other_present = match side {
                HandleSide::Out => a.in_handle.is_some(),
                HandleSide::In => a.out_handle.is_some(),
            };
            match side {
                HandleSide::Out => {
                    a.out_handle = Some(off);
                    if !alt && other_present {
                        a.in_handle = Some((-off.0, -off.1));
                        mirrored = true;
                    }
                }
                HandleSide::In => {
                    a.in_handle = Some(off);
                    if !alt && other_present {
                        a.out_handle = Some((-off.0, -off.1));
                        mirrored = true;
                    }
                }
            }
            let mut next_links = links.clone();
            reconcile_handle_edit(c, &mut next_links, *index, *side, mirrored);
            *region = Some(next);
            *region_links = next_links;
        }
        RegionDrag::NewAnchor {
            index,
            start_mouse,
            press_free,
        } => {
            if !moved_enough(*start_mouse, pos) {
                return;
            }
            let cur = free_point(view, content_rect, pos);
            let off = (cur.0 - press_free.0, cur.1 - press_free.1);
            if let Some(a) = primary_contour_mut(region).and_then(|c| c.anchors.get_mut(*index)) {
                a.out_handle = Some(off);
                a.in_handle = Some((-off.0, -off.1));
            }
            mem.selected_anchor = Some(*index);
        }
        RegionDrag::Segment {
            seg,
            t,
            start_mouse,
            press_free,
            origin,
            links,
        } => {
            if !moved_enough(*start_mouse, pos) {
                return;
            }
            let cur = free_point(view, content_rect, pos);
            let delta = (cur.0 - press_free.0, cur.1 - press_free.1);
            if delta.0.abs() < 1e-9 && delta.1.abs() < 1e-9 {
                return;
            }
            let mut next = origin.clone();
            let Some(c) = next.primary_contour_mut() else {
                return;
            };
            if !c.pinch_segment(*seg, *t, delta) {
                return;
            }
            let mut next_links = links.clone();
            reconcile_segment_edit(c, &mut next_links, *seg);
            *region = Some(next);
            *region_links = next_links;
        }
        RegionDrag::MoveRegion {
            start_mouse,
            press_free,
            origin,
            links,
        } => {
            if !moved_enough(*start_mouse, pos) {
                return;
            }
            let cur = free_point(view, content_rect, pos);
            let delta = (cur.0 - press_free.0, cur.1 - press_free.1);
            let mut next = origin.clone();
            next.translate(delta.0, delta.1);
            *region = Some(next);
            *region_links = links.clone();
        }
        RegionDrag::Quick {
            start,
            start_mouse,
            active,
        } => {
            let moved = *active || moved_enough(*start_mouse, pos);
            if moved {
                let cur = snapped_point(view, content_rect, quantize, ppq, bar_line_data, pos);
                let r = Region::swept_line(*start, cur, gate);
                *region_links = r
                    .primary_contour()
                    .and_then(quick_link)
                    .into_iter()
                    .collect();
                mem.active_edge = Some(0);
                mem.selected_anchor = None;
                mem.drawing = false;
                *region = Some(r);
                if let Some(RegionDrag::Quick { active, .. }) = mem.drag.as_mut() {
                    *active = true;
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn finalize_release(
    kind: &RegionDrag,
    hover: Option<egui::Pos2>,
    mem: &mut RegionMemory,
    region: &mut Option<Region>,
    region_links: &mut Vec<EdgeLink>,
    active_region_id: Option<RegionId>,
    write_track: Option<u16>,
    out_event: &mut Option<PianoViewEvent>,
) {
    match kind {
        RegionDrag::Anchor {
            index, start_mouse, ..
        }
        | RegionDrag::Handle {
            index, start_mouse, ..
        } => {
            mem.selected_anchor = Some(*index);
            if hover.is_some_and(|p| moved_enough(*start_mouse, p)) {
                emit_region_update(out_event, active_region_id, region, region_links);
            }
        }
        RegionDrag::Segment {
            seg, start_mouse, ..
        } => {
            mem.active_edge = Some(*seg);
            mem.selected_anchor = None;
            if hover.is_some_and(|p| moved_enough(*start_mouse, p)) {
                emit_region_update(out_event, active_region_id, region, region_links);
            }
        }
        RegionDrag::MoveRegion { start_mouse, .. } => {
            if hover.is_some_and(|p| moved_enough(*start_mouse, p)) {
                emit_region_update(out_event, active_region_id, region, region_links);
            }
        }
        RegionDrag::NewAnchor {
            index, start_mouse, ..
        } => {
            let moved = hover.is_some_and(|p| moved_enough(*start_mouse, p));
            if !moved {
                // 单击绝不留下手柄（包括拒绝无位移的 Some((0,0))）。
                if let Some(a) = primary_contour_mut(region).and_then(|c| c.anchors.get_mut(*index))
                {
                    a.in_handle = None;
                    a.out_handle = None;
                }
            }
            mem.selected_anchor = Some(*index);
        }
        RegionDrag::Quick {
            start,
            start_mouse,
            active,
        } => {
            let moved = *active
                || hover.is_some_and(|p| {
                    // 与按下时相同位置：单击新建轮廓；明确拖动才生成区域。
                    moved_enough(*start_mouse, p)
                });
            if !moved {
                *region = Some(Region {
                    contours: vec![Contour {
                        anchors: vec![Anchor::new(start.0, start.1)],
                        closed: false,
                    }],
                });
                region_links.clear();
                mem.active_edge = None;
                mem.selected_anchor = Some(0);
                mem.drawing = true;
            } else {
                mem.drawing = false;
                emit_region_create(out_event, write_track, region, region_links);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn preview_ghosts(
    region: &Option<Region>,
    region_links: &[EdgeLink],
    active_region_id: Option<RegionId>,
    model: Option<&YinModel>,
    write_track: Option<u16>,
    write_velocity: u8,
    ppq: u32,
    drawing: bool,
) -> Vec<(u32, u32, u8, u16, u8)> {
    let Some(geometry) = region.as_ref() else {
        return Vec::new();
    };
    let committed = active_region_id.and_then(|id| model.and_then(|m| m.region(id)));
    let (track, velocity) = match committed {
        Some(pr) => (pr.track, pr.velocity),
        None => {
            let Some(track) = write_track else {
                return Vec::new();
            };
            (track, write_velocity)
        }
    };
    let needs_preview = drawing
        || active_region_id.is_none()
        || committed.is_none()
        || committed
            .is_some_and(|pr| pr.geometry != *geometry || pr.links.as_slice() != region_links);
    if !needs_preview {
        return Vec::new();
    }
    geometry
        .note_slots(ppq)
        .into_iter()
        .map(|(key, start, end)| (start, end, key, track, velocity))
        .collect()
}

/// 绘制区域轮廓、锚点、手柄与橡皮筋（预览音符走 ghost，由 GPU 层渲染）。
pub(crate) fn paint(
    ui: &egui::Ui,
    painter: &egui::Painter,
    content_rect: egui::Rect,
    view: &PianoRollView,
    region: &Region,
    drawing: bool,
    mouse_pos: Option<egui::Pos2>,
) {
    let color = crate::theme::accent();
    let s = |p: Pt| screen(content_rect, point_px(view, p.0, p.1));
    let mem = load_mem(ui);

    for (ci, contour) in region.contours.iter().enumerate() {
        let edges = edge_count(contour, drawing);
        for seg in 0..edges {
            let active = ci == 0 && mem.active_edge == Some(seg);
            let hovered = ci == 0 && mem.hover == Some(HoverKind::Edge(seg));
            let show_all = drawing || (ci == 0 && mem.active_edge.is_none());
            if !(show_all || active || hovered || ci > 0) {
                continue;
            }
            let Some((p0, c0, c1, p1)) = seg_controls(contour, seg) else {
                continue;
            };
            let stroke = if hovered {
                egui::Stroke::new(2.5, color)
            } else if active || show_all {
                egui::Stroke::new(1.6, color.gamma_multiply(0.9))
            } else {
                egui::Stroke::new(1.0, color.gamma_multiply(0.25))
            };
            painter.add(egui::epaint::CubicBezierShape::from_points_stroke(
                [s(p0), s(c0), s(c1), s(p1)],
                false,
                egui::Color32::TRANSPARENT,
                stroke,
            ));
        }

        // 锚点：正常只显示当前激活边/选中锚点；绘制中显示全部。
        let visible_anchors = if ci == 0 {
            visible_anchor_indices(&mem, contour)
        } else {
            Vec::new()
        };
        let selected = if ci == 0 { mem.selected_anchor } else { None };
        // 只有选中的锚点显示方向手柄。
        if let Some(si) = selected
            && let Some(a) = contour.anchors.get(si)
        {
            let ap = s(a.pos());
            for (side, h) in [
                (HandleSide::In, a.in_handle),
                (HandleSide::Out, a.out_handle),
            ] {
                if let Some(h) = h {
                    let hp = s((a.tick + h.0, a.key + h.1));
                    let hovered = ci == 0 && mem.hover == Some(HoverKind::Handle(si, side));
                    let hc = if hovered {
                        color
                    } else {
                        color.gamma_multiply(0.65)
                    };
                    painter.line_segment([ap, hp], egui::Stroke::new(1.0, hc));
                    painter.circle_filled(hp, if hovered { 4.5 } else { 3.2 }, hc);
                }
            }
        }
        for i in visible_anchors {
            let Some(a) = contour.anchors.get(i) else {
                continue;
            };
            let p = s(a.pos());
            let hovered = ci == 0 && mem.hover == Some(HoverKind::Anchor(i));
            let col = if hovered || Some(i) == selected {
                color
            } else {
                color.gamma_multiply(0.85)
            };
            let radius = if Some(i) == selected || hovered {
                4.8
            } else {
                3.6
            };
            if a.is_smooth() {
                painter.circle_filled(p, radius, col);
            } else {
                painter.rect_filled(
                    egui::Rect::from_center_size(p, egui::vec2(radius * 1.7, radius * 1.7)),
                    0.0,
                    col,
                );
            }
            if Some(i) == selected {
                painter.circle_stroke(p, radius + 2.5, egui::Stroke::new(1.0, color));
            }
        }

        // 绘制中高亮首锚点，提示可点击闭合。
        if drawing
            && ci == 0
            && let Some(first) = contour.anchors.first()
        {
            let p = s(first.pos());
            painter.circle_stroke(p, 8.0, egui::Stroke::new(1.5, color));
        }
    }

    // 橡皮筋：绘制中从末锚点到鼠标。
    if drawing
        && let Some(mouse) = mouse_pos
        && let Some(last) = region.primary_contour().and_then(|c| c.anchors.last())
    {
        let a = s(last.pos());
        let f = free_point(view, content_rect, mouse);
        let b = s((f.0, f.1));
        painter.line_segment([a, b], egui::Stroke::new(1.0, color.gamma_multiply(0.5)));
    }
}
