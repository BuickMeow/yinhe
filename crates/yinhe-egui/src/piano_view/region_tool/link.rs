//! MIRINAE 区域联动、写入目标判定与永久区域事件发射。

use yinhe_core::{TrackKind, YinModel};
use yinhe_editor_core::region::{Contour, Pt, Region};
use yinhe_editor_core::region_edit::{
    self, AnchorRole, EdgeLink, EdgeRole, apply_main_to_followers, sync_link_offsets,
};
use yinhe_types::RegionId;

use crate::piano_view::types::PianoViewEvent;

use super::state::HandleSide;

pub(super) fn reconcile_anchor_edit(contour: &mut Contour, links: &mut [EdgeLink], anchor: usize) {
    if links.is_empty() {
        return;
    }
    match region_edit::anchor_role(contour, links, anchor) {
        AnchorRole::Main => apply_main_to_followers(contour, links),
        AnchorRole::Follower => sync_link_offsets(contour, links),
        AnchorRole::None => {}
    }
}

pub(super) fn reconcile_segment_edit(contour: &mut Contour, links: &mut [EdgeLink], seg: usize) {
    if links.is_empty() {
        return;
    }
    match region_edit::edge_role(links, seg) {
        EdgeRole::Main => apply_main_to_followers(contour, links),
        EdgeRole::Follower => sync_link_offsets(contour, links),
        EdgeRole::None => {}
    }
}

pub(super) fn reconcile_handle_edit(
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

pub(super) fn emit_region_create(
    out_event: &mut Option<PianoViewEvent>,
    track: u16,
    velocity: u8,
    geometry: &Region,
    region_links: &[EdgeLink],
) {
    *out_event = Some(PianoViewEvent::RegionCreate {
        track,
        velocity,
        geometry: geometry.clone(),
        links: region_links.to_vec(),
    });
}

pub(super) fn emit_region_update(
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

pub(super) fn track_editable(track: u16, track_visible: &[bool], track_locked: &[bool]) -> bool {
    track_visible.get(track as usize).copied().unwrap_or(false)
        && !track_locked.get(track as usize).copied().unwrap_or(false)
}

/// 区域写入目标与铅笔一致：track 存在、MIDI 轨、可见、未锁定。无目标不回退。
pub(super) fn valid_write_track(
    write_track: Option<u16>,
    model: Option<&YinModel>,
    track_visible: &[bool],
    track_locked: &[bool],
) -> Option<u16> {
    let track = write_track?;
    if !track_editable(track, track_visible, track_locked) {
        return None;
    }
    if let Some(model) = model {
        let track_data = model.tracks.get(track as usize)?;
        if track_data.kind != TrackKind::Midi {
            return None;
        }
    }
    Some(track)
}

/// 校验开始手势时固定的目标是否仍有效（文档/轨道/PPQ 均未变）。
#[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
pub(super) fn fixed_target_valid(
    target_doc: u64,
    current_doc: u64,
    target_track: u16,
    target_ppq: u32,
    current_ppq: u32,
    model: Option<&YinModel>,
    track_visible: &[bool],
    track_locked: &[bool],
) -> bool {
    target_doc == current_doc
        && target_ppq == current_ppq
        && valid_write_track(Some(target_track), model, track_visible, track_locked).is_some()
}

pub(super) fn find_permanent_region(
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
