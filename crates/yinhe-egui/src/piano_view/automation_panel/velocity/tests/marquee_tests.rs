use super::*;

// ── AM 力度框选测试基础设施 ────────────────────────────────────────────

#[derive(Default)]
struct MarqueeOut {
    edits: Vec<(VelocityEdit, u32)>,
    preview: Option<VelocityPreview>,
    marquee_rect: Option<egui::Rect>,
    auto_scroll_x: f32,
    hover: Option<VelocityHoverNote>,
}

fn velocity_panel(
    height: f32,
    ppu: f64,
    left_panel_width: f32,
    scroll_x: f64,
    value_zoom: f32,
    value_scroll: f32,
) -> AutomationPanelView {
    let mut panel = AutomationPanelView {
        panel_height: height,
        show_velocity: true,
        value_zoom,
        value_scroll,
        ..Default::default()
    };
    panel.base.pixels_per_tick = ppu;
    panel.base.left_panel_width = left_panel_width;
    panel.base.scroll_x = scroll_x;
    panel
}

fn panel_rect_for(panel: &AutomationPanelView) -> egui::Rect {
    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(800.0, panel.panel_height))
}

fn grid_area_for(panel: &AutomationPanelView) -> egui::Rect {
    let panel_rect = panel_rect_for(panel);
    egui::Rect::from_min_max(
        egui::pos2(
            panel_rect.min.x + panel.left_panel_width(),
            panel_rect.min.y,
        ),
        panel_rect.max,
    )
}

fn tick_screen_x(panel: &AutomationPanelView, tick: f64) -> f32 {
    (f64::from(grid_area_for(panel).min.x) + tick * panel.base.pixels_per_tick
        - panel.base.scroll_x) as f32
}

fn velocity_screen_y(panel: &AutomationPanelView, velocity: f32) -> f32 {
    panel_rect_for(panel).min.y + panel.velocity_to_y(MARKER_RADIUS, velocity)
}

fn press_mods(pos: egui::Pos2, mods: egui::Modifiers) -> Vec<egui::Event> {
    vec![
        egui::Event::ModifiersChanged(mods),
        egui::Event::PointerMoved(pos),
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: mods,
        },
    ]
}

fn release_mods(pos: egui::Pos2, mods: egui::Modifiers) -> Vec<egui::Event> {
    vec![
        egui::Event::ModifiersChanged(mods),
        egui::Event::PointerMoved(pos),
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: mods,
        },
    ]
}

#[allow(clippy::too_many_arguments)]
fn run_marquee_full(
    ctx: &egui::Context,
    events: Vec<egui::Event>,
    panel: &mut AutomationPanelView,
    markers: &[VelocityBarInstance],
    src: Option<&dyn NoteSource>,
    track_visible: &[bool],
    track_locked: &[bool],
    active_track: Option<u16>,
    tool: Tool,
    selected: &mut Selection,
    pr_sel: &yinhe_editor_core::edit_state::SelRectState,
    tracks: &std::collections::HashSet<u16>,
    doc_id: u64,
    revision: u64,
    panel_index: usize,
) -> MarqueeOut {
    let grid = grid_area_for(panel);
    let panel_rect = panel_rect_for(panel);
    let raw = egui::RawInput {
        events,
        ..Default::default()
    };
    let mut out = MarqueeOut::default();
    let mut ui_out = ctx.run_ui(raw, |ui| {
        let (edits, preview, _, hover, marquee_rect, auto_scroll_x) =
            handle_velocity_marker_interaction(
                ui,
                grid,
                panel_rect,
                panel,
                markers,
                src,
                track_visible,
                track_locked,
                active_track,
                tool,
                selected,
                &[[0.8, 0.8, 0.8, 1.0]],
                panel_index,
                pr_sel,
                tracks,
                doc_id,
                revision,
            );
        out = MarqueeOut {
            edits,
            preview,
            marquee_rect,
            auto_scroll_x,
            hover,
        };
    });
    ui_out.textures_delta.clear();
    out
}

fn run_marquee(
    ctx: &egui::Context,
    events: Vec<egui::Event>,
    panel: &mut AutomationPanelView,
    src: &dyn NoteSource,
    selected: &mut Selection,
    pr_sel: &yinhe_editor_core::edit_state::SelRectState,
    tracks: &std::collections::HashSet<u16>,
) -> MarqueeOut {
    run_marquee_full(
        ctx,
        events,
        panel,
        &[],
        Some(src),
        &[true; 4],
        &[],
        Some(0),
        Tool::Select,
        selected,
        pr_sel,
        tracks,
        0,
        0,
        0,
    )
}

#[test]
fn marquee_selects_exact_velocity_members_not_pr_key_rect() {
    let ctx = egui::Context::default();
    let mut panel = velocity_panel(80.0, 1.0, 60.0, 0.0, 1.0, 0.0);
    // A/重叠 A2/B 同 tick、同 key、同轨；C 同 tick/力度不同 key；D 长 gate
    // 穿过选框但圆点在选框左侧；E 在隐藏轨。
    let a = Note {
        id: 10,
        start_tick: 100,
        end_tick: 150,
        velocity: 30,
        track: 0,
    };
    let b = Note {
        id: 11,
        start_tick: 100,
        end_tick: 150,
        velocity: 100,
        track: 0,
    };
    let a2 = Note {
        id: 12,
        start_tick: 100,
        end_tick: 150,
        velocity: 30,
        track: 0,
    };
    let c = Note {
        id: 13,
        start_tick: 100,
        end_tick: 150,
        velocity: 30,
        track: 0,
    };
    let long_gate = Note {
        id: 14,
        start_tick: 20,
        end_tick: 220,
        velocity: 30,
        track: 0,
    };
    let hidden = Note {
        id: 15,
        start_tick: 100,
        end_tick: 150,
        velocity: 30,
        track: 1,
    };
    let src = MockSource::new([
        (60, vec![a, b, a2]),
        (66, vec![long_gate]),
        (70, vec![c]),
        (72, vec![hidden]),
    ]);
    let mut selected = Selection::default();
    let pr_sel = empty_sel();
    let tracks = std::collections::HashSet::new();
    let start = egui::pos2(tick_screen_x(&panel, 80.0), velocity_screen_y(&panel, 45.0));
    let end = egui::pos2(
        tick_screen_x(&panel, 120.0),
        velocity_screen_y(&panel, 18.0),
    );
    let _ = run_marquee(
        &ctx,
        pointer_press(start),
        &mut panel,
        &src,
        &mut selected,
        &pr_sel,
        &tracks,
    );
    let drag = run_marquee(
        &ctx,
        vec![egui::Event::PointerMoved(end)],
        &mut panel,
        &src,
        &mut selected,
        &pr_sel,
        &tracks,
    );
    assert!(drag.marquee_rect.is_some(), "拖动中应显示实时选框");
    assert!(drag.hover.is_none(), "框选拖动中不显示音符悬停高亮");
    assert!(!selected.has_explicit_members(), "拖动中不物化选区");
    let _ = run_marquee(
        &ctx,
        pointer_release(end),
        &mut panel,
        &src,
        &mut selected,
        &pr_sel,
        &tracks,
    );
    assert_eq!(selected.explicit_member_count(), Some(3));
    assert!(selected.members_contains(10), "A 应选中");
    assert!(
        selected.members_contains(12),
        "完全重叠但不同 id 的 A2 也应选中"
    );
    assert!(selected.members_contains(13), "同力度不同 key 的 C 应选中");
    assert!(
        !selected.members_contains(11),
        "同 tick/key 不同力度 B 不得选中"
    );
    assert!(
        !selected.members_contains(14),
        "长 gate 穿过选框但圆点在外的 D 不得选中"
    );
    assert!(!selected.members_contains(15), "隐藏轨 E 不得选中");
    assert!(selected.has_explicit_members());
    let (_, _, kl, kh, tl, th) = selected.rects[0];
    assert_eq!((kl, kh, tl, th), (0, yinhe_types::MAX_KEY, 0, 0));
    assert!(!(kl == 60 && kh == 60), "不得把力度框选伪装成 PR key 矩形");
    // PR 高亮排除表：同扫描范围但非成员的 B 必须被排除，成员 A/A2/C 不被排除。
    let exclude = yinhe_core::build_selection_exclude_set(&src, &selected);
    let has_ex = |track: u16, key: u8, tick: u32| {
        exclude.contains(&yinhe_core::exclude_key(track, key, tick))
    };
    assert!(has_ex(0, 60, 100), "B 应进入 PR 高亮排除表");
    assert!(!has_ex(0, 70, 100), "成员 C 不应被排除");
    assert!(selected.accepts_note(&a, 60));
    assert!(selected.accepts_note(&c, 70));
    assert!(
        !selected.accepts_note(&b, 60),
        "非成员 B 不得被 PR 接受为选中"
    );
}

