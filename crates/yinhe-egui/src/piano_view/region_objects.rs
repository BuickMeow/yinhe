//! PR 中的永久 MIRINAE 区域对象：命中检测与轮廓高亮。
//!
//! 选择身份始终是显式 RegionId；框选/单击起点按主轮廓首锚点判定，
//! 单击区域派生音符则通过几何生成槽位反查所属区域，不靠普通音符 id 推断。

use std::collections::HashSet;

use eframe::egui;
use yinhe_core::{TrackKind, YinModel};
use yinhe_types::region::Region;
use yinhe_types::{MirinaeRegion, PianoRollView, RegionId};

use super::region_tool::geometry::{free_point, point_px};

/// 区域起点/选中外环命中半径（px）。
pub(crate) const REGION_START_HIT_PX: f32 = 8.0;

pub(crate) fn region_in_scope(
    model: &YinModel,
    region: &MirinaeRegion,
    track_visible: &[bool],
    track_locked: &[bool],
    track_selected: &HashSet<u16>,
) -> bool {
    let track = region.track as usize;
    model
        .tracks
        .get(track)
        .is_some_and(|t| t.kind == TrackKind::Midi)
        && track_visible.get(track).copied().unwrap_or(true)
        && !track_locked.get(track).copied().unwrap_or(false)
        && (track_selected.is_empty() || track_selected.contains(&region.track))
}

/// 与 PR 音符选择一致的轨道可见掩码：可见且（无轨道限制或属于选中轨）。
pub(crate) fn pr_region_visible_mask(
    model: &YinModel,
    track_visible: &[bool],
    track_selected: &HashSet<u16>,
) -> Vec<bool> {
    (0..model.tracks.len())
        .map(|i| {
            track_visible.get(i).copied().unwrap_or(true)
                && (track_selected.is_empty() || track_selected.contains(&(i as u16)))
        })
        .collect()
}

/// 框选：返回起点落在矩形内的可见未锁定区域。
#[allow(clippy::too_many_arguments)]
pub(crate) fn regions_in_rect(
    model: &YinModel,
    tick_start: f64,
    tick_end: f64,
    key_lo: u8,
    key_hi: u8,
    track_visible: &[bool],
    track_locked: &[bool],
    track_selected: &HashSet<u16>,
) -> Vec<RegionId> {
    let visible_mask = pr_region_visible_mask(model, track_visible, track_selected);
    yinhe_editor_core::document::region_objects::regions_in_start_rect(
        model,
        tick_start,
        tick_end,
        key_lo,
        key_hi,
        0,
        u16::MAX,
        &visible_mask,
        track_locked,
    )
}

/// 当前范围是否存在可选/可编辑的永久区域（无写入目标时仍允许区域框选）。
pub(crate) fn has_selectable_region(
    model: &YinModel,
    track_visible: &[bool],
    track_locked: &[bool],
    track_selected: &HashSet<u16>,
) -> bool {
    model
        .regions
        .values()
        .any(|r| region_in_scope(model, r, track_visible, track_locked, track_selected))
}

/// 命中区域首锚点（像素半径内最近者）。
pub(crate) fn hit_region_start(
    model: &YinModel,
    view: &PianoRollView,
    content_rect: egui::Rect,
    local: egui::Pos2,
    track_visible: &[bool],
    track_locked: &[bool],
    track_selected: &HashSet<u16>,
) -> Option<RegionId> {
    let mut best: Option<(RegionId, f32)> = None;
    for region in model.regions.values() {
        if !region_in_scope(model, region, track_visible, track_locked, track_selected) {
            continue;
        }
        let Some((tick, key)) = region.geometry.start_point() else {
            continue;
        };
        let p = point_px(view, tick, key) + content_rect.min.to_vec2();
        let d = local.distance(p);
        if d <= REGION_START_HIT_PX && best.is_none_or(|(_, bd)| d < bd) {
            best = Some((region.id, d));
        }
    }
    best.map(|(id, _)| id)
}

/// 命中区域派生音符：点击某音高行的实际生成区间即选中整个区域。
#[allow(clippy::too_many_arguments)]
pub(crate) fn hit_region_generated_note(
    model: &YinModel,
    view: &PianoRollView,
    content_rect: egui::Rect,
    local: egui::Pos2,
    ppq: u32,
    track_visible: &[bool],
    track_locked: &[bool],
    track_selected: &HashSet<u16>,
) -> Option<RegionId> {
    let (main_px, cross_px) = super::drag::main_cross_x_y(view, (local.x, local.y));
    let raw_tick = super::drag::main_px_to_tick_dir(view, main_px).max(0.0);
    let key = view.cross_px_to_key(cross_px);
    let _ = content_rect;
    for region in model.regions.values() {
        if !region_in_scope(model, region, track_visible, track_locked, track_selected) {
            continue;
        }
        let Some((min_t, max_t, min_k, max_k)) = region.geometry.rough_bounds() else {
            continue;
        };
        if raw_tick < min_t || raw_tick > max_t || f64::from(key) < min_k || f64::from(key) > max_k
        {
            continue;
        }
        if region
            .note_slots_in_key_range(ppq, key, key)
            .iter()
            .any(|&(_, start, end)| raw_tick >= f64::from(start) && raw_tick < f64::from(end))
        {
            return Some(region.id);
        }
    }
    None
}

