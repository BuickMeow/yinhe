use super::*;
use crate::scene::RenderScene;

fn scene(display: Option<usize>, active: Option<usize>, tracks: usize) -> RenderScene {
    RenderScene {
        num_tracks: tracks,
        display_track: display,
        active_track: active,
        ..Default::default()
    }
}

#[test]
fn conductor_view_has_no_write_track() {
    assert_eq!(write_track(&scene(Some(0), Some(0), 3)), None);
}

#[test]
fn explicit_track_writes_that_track() {
    assert_eq!(write_track(&scene(Some(2), Some(0), 3)), Some(2));
    assert_eq!(write_track(&scene(None, Some(2), 3)), Some(2));
}

#[test]
fn all_tracks_falls_back_to_first_note_track() {
    assert_eq!(write_track(&scene(None, None, 3)), Some(1));
}

#[test]
fn conductor_active_has_no_write_track_even_with_all_tracks() {
    assert_eq!(write_track(&scene(None, Some(0), 3)), None);
}

fn ar_scene(tracks: usize) -> RenderScene {
    RenderScene {
        num_tracks: tracks,
        document: Some(yinhe_editor_core::Document::empty()),
        ..Default::default()
    }
}

fn drag_rows(r0: usize, r1: usize) -> DragState {
    DragState {
        box_rows: Some((0.0, 100.0, r0, r1)),
        ..Default::default()
    }
}

#[test]
fn ar_move_stops_before_conductor_when_box_excludes_it() {
    let s = ar_scene(17);
    let d = drag_rows(1, 2);
    let (min, max) = ar_track_delta_bounds(&s, &d);
    assert_eq!(min, 0, "选框上缘已在第 1 轨，不能再向上");
    assert_eq!(max, 14, "下缘可移到最后一轨");

    let d = drag_rows(3, 5);
    let (min, _) = ar_track_delta_bounds(&s, &d);
    assert_eq!(min, -2, "第 3 轨最多上移到第 1 轨，不能进 Conductor");

    let d = drag_rows(2, 4);
    let (min, _) = ar_track_delta_bounds(&s, &d);
    assert_eq!(min, -1);
}

#[test]
fn ar_move_box_including_conductor_cannot_move_up() {
    let s = ar_scene(17);
    let d = drag_rows(0, 2);
    let (min, max) = ar_track_delta_bounds(&s, &d);
    assert_eq!(min, 0, "选框已含 Conductor，不能再向上");
    assert_eq!(max, 14);
}

#[test]
fn ar_move_without_conductor_uses_plain_bounds() {
    // 没有 Master 轨道时，选框可以贴到第 0 轨。
    let s = RenderScene {
        num_tracks: 4,
        document: None,
        ..Default::default()
    };
    let (min, max) = ar_track_delta_bounds(&s, &drag_rows(0, 1));
    assert_eq!((min, max), (0, 2));
    let (min, _) = ar_track_delta_bounds(&s, &drag_rows(2, 3));
    assert_eq!(min, -2);
}

#[test]
fn selection_handles_map_corner_scale_and_gate() {
    // 选框 0..100 × 0..100，量化格 20px。
    assert_eq!(
        selection_handle_hit(0.0, 0.0, 100.0, 100.0, 100.0, 100.0, Some(20.0)),
        Some(4),
        "右下角优先重复"
    );
    assert_eq!(
        selection_handle_hit(0.0, 0.0, 100.0, 100.0, 100.0, 50.0, Some(20.0)),
        Some(3),
        "右缘中点整体变速"
    );
    assert_eq!(
        selection_handle_hit(0.0, 0.0, 100.0, 100.0, 80.0, 50.0, Some(20.0)),
        Some(5),
        "右缘内缩一格批量 gate"
    );
    assert_eq!(
        selection_handle_hit(0.0, 0.0, 100.0, 100.0, 60.0, 50.0, None),
        None,
        "AR 没有批量 gate 控制点"
    );
}