/// Raw 与 LOD 只影响渲染 marker；框选成员始终按原始音符身份一致。
#[test]
fn marquee_members_match_with_empty_lod_markers_and_raw_markers() {
    let ctx = egui::Context::default();
    let mut panel = velocity_panel(80.0, 1.0, 60.0, 0.0, 1.0, 0.0);
    let a = Note {
        id: 21,
        start_tick: 100,
        end_tick: 150,
        velocity: 30,
        track: 0,
    };
    let b = Note {
        id: 22,
        start_tick: 100,
        end_tick: 150,
        velocity: 30,
        track: 0,
    };
    let src = MockSource::key60(vec![a, b]);
    let pr_sel = empty_sel();
    let tracks = std::collections::HashSet::new();
    let start = egui::pos2(tick_screen_x(&panel, 80.0), velocity_screen_y(&panel, 45.0));
    let end = egui::pos2(
        tick_screen_x(&panel, 120.0),
        velocity_screen_y(&panel, 18.0),
    );
    let markers = [marker(100, 50, 30, 0, 60)];
    for markers_override in [&[][..], &markers[..]] {
        let mut selected = Selection::default();
        let mut run = |events: Vec<egui::Event>, selected: &mut Selection| {
            run_marquee_full(
                &ctx,
                events,
                &mut panel,
                markers_override,
                Some(&src),
                &[true; 4],
                &[],
                Some(0),
                Tool::Select,
                selected,
                &pr_sel,
                &tracks,
                0,
                0,
                0,
            )
        };
        let _ = run(pointer_press(start), &mut selected);
        let _ = run(vec![egui::Event::PointerMoved(end)], &mut selected);
        let _ = run(pointer_release(end), &mut selected);
        assert_eq!(selected.explicit_member_count(), Some(2));
        assert!(selected.members_contains(21) && selected.members_contains(22));
    }
}

#[test]
fn marquee_reverse_drag_and_select_vertical() {
    let ctx = egui::Context::default();
    let mut panel = velocity_panel(80.0, 1.0, 60.0, 0.0, 1.0, 0.0);
    let a = Note {
        id: 51,
        start_tick: 100,
        end_tick: 150,
        velocity: 30,
        track: 0,
    };
    let b = Note {
        id: 52,
        start_tick: 200,
        end_tick: 250,
        velocity: 100,
        track: 0,
    };
    let c = Note {
        id: 53,
        start_tick: 200,
        end_tick: 250,
        velocity: 60,
        track: 0,
    };
    let src = MockSource::new([(60, vec![a, b]), (64, vec![c])]);
    let mut selected = Selection::default();
    let pr_sel = empty_sel();
    let tracks = std::collections::HashSet::new();
    let start = egui::pos2(
        tick_screen_x(&panel, 220.0),
        velocity_screen_y(&panel, 70.0),
    );
    let end = egui::pos2(
        tick_screen_x(&panel, 150.0),
        velocity_screen_y(&panel, 120.0),
    );
    let _ = run_marquee(
        &ctx,
        press_mods(start, Default::default()),
        &mut panel,
        &src,
        &mut selected,
        &pr_sel,
        &tracks,
    );
    let _ = run_marquee(
        &ctx,
        vec![egui::Event::PointerMoved(end)],
        &mut panel,
        &src,
        &mut selected,
        &pr_sel,
        &tracks,
    );
    let _ = run_marquee(
        &ctx,
        release_mods(end, Default::default()),
        &mut panel,
        &src,
        &mut selected,
        &pr_sel,
        &tracks,
    );
    assert_eq!(
        selected.explicit_member_count(),
        Some(1),
        "反向矩形只选中 B"
    );
    assert!(selected.members_contains(52));
    assert!(!selected.members_contains(51) && !selected.members_contains(53));

    // SelectVertical：只按时间范围选，覆盖全部力度，选框贯穿面板高度。
    let mut selected = Selection::default();
    let start = egui::pos2(
        tick_screen_x(&panel, 220.0),
        velocity_screen_y(&panel, 70.0),
    );
    let end = egui::pos2(
        tick_screen_x(&panel, 150.0),
        velocity_screen_y(&panel, 20.0),
    );
    let mut run = |events: Vec<egui::Event>, selected: &mut Selection| {
        run_marquee_full(
            &ctx,
            events,
            &mut panel,
            &[],
            Some(&src),
            &[true; 4],
            &[],
            Some(0),
            Tool::SelectVertical,
            selected,
            &pr_sel,
            &tracks,
            0,
            0,
            0,
        )
    };
    let _ = run(press_mods(start, Default::default()), &mut selected);
    let drag = run(vec![egui::Event::PointerMoved(end)], &mut selected);
    let rect = drag.marquee_rect.expect("SelectVertical 应显示选框");
    assert_eq!((rect.min.y, rect.max.y), (0.0, 80.0));
    let _ = run(release_mods(end, Default::default()), &mut selected);
    assert_eq!(selected.explicit_member_count(), Some(2));
    assert!(selected.members_contains(52) && selected.members_contains(53));
    assert!(!selected.members_contains(51));
}

#[test]
fn marquee_blank_click_clears_and_modified_click_keeps() {
    let ctx = egui::Context::default();
    let mut panel = velocity_panel(80.0, 1.0, 60.0, 0.0, 1.0, 0.0);
    let a = Note {
        id: 61,
        start_tick: 100,
        end_tick: 150,
        velocity: 40,
        track: 0,
    };
    let src = MockSource::key60(vec![a]);
    let mut selected = Selection::default();
    selected.add_rect_track(100, 151, 60, 60, 0, 0);
    selected.set_members([61]);
    let pr_sel = empty_sel();
    let tracks = std::collections::HashSet::new();
    let blank = egui::pos2(
        tick_screen_x(&panel, 400.0),
        velocity_screen_y(&panel, 64.0),
    );
    // 修饰键点击空白不清空
    let _ = run_marquee(
        &ctx,
        press_mods(blank, egui::Modifiers::SHIFT),
        &mut panel,
        &src,
        &mut selected,
        &pr_sel,
        &tracks,
    );
    let _ = run_marquee(
        &ctx,
        release_mods(blank, egui::Modifiers::SHIFT),
        &mut panel,
        &src,
        &mut selected,
        &pr_sel,
        &tracks,
    );
    assert!(selected.members_contains(61), "Shift 点击空白不清空选区");
    let _ = run_marquee(
        &ctx,
        press_mods(blank, egui::Modifiers::COMMAND),
        &mut panel,
        &src,
        &mut selected,
        &pr_sel,
        &tracks,
    );
    let _ = run_marquee(
        &ctx,
        release_mods(blank, egui::Modifiers::COMMAND),
        &mut panel,
        &src,
        &mut selected,
        &pr_sel,
        &tracks,
    );
    assert!(selected.members_contains(61), "Cmd 点击空白不清空选区");
    // 普通空白单击清空
    let _ = run_marquee(
        &ctx,
        press_mods(blank, Default::default()),
        &mut panel,
        &src,
        &mut selected,
        &pr_sel,
        &tracks,
    );
    let out = run_marquee(
        &ctx,
        release_mods(blank, Default::default()),
        &mut panel,
        &src,
        &mut selected,
        &pr_sel,
        &tracks,
    );
    assert_eq!(out.marquee_rect, None, "单击不显示选框");
    assert!(selected.rects.is_empty() && !selected.has_explicit_members());

    // 空白拖动框选没有命中任何音符：写入显式空成员集，不能退回“未指定成员”。
    let empty_start = egui::pos2(
        tick_screen_x(&panel, 350.0),
        velocity_screen_y(&panel, 70.0),
    );
    let empty_end = egui::pos2(
        tick_screen_x(&panel, 450.0),
        velocity_screen_y(&panel, 55.0),
    );
    let _ = run_marquee(
        &ctx,
        press_mods(empty_start, Default::default()),
        &mut panel,
        &src,
        &mut selected,
        &pr_sel,
        &tracks,
    );
    let _ = run_marquee(
        &ctx,
        vec![egui::Event::PointerMoved(empty_end)],
        &mut panel,
        &src,
        &mut selected,
        &pr_sel,
        &tracks,
    );
    let _ = run_marquee(
        &ctx,
        release_mods(empty_end, Default::default()),
        &mut panel,
        &src,
        &mut selected,
        &pr_sel,
        &tracks,
    );
    assert_eq!(selected.explicit_member_count(), Some(0));
    assert!(selected.has_explicit_members());
    assert!(selected.rects.is_empty());
}

