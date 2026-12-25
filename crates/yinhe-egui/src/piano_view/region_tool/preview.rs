//! MIRINAE 区域生成音符的拖拽 ghost 预览。

use yinhe_core::YinModel;
use yinhe_editor_core::region::Region;
use yinhe_editor_core::region_edit::EdgeLink;
use yinhe_types::RegionId;

#[allow(clippy::too_many_arguments)]
pub(super) fn preview_ghosts(
    region: &Option<Region>,
    region_links: &[EdgeLink],
    active_region_id: Option<RegionId>,
    model: Option<&YinModel>,
    fixed_target: Option<(u16, u8)>,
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
            if let Some((track, velocity)) = fixed_target {
                (track, velocity)
            } else {
                let Some(track) = write_track else {
                    return Vec::new();
                };
                (track, write_velocity)
            }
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
