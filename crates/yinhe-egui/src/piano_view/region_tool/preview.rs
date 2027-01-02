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
use yinhe_types::{HiddenNoteEntry, MirinaeRegion, PianoRollView, RegionId};

/// 一帧区域预览：可见窗口 ghost 音符 + 需在底图隐藏的原件生成条目。
pub(crate) type PreviewGhosts = (Vec<(u32, u32, u8, u16, u8)>, Vec<HiddenNoteEntry>);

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
) -> PreviewGhosts {
    let Some(geometry) = region.as_ref() else {
        return (Vec::new(), Vec::new());
    };
    let Some((key_lo, key_hi, tick_lo, tick_hi)) = visible_window(view, content_rect) else {
        return (Vec::new(), Vec::new());
    };
    let committed = active_region_id.and_then(|id| model.and_then(|m| m.region(id)));
    // 编辑已提交区域且工作副本已偏离原件时，底图必须隐藏原件的生成音符，
    // 只留预览 ghost 一份；草稿/新建没有原件可藏。
    let mut hidden_sources: Vec<HiddenNoteEntry> = Vec::new();

    let temp = if let Some(d) = draft {
        // 草稿以自身生成参数（默认值初始化、HUD 可调）解析；局部历史不触碰工程。
        d.resolved_region()
    } else if let Some(pr) = committed {
        let needs_preview = geometry != &pr.geometry || region_links != pr.links.as_slice();
        if !needs_preview {
            return (Vec::new(), Vec::new());
        }
        hidden_sources = pr
            .generated_notes_in_window(ppq, key_lo, key_hi, tick_lo, tick_hi)
            .into_iter()
            .map(|note| {
                HiddenNoteEntry::from_note(
                    0,
                    note.key,
                    note.start_tick,
                    note.end_tick,
                    pr.track,
                    note.velocity,
                )
            })
            .collect();
        let mut updated = pr.clone();
        updated.geometry = geometry.clone();
        updated
    } else {
        if !drawing && active_region_id.is_some() {
            return (Vec::new(), Vec::new());
        }
        let (track, velocity) = match fixed_target {
            Some(target) => target,
            None => {
                let Some(track) = write_track else {
                    return (Vec::new(), Vec::new());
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
    let ghosts = temp
        .generated_notes_in_window(ppq, key_lo, key_hi, tick_lo, tick_hi)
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
        .collect();
    (ghosts, hidden_sources)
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
        let (ghosts, hidden) = preview_ghosts(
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
        assert!(hidden.is_empty(), "草稿没有已提交原件可隐藏");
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
        let (ghosts, hidden) = preview_ghosts(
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
        assert!(hidden.is_empty(), "新建预览没有原件可隐藏");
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
            .0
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
            .0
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
            .0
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
            .0
            .is_empty()
        );
    }

    #[test]
    fn committed_region_preview_hides_originals_and_ghosts_new_geometry() {
        use yinhe_core::YinModel;
        use yinhe_types::{HiddenFilter, NoteSource};
        let view = test_view();
        let rect = content_rect();
        let (key_lo, key_hi, tick_lo, tick_hi) = visible_window(&view, rect).expect("视口窗口有效");
        let original_geometry = row_geometry(0.0, 300.0, 100.0);
        let committed = MirinaeRegion::new(Rid(1), 1, original_geometry.clone(), 90);
        let mut model = YinModel::default();
        model.meta.ppq = 480;
        model.tracks = vec![std::sync::Arc::new(yinhe_core::TrackData::new(0, 0))];
        assert!(model.insert_region(committed.clone()));
        model.bump_region_revision();
        model.rebuild_region_stats();

        // 工作副本未偏离原件：无 ghost、无隐藏（底图原件本身即唯一一份）。
        let (ghosts, hidden) = preview_ghosts(
            &Some(original_geometry.clone()),
            &committed.links,
            Some(Rid(1)),
            None,
            Some(&model),
            None,
            Some(1),
            90,
            &RegionCreateDefaults::default(),
            &view,
            rect,
            480,
            false,
        );
        assert!(
            ghosts.is_empty() && hidden.is_empty(),
            "未移动时不应隐藏原件"
        );

        // 工作副本整体平移 200 tick：ghost 在新位置，原件生成音符进隐藏集合。
        let mut moved = original_geometry.clone();
        moved.translate(200.0, 0.0);
        let (ghosts, hidden) = preview_ghosts(
            &Some(moved),
            &committed.links,
            Some(Rid(1)),
            None,
            Some(&model),
            None,
            Some(1),
            90,
            &RegionCreateDefaults::default(),
            &view,
            rect,
            480,
            false,
        );
        let expected_hidden: Vec<HiddenNoteEntry> = committed
            .generated_notes_in_window(480, key_lo, key_hi, tick_lo, tick_hi)
            .into_iter()
            .map(|n| HiddenNoteEntry::from_note(0, n.key, n.start_tick, n.end_tick, 1, n.velocity))
            .collect();
        assert_eq!(hidden, expected_hidden, "隐藏集合必须是原件的生成音符");
        assert!(!hidden.is_empty());
        assert!(
            hidden
                .iter()
                .all(|e| e.id == 0 && e.geometry_valid && e.track == 1)
        );
        assert!(
            ghosts.iter().all(|g| g.0 >= 200),
            "ghost 应位于平移后的新位置，实际 {ghosts:?}"
        );
        assert_eq!(
            ghosts.len(),
            hidden.len(),
            "新旧生成数量一致（一份原件、一份 ghost）"
        );
        // 隐藏条目必须能真正命中合并流中原件的生成音符（id=0），
        // 且不命中同几何的普通音符。
        let mut builder = yinhe_types::HiddenNotesBuilder::new();
        for entry in &hidden {
            builder.insert_entry(*entry);
        }
        let hidden_filter = builder.build();
        let mut generated = Vec::new();
        model.collect_region_notes(100, &mut generated);
        assert!(
            generated.iter().all(|n| hidden_filter.is_hidden(n, 100)),
            "窗口内原件生成音符必须全部被隐藏"
        );
        let bystander = yinhe_types::Note {
            id: 77,
            track: generated[0].track,
            start_tick: generated[0].start_tick,
            end_tick: generated[0].end_tick,
            velocity: generated[0].velocity,
        };
        assert!(
            !hidden_filter.is_hidden(&bystander, 100),
            "同几何普通音符是旁观者，不应被隐藏"
        );
        let _ = (key_lo, key_hi, tick_lo, tick_hi);
    }
}