#[test]
fn marquee_modifiers_add_cmd_add_and_shift_cmd_subtract() {
    let ctx = egui::Context::default();
    let mut panel = velocity_panel(80.0, 1.0, 60.0, 0.0, 1.0, 0.0);
    let a = Note {
        id: 71,
        start_tick: 100,
        end_tick: 150,
        velocity: 40,
        track: 0,
    };
    let b = Note {
        id: 72,
        start_tick: 300,
        end_tick: 350,
        velocity: 40,
        track: 0,
    };
    let c = Note {
        id: 73,
        start_tick: 300,
        end_tick: 350,
        velocity: 100,
        track: 0,
    };
    let src = MockSource::key60(vec![a, b, c]);
    let pr_sel = empty_sel();
    let tracks = std::collections::HashSet::new();
    let a_start = egui::pos2(tick_screen_x(&panel, 80.0), velocity_screen_y(&panel, 45.0));
    let a_end = egui::pos2(
        tick_screen_x(&panel, 120.0),
        velocity_screen_y(&panel, 35.0),
    );
    let b_start = egui::pos2(
        tick_screen_x(&panel, 280.0),
        velocity_screen_y(&panel, 45.0),
    );
    let b_end = egui::pos2(
        tick_screen_x(&panel, 320.0),
        velocity_screen_y(&panel, 35.0),
    );
    let c_start = egui::pos2(
        tick_screen_x(&panel, 280.0),
        velocity_screen_y(&panel, 105.0),
    );
    let c_end = egui::pos2(
        tick_screen_x(&panel, 320.0),
        velocity_screen_y(&panel, 95.0),
    );
    let all_start = egui::pos2(
        tick_screen_x(&panel, 50.0),
        velocity_screen_y(&panel, 120.0),
    );
    let all_end = egui::pos2(
        tick_screen_x(&panel, 400.0),
        velocity_screen_y(&panel, 20.0),
    );
    let mut selected = Selection::default();
    let mut drag_marquee =
        |selected: &mut Selection, start: egui::Pos2, end: egui::Pos2, mods: egui::Modifiers| {
            let _ = run_marquee(
                &ctx,
                press_mods(start, mods),
                &mut panel,
                &src,
                selected,
                &pr_sel,
                &tracks,
            );
            let _ = run_marquee(
                &ctx,
                vec![egui::Event::PointerMoved(end)],
                &mut panel,
                &src,
                selected,
                &pr_sel,
                &tracks,
            );
            let _ = run_marquee(
                &ctx,
                release_mods(end, mods),
                &mut panel,
                &src,
                selected,
                &pr_sel,
                &tracks,
            );
        };
    drag_marquee(&mut selected, a_start, a_end, Default::default());
    assert_eq!(selected.explicit_member_count(), Some(1));
    assert!(selected.members_contains(71));

    drag_marquee(&mut selected, b_start, b_end, egui::Modifiers::SHIFT);
    assert_eq!(selected.explicit_member_count(), Some(2));
    assert!(selected.members_contains(71) && selected.members_contains(72));

    drag_marquee(&mut selected, c_start, c_end, egui::Modifiers::COMMAND);
    assert_eq!(selected.explicit_member_count(), Some(3));
    assert!(selected.members_contains(73));

    let subtract = egui::Modifiers {
        shift: true,
        command: true,
        ..Default::default()
    };
    drag_marquee(&mut selected, b_start, b_end, subtract);
    assert_eq!(selected.explicit_member_count(), Some(2));
    assert!(!selected.members_contains(72));
    assert!(selected.members_contains(71) && selected.members_contains(73));

    // 全减空：区分“显式空成员集”与未指定成员。
    drag_marquee(&mut selected, all_start, all_end, subtract);
    assert_eq!(selected.explicit_member_count(), Some(0));
    assert!(selected.has_explicit_members());
    assert!(selected.rects.is_empty(), "减空后不保留宽扫描矩形");
}

#[test]
fn marquee_respects_scroll_zoom_and_velocity_axis_extremes() {
    let ctx = egui::Context::default();
    // ppu=2、水平 scroll=200；value_zoom=2、value_scroll=30。
    let mut panel = velocity_panel(100.0, 2.0, 60.0, 200.0, 2.0, 30.0);
    let a = Note {
        id: 81,
        start_tick: 400,
        end_tick: 450,
        velocity: 60,
        track: 0,
    };
    let b = Note {
        id: 82,
        start_tick: 300,
        end_tick: 350,
        velocity: 60,
        track: 0,
    };
    let c = Note {
        id: 83,
        start_tick: 400,
        end_tick: 450,
        velocity: 50,
        track: 0,
    };
    let src = MockSource::new([(60, vec![b, a]), (64, vec![c])]);
    let mut selected = Selection::default();
    let pr_sel = empty_sel();
    let tracks = std::collections::HashSet::new();
    let start = egui::pos2(
        tick_screen_x(&panel, 380.0),
        velocity_screen_y(&panel, 65.0),
    );
    let end = egui::pos2(
        tick_screen_x(&panel, 420.0),
        velocity_screen_y(&panel, 55.0),
    );
    assert!((start.x - (60.0 + 380.0 * 2.0 - 200.0)).abs() < 0.01);
    let _ = run_marquee(
        &ctx,
        press_mods(start, Default::default()),
        &mut panel,
        &src,
        &mut selected,
        &pr_sel,
        &tracks,
    );
    let _ = run_marquee(
        &ctx,
        vec![egui::Event::PointerMoved(end)],
        &mut panel,
        &src,
        &mut selected,
        &pr_sel,
        &tracks,
    );
    let _ = run_marquee(
        &ctx,
        release_mods(end, Default::default()),
        &mut panel,
        &src,
        &mut selected,
        &pr_sel,
        &tracks,
    );
    assert_eq!(selected.explicit_member_count(), Some(1));
    assert!(selected.members_contains(81), "滚动缩放后只选中 A");

    // 力度 1/127：分别在其真实圆点位置框选。
    let mut panel = velocity_panel(80.0, 1.0, 0.0, 0.0, 1.0, 0.0);
    let low = Note {
        id: 84,
        start_tick: 100,
        end_tick: 150,
        velocity: 1,
        track: 0,
    };
    let high = Note {
        id: 85,
        start_tick: 100,
        end_tick: 150,
        velocity: 127,
        track: 0,
    };
    let ext_src = MockSource::new([(60, vec![low]), (64, vec![high])]);
    let mut selected = Selection::default();
    let pr_sel = empty_sel();
    let tracks = std::collections::HashSet::new();
    let start = egui::pos2(tick_screen_x(&panel, 80.0), velocity_screen_y(&panel, 10.0));
    let end = egui::pos2(tick_screen_x(&panel, 120.0), 79.5);
    let _ = run_marquee(
        &ctx,
        press_mods(start, Default::default()),
        &mut panel,
        &ext_src,
        &mut selected,
        &pr_sel,
        &tracks,
    );
    let _ = run_marquee(
        &ctx,
        vec![egui::Event::PointerMoved(end)],
        &mut panel,
        &ext_src,
        &mut selected,
        &pr_sel,
        &tracks,
    );
    let _ = run_marquee(
        &ctx,
        release_mods(end, Default::default()),
        &mut panel,
        &ext_src,
        &mut selected,
        &pr_sel,
        &tracks,
    );
    assert_eq!(selected.explicit_member_count(), Some(1));
    assert!(selected.members_contains(84), "应选中 velocity=1");
    let mut selected = Selection::default();
    let start = egui::pos2(tick_screen_x(&panel, 80.0), 0.5);
    let end = egui::pos2(
        tick_screen_x(&panel, 120.0),
        velocity_screen_y(&panel, 110.0),
    );
    let _ = run_marquee(
        &ctx,
        press_mods(start, Default::default()),
        &mut panel,
        &ext_src,
        &mut selected,
        &pr_sel,
        &tracks,
    );
    let _ = run_marquee(
        &ctx,
        vec![egui::Event::PointerMoved(end)],
        &mut panel,
        &ext_src,
        &mut selected,
        &pr_sel,
        &tracks,
    );
    let _ = run_marquee(
        &ctx,
        release_mods(end, Default::default()),
        &mut panel,
        &ext_src,
        &mut selected,
        &pr_sel,
        &tracks,
    );
    assert_eq!(selected.explicit_member_count(), Some(1));
    assert!(selected.members_contains(85), "应选中 velocity=127");
}

