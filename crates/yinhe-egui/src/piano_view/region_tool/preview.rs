//! MIRINAE 区域生成音符的拖拽/草稿 ghost 预览。
//!
//! 预览与永久对象共用 `MirinaeRegion` 生成器（网格/力度渐变），只按当前
//! 视口窗口生成可见音符，不为预览物化整个高密度区域。

use eframe::egui;
use yinhe_core::YinModel;
use yinhe_editor_core::edit_state::RegionCreateDefaults;
use yinhe_editor_core::region::Region;
use yinhe_editor_core::region_draft::RegionDraft;
use yinhe_editor_core::region_edit::EdgeLink;
use yinhe_types::{MirinaeRegion, PianoRollView, RegionId};

/// 当前视口可见窗口 `(key_lo, key_hi, tick_lo, tick_hi)`；空视口返回 None。
pub(super) fn visible_window(
    view: &PianoRollView,
    content_rect: egui::Rect,
) -> Option<(u8, u8, u32, u32)> {
    let main_len = view.main_axis_len(content_rect.width(), content_rect.height());
    let (tick_lo_f, tick_hi_f) = view.visible_main_range(main_len);
    let tick_lo_f = tick_lo_f.max(0.0);
    let tick_hi_f = tick_hi_f.max(tick_lo_f);
    let tick_lo = tick_lo_f.floor().min(f64::from(u32::MAX)) as u32;
    let tick_hi = tick_hi_f.ceil().min(f64::from(u32::MAX)) as u32;
    let cross_len = view.cross_axis_len(content_rect.width(), content_rect.height());
    let (key_lo, key_hi) = view.visible_cross_range(cross_len);
    if tick_lo >= tick_hi || key_lo > key_hi {
        return None;
    }
    Some((key_lo, key_hi, tick_lo, tick_hi))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn preview_ghosts(
    region: &Option<Region>,
    region_links: &[EdgeLink],
    active_region_id: Option<RegionId>,
    draft: Option<&RegionDraft>,
    model: Option<&YinModel>,
    fixed_target: Option<(u16, u8)>,
    write_track: Option<u16>,
    write_velocity: u8,
    region_create_defaults: &RegionCreateDefaults,
    view: &PianoRollView,
    content_rect: egui::Rect,
    ppq: u32,
    drawing: bool,
) -> Vec<(u32, u32, u8, u16, u8)> {
    let Some(geometry) = region.as_ref() else {
        return Vec::new();
    };
    let Some((key_lo, key_hi, tick_lo, tick_hi)) = visible_window(view, content_rect) else {
        return Vec::new();
    };
    let committed = active_region_id.and_then(|id| model.and_then(|m| m.region(id)));

    let temp = if let Some(d) = draft {
        // 草稿以自身生成参数（默认值初始化、HUD 可调）解析；局部历史不触碰工程。
        d.resolved_region()
    } else if let Some(pr) = committed {
        let needs_preview = geometry != &pr.geometry || region_links != pr.links.as_slice();
        if !needs_preview {
            return Vec::new();
        }
        let mut updated = pr.clone();
        updated.geometry = geometry.clone();
        updated
    } else {
        if !drawing && active_region_id.is_some() {
            return Vec::new();
        }
        let (track, velocity) = match fixed_target {
            Some(target) => target,
            None => {
                let Some(track) = write_track else {
                    return Vec::new();
                };
                (track, write_velocity)
            }
        };
        let mut region =
            MirinaeRegion::new(RegionId::UNASSIGNED, track, geometry.clone(), velocity);
        region.grid = region_create_defaults.grid;
        region.velocity_gradient = region_create_defaults
            .velocity_gradient
            .fitted_to_geometry(&region.geometry);
        region
    };

    let track = temp.track;
    temp.generated_notes_in_window(ppq, key_lo, key_hi, tick_lo, tick_hi)
        .into_iter()
        .map(|note| {
            (
                note.start_tick,
                note.end_tick,
                note.key,
                track,
                note.velocity,
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use yinhe_editor_core::region::{Anchor, Contour};
    use yinhe_types::{RegionGrid, RegionGridAlign, RegionId as Rid, VelocityGradient};

    fn test_view() -> PianoRollView {
        PianoRollView {
            base: yinhe_types::TimelineViewBase {
                pixels_per_tick: 1.0,
                scroll_x: 0.0,
                scroll_y: 0.0,
                left_panel_width: 0.0,
                dirty: false,
                track_panel_row_height: 40.0,
                track_panel_scroll_y: 0.0,
                follow_target: None,
                follow_anim_start: 0.0,
                follow_anim_elapsed: 0.0,
            },
            key_height: 10.0,
            viewport_h: 600.0,
            main_size: 800.0,
            orientation: yinhe_types::Orientation::Horizontal,
            layout: yinhe_types::PitchLayout::default(),
            scope_ticks: None,
            scope_viewport_w: 0.0,
            square_lock_ticks: None,
        }
    }

    fn content_rect() -> egui::Rect {
        egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0))
    }

    fn row_geometry(start: f64, end: f64, key: f64) -> Region {
        Region {
            contours: vec![Contour {
                anchors: vec![
                    Anchor::new(start, key),
                    Anchor::new(end, key),
                    Anchor::new(end, key),
                    Anchor::new(start, key),
                ],
                closed: true,
            }],
        }
    }

    fn to_ghost_track(
        notes: Vec<yinhe_types::RegionNote>,
        track: u16,
    ) -> Vec<(u32, u32, u8, u16, u8)> {
        notes
            .into_iter()
            .map(|n| (n.start_tick, n.end_tick, n.key, track, n.velocity))
            .collect()
    }

    #[test]
    fn draft_preview_uses_grid_gradient_and_only_generates_visible_window() {
        let view = test_view();
        let rect = content_rect();
        let (key_lo, key_hi, tick_lo, tick_hi) = visible_window(&view, rect).expect("视口窗口有效");
        assert!(key_lo <= 100 && 100 <= key_hi, "key 100 应在可见音高内");
        assert!(tick_lo == 0 && tick_hi >= 800, "tick 窗口应覆盖 800px 视口");

        // 区域横跨 0..10000 tick；可见窗口只是其中一小段。
        let geometry = row_geometry(0.0, 10_000.0, 100.0);
        let draft = RegionDraft::from_geometry_with(
            1,
            1,
            90,
            480,
            geometry.clone(),
            Vec::new(),
            Some(RegionGrid::new(10, RegionGridAlign::RowStart, 0.5)),
            VelocityGradient::Row {
                start_velocity: 20,
                end_velocity: 120,
            },
        );
        let ghosts = preview_ghosts(
            &Some(geometry),
            &[],
            None,
            Some(&draft),
            None,
            Some((1, 90)),
            Some(1),
            90,
            &RegionCreateDefaults::default(),
            &view,
            rect,
            480,
            true,
        );
        let expected = to_ghost_track(
            draft
                .resolved_region()
                .generated_notes_in_window(480, key_lo, key_hi, tick_lo, tick_hi),
            1,
        );
        assert_eq!(ghosts, expected, "预览与窗口生成完全一致");
        assert!(!ghosts.is_empty());
        // 全区域 1000 颗（10000/10），但预览只物化可见窗口内的音符。
        let total = draft.resolved_region().generated_stats(480).0;
        assert_eq!(total, 1000);
        assert!(
            ghosts.len() < 200,
            "预览只应生成可见窗口数量，实际 {} / {total}",
            ghosts.len()
        );
        assert!(ghosts.iter().all(|g| g.1 > tick_lo && g.0 < tick_hi));
        let velocities: Vec<u8> = ghosts.iter().map(|g| g.4).collect();
        assert!(velocities.windows(2).all(|w| w[0] <= w[1]));
        assert_eq!(velocities[0], 20, "行内渐变起点力度生效");
        assert!(velocities.last().copied().unwrap_or(0) > 20);
    }

    #[test]
    fn quick_drag_preview_uses_create_defaults_and_drops_outside_window() {
        let view = test_view();
        let rect = content_rect();
        let (key_lo, key_hi, tick_lo, tick_hi) = visible_window(&view, rect).expect("视口窗口有效");
        let defaults = RegionCreateDefaults {
            velocity: Some(77),
            grid: Some(RegionGrid::new(25, RegionGridAlign::RowStart, 1.0)),
            velocity_gradient: VelocityGradient::Row {
                start_velocity: 40,
                end_velocity: 100,
            },
        };
        let geometry = row_geometry(0.0, 10_000.0, 100.0);
        let ghosts = preview_ghosts(
            &Some(geometry.clone()),
            &[],
            None,
            None,
            None,
            Some((1, 77)),
            Some(1),
            77,
            &defaults,
            &view,
            rect,
            480,
            false,
        );
        let mut expected_region = MirinaeRegion::new(Rid::UNASSIGNED, 1, geometry, 77);
        expected_region.grid = defaults.grid;
        expected_region.velocity_gradient = defaults
            .velocity_gradient
            .fitted_to_geometry(&expected_region.geometry);
        let expected = to_ghost_track(
            expected_region.generated_notes_in_window(480, key_lo, key_hi, tick_lo, tick_hi),
            1,
        );
        assert_eq!(ghosts, expected, "快速拖拽预览使用新建默认值");
        assert!(!ghosts.is_empty());
        assert!(ghosts.iter().all(|g| g.1 - g.0 == 25));
        let velocities: Vec<u8> = ghosts.iter().map(|g| g.4).collect();
        assert!(velocities.windows(2).all(|w| w[0] <= w[1]));
        assert_eq!(velocities[0], 40);

        // 整段在可见时间窗外：零预览（窗口外不得物化）。
        let far = row_geometry(20_000.0, 20_100.0, 100.0);
        assert!(
            preview_ghosts(
                &Some(far),
                &[],
                None,
                None,
                None,
                Some((1, 77)),
                Some(1),
                77,
                &defaults,
                &view,
                rect,
                480,
                false,
            )
            .is_empty()
        );
        // 可见时间但音高在可见键外：零预览。
        let far_key = row_geometry(0.0, 100.0, 0.0);
        assert!(key_lo > 0);
        assert!(
            preview_ghosts(
                &Some(far_key),
                &[],
                None,
                None,
                None,
                Some((1, 77)),
                Some(1),
                77,
                &defaults,
                &view,
                rect,
                480,
                false,
            )
            .is_empty()
        );
        // 无有效写入目标/无几何：零预览。
        assert!(
            preview_ghosts(
                &None,
                &[],
                None,
                None,
                None,
                None,
                None,
                77,
                &defaults,
                &view,
                rect,
                480,
                false,
            )
            .is_empty()
        );
        assert!(
            preview_ghosts(
                &Some(row_geometry(0.0, 100.0, 100.0)),
                &[],
                None,
                None,
                None,
                None,
                None,
                77,
                &defaults,
                &view,
                rect,
                480,
                false,
            )
            .is_empty()
        );
    }
}