#[test]
fn pr_geom_handles_88_key_range() {
    let mut view = yinhe_types::PianoRollView::default();
    view.set_key_count(88);
    view.key_height = 10.0;
    let geom = PrGeom::new(&view);
    for key in 21..=108u8 {
        let y = geom.key_to_y(key) + geom.kh * 0.5;
        assert_eq!(geom.y_to_key(y), key, "key {key} roundtrip");
    }
}

#[test]
fn line_cells_interpolate_every_key_and_keep_endpoints() {
    let cells = line_cells_between(0, 480, 60, 64);
    assert_eq!(
        cells,
        vec![(0, 60), (120, 61), (240, 62), (360, 63), (480, 64)]
    );
}

#[test]
fn line_cells_intermediate_ticks_are_not_quantized() {
    let cells = line_cells_between(0, 1000, 60, 64);
    assert_eq!(
        cells,
        vec![(0, 60), (250, 61), (500, 62), (750, 63), (1000, 64)]
    );
}

#[test]
fn line_cells_horizontal_is_one_note() {
    assert_eq!(line_cells_between(0, 1920, 60, 60), vec![(0, 60)]);
}

#[test]
fn line_cells_vertical_fills_every_key_at_same_tick() {
    assert_eq!(
        line_cells_between(240, 240, 60, 63),
        vec![(240, 60), (240, 61), (240, 62), (240, 63)]
    );
}

#[test]
fn line_cells_supports_downward_direction() {
    assert_eq!(
        line_cells_between(0, 480, 64, 60),
        vec![(480, 60), (360, 61), (240, 62), (120, 63), (0, 64)]
    );
}

#[test]
fn line_cells_steep_line_still_fills_every_key() {
    assert_eq!(
        line_cells_between(0, 96, 60, 64),
        vec![(0, 60), (24, 61), (48, 62), (72, 63), (96, 64)]
    );
}

#[test]
fn note_move_snaps_start_to_absolute_grid() {
    let mut s = RenderScene::default();
    s.pr_view.base.pixels_per_tick = 10.0;
    let kbw = s.pr_view.keyboard_width();
    let x_of = |tick: f32| kbw + tick * 10.0;
    // 起点 1（非整格）、量化 2；指针拖到 tick 6。
    // 相对位移会得到 1 + 4 = 5；绝对坐标应落在 6。
    let d = DragState {
        anchor_tick_raw: 1.0,
        start_tick: 1,
        ..Default::default()
    };
    let start = note_move_start_abs(&s, QuantizePreset::Absolute(2), &d, x_of(6.0));
    assert_eq!(start, 6);
}

/// 同轨同起点同音高重叠音：预览力度与单选必须按稳定 id 命中目标那颗。
#[test]
fn duplicate_position_notes_lookup_and_select_by_id() {
    use yinhe_core::NoteEvent;

    let mut doc = yinhe_editor_core::Document::empty();
    doc.add_note(
        1,
        NoteEvent {
            id: 0,
            key: 60,
            start_tick: 100,
            end_tick: 200,
            velocity: 20,
        },
    )
    .unwrap();
    doc.add_note(
        1,
        NoteEvent {
            id: 0,
            key: 60,
            start_tick: 100,
            end_tick: 200,
            velocity: 110,
        },
    )
    .unwrap();
    let ids: Vec<(u32, u8)> = doc.data.model.notes[60]
        .iter()
        .map(|n| (n.id, n.velocity))
        .collect();
    let (first_id, first_vel) = ids.iter().find(|(_, v)| *v == 20).copied().unwrap();
    let (second_id, second_vel) = ids.iter().find(|(_, v)| *v == 110).copied().unwrap();
    let mut s = RenderScene {
        num_tracks: doc.data.model.tracks.len(),
        document: Some(doc),
        ..Default::default()
    };
    assert_eq!(
        note_velocity_by_id(&s, 1, 100, 60, first_id),
        Some(first_vel)
    );
    assert_eq!(
        note_velocity_by_id(&s, 1, 100, 60, second_id),
        Some(second_vel)
    );
    select_note_by_id(&mut s, 1, 100, 200, 60, second_id);
    let selected = &s.document.as_ref().unwrap().edit.selected;
    assert!(selected.members_contains(second_id));
    assert!(!selected.members_contains(first_id));
    assert_eq!(selected.explicit_member_count(), Some(1));
}