#[test]
fn marquee_respects_active_track_lock_visibility_and_key_range() {
    let ctx = egui::Context::default();
    let mut panel = velocity_panel(80.0, 1.0, 60.0, 0.0, 1.0, 0.0);
    let a = Note {
        id: 91,
        start_tick: 100,
        end_tick: 150,
        velocity: 40,
        track: 0,
    };
    let b = Note {
        id: 92,
        start_tick: 100,
        end_tick: 150,
        velocity: 40,
        track: 1,
    };
    let k60 = Note {
        id: 93,
        start_tick: 100,
        end_tick: 150,
        velocity: 40,
        track: 0,
    };
    let k64 = Note {
        id: 94,
        start_tick: 100,
        end_tick: 150,
        velocity: 40,
        track: 0,
    };
    let src = MockSource::new([(60, vec![a, k60]), (64, vec![k64]), (70, vec![b])]);
    let pr_sel = empty_sel();
    let tracks = std::collections::HashSet::new();
    let start = egui::pos2(tick_screen_x(&panel, 80.0), velocity_screen_y(&panel, 45.0));
    let end = egui::pos2(
        tick_screen_x(&panel, 120.0),
        velocity_screen_y(&panel, 35.0),
    );
    let mut run_track =
        |selected: &mut Selection, visible: &[bool], locked: &[bool], active: Option<u16>| {
            let _ = run_marquee_full(
                &ctx,
                press_mods(start, Default::default()),
                &mut panel,
                &[],
                Some(&src),
                visible,
                locked,
                active,
                Tool::Select,
                selected,
                &pr_sel,
                &tracks,
                0,
                0,
                0,
            );
            let _ = run_marquee_full(
                &ctx,
                vec![egui::Event::PointerMoved(end)],
                &mut panel,
                &[],
                Some(&src),
                visible,
                locked,
                active,
                Tool::Select,
                selected,
                &pr_sel,
                &tracks,
                0,
                0,
                0,
            );
            run_marquee_full(
                &ctx,
                release_mods(end, Default::default()),
                &mut panel,
                &[],
                Some(&src),
                visible,
                locked,
                active,
                Tool::Select,
                selected,
                &pr_sel,
                &tracks,
                0,
                0,
                0,
            )
        };
    // 活动轨 1：只选中轨 1 的 B，不误伤轨 0。
    let mut selected = Selection::default();
    let _ = run_track(&mut selected, &[true, true], &[], Some(1));
    assert_eq!(selected.explicit_member_count(), Some(1));
    assert!(selected.members_contains(92));
    // 锁定轨：不产生选区。
    let mut selected = Selection::default();
    let _ = run_track(&mut selected, &[true, true], &[false, true], Some(1));
    assert!(!selected.has_explicit_members() && selected.rects.is_empty());
    // 隐藏活动轨：不产生选区。
    let mut selected = Selection::default();
    let _ = run_track(&mut selected, &[true, false], &[], Some(1));
    assert!(!selected.has_explicit_members() && selected.rects.is_empty());
    // 无可编辑目标：不产生选区。
    let mut selected = Selection::default();
    let _ = run_track(&mut selected, &[true, true], &[], None);
    assert!(!selected.has_explicit_members() && selected.rects.is_empty());
    // 可编辑键限制：只允许 key60，key64 不入选。
    let mut min_model_sel = Selection::default();
    let mut keys = yinhe_types::KeySet::EMPTY;
    keys.insert(60);
    min_model_sel.set_editable_keys(Some(keys));
    let mut selected = min_model_sel;
    let _ = run_track(&mut selected, &[true; 4], &[], Some(0));
    assert!(selected.members_contains(91));
    assert!(selected.members_contains(93));
    assert!(!selected.members_contains(94), "隐藏键不应进入选区");
}

#[test]
fn pr_selection_to_am_and_multiple_panels_share_same_members() {
    let ctx = egui::Context::default();
    let panel0 = velocity_panel(80.0, 1.0, 0.0, 0.0, 1.0, 0.0);
    let mut panel1 = velocity_panel(80.0, 1.0, 0.0, 0.0, 1.0, 0.0);
    let a = Note {
        id: 111,
        start_tick: 100,
        end_tick: 150,
        velocity: 40,
        track: 0,
    };
    let c = Note {
        id: 112,
        start_tick: 100,
        end_tick: 150,
        velocity: 40,
        track: 0,
    };
    let src = MockSource::new([(60, vec![a]), (64, vec![c])]);
    let pr_sel = empty_sel();
    let tracks = std::collections::HashSet::new();
    // PR 仅按 key60 选框 -> 物化 A；AM 面板高亮也只应包含 A。
    let mut selected = Selection::default();
    selected.add_rect_track(0, 201, 60, 60, 0, 0);
    selected.materialize_pending(&src);
    let mut bars = Vec::new();
    yinhe_wgpu::build_selected_velocity_bars(
        &mut bars, 800.0, &src, &panel0, &[true; 4], &selected,
    );
    let dots: Vec<_> = bars
        .iter()
        .filter(|b| b.reserved & 4 != 0 && b.key() != 0)
        .collect();
    assert_eq!(dots.len(), 1);
    assert_eq!(dots[0].key(), 60);

    // 面板 1 加选 C：共享同一 Selection，面板 0 也能渲染两个选中圆点。
    let start = egui::pos2(
        tick_screen_x(&panel1, 80.0),
        velocity_screen_y(&panel1, 50.0),
    );
    let end = egui::pos2(
        tick_screen_x(&panel1, 120.0),
        velocity_screen_y(&panel1, 30.0),
    );
    let _ = run_marquee_full(
        &ctx,
        press_mods(start, egui::Modifiers::SHIFT),
        &mut panel1,
        &[],
        Some(&src),
        &[true; 4],
        &[],
        Some(0),
        Tool::Select,
        &mut selected,
        &pr_sel,
        &tracks,
        0,
        0,
        1,
    );
    let _ = run_marquee_full(
        &ctx,
        vec![egui::Event::PointerMoved(end)],
        &mut panel1,
        &[],
        Some(&src),
        &[true; 4],
        &[],
        Some(0),
        Tool::Select,
        &mut selected,
        &pr_sel,
        &tracks,
        0,
        0,
        1,
    );
    let _ = run_marquee_full(
        &ctx,
        release_mods(end, egui::Modifiers::SHIFT),
        &mut panel1,
        &[],
        Some(&src),
        &[true; 4],
        &[],
        Some(0),
        Tool::Select,
        &mut selected,
        &pr_sel,
        &tracks,
        0,
        0,
        1,
    );
    assert_eq!(selected.explicit_member_count(), Some(2));
    assert!(selected.members_contains(111) && selected.members_contains(112));
    let mut bars0 = Vec::new();
    yinhe_wgpu::build_selected_velocity_bars(
        &mut bars0, 800.0, &src, &panel0, &[true; 4], &selected,
    );
    let mut bars1 = Vec::new();
    yinhe_wgpu::build_selected_velocity_bars(
        &mut bars1, 800.0, &src, &panel1, &[true; 4], &selected,
    );
    let dots = |bars: &[VelocityBarInstance]| {
        bars.iter()
            .filter(|b| b.reserved & 4 != 0 && b.key() != 0)
            .count()
    };
    assert_eq!(dots(&bars0), 2, "面板 0 应同步显示面板 1 加选的成员");
    assert_eq!(dots(&bars1), 2);
}