/// 区域对象命中：先首锚点，再实际生成音符。
#[allow(clippy::too_many_arguments)]
pub(crate) fn hit_region(
    model: &YinModel,
    view: &PianoRollView,
    content_rect: egui::Rect,
    local: egui::Pos2,
    ppq: u32,
    track_visible: &[bool],
    track_locked: &[bool],
    track_selected: &HashSet<u16>,
) -> Option<RegionId> {
    hit_region_start(
        model,
        view,
        content_rect,
        local,
        track_visible,
        track_locked,
        track_selected,
    )
    .or_else(|| {
        hit_region_generated_note(
            model,
            view,
            content_rect,
            local,
            ppq,
            track_visible,
            track_locked,
            track_selected,
        )
    })
}

/// 指针是否落在某个已选区域内部（用于选中后整体拖动，不依赖派生音符）。
#[allow(clippy::too_many_arguments)]
pub(crate) fn selected_region_at_point(
    model: &YinModel,
    region_ids: &std::collections::BTreeSet<RegionId>,
    view: &PianoRollView,
    content_rect: egui::Rect,
    local: egui::Pos2,
    ppq: u32,
    track_visible: &[bool],
    track_locked: &[bool],
    track_selected: &HashSet<u16>,
) -> Option<RegionId> {
    if region_ids.is_empty() {
        return None;
    }
    let pos = local + content_rect.min.to_vec2();
    let step = (f64::from(ppq.max(1)) / 16.0).max(0.5);
    let point = free_point(view, content_rect, pos);
    for id in region_ids {
        let Some(region) = model.region(*id) else {
            continue;
        };
        if !region_in_scope(model, region, track_visible, track_locked, track_selected) {
            continue;
        }
        if let Some((tick, key)) = region.geometry.start_point() {
            let p = point_px(view, tick, key) + content_rect.min.to_vec2();
            if local.distance(p) <= REGION_START_HIT_PX {
                return Some(*id);
            }
        }
        if region.geometry.contains_point(point, step) {
            return Some(*id);
        }
    }
    None
}

fn paint_region_contours(
    painter: &egui::Painter,
    content_rect: egui::Rect,
    view: &PianoRollView,
    geometry: &Region,
    color: egui::Color32,
    stroke_width: f32,
    offset: (f64, f64),
) {
    let s =
        |p: (f64, f64)| point_px(view, p.0 + offset.0, p.1 + offset.1) + content_rect.min.to_vec2();
    for contour in &geometry.contours {
        let n = contour.anchors.len();
        if n < 2 {
            continue;
        }
        for seg in 0..n {
            let Some((p0, c0, c1, p1)) = contour.closed_segment(seg) else {
                continue;
            };
            painter.add(egui::epaint::CubicBezierShape::from_points_stroke(
                [s(p0), s(c0), s(c1), s(p1)],
                false,
                egui::Color32::TRANSPARENT,
                egui::Stroke::new(stroke_width, color),
            ));
        }
    }
}

/// 绘制可见区域轮廓：选中区域高亮整圈，未选中区域淡显；所有非激活区域
/// 只画轮廓与首锚点外环，不展示内部全部锚点。
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_regions(
    painter: &egui::Painter,
    content_rect: egui::Rect,
    view: &PianoRollView,
    model: &YinModel,
    selected: &yinhe_core::Selection,
    track_visible: &[bool],
    active_skip: Option<RegionId>,
    preview: Option<(f64, f64)>,
    hovered: Option<RegionId>,
) {
    let accent = crate::theme::accent();
    for region in model.regions.values() {
        if active_skip == Some(region.id) {
            continue;
        }
        let track = region.track as usize;
        if model
            .tracks
            .get(track)
            .is_none_or(|t| t.kind != TrackKind::Midi)
            || !track_visible.get(track).copied().unwrap_or(true)
        {
            continue;
        }
        let is_selected = selected.region_members_contains(region.id);
        let offset = if is_selected {
            preview.unwrap_or((0.0, 0.0))
        } else {
            (0.0, 0.0)
        };
        let color = if is_selected {
            accent
        } else if hovered == Some(region.id) {
            accent.gamma_multiply(0.75)
        } else {
            accent.gamma_multiply(0.35)
        };
        paint_region_contours(
            painter,
            content_rect,
            view,
            &region.geometry,
            color,
            if is_selected { 2.2 } else { 1.2 },
            offset,
        );
        if (is_selected || hovered == Some(region.id))
            && let Some((tick, key)) = region.geometry.start_point()
        {
            let p = point_px(view, tick + offset.0, key + offset.1) + content_rect.min.to_vec2();
            let radius = if is_selected { 6.5 } else { 5.5 };
            painter.circle_stroke(
                p,
                radius,
                egui::Stroke::new(
                    if is_selected { 1.4 } else { 1.0 },
                    color.gamma_multiply(if is_selected { 0.9 } else { 0.7 }),
                ),
            );
        }
    }
}