/// 橡皮自动滚动后仍从按下时内容锚点算起，不能用旧屏幕 x0 重算起点。
#[test]
fn eraser_commit_uses_content_anchor_after_auto_scroll() {
    use yinhe_core::NoteEvent;
    use yinhe_editor_core::quantize::QuantizePreset;

    let mut doc = yinhe_editor_core::Document::empty();
    doc.edit.quantize_pianoroll = QuantizePreset::Absolute(1);
    doc.add_note(
        1,
        NoteEvent {
            id: 0,
            key: 60,
            start_tick: 500,
            end_tick: 550,
            velocity: 100,
        },
    )
    .expect("track 1 音符");
    let mut s = RenderScene {
        num_tracks: doc.data.model.tracks.len(),
        document: Some(doc),
        view_mode: ViewMode::Pianoroll,
        active_track: Some(1),
        display_track: Some(1),
        ..Default::default()
    };
    s.pr_view.base.pixels_per_tick = 1.0;
    s.pr_view.base.scroll_x = 500.0;
    let geom = PrGeom::new(&s.pr_view);
    let x = geom.tick_to_x(600.0);
    let y = geom.key_to_y(60) + geom.kh * 0.5;
    // 指下时 scroll_x=0 的屏幕位置（tick 100）；滚动后同一屏幕 x 已对应 tick 600。
    let down_x = geom.kbw + 100.0;
    let d = DragState {
        kind: kind::ERASE,
        x0: down_x,
        y0: y,
        px: x,
        py: y,
        dragged: true,
        anchor_tick: 100.0,
        anchor_key: 60,
        ..Default::default()
    };
    commit_erase(&mut s, &d, x, y, true).expect("应擦到锚点后的音符");
    let notes = s.document.as_ref().unwrap();
    assert_eq!(
        notes.data.model.note_count, 0,
        "内容锚点 100..600 内的音符应被擦除"
    );
}

/// 指针按下后未产生真实拖动更新时，边缘自动滚动不得启动；拖动后才滚。
#[test]
fn edge_auto_scroll_waits_for_real_drag_update() {
    let mut s = RenderScene {
        num_tracks: 1,
        total_ticks: 100_000.0,
        view_mode: ViewMode::Pianoroll,
        ..Default::default()
    };
    s.pr_view.base.pixels_per_tick = 1.0;
    s.pr_view.base.scroll_x = 100.0;
    let mut d = DragState {
        kind: kind::PENCIL,
        px: 490.0,
        py: 100.0,
        dragged: false,
        ..Default::default()
    };
    assert_eq!(
        super::lifecycle::tick_scroll_inner(&mut d, &mut s, 500.0, 300.0),
        0,
        "静止按住不得自动滚动"
    );
    assert_eq!(s.pr_view.base.scroll_x, 100.0, "视口不动");

    d.dragged = true;
    assert_eq!(
        super::lifecycle::tick_scroll_inner(&mut d, &mut s, 500.0, 300.0),
        1,
        "真实拖动后在边缘才自动滚动"
    );
    assert!(s.pr_view.base.scroll_x > 100.0);
}

/// Conductor（Master）轨使用橡皮时没有写入目标，不能退化为擦全轨。
#[test]
fn pr_eraser_on_conductor_does_not_delete_other_tracks() {
    use yinhe_core::NoteEvent;

    let mut doc = yinhe_editor_core::Document::empty();
    doc.add_note(
        1,
        NoteEvent {
            id: 0,
            key: 60,
            start_tick: 0,
            end_tick: 100,
            velocity: 100,
        },
    )
    .expect("track 1 音符");
    let mut s = RenderScene {
        num_tracks: doc.data.model.tracks.len(),
        document: Some(doc),
        view_mode: ViewMode::Pianoroll,
        active_track: Some(0),
        ..Default::default()
    };
    s.pr_view.base.pixels_per_tick = 1.0;
    let d = DragState {
        kind: kind::ERASE,
        x0: 0.0,
        y0: 0.0,
        px: 100.0,
        py: 100.0,
        anchor_key: 60,
        ..Default::default()
    };
    assert!(
        commit_erase(&mut s, &d, 100.0, 100.0, true).is_none(),
        "无写入轨时橡皮提交应拒绝"
    );
    let doc = s.document.as_ref().unwrap();
    assert_eq!(doc.data.model.note_count, 1, "其它轨音符必须保留");
    assert!(doc.data.model.notes[60].iter().any(|n| n.track == 1));
    assert!(!doc.history.can_undo(), "不应产生 undo");
}