#[test]
fn marquee_then_group_drag_modifies_only_selected_target_track() {
    let ctx = egui::Context::default();
    let mut panel = velocity_panel(80.0, 1.0, 0.0, 0.0, 1.0, 0.0);
    let a = Note {
        id: 121,
        start_tick: 100,
        end_tick: 150,
        velocity: 40,
        track: 0,
    };
    let c = Note {
        id: 122,
        start_tick: 300,
        end_tick: 380,
        velocity: 40,
        track: 0,
    };
    let bystander = Note {
        id: 123,
        start_tick: 700,
        end_tick: 750,
        velocity: 40,
        track: 0,
    };
    let other_vel = Note {
        id: 124,
        start_tick: 100,
        end_tick: 150,
        velocity: 100,
        track: 0,
    };
    let other_track = Note {
        id: 125,
        start_tick: 100,
        end_tick: 150,
        velocity: 40,
        track: 1,
    };
    let mut notes60 = vec![a, other_track, other_vel, bystander];
    notes60.sort_by_key(|n| n.start_tick);
    let src = MockSource::new([(60, notes60), (64, vec![c])]);
    let pr_sel = empty_sel();
    let tracks = std::collections::HashSet::new();
    let mut selected = Selection::default();
    let start = egui::pos2(tick_screen_x(&panel, 80.0), velocity_screen_y(&panel, 50.0));
    let end = egui::pos2(
        tick_screen_x(&panel, 340.0),
        velocity_screen_y(&panel, 30.0),
    );
    let _ = run_marquee(
        &ctx,
        press_mods(start, Default::default()),
        &mut panel,
        &src,
        &mut selected,
        &pr_sel,
        &tracks,
    );
    let _ = run_marquee(
        &ctx,
        vec![egui::Event::PointerMoved(end)],
        &mut panel,
        &src,
        &mut selected,
        &pr_sel,
        &tracks,
    );
    let _ = run_marquee(
        &ctx,
        release_mods(end, Default::default()),
        &mut panel,
        &src,
        &mut selected,
        &pr_sel,
        &tracks,
    );
    assert_eq!(selected.explicit_member_count(), Some(2));
    assert!(selected.members_contains(121) && selected.members_contains(122));
    assert!(!selected.members_contains(125), "跨轨对象不入选");

    let press_pos = egui::pos2(
        tick_screen_x(&panel, 100.0),
        velocity_screen_y(&panel, 40.0),
    );
    let drag_pos = egui::pos2(press_pos.x, velocity_screen_y(&panel, 60.0));
    let _ = run_marquee(
        &ctx,
        press_mods(press_pos, Default::default()),
        &mut panel,
        &src,
        &mut selected,
        &pr_sel,
        &tracks,
    );
    let drag = run_marquee(
        &ctx,
        vec![egui::Event::PointerMoved(drag_pos)],
        &mut panel,
        &src,
        &mut selected,
        &pr_sel,
        &tracks,
    );
    assert_eq!(drag.marquee_rect, None, "按在可操作圆点上不启动框选");
    let preview = drag.preview.expect("组拖应有预览");
    assert_eq!(preview.markers.len(), 2, "预览只含选中目标轨成员");
    assert!(preview.world.is_empty());
    let release = run_marquee(
        &ctx,
        release_mods(drag_pos, Default::default()),
        &mut panel,
        &src,
        &mut selected,
        &pr_sel,
        &tracks,
    );
    let release_preview = release.preview.expect("松手帧保留提交预览");
    assert_eq!(release_preview.markers.len(), 2);
    assert_eq!(release_preview.world.len(), 2);
    assert_eq!(release.edits.len(), 2);
    let ids: std::collections::HashSet<u32> = release.edits.iter().map(|(_, id)| *id).collect();
    assert_eq!(ids, [121u32, 122].into_iter().collect());
    for (edit, _) in &release.edits {
        assert_eq!(edit.track, 0);
        assert_eq!(edit.velocity, 60);
    }
}

