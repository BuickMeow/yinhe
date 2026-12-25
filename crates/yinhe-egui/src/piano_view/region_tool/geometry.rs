//! MIRINAE 区域工具坐标、吸附与曲线几何辅助。

use eframe::egui;
use yinhe_editor_core::quantize::QuantizePreset;
use yinhe_types::region::{Contour, Pt};
use yinhe_types::{PianoRollView, TimeSigEvent};

use super::CLICK_PX;
use crate::piano_view::drag;

// ── 坐标转换（content-local） ──

pub(super) fn row_center_px(view: &PianoRollView, key: u8) -> f32 {
    view.key_to_cross_px(key) + view.key_height * 0.5
}

pub(super) fn key_px(view: &PianoRollView, key: f64) -> f32 {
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

pub(super) fn screen(content_rect: egui::Rect, p: egui::Pos2) -> egui::Pos2 {
    egui::pos2(content_rect.min.x + p.x, content_rect.min.y + p.y)
}

pub(super) fn local_of(content_rect: egui::Rect, pos: egui::Pos2) -> egui::Pos2 {
    egui::pos2(pos.x - content_rect.min.x, pos.y - content_rect.min.y)
}

pub(super) fn key_at_px(view: &PianoRollView, cross_px: f32) -> f64 {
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

pub(super) fn snapped_point(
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

pub(super) fn free_point(view: &PianoRollView, content_rect: egui::Rect, pos: egui::Pos2) -> Pt {
    let local = local_of(content_rect, pos);
    let (main_px, cross_px) = drag::main_cross_x_y(view, (local.x, local.y));
    let tick = drag::main_px_to_tick_dir(view, main_px).max(0.0);
    (tick, key_at_px(view, cross_px))
}

pub(super) fn sample_cubic(p0: Pt, c0: Pt, c1: Pt, p1: Pt, t: f64) -> Pt {
    let u = 1.0 - t;
    let (uu, tt) = (u * u, t * t);
    (
        uu * u * p0.0 + 3.0 * uu * t * c0.0 + 3.0 * u * tt * c1.0 + tt * t * p1.0,
        uu * u * p0.1 + 3.0 * uu * t * c0.1 + 3.0 * u * tt * c1.1 + tt * t * p1.1,
    )
}

pub(super) fn edge_count(contour: &Contour, drawing: bool) -> usize {
    let n = contour.anchors.len();
    if n < 2 {
        0
    } else if drawing && !contour.closed {
        n - 1
    } else {
        n
    }
}

pub(super) fn seg_controls(contour: &Contour, seg: usize) -> Option<(Pt, Pt, Pt, Pt)> {
    contour.closed_segment(seg)
}

/// 最近曲线点：返回 `(像素距离, 参数 t, 逻辑点)`。
pub(super) fn closest_on_segment(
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

pub(super) fn moved_enough(start_mouse: (f32, f32), pos: egui::Pos2) -> bool {
    ((pos.x - start_mouse.0).powi(2) + (pos.y - start_mouse.1).powi(2)).sqrt() > CLICK_PX
}
