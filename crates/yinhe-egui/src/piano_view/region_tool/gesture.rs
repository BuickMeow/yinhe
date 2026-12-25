//! MIRINAE 区域拖动手势更新与松手提交。

use eframe::egui;
use yinhe_core::YinModel;
use yinhe_editor_core::quantize::QuantizePreset;
use yinhe_editor_core::region::{Anchor, Contour, Region};
use yinhe_editor_core::region_draft::{RegionDraft, RegionDraftSnapshot};
use yinhe_editor_core::region_edit::{EdgeLink, quick_link};
use yinhe_types::{PianoRollView, RegionId, TimeSigEvent};

use crate::piano_view::types::PianoViewEvent;

use super::geometry::{free_point, moved_enough, snapped_point};
use super::link::{
    emit_region_create, emit_region_update, fixed_target_valid, reconcile_anchor_edit,
    reconcile_handle_edit, reconcile_segment_edit,
};
use super::state::{ActiveDrag, HandleSide, RegionDrag, RegionMemory};

#[allow(clippy::too_many_arguments)]
pub(super) fn update_drag(
    active: &mut ActiveDrag,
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
    match &mut active.kind {
        RegionDrag::Anchor {
            index,
            start_mouse,
            origin,
            links,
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
            ..
        } => {
            if !moved_enough(*start_mouse, pos) {
                return;
            }
            let cur = free_point(view, content_rect, pos);
            let off = (cur.0 - press_free.0, cur.1 - press_free.1);
            if let Some(a) = region
                .as_mut()
                .and_then(Region::primary_contour_mut)
                .and_then(|c| c.anchors.get_mut(*index))
            {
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
            active: moved_active,
        } => {
            let moved = *moved_active || moved_enough(*start_mouse, pos);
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
                *moved_active = true;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn finalize_release(
    active: &ActiveDrag,
    hover: Option<egui::Pos2>,
    mem: &mut RegionMemory,
    region: &mut Option<Region>,
    region_links: &mut Vec<EdgeLink>,
    draft: &mut Option<RegionDraft>,
    active_region_id: Option<RegionId>,
    doc_id: u64,
    current_ppq: u32,
    model: Option<&YinModel>,
    track_visible: &[bool],
    track_locked: &[bool],
    out_event: &mut Option<PianoViewEvent>,
) {
    let is_draft = draft.is_some();
    if is_draft {
        let Some(d) = draft.as_ref() else { return };
        if !fixed_target_valid(
            d.doc_id,
            doc_id,
            d.track,
            d.ppq,
            current_ppq,
            model,
            track_visible,
            track_locked,
        ) {
            // 目标在拖动期间失效：回退到拖动前几何，不写历史/不发事件。
            if let Some((origin, links)) = active.kind.origin() {
                *region = Some(origin.clone());
                *region_links = links.clone();
            } else if let RegionDrag::NewAnchor { before, .. } = &active.kind {
                *region = Some(before.geometry.clone());
                *region_links = before.links.clone();
            }
            return;
        }
    } else if active.region_id != active_region_id
        || !super::link::track_editable(active.track, track_visible, track_locked)
    {
        return;
    }
    match &active.kind {
        RegionDrag::Anchor {
            index,
            start_mouse,
            origin,
            links,
        }
        | RegionDrag::Handle {
            index,
            start_mouse,
            origin,
            links,
            ..
        } => {
            mem.selected_anchor = Some(*index);
            if hover.is_some_and(|p| moved_enough(*start_mouse, p)) {
                if let Some(d) = draft.as_mut() {
                    let before = RegionDraftSnapshot {
                        geometry: origin.clone(),
                        links: links.clone(),
                    };
                    d.commit_change(
                        before,
                        region.clone().unwrap_or_default(),
                        region_links.clone(),
                    );
                } else {
                    emit_region_update(out_event, active_region_id, region, region_links);
                }
            }
        }
        RegionDrag::Segment {
            seg,
            start_mouse,
            origin,
            links,
            ..
        } => {
            mem.active_edge = Some(*seg);
            mem.selected_anchor = None;
            if hover.is_some_and(|p| moved_enough(*start_mouse, p)) {
                if let Some(d) = draft.as_mut() {
                    let before = RegionDraftSnapshot {
                        geometry: origin.clone(),
                        links: links.clone(),
                    };
                    d.commit_change(
                        before,
                        region.clone().unwrap_or_default(),
                        region_links.clone(),
                    );
                } else {
                    emit_region_update(out_event, active_region_id, region, region_links);
                }
            }
        }
        RegionDrag::MoveRegion {
            start_mouse,
            origin,
            links,
            ..
        } => {
            if hover.is_some_and(|p| moved_enough(*start_mouse, p)) {
                if let Some(d) = draft.as_mut() {
                    let before = RegionDraftSnapshot {
                        geometry: origin.clone(),
                        links: links.clone(),
                    };
                    d.commit_change(
                        before,
                        region.clone().unwrap_or_default(),
                        region_links.clone(),
                    );
                } else {
                    emit_region_update(out_event, active_region_id, region, region_links);
                }
            }
        }
        RegionDrag::NewAnchor {
            index,
            start_mouse,
            before,
            ..
        } => {
            let moved = hover.is_some_and(|p| moved_enough(*start_mouse, p));
            if !moved
                && let Some(a) = region
                    .as_mut()
                    .and_then(Region::primary_contour_mut)
                    .and_then(|c| c.anchors.get_mut(*index))
            {
                a.in_handle = None;
                a.out_handle = None;
            }
            mem.selected_anchor = Some(*index);
            if let Some(d) = draft.as_mut() {
                d.commit_change(
                    before.clone(),
                    region.clone().unwrap_or_default(),
                    region_links.clone(),
                );
            }
        }
        RegionDrag::Quick {
            start,
            start_mouse,
            active: moved_active,
        } => {
            let moved = *moved_active || hover.is_some_and(|p| moved_enough(*start_mouse, p));
            if !fixed_target_valid(
                active.doc_id,
                doc_id,
                active.track,
                active.ppq,
                current_ppq,
                model,
                track_visible,
                track_locked,
            ) {
                // 目标失效：停止本次操作，不写错轨道/文档，也不留下僵死草稿。
                *region = None;
                region_links.clear();
                mem.selected_anchor = None;
                mem.active_edge = None;
                mem.drawing = false;
                return;
            }
            if moved {
                mem.drawing = false;
                if let Some(geometry) = region.as_ref() {
                    emit_region_create(
                        out_event,
                        active.track,
                        active.velocity,
                        geometry,
                        region_links,
                    );
                }
            } else {
                // 单击空白：创建新草稿并记录“空白 → 首锚点”草稿撤销步骤。
                let geom = Region {
                    contours: vec![Contour {
                        anchors: vec![Anchor::new(start.0, start.1)],
                        closed: false,
                    }],
                };
                let mut d =
                    RegionDraft::new(active.doc_id, active.track, active.velocity, active.ppq);
                d.apply_change(geom.clone(), Vec::new());
                *region = Some(geom);
                region_links.clear();
                *draft = Some(d);
                mem.selected_anchor = Some(0);
                mem.active_edge = None;
                mem.drawing = true;
            }
        }
    }
}