#[test]
fn marquee_selection_survives_undo_redo_and_scroll_zoom() {
    use std::sync::Arc;
    use yinhe_core::{NoteEvent, TrackData, YinModel};
    use yinhe_editor_core::document::Document;

    let ctx = egui::Context::default();
    let mut panel = velocity_panel(80.0, 1.0, 0.0, 0.0, 1.0, 0.0);
    let mut model = YinModel {
        tracks: vec![Arc::new(TrackData::new(0, 0))],
        ..Default::default()
    };
    model.load_track_notes(vec![vec![
        NoteEvent {
            id: 0,
            start_tick: 100,
            end_tick: 150,
            key: 60,
            velocity: 40,
        },
        NoteEvent {
            id: 0,
            start_tick: 300,
            end_tick: 380,
            key: 64,
            velocity: 40,
        },
        NoteEvent {
            id: 0,
            start_tick: 700,
            end_tick: 750,
            key: 60,
            velocity: 40,
        },
    ]]);
    model.rebuild();
    let mut doc = Document::empty();
    doc.data.model = Arc::new(model);
    let model_arc = doc.data.model.clone();
    let id_at = |model: &YinModel, key: u8, tick: u32| -> u32 {
        model.notes[key as usize]
            .range(tick, tick + 1)
            .next()
            .expect("音符")
            .id
    };
    let ids = (
        id_at(&model_arc, 60, 100),
        id_at(&model_arc, 64, 300),
        id_at(&model_arc, 60, 700),
    );
    let pr_sel = empty_sel();
    let tracks = std::collections::HashSet::new();
    let start = egui::pos2(tick_screen_x(&panel, 80.0), velocity_screen_y(&panel, 50.0));
    let end = egui::pos2(
        tick_screen_x(&panel, 340.0),
        velocity_screen_y(&panel, 30.0),
    );
    let _ = run_marquee_full(
        &ctx,
        press_mods(start, Default::default()),
        &mut panel,
        &[],
        Some(model_arc.as_ref()),
        &[true; 4],
        &[],
        Some(0),
        Tool::Select,
        &mut doc.edit.selected,
        &pr_sel,
        &tracks,
        0,
        0,
        0,
    );
    let _ = run_marquee_full(
        &ctx,
        vec![egui::Event::PointerMoved(end)],
        &mut panel,
        &[],
        Some(model_arc.as_ref()),
        &[true; 4],
        &[],
        Some(0),
        Tool::Select,
        &mut doc.edit.selected,
        &pr_sel,
        &tracks,
        0,
        0,
        0,
    );
    let _ = run_marquee_full(
        &ctx,
        release_mods(end, Default::default()),
        &mut panel,
        &[],
        Some(model_arc.as_ref()),
        &[true; 4],
        &[],
        Some(0),
        Tool::Select,
        &mut doc.edit.selected,
        &pr_sel,
        &tracks,
        0,
        0,
        0,
    );
    assert_eq!(doc.edit.selected.explicit_member_count(), Some(2));
    assert!(doc.edit.selected.members_contains(ids.0));
    assert!(doc.edit.selected.members_contains(ids.1));
    assert!(!doc.edit.selected.members_contains(ids.2));

    // 框选后直接组拖 + 文档 undo/redo。
    let press_pos = egui::pos2(
        tick_screen_x(&panel, 100.0),
        velocity_screen_y(&panel, 40.0),
    );
    let drag_pos = egui::pos2(press_pos.x, velocity_screen_y(&panel, 60.0));
    let touch = model_arc.clone();
    let _ = run_marquee_full(
        &ctx,
        press_mods(press_pos, Default::default()),
        &mut panel,
        &[],
        Some(touch.as_ref()),
        &[true; 4],
        &[],
        Some(0),
        Tool::Select,
        &mut doc.edit.selected,
        &pr_sel,
        &tracks,
        0,
        0,
        0,
    );
    let _ = run_marquee_full(
        &ctx,
        vec![egui::Event::PointerMoved(drag_pos)],
        &mut panel,
        &[],
        Some(touch.as_ref()),
        &[true; 4],
        &[],
        Some(0),
        Tool::Select,
        &mut doc.edit.selected,
        &pr_sel,
        &tracks,
        0,
        0,
        0,
    );
    let release = run_marquee_full(
        &ctx,
        release_mods(drag_pos, Default::default()),
        &mut panel,
        &[],
        Some(touch.as_ref()),
        &[true; 4],
        &[],
        Some(0),
        Tool::Select,
        &mut doc.edit.selected,
        &pr_sel,
        &tracks,
        0,
        0,
        0,
    );
    assert_eq!(release.edits.len(), 2);
    let before = doc.capture_snapshot();
    let action = doc
        .set_notes_velocity_by_id(&release.edits)
        .expect("组拖应产生一次历史");
    doc.push_undo(action, "力度", before);
    let vel = |doc: &Document, key: u8, tick: u32| {
        doc.data.model.notes[key as usize]
            .range(tick, tick + 1)
            .next()
            .expect("音符")
            .velocity
    };
    assert_eq!(vel(&doc, 60, 100), 60);
    assert_eq!(vel(&doc, 64, 300), 60);
    assert_eq!(vel(&doc, 60, 700), 40, "旁观者不变");
    assert!(doc.undo(), "undo 应恢复原力度");
    assert_eq!(vel(&doc, 60, 100), 40);
    assert_eq!(vel(&doc, 64, 300), 40);
    assert_eq!(doc.edit.selected.explicit_member_count(), Some(2));
    assert!(doc.edit.selected.members_contains(ids.0));
    assert!(doc.edit.selected.members_contains(ids.1));
    assert!(doc.redo(), "redo 应重放新力度");
    assert_eq!(vel(&doc, 60, 100), 60);
    assert_eq!(vel(&doc, 64, 300), 60);
    assert_eq!(doc.edit.selected.explicit_member_count(), Some(2));

    // Undo/Redo 后连续滚动、缩放，选区与当前力度仍一致，不出现旧层残留。
    for (scroll_x, zoom, scroll_y) in [(0.0f64, 1.0f32, 0.0f32), (80.0, 2.0, 30.0)] {
        panel.base.scroll_x = scroll_x;
        panel.value_zoom = zoom;
        panel.value_scroll = scroll_y;
        let _ = run_marquee_full(
            &ctx,
            Vec::new(),
            &mut panel,
            &[],
            Some(model_arc.as_ref()),
            &[true; 4],
            &[],
            Some(0),
            Tool::Select,
            &mut doc.edit.selected,
            &pr_sel,
            &tracks,
            0,
            0,
            0,
        );
        assert_eq!(doc.edit.selected.explicit_member_count(), Some(2));
        let mut bars = Vec::new();
        yinhe_wgpu::build_selected_velocity_bars(
            &mut bars,
            800.0,
            doc.data.model.as_ref(),
            &panel,
            &[true; 4],
            &doc.edit.selected,
        );
        let dots: Vec<_> = bars
            .iter()
            .filter(|b| b.reserved & 4 != 0 && b.key() != 0)
            .collect();
        assert_eq!(dots.len(), 2, "两个选中圆点；横线不重复计数");
        assert!(dots.iter().all(|b| b.velocity() == 60));
    }
}

#[test]
fn marquee_cancels_on_escape_doc_revision_tool_and_target_change() {
    let ctx = egui::Context::default();
    let mut panel = velocity_panel(80.0, 1.0, 0.0, 0.0, 1.0, 0.0);
    let old = Note {
        id: 131,
        start_tick: 400,
        end_tick: 450,
        velocity: 64,
        track: 0,
    };
    let a = Note {
        id: 132,
        start_tick: 100,
        end_tick: 150,
        velocity: 40,
        track: 0,
    };
    let src = MockSource::new([(60, vec![a]), (64, vec![old])]);
    let pr_sel = empty_sel();
    let tracks = std::collections::HashSet::new();
    let start = egui::pos2(tick_screen_x(&panel, 80.0), velocity_screen_y(&panel, 50.0));
    let end = egui::pos2(
        tick_screen_x(&panel, 120.0),
        velocity_screen_y(&panel, 30.0),
    );
    let run = |events: Vec<egui::Event>,
               selected: &mut Selection,
               doc_id: u64,
               revision: u64,
               locked: &[bool],
               active: Option<u16>| {
        run_marquee_full(
            &ctx,
            events,
            &mut panel,
            &[],
            Some(&src),
            &[true; 4],
            locked,
            active,
            Tool::Select,
            selected,
            &pr_sel,
            &tracks,
            doc_id,
            revision,
            0,
        )
    };
    let seed = |selected: &mut Selection| {
        selected.add_rect_track(400, 451, 64, 64, 0, 0);
        selected.set_members([131]);
    };

    // Esc：不提交，旧选区原样保留。
    let mut selected = Selection::default();
    seed(&mut selected);
    let old_hash = selected.state_hash();
    let mut run = run;
    let _ = run(
        press_mods(start, Default::default()),
        &mut selected,
        0,
        0,
        &[],
        Some(0),
    );
    let _ = run(
        vec![egui::Event::PointerMoved(end)],
        &mut selected,
        0,
        0,
        &[],
        Some(0),
    );
    crate::escape::request(&ctx);
    let cancelled = run(
        vec![egui::Event::PointerMoved(end)],
        &mut selected,
        0,
        0,
        &[],
        Some(0),
    );
    assert_eq!(cancelled.marquee_rect, None);
    assert_eq!(selected.state_hash(), old_hash, "Esc 后旧选区恢复");
    let _ = run(
        release_mods(end, Default::default()),
        &mut selected,
        0,
        0,
        &[],
        Some(0),
    );
    assert_eq!(selected.state_hash(), old_hash);

    // 文档切换：旧手势不得写入新文档。
    let mut selected = Selection::default();
    seed(&mut selected);
    let old_hash = selected.state_hash();
    let _ = run(
        press_mods(start, Default::default()),
        &mut selected,
        0,
        0,
        &[],
        Some(0),
    );
    let _ = run(
        vec![egui::Event::PointerMoved(end)],
        &mut selected,
        0,
        0,
        &[],
        Some(0),
    );
    let switched = run(
        vec![egui::Event::PointerMoved(end)],
        &mut selected,
        1,
        0,
        &[],
        Some(0),
    );
    assert_eq!(switched.marquee_rect, None);
    let _ = run(
        release_mods(end, Default::default()),
        &mut selected,
        1,
        0,
        &[],
        Some(0),
    );
    assert_eq!(selected.state_hash(), old_hash);

    // 文档 revision 变化（Undo/重载等）：取消旧手势。
    let mut selected = Selection::default();
    seed(&mut selected);
    let old_hash = selected.state_hash();
    let _ = run(
        press_mods(start, Default::default()),
        &mut selected,
        0,
        0,
        &[],
        Some(0),
    );
    let _ = run(
        vec![egui::Event::PointerMoved(end)],
        &mut selected,
        0,
        0,
        &[],
        Some(0),
    );
    let changed = run(
        vec![egui::Event::PointerMoved(end)],
        &mut selected,
        0,
        7,
        &[],
        Some(0),
    );
    assert_eq!(changed.marquee_rect, None);
    let _ = run(
        release_mods(end, Default::default()),
        &mut selected,
        0,
        7,
        &[],
        Some(0),
    );
    assert_eq!(selected.state_hash(), old_hash);

    // 拖拽中目标轨锁定：取消，不写入。
    let mut selected = Selection::default();
    seed(&mut selected);
    let old_hash = selected.state_hash();
    let _ = run(
        press_mods(start, Default::default()),
        &mut selected,
        0,
        0,
        &[],
        Some(0),
    );
    let _ = run(
        vec![egui::Event::PointerMoved(end)],
        &mut selected,
        0,
        0,
        &[],
        Some(0),
    );
    let locked = run(
        vec![egui::Event::PointerMoved(end)],
        &mut selected,
        0,
        0,
        &[true],
        Some(0),
    );
    assert_eq!(locked.marquee_rect, None);
    let _ = run(
        release_mods(end, Default::default()),
        &mut selected,
        0,
        0,
        &[true],
        Some(0),
    );
    assert_eq!(selected.state_hash(), old_hash);

    // 工具切换（show_panels 清理手势）：松手也不写入。
    let mut selected = Selection::default();
    seed(&mut selected);
    let old_hash = selected.state_hash();
    let _ = run(
        press_mods(start, Default::default()),
        &mut selected,
        0,
        0,
        &[],
        Some(0),
    );
    let _ = run(
        vec![egui::Event::PointerMoved(end)],
        &mut selected,
        0,
        0,
        &[],
        Some(0),
    );
    {
        let raw = egui::RawInput::default();
        let _ = ctx.run_ui(raw, |ui| clear_marquee_gesture(ui, 0));
    }
    let _ = run(
        release_mods(end, Default::default()),
        &mut selected,
        0,
        0,
        &[],
        Some(0),
    );
    assert_eq!(selected.state_hash(), old_hash);

    // 面板关闭/切页跳过若干帧后重开：迟到的松手不得提交旧手势。
    let mut selected = Selection::default();
    seed(&mut selected);
    let old_hash = selected.state_hash();
    let _ = run(
        press_mods(start, Default::default()),
        &mut selected,
        0,
        0,
        &[],
        Some(0),
    );
    let _ = run(
        vec![egui::Event::PointerMoved(end)],
        &mut selected,
        0,
        0,
        &[],
        Some(0),
    );
    {
        let raw = egui::RawInput::default();
        let _ = ctx.run_ui(raw, |_ui| {});
    }
    let _ = run(
        release_mods(end, Default::default()),
        &mut selected,
        0,
        0,
        &[],
        Some(0),
    );
    assert_eq!(selected.state_hash(), old_hash);
}