/// 命中查询与桌面共用 yinhe-core 的 tick 窗口：长音、右端外扩、轨道作用域。
#[test]
fn hit_note_uses_shared_window_and_scope() {
    use std::sync::Arc;
    use yinhe_core::{NoteEvent, TrackData};

    let mut doc = yinhe_editor_core::Document::empty();
    {
        let model = Arc::make_mut(&mut doc.data.model);
        // 移动端 track 0 是 Conductor，音符放在 track 1。
        model.tracks = vec![
            Arc::new(TrackData::new(0, 0)),
            Arc::new(TrackData::new(0, 1)),
            Arc::new(TrackData::new(0, 2)),
        ];
        model.load_track_notes(vec![
            Vec::new(),
            vec![NoteEvent {
                id: 0,
                start_tick: 0,
                end_tick: 1000,
                key: 60,
                velocity: 100,
            }],
            Vec::new(),
        ]);
        model.rebuild();
    }
    let scene = RenderScene {
        num_tracks: 3,
        document: Some(doc),
        display_track: Some(1),
        active_track: Some(1),
        ..Default::default()
    };
    let geom = PrGeom::new(&scene.pr_view);
    let y = geom.key_to_y(60) + geom.kh * 0.5;

    // 起点远早于按下点：长音仍应命中。
    let hit = hit_note(&scene, &geom, geom.tick_to_x(800.0), y).expect("长音应命中");
    assert_eq!((hit.0, hit.1, hit.2, hit.3), (1, 0, 1000, 60));

    // 超出右端 + NOTE_HIT_PAD：不命中。
    assert!(hit_note(&scene, &geom, geom.tick_to_x(1200.0), y).is_none());

    // 作用域外（写入轨切到空的 track 2）：不命中。
    let mut other = scene;
    other.display_track = Some(2);
    other.active_track = Some(2);
    assert!(hit_note(&other, &geom, geom.tick_to_x(800.0), y).is_none());
}

/// AR 自动化 ghost：按选区 tick 区间扫描并合并重叠选框，屏外事件不进入预览，
/// 同一事件不会因选框重叠重复出现。
#[test]
fn ar_auto_ghost_scans_selected_ranges_once() {
    use std::sync::Arc;
    use yinhe_types::automation::{
        AutomationEvent, AutomationLane, AutomationTarget, SegmentShape,
    };

    let mut doc = yinhe_editor_core::Document::empty();
    {
        let model = Arc::make_mut(&mut doc.data.model);
        let track = Arc::make_mut(&mut model.tracks[1]);
        track.automation_lanes.push(AutomationLane {
            target: AutomationTarget::CC { controller: 7 },
            track: 1,
            events: vec![
                AutomationEvent {
                    id: 1,
                    tick: 10,
                    value: 64.0,
                    shape: SegmentShape::default(),
                },
                AutomationEvent {
                    id: 2,
                    tick: 10_000_000,
                    value: 127.0,
                    shape: SegmentShape::default(),
                },
            ],
        });
    }
    doc.edit.selected.add_rect_track(0, 100, 0, 127, 1, 1);
    doc.edit.selected.add_rect_track(50, 150, 0, 127, 1, 1);
    let s = RenderScene {
        num_tracks: doc.data.model.tracks.len(),
        document: Some(doc),
        ..Default::default()
    };

    let ghost = build_ar_auto_ghost(&s, 5, 0);
    assert_eq!(ghost.len(), 1, "应收敛到一条 lane ghost");
    assert_eq!(
        ghost[0].events.len(),
        1,
        "选框重叠不得重复收集事件，屏外事件也不能进入"
    );
    assert_eq!(ghost[0].events[0].id, 1);
    assert_eq!(ghost[0].events[0].tick, 15);
    assert_eq!(ghost[0].src_ticks, vec![10]);
}

