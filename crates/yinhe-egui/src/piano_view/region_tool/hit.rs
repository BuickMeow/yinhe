//! MIRINAE 区域锚点/手柄/线段命中与锚点类型转换。

use eframe::egui;
use yinhe_types::PianoRollView;
use yinhe_types::region::{Anchor, Contour, Pt};

use super::HIT_PX;
use super::geometry::{closest_on_segment, edge_count, point_px, seg_controls};
use super::state::{HandleSide, RegionHit, RegionMemory};

pub(super) fn visible_anchor_indices(mem: &RegionMemory, contour: &Contour) -> Vec<usize> {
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
pub(super) fn hit_test(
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

pub(super) fn convert_anchor(anchors: &mut [Anchor], i: usize, closed: bool) {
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