#[test]
fn marquee_auto_scrolls_time_axis_at_edges() {
    let ctx = egui::Context::default();
    let mut panel = velocity_panel(80.0, 1.0, 0.0, 0.0, 1.0, 0.0);
    let a = Note {
        id: 141,
        start_tick: 100,
        end_tick: 150,
        velocity: 40,
        track: 0,
    };
    let src = MockSource::key60(vec![a]);
    let pr_sel = empty_sel();
    let tracks = std::collections::HashSet::new();
    let mut selected = Selection::default();
    let press = egui::pos2(300.0, velocity_screen_y(&panel, 64.0));
    let near_right = egui::pos2(796.0, press.y);
    let _ = run_marquee(
        &ctx,
        press_mods(press, Default::default()),
        &mut panel,
        &src,
        &mut selected,
        &pr_sel,
        &tracks,
    );
    let out = run_marquee(
        &ctx,
        vec![egui::Event::PointerMoved(near_right)],
        &mut panel,
        &src,
        &mut selected,
        &pr_sel,
        &tracks,
    );
    assert!(
        out.auto_scroll_x < 0.0,
        "拖到右缘应输出负 delta（panels 侧会增大 scroll_x 前进时间），实际 {}",
        out.auto_scroll_x
    );
    assert!(out.marquee_rect.is_some());
    let _ = run_marquee(
        &ctx,
        release_mods(near_right, Default::default()),
        &mut panel,
        &src,
        &mut selected,
        &pr_sel,
        &tracks,
    );

    let ctx = egui::Context::default();
    let mut selected = Selection::default();
    let near_left = egui::pos2(2.0, press.y);
    let _ = run_marquee(
        &ctx,
        press_mods(press, Default::default()),
        &mut panel,
        &src,
        &mut selected,
        &pr_sel,
        &tracks,
    );
    let out = run_marquee(
        &ctx,
        vec![egui::Event::PointerMoved(near_left)],
        &mut panel,
        &src,
        &mut selected,
        &pr_sel,
        &tracks,
    );
    assert!(
        out.auto_scroll_x > 0.0,
        "拖到左缘应输出正 delta（scroll_x 减小），实际 {}",
        out.auto_scroll_x
    );
    let _ = run_marquee(
        &ctx,
        release_mods(near_left, Default::default()),
        &mut panel,
        &src,
        &mut selected,
        &pr_sel,
        &tracks,
    );
}

/// 大选区：拖动期间不扫描全曲、不物化成员，松手一次性按身份构建位图。
#[test]
fn marquee_large_selection_drag_and_commit_workload() {
    use std::time::Instant;
    let ctx = egui::Context::default();
    let mut panel = velocity_panel(80.0, 1.0, 0.0, 0.0, 1.0, 0.0);
    const KEYS: usize = 100;
    const PER_KEY: usize = 1000;
    let mut buckets = Vec::with_capacity(KEYS);
    for key in 0..KEYS {
        let mut notes = Vec::with_capacity(PER_KEY);
        for i in 0..PER_KEY {
            let tick = i as u32;
            notes.push(Note {
                id: key as u32 * 10_000 + i as u32 + 1,
                start_tick: tick,
                end_tick: tick + 40,
                velocity: 30 + ((i % 3) as u8) * 30,
                track: 0,
            });
        }
        buckets.push((key as u8, notes));
    }
    let src = MockSource::new(buckets);
    let pr_sel = empty_sel();
    let tracks = std::collections::HashSet::new();
    let mut selected = Selection::default();
    let press = egui::pos2(99.0, velocity_screen_y(&panel, 110.0));
    let release = egui::pos2(601.0, velocity_screen_y(&panel, 20.0));
    let t = Instant::now();
    let _ = run_marquee(
        &ctx,
        press_mods(press, Default::default()),
        &mut panel,
        &src,
        &mut selected,
        &pr_sel,
        &tracks,
    );
    let t_press = t.elapsed().as_secs_f64() * 1000.0;
    let frames = 30usize;
    let mut max_drag_ms = 0.0f64;
    let mut drag_total_ms = 0.0f64;
    for f in 1..=frames {
        let x = press.x + (release.x - press.x) * f as f32 / frames as f32;
        let p = egui::pos2(
            x,
            press.y + (release.y - press.y) * f as f32 / frames as f32,
        );
        let t = Instant::now();
        let out = run_marquee(
            &ctx,
            vec![egui::Event::PointerMoved(p)],
            &mut panel,
            &src,
            &mut selected,
            &pr_sel,
            &tracks,
        );
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        max_drag_ms = max_drag_ms.max(ms);
        drag_total_ms += ms;
        assert!(out.marquee_rect.is_some());
        assert!(!selected.has_explicit_members(), "拖动帧不得物化大选区");
        assert!(selected.rects.is_empty(), "拖动帧不得构建选区矩形");
    }
    let t = Instant::now();
    let _ = run_marquee(
        &ctx,
        release_mods(release, Default::default()),
        &mut panel,
        &src,
        &mut selected,
        &pr_sel,
        &tracks,
    );
    let release_ms = t.elapsed().as_secs_f64() * 1000.0;
    // x ∈ [99, 601] 映射 tick 同区间（包含两端整数 tick）。
    let expected = KEYS as u64 * 503;
    assert_eq!(selected.explicit_member_count(), Some(expected));
    let approx_bitset_bytes = expected.div_ceil(8);
    println!(
        "[velocity_marquee_large] notes={} selected={} press_ms={t_press:.3} \
         drag_avg_ms={:.3} drag_max_ms={max_drag_ms:.3} release_ms={release_ms:.3} \
         bitset_bytes~={approx_bitset_bytes}",
        KEYS * PER_KEY,
        expected,
        drag_total_ms / frames as f64
    );
    // 松手后一次连续滚动/缩放帧不重复物化，选区成员保持。
    let hash = selected.state_hash();
    panel.base.scroll_x = 50.0;
    panel.value_zoom = 1.5;
    let out = run_marquee(
        &ctx,
        Vec::new(),
        &mut panel,
        &src,
        &mut selected,
        &pr_sel,
        &tracks,
    );
    assert!(out.marquee_rect.is_none());
    assert_eq!(selected.state_hash(), hash);
    assert_eq!(selected.explicit_member_count(), Some(expected));
}