/// 边缘自动滚动按帧 dt 推进：同一位移下 2 倍时间得到 2 倍滚动量。
#[test]
fn edge_auto_scroll_scales_with_frame_dt() {
    fn scroll_after(dt: f32) -> f64 {
        let mut s = RenderScene {
            num_tracks: 1,
            total_ticks: 100_000.0,
            view_mode: ViewMode::Pianoroll,
            ..Default::default()
        };
        s.pr_view.base.pixels_per_tick = 1.0;
        s.pr_view.base.scroll_x = 100.0;
        let mut d = DragState {
            kind: kind::PENCIL,
            px: 490.0,
            py: 100.0,
            dragged: true,
            ..Default::default()
        };
        assert_eq!(
            super::lifecycle::tick_scroll_inner_dt(&mut d, &mut s, 500.0, 300.0, dt),
            1
        );
        s.pr_view.base.scroll_x - 100.0
    }

    let one = scroll_after(1.0 / 60.0);
    let two = scroll_after(2.0 / 60.0);
    assert!(one > 0.0);
    assert!(
        (two - one * 2.0).abs() < 1e-3,
        "dt 翻倍滚动量应翻倍: one={one}, two={two}"
    );
}

/// 刷子路径去重与 ghost 增量追加：重复路径/视口滚动不会重复堆叠格子或 ghost。
#[test]
fn brush_dedups_cells_and_appends_ghost_incrementally() {
    use std::sync::Arc;
    use yinhe_types::HiddenNotes;

    let mut s = RenderScene {
        num_tracks: 2,
        view_mode: ViewMode::Pianoroll,
        ..Default::default()
    };
    s.pr_view.base.pixels_per_tick = 1.0;
    s.pr_view.key_height = 10.0;
    let geom = PrGeom::new(&s.pr_view);
    let interval = u64::from(quantize_of(&s).tick_interval(s.ppq).max(1));
    let cell0 = (0u32, 60u8);
    let mut d = DragState {
        kind: kind::BRUSH,
        px: geom.tick_to_x(0.0) + 1.0,
        py: geom.key_to_y(60) + 1.0,
        dragged: true,
        last_cell: cell0,
        cells: vec![cell0],
        cell_set: [cell0].into_iter().collect(),
        brush_ghost_len: 0,
        brush_overlay_len: 1,
        brush_view_hash: Some(s.pr_view.render_hash()),
        drag_hidden: Some(Arc::new(HiddenNotes::default())),
        ..Default::default()
    };
    s.overlay_cells.push([0.0; 4]);
    refresh_preview(&mut d, &mut s);
    assert_eq!(s.preview.ghost.len(), 1, "首格追加到 ghost");

    // 移到 cell 2：Bresenham 补 1、2 两格，总体 cells=3。
    d.px = geom.tick_to_x((interval * 2) as f64) + 0.5;
    refresh_preview(&mut d, &mut s);
    assert_eq!(d.cells.len(), 3);
    assert_eq!(s.preview.ghost.len(), 3);
    assert_eq!(s.overlay_cells.len(), 3);

    // 原路拖回 cell 0：全部已存在，不得重复添加。
    d.px = geom.tick_to_x(0.0) + 1.0;
    refresh_preview(&mut d, &mut s);
    assert_eq!(d.cells.len(), 3);
    assert_eq!(s.preview.ghost.len(), 3);
    assert_eq!(s.overlay_cells.len(), 3);

    // 视口滚动：覆盖层按新视口重建，ghost 不重复追加。
    s.pr_view.base.scroll_x = 50.0;
    d.px -= 50.0;
    refresh_preview(&mut d, &mut s);
    assert_eq!(s.overlay_cells.len(), 3);
    assert_eq!(s.preview.ghost.len(), 3);
}