#[test]
fn marquee_cancels_on_focus_loss() {
    let ctx = egui::Context::default();
    let mut panel = velocity_panel(80.0, 1.0, 0.0, 0.0, 1.0, 0.0);
    let old = Note {
        id: 135,
        start_tick: 400,
        end_tick: 450,
        velocity: 64,
        track: 0,
    };
    let a = Note {
        id: 136,
        start_tick: 100,
        end_tick: 150,
        velocity: 40,
        track: 0,
    };
    let src = MockSource::new([(60, vec![a]), (64, vec![old])]);
    let pr_sel = empty_sel();
    let tracks = std::collections::HashSet::new();
    let mut selected = Selection::default();
    selected.add_rect_track(400, 451, 64, 64, 0, 0);
    selected.set_members([135]);
    let old_hash = selected.state_hash();
    let start = egui::pos2(tick_screen_x(&panel, 80.0), velocity_screen_y(&panel, 50.0));
    let end = egui::pos2(
        tick_screen_x(&panel, 120.0),
        velocity_screen_y(&panel, 30.0),
    );
    let _ = run_marquee(
        &ctx,
        press_mods(start, Default::default()),
        &mut panel,
        &src,
        &mut selected,
        &pr_sel,
        &tracks,
    );
    let _ = run_marquee(
        &ctx,
        vec![egui::Event::PointerMoved(end)],
        &mut panel,
        &src,
        &mut selected,
        &pr_sel,
        &tracks,
    );
    let grid = grid_area_for(&panel);
    let panel_rect = panel_rect_for(&panel);
    let raw = egui::RawInput {
        focused: false,
        events: vec![egui::Event::PointerMoved(end)],
        ..Default::default()
    };
    let mut ui_out = ctx.run_ui(raw, |ui| {
        let _ = handle_velocity_marker_interaction(
            ui,
            grid,
            panel_rect,
            &mut panel,
            &[],
            Some(&src),
            &[true; 4],
            &[],
            Some(0),
            Tool::Select,
            &mut selected,
            &[[0.8, 0.8, 0.8, 1.0]],
            0,
            &pr_sel,
            &tracks,
            0,
            0,
        );
    });
    ui_out.textures_delta.clear();
    let _ = run_marquee(
        &ctx,
        release_mods(end, Default::default()),
        &mut panel,
        &src,
        &mut selected,
        &pr_sel,
        &tracks,
    );
    assert_eq!(selected.state_hash(), old_hash);
}
#[test]
fn marquee_add_subtract_materializes_rect_form_selection() {
    let ctx = egui::Context::default();
    let mut panel = velocity_panel(80.0, 1.0, 0.0, 0.0, 1.0, 0.0);
    let a = Note {
        id: 151,
        start_tick: 100,
        end_tick: 150,
        velocity: 40,
        track: 0,
    };
    let c = Note {
        id: 152,
        start_tick: 100,
        end_tick: 150,
        velocity: 40,
        track: 0,
    };
    let src = MockSource::new([(60, vec![a]), (64, vec![c])]);
    let pr_sel = empty_sel();
    let tracks = std::collections::HashSet::new();
    let start = egui::pos2(tick_screen_x(&panel, 80.0), velocity_screen_y(&panel, 50.0));
    let end = egui::pos2(
        tick_screen_x(&panel, 120.0),
        velocity_screen_y(&panel, 30.0),
    );
    // PR 矩形态（如全选）：key60 已有选区，成员尚未物化。
    let mut selected = Selection::default();
    selected.add_rect_track(0, 201, 60, 60, 0, 0);
    assert!(!selected.has_explicit_members());
    let mut run = |mods: egui::Modifiers, selected: &mut Selection| {
        let _ = run_marquee(
            &ctx,
            press_mods(start, mods),
            &mut panel,
            &src,
            selected,
            &pr_sel,
            &tracks,
        );
        let _ = run_marquee(
            &ctx,
            vec![egui::Event::PointerMoved(end)],
            &mut panel,
            &src,
            selected,
            &pr_sel,
            &tracks,
        );
        let _ = run_marquee(
            &ctx,
            release_mods(end, mods),
            &mut panel,
            &src,
            selected,
            &pr_sel,
            &tracks,
        );
    };
    run(egui::Modifiers::SHIFT, &mut selected);
    assert!(selected.has_explicit_members());
    assert_eq!(selected.explicit_member_count(), Some(2));
    assert!(selected.members_contains(151), "原 PR 矩形成员 A 保留");
    assert!(selected.members_contains(152), "新加选 C");
    // 减选：从矩形态出发也会先物化再精确移除 C，A 保留。
    let mut selected = Selection::default();
    selected.add_rect_track(0, 201, 60, 64, 0, 0);
    let subtract = egui::Modifiers {
        shift: true,
        command: true,
        ..Default::default()
    };
    // 从矩形态选区出发对整个区域减选：必须先物化旧选区，再移除全部成员。
    run(subtract, &mut selected);
    assert_eq!(selected.explicit_member_count(), Some(0));
    assert!(selected.has_explicit_members());
}

#[test]
fn marquee_does_not_start_on_unselected_gate_line() {
    let ctx = egui::Context::default();
    let mut panel = velocity_panel(80.0, 1.0, 0.0, 0.0, 1.0, 0.0);
    let a = Note {
        id: 161,
        start_tick: 100,
        end_tick: 300,
        velocity: 40,
        track: 0,
    };
    let b = Note {
        id: 162,
        start_tick: 500,
        end_tick: 550,
        velocity: 80,
        track: 0,
    };
    let src = MockSource::new([(60, vec![a]), (64, vec![b])]);
    let markers = vec![marker(100, 200, 40, 0, 60)];
    let mut selected = Selection::default();
    selected.add_rect_track(500, 551, 64, 64, 0, 0);
    selected.set_members([162]);
    let old_hash = selected.state_hash();
    let pr_sel = empty_sel();
    let tracks = std::collections::HashSet::new();
    let press = egui::pos2(
        tick_screen_x(&panel, 250.0),
        velocity_screen_y(&panel, 40.0),
    );
    let drag = egui::pos2(press.x, velocity_screen_y(&panel, 60.0));
    let mut run = |events: Vec<egui::Event>, selected: &mut Selection| {
        run_marquee_full(
            &ctx,
            events,
            &mut panel,
            &markers,
            Some(&src),
            &[true; 4],
            &[],
            Some(0),
            Tool::Select,
            selected,
            &pr_sel,
            &tracks,
            0,
            0,
            0,
        )
    };
    let _ = run(press_mods(press, Default::default()), &mut selected);
    let out = run(vec![egui::Event::PointerMoved(drag)], &mut selected);
    assert_eq!(out.marquee_rect, None, "按在未选中 gate 横线上不得启动框选");
    let _ = run(release_mods(drag, Default::default()), &mut selected);
    assert_eq!(selected.state_hash(), old_hash, "原选区保持不变");
}
