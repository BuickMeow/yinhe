use super::*;
use crate::tool::Tool;
use yinhe_editor_core::quantize::QuantizePreset;
use yinhe_types::{AutomationEdit, AutomationEvent, AutomationTarget, SegmentShape};

fn tempo_panel() -> AutomationPanelView {
    AutomationPanelView {
        selected_target: AutomationTarget::Tempo,
        show_velocity: false,
        panel_height: 80.0,
        value_zoom: 1.0,
        value_scroll: 0.0,
        base: yinhe_types::TimelineViewBase {
            pixels_per_tick: 1.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
            left_panel_width: 0.0,
            dirty: true,
            track_panel_row_height: 40.0,
            track_panel_scroll_y: 0.0,
            follow_target: None,
            follow_anim_start: 0.0,
            follow_anim_elapsed: 0.0,
        },
        ..Default::default()
    }
}

fn tempo_lane(events: Vec<(u32, f32)>) -> AutomationLane {
    AutomationLane {
        target: AutomationTarget::Tempo,
        track: 0,
        events: events
            .into_iter()
            .map(|(tick, value)| AutomationEvent {
                id: 0,
                tick,
                value,
                shape: SegmentShape::Step,
            })
            .collect(),
    }
}

fn edit_ctx() -> AutomationEditCtx<'static> {
    AutomationEditCtx {
        active_tool: Tool::Pencil,
        active_track: Some(0),
        can_edit_tempo: true,
        quantize: QuantizePreset::Fraction(1, 16),
        ppq: 480,
        bar_line_data: None,
    }
}

fn panel_rect() -> egui::Rect {
    egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 80.0))
}

fn run_frame(
    ctx: &egui::Context,
    raw: egui::RawInput,
    panel: &AutomationPanelView,
    lane: &AutomationLane,
) -> Vec<AutomationEdit> {
    let mut edits = Vec::new();
    ctx.run_ui(raw, |ui| {
        let mut info: Option<InfoContent> = None;
        let mut right_tab: Option<RightTab> = None;
        edits = handle_automation_interaction(
            ui,
            panel_rect(),
            panel_rect(),
            panel,
            &[],
            Some(lane),
            super::super::value::panel_max_val(panel, lane),
            0,
            None,
            &edit_ctx(),
            ui.scope_id().with(0),
            &[[0.8, 0.8, 0.8, 1.0]],
            &mut info,
            &mut right_tab,
            false,
        )
        .0;
    })
    .textures_delta
    .clear();
    edits
}

fn press_event(pos: egui::Pos2) -> egui::RawInput {
    let mut raw = egui::RawInput::default();
    raw.events.push(egui::Event::PointerMoved(pos));
    raw.events.push(egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::default(),
    });
    raw
}

fn edit_ctx_tool(tool: Tool) -> AutomationEditCtx<'static> {
    AutomationEditCtx {
        active_tool: tool,
        active_track: Some(0),
        can_edit_tempo: true,
        quantize: QuantizePreset::Fraction(1, 16),
        ppq: 480,
        bar_line_data: None,
    }
}

type FrameFullResult = (
    Vec<AutomationEdit>,
    Option<egui::Rect>,
    Option<SelOp>,
    Option<u32>,
    Option<AutomationGhost>,
);

fn run_frame_full(
    ctx: &egui::Context,
    raw: egui::RawInput,
    panel: &AutomationPanelView,
    lane: &AutomationLane,
    tool: Tool,
) -> FrameFullResult {
    let (mut edits, mut marquee, mut sel_op, mut click_tick, mut ghost) =
        (Vec::new(), None, None, None, None);
    ctx.run_ui(raw, |ui| {
        let mut info: Option<InfoContent> = None;
        let mut right_tab: Option<RightTab> = None;
        let (e, g, _di, _hi, m, so, ct) = handle_automation_interaction(
            ui,
            panel_rect(),
            panel_rect(),
            panel,
            &[],
            Some(lane),
            super::super::value::panel_max_val(panel, lane),
            0,
            None,
            &edit_ctx_tool(tool),
            ui.scope_id().with(0),
            &[[0.8, 0.8, 0.8, 1.0]],
            &mut info,
            &mut right_tab,
            false,
        );
        edits = e;
        marquee = m;
        sel_op = so;
        click_tick = ct;
        ghost = g;
    })
    .textures_delta
    .clear();
    (edits, marquee, sel_op, click_tick, ghost)
}

fn cc_panel() -> AutomationPanelView {
    let mut panel = tempo_panel();
    panel.selected_target = AutomationTarget::CC { controller: 7 };
    panel
}

fn cc_lane(events: Vec<(u32, f32)>) -> AutomationLane {
    AutomationLane {
        target: AutomationTarget::CC { controller: 7 },
        track: 0,
        events: events
            .into_iter()
            .map(|(tick, value)| AutomationEvent {
                id: 0,
                tick,
                value,
                shape: SegmentShape::linear_curve(),
            })
            .collect(),
    }
}

/// 非 Tempo 自动化目标（归一化 0..1）的交互帧。
fn run_cc_frame_full(
    ctx: &egui::Context,
    raw: egui::RawInput,
    panel: &AutomationPanelView,
    lane: &AutomationLane,
    tool: Tool,
) -> FrameFullResult {
    let (mut edits, mut ghost) = (Vec::new(), None);
    ctx.run_ui(raw, |ui| {
        let mut info: Option<InfoContent> = None;
        let mut right_tab: Option<RightTab> = None;
        let (e, g, _di, _hi, _m, _so, _ct) = handle_automation_interaction(
            ui,
            panel_rect(),
            panel_rect(),
            panel,
            std::slice::from_ref(lane),
            None,
            super::super::value::panel_max_val(panel, lane),
            0,
            None,
            &edit_ctx_tool(tool),
            ui.scope_id().with(0),
            &[[0.8, 0.8, 0.8, 1.0]],
            &mut info,
            &mut right_tab,
            false,
        );
        edits = e;
        ghost = g;
    })
    .textures_delta
    .clear();
    (edits, None, None, None, ghost)
}

fn drag_event(pos: egui::Pos2) -> egui::RawInput {
    let mut raw = egui::RawInput::default();
    raw.events.push(egui::Event::PointerMoved(pos));
    raw
}

fn release_event(pos: egui::Pos2) -> egui::RawInput {
    let mut raw = egui::RawInput::default();
    raw.events.push(egui::Event::PointerMoved(pos));
    raw.events.push(egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::default(),
    });
    raw
}

#[test]
fn tempo_anchor_drag_above_panel_exceeds_display_max() {
    let ctx = egui::Context::default();
    let panel = tempo_panel();
    let lane = tempo_lane(vec![(0, 120.0)]);
    let anchor = egui::pos2(0.0, 0.0);
    let above = egui::pos2(120.0, -20.0);
    let _ = run_frame(&ctx, press_event(anchor), &panel, &lane);
    let _ = run_frame(&ctx, drag_event(above), &panel, &lane);
    let edits = run_frame(&ctx, release_event(above), &panel, &lane);
    let move_edit = edits
        .iter()
        .find(|e| matches!(e, AutomationEdit::Move { .. }))
        .expect("拖拽应提交 Move");
    match move_edit {
        AutomationEdit::Move {
            old_tick,
            new_tick,
            new_value,
            ..
        } => {
            assert_eq!(*old_tick, 0);
            assert_eq!(*new_tick, 120);
            assert!(
                *new_value > 120.0,
                "BPM 应突破显示上限 120，实际 {new_value}"
            );
            assert_eq!(*new_value, 150.0);
        }
        _ => unreachable!(),
    }
}

/// 密集事件（相邻 tick、同一 LOD 桶）下拖动锚点：命中、ghost 预览与提交
/// 都基于原始模型事件，不因渲染摘要压缩而漂移。
#[test]
fn dense_lane_anchor_drag_preview_and_commit_use_exact_event() {
    let ctx = egui::Context::default();
    let panel = tempo_panel();
    let events: Vec<(u32, f32)> = (100..=130u32)
        .map(|tick| (tick, if tick % 2 == 0 { 120.0 } else { 60.0 }))
        .collect();
    let lane = tempo_lane(events);
    // 110..130 相邻 tick 均落在同一 2-tick LOD 桶附近；tick 120 对齐 1/16 量化网格。
    let anchor = egui::pos2(120.0, 0.0);
    // y=40 对应 BPM 60（面板高度 80，max=120）。
    let target = egui::pos2(240.0, 40.0);
    let _ = run_frame_full(&ctx, press_event(anchor), &panel, &lane, Tool::Pencil);
    let (_, _, _, _, ghost) = run_frame_full(&ctx, drag_event(target), &panel, &lane, Tool::Pencil);
    assert!(ghost.is_some(), "密集锚点拖动应生成 ghost 预览");
    let (edits, _, _, _, _) =
        run_frame_full(&ctx, release_event(target), &panel, &lane, Tool::Pencil);
    let commit = edits.iter().find_map(|e| match e {
        AutomationEdit::Move {
            old_tick,
            new_tick,
            new_value,
            ..
        } => Some((*old_tick, *new_tick, *new_value)),
        _ => None,
    });
    let (old_tick, new_tick, new_value) = commit.expect("松手应提交 Move");
    assert_eq!(old_tick, 120, "应命中精确的密集锚点 tick");
    assert_eq!(new_tick, 240, "落点按 1/16 量化");
    assert!(
        (new_value - 60.0).abs() < 1.0,
        "新值应跟随鼠标 y，实际 {new_value}"
    );
}

#[test]
fn select_tool_marquee_is_vertical() {
    let ctx = egui::Context::default();
    let panel = tempo_panel();
    let lane = tempo_lane(vec![(0, 120.0)]);
    let start = egui::pos2(100.0, 10.0);
    let end = egui::pos2(300.0, 70.0);
    let _ = run_frame_full(&ctx, press_event(start), &panel, &lane, Tool::Select);
    let (_, marquee, _, _, _) = run_frame_full(&ctx, drag_event(end), &panel, &lane, Tool::Select);
    let (_, _, sel_op, _, _) =
        run_frame_full(&ctx, release_event(end), &panel, &lane, Tool::Select);
    let rect = marquee.expect("拖拽中应产生 marquee_rect");
    assert_eq!(rect.min.y, 0.0);
    assert_eq!(rect.max.y, 80.0);
    assert_eq!(rect.min.x, 100.0);
    assert_eq!(rect.max.x, 300.0);
    match sel_op {
        Some(SelOp::Set(SelRectOp::Set(r))) => {
            assert_eq!(r.tick_start, 100.0);
            assert_eq!(r.tick_end, 300.0);
            assert!(r.value_range.is_none());
            assert!(!r.include_tick_end, "拖拽框选与音符一致：半开区间");
        }
        other => panic!("期望 Set(Set(vertical rect))，实际 {other:?}"),
    }
}

/// 单击锚点：零宽框选必须记录「含右端」，否则一个锚点都选不中。
#[test]
fn select_tool_point_click_marks_include_tick_end() {
    let ctx = egui::Context::default();
    let panel = tempo_panel();
    let lane = tempo_lane(vec![(120, 120.0)]);
    let pos = egui::pos2(120.0, 0.0);
    let (_, _, sel_op, _, _) = run_frame_full(&ctx, press_event(pos), &panel, &lane, Tool::Select);
    match sel_op {
        Some(SelOp::Set(SelRectOp::Set(r))) => {
            assert_eq!((r.tick_start, r.tick_end), (120.0, 120.0));
            assert!(r.include_tick_end, "单击锚点的零宽选框必须含右端");
        }
        other => panic!("期望 Set(Set(point rect))，实际 {other:?}"),
    }
}

#[test]
fn select_tool_double_click_anchor_deletes() {
    let ctx = egui::Context::default();
    let panel = tempo_panel();
    let lane = tempo_lane(vec![(120, 120.0)]);
    let pos = egui::pos2(120.0, 0.0);
    let _ = run_frame_full(&ctx, press_event(pos), &panel, &lane, Tool::Select);
    let _ = run_frame_full(&ctx, release_event(pos), &panel, &lane, Tool::Select);
    let _ = run_frame_full(&ctx, press_event(pos), &panel, &lane, Tool::Select);
    let (edits, _, _, _, _) = run_frame_full(&ctx, release_event(pos), &panel, &lane, Tool::Select);
    assert!(
        edits
            .iter()
            .any(|e| matches!(e, AutomationEdit::Delete { tick: 120, .. })),
        "选择工具双击锚点应删除，实际 {edits:?}"
    );
}

/// 回归（AR 点击自动化区域跳转光标）：空白单击必须输出吸附后的 tick；
/// 点击锚点不输出，保证移动锚点的已有交互不受影响。
#[test]
fn blank_click_returns_cursor_tick_but_anchor_click_does_not() {
    let ctx = egui::Context::default();
    let panel = tempo_panel();
    let lane = tempo_lane(vec![(120, 120.0)]);

    // 空白处（远离锚点 (120, y=0)）：tick = 360，落在 1/16 网格上（ppu=1）。
    let blank = egui::pos2(360.0, 40.0);
    let _ = run_frame_full(&ctx, press_event(blank), &panel, &lane, Tool::Select);
    let (_, _, _, tick, _) =
        run_frame_full(&ctx, release_event(blank), &panel, &lane, Tool::Select);
    assert_eq!(tick, Some(360), "点击空白应输出吸附后的 tick（移动光标用）");

    // 锚点位置单击：不输出 tick（保留锚点选择/移动）。
    let anchor = egui::pos2(120.0, 0.0);
    let _ = run_frame_full(&ctx, press_event(anchor), &panel, &lane, Tool::Select);
    let (_, _, _, tick, _) =
        run_frame_full(&ctx, release_event(anchor), &panel, &lane, Tool::Select);
    assert_eq!(tick, None, "点击锚点不得输出 tick（不跳转，保留移动锚点）");
}

/// 成员位图选区（anchor_members）但无几何选框时，拖动锚点也必须生成 ghost；
/// 旧实现只看 anchor_sel_rects，成员选区下拖动全程无预览。
#[test]
fn select_tool_members_only_selection_produces_ghost() {
    use yinhe_types::NoteBitset;
    let ctx = egui::Context::default();
    let mut lane = tempo_lane(vec![(120, 120.0)]);
    lane.events[0].id = 7;
    let mut panel = tempo_panel();
    panel.selected_target = AutomationTarget::Tempo;
    panel.anchor_sel_rects.clear();
    let mut bits = NoteBitset::default();
    bits.insert(7);
    panel.anchor_members = Some(bits);
    panel.materialized_anchor_rects = 0;

    let anchor = egui::pos2(120.0, 0.0);
    let _ = run_frame_full(&ctx, press_event(anchor), &panel, &lane, Tool::Select);
    let (_, _, _, _, ghost) = run_frame_full(
        &ctx,
        drag_event(egui::pos2(180.0, 20.0)),
        &panel,
        &lane,
        Tool::Select,
    );
    assert!(ghost.is_some(), "成员位图选区拖动应产生 ghost");
}

#[test]
fn cmd_click_toggles_anchor_member_by_id_without_box_gap() {
    use yinhe_types::NoteBitset;
    let ctx = egui::Context::default();
    let mut panel = tempo_panel();
    let mut lane = tempo_lane(vec![(120, 120.0), (240, 120.0), (360, 120.0)]);
    for (i, e) in lane.events.iter_mut().enumerate() {
        e.id = i as u32 + 1;
    }
    let mut bits = NoteBitset::default();
    bits.insert(1);
    bits.insert(3);
    panel.anchor_members = Some(bits);
    let pos = egui::pos2(240.0, 0.0);
    let mut raw = press_event(pos);
    // 给按下事件加 Cmd 修饰键
    let mods = egui::Modifiers {
        command: true,
        ..Default::default()
    };
    raw.events.insert(0, egui::Event::ModifiersChanged(mods));
    for ev in &mut raw.events {
        if let egui::Event::PointerButton { modifiers, .. } = ev {
            *modifiers = mods;
        }
    }
    let (_, _, sel_op, _, _) = run_frame_full(&ctx, raw, &panel, &lane, Tool::Select);
    match sel_op {
        Some(SelOp::ToggleMember(id)) => assert_eq!(id, 2),
        other => panic!("Cmd 点选应输出 ToggleMember(2)，实际 {other:?}"),
    }
    // 应用后只切换 id=2，且不同 tick 的 1/3 仍保持
    apply_member_op(&mut panel, Some(&lane), 2, false);
    let selected: Vec<u32> = lane
        .events
        .iter()
        .filter(|e| panel.accepts_anchor(e))
        .map(|e| e.id)
        .collect();
    assert_eq!(selected, vec![1, 2, 3]);
    assert!(panel.anchor_sel_rects.is_empty(), "身份选区不生成矩形");
}

#[test]
fn shift_click_adds_exact_member() {
    let ctx = egui::Context::default();
    let mut panel = tempo_panel();
    let mut lane = tempo_lane(vec![(120, 120.0), (240, 120.0)]);
    lane.events[0].id = 11;
    lane.events[1].id = 12;
    let pos = egui::pos2(240.0, 0.0);
    let mut raw = press_event(pos);
    let mods = egui::Modifiers {
        shift: true,
        ..Default::default()
    };
    raw.events.insert(0, egui::Event::ModifiersChanged(mods));
    for ev in &mut raw.events {
        if let egui::Event::PointerButton { modifiers, .. } = ev {
            *modifiers = mods;
        }
    }
    let (_, _, sel_op, _, _) = run_frame_full(&ctx, raw, &panel, &lane, Tool::Select);
    assert!(matches!(sel_op, Some(SelOp::AddMember(12))));
    apply_member_op(&mut panel, Some(&lane), 11, true);
    apply_member_op(&mut panel, Some(&lane), 12, true);
    let n = lane
        .events
        .iter()
        .filter(|e| panel.accepts_anchor(e))
        .count();
    assert_eq!(n, 2);
}

fn linear_lane(events: Vec<(u32, f32)>) -> AutomationLane {
    let mut lane = tempo_lane(events);
    for e in &mut lane.events {
        e.shape = SegmentShape::linear_curve();
    }
    lane
}

fn press_event_with_mods(pos: egui::Pos2, mods: egui::Modifiers) -> egui::RawInput {
    let mut raw = egui::RawInput::default();
    raw.events.push(egui::Event::ModifiersChanged(mods));
    raw.events.push(egui::Event::PointerMoved(pos));
    raw.events.push(egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: mods,
    });
    raw
}

fn release_event_with_mods(pos: egui::Pos2, mods: egui::Modifiers) -> egui::RawInput {
    let mut raw = egui::RawInput::default();
    raw.events.push(egui::Event::PointerMoved(pos));
    raw.events.push(egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: mods,
    });
    raw
}

/// 回归：Select 工具拖动线段整体抬升，松手必须提交 MoveBatch，不能恢复旧值。
#[test]
fn select_tool_segment_drag_commits_on_release() {
    let ctx = egui::Context::default();
    let panel = tempo_panel();
    let lane = linear_lane(vec![(0, 100.0), (200, 0.0)]);
    let press = egui::pos2(120.0, 48.0);
    let drag = egui::pos2(120.0, 28.0);
    let _ = run_frame_full(&ctx, press_event(press), &panel, &lane, Tool::Select);
    let (_, _, _, _, ghost) = run_frame_full(&ctx, drag_event(drag), &panel, &lane, Tool::Select);
    assert!(ghost.is_some(), "拖动线段中应有 ghost 预览");
    let (edits, _, _, _, ghost) =
        run_frame_full(&ctx, release_event(drag), &panel, &lane, Tool::Select);
    assert!(ghost.is_some(), "松手帧应保留 ghost 避免旧线闪现");
    let moves = edits
        .iter()
        .find_map(|e| match e {
            AutomationEdit::MoveBatch { moves, .. } => Some(moves.clone()),
            _ => None,
        })
        .expect("松手应提交 MoveBatch");
    assert_eq!(moves.len(), 2);
    assert_eq!(moves[0].0, 0);
    assert_eq!(moves[1].0, 200);
    assert!((moves[0].2 - 125.0).abs() < 1e-3, "左端值 {}", moves[0].2);
    assert!((moves[1].2 - 25.0).abs() < 1e-3, "右端值 {}", moves[1].2);
}

/// Alt 拖动线段曲率同样在 Select 松手时提交 SetShape。
#[test]
fn select_tool_curve_segment_drag_commits_on_release() {
    let ctx = egui::Context::default();
    let panel = tempo_panel();
    let lane = linear_lane(vec![(0, 100.0), (200, 0.0)]);
    let press = egui::pos2(120.0, 48.0);
    let drag = egui::pos2(120.0, 28.0);
    let alt = egui::Modifiers {
        alt: true,
        ..Default::default()
    };
    let _ = run_frame_full(
        &ctx,
        press_event_with_mods(press, alt),
        &panel,
        &lane,
        Tool::Select,
    );
    let _ = run_frame_full(&ctx, drag_event(drag), &panel, &lane, Tool::Select);
    let (edits, _, _, _, _) = run_frame_full(
        &ctx,
        release_event_with_mods(drag, alt),
        &panel,
        &lane,
        Tool::Select,
    );
    assert!(
        edits
            .iter()
            .any(|e| matches!(e, AutomationEdit::SetShape { tick: 0, .. })),
        "Alt 拖动曲率松手应提交 SetShape，实际 {edits:?}"
    );
}

fn double_click_frames(
    ctx: &egui::Context,
    panel: &AutomationPanelView,
    lane: &AutomationLane,
    pos: egui::Pos2,
    tool: Tool,
) -> Vec<AutomationEdit> {
    let _ = run_frame_full(ctx, press_event(pos), panel, lane, tool);
    let _ = run_frame_full(ctx, release_event(pos), panel, lane, tool);
    let _ = run_frame_full(ctx, press_event(pos), panel, lane, tool);
    run_frame_full(ctx, release_event(pos), panel, lane, tool).0
}

/// 铅笔与选择工具共用双击事务：锚点删除/控制柄不插入/空白新增/线段插点
/// 的动作序列一致，且各自只产生一笔编辑。
#[test]
fn double_click_shared_transaction_matrix_for_pencil_and_select() {
    for tool in [Tool::Pencil, Tool::Select] {
        // 锚点：删除一个锚点，不额外插入。
        let ctx = egui::Context::default();
        let panel = tempo_panel();
        let lane = tempo_lane(vec![(120, 120.0)]);
        let edits = double_click_frames(&ctx, &panel, &lane, egui::pos2(120.0, 0.0), tool);
        assert_eq!(edits.len(), 1, "{tool:?} 锚点双击应只有一笔编辑: {edits:?}");
        assert!(
            matches!(edits[0], AutomationEdit::Delete { tick: 120, .. }),
            "{tool:?} 应删除锚点: {edits:?}"
        );

        // 控制柄：双击消费手势但不删除/插点。
        let mut lane = tempo_lane(vec![(0, 100.0), (200, 0.0)]);
        lane.events[0].shape = SegmentShape::Curve {
            x1: 0.1,
            y1: 0.1,
            x2: 0.1,
            y2: 0.1,
        };
        let ctx = egui::Context::default();
        let edits = double_click_frames(&ctx, &panel, &lane, egui::pos2(80.0, 32.0), tool);
        assert!(
            edits.is_empty(),
            "{tool:?} 双击控制柄不应产生编辑: {edits:?}"
        );

        // 空白：新增默认形状锚点。
        let ctx = egui::Context::default();
        let lane = linear_lane(vec![(0, 100.0), (200, 0.0)]);
        let edits = double_click_frames(&ctx, &panel, &lane, egui::pos2(100.0, 70.0), tool);
        assert_eq!(edits.len(), 1, "{tool:?} 空白双击应新增一个锚点: {edits:?}");
        assert!(
            matches!(edits[0], AutomationEdit::Add { tick: 120, .. }),
            "{tool:?} 空白双击应在吸附 tick 新增: {edits:?}"
        );

        // 线段：插入新锚点（一笔 Add，保持原形状不额外改形状）。
        let ctx = egui::Context::default();
        let edits = double_click_frames(&ctx, &panel, &lane, egui::pos2(120.0, 48.0), tool);
        assert_eq!(edits.len(), 1, "{tool:?} 线段双击应只插点: {edits:?}");
        assert!(
            matches!(edits[0], AutomationEdit::Add { tick: 120, .. }),
            "{tool:?} 线段双击应在落点新增锚点: {edits:?}"
        );
    }

    // 无 lane：Tempo 目标无 tempo lane 时直接返回，不产生编辑也不 panic。
    let ctx = egui::Context::default();
    let panel = tempo_panel();
    let mut edits = Vec::new();
    for raw in [
        press_event(egui::pos2(120.0, 20.0)),
        release_event(egui::pos2(120.0, 20.0)),
        press_event(egui::pos2(120.0, 20.0)),
        release_event(egui::pos2(120.0, 20.0)),
    ] {
        let mut current = Vec::new();
        let mut output = ctx.run_ui(raw, |ui| {
            let mut info: Option<InfoContent> = None;
            let mut right_tab: Option<RightTab> = None;
            current = handle_automation_interaction(
                ui,
                panel_rect(),
                panel_rect(),
                &panel,
                &[],
                None,
                1.0,
                0,
                None,
                &edit_ctx(),
                ui.scope_id().with(0),
                &[[0.8, 0.8, 0.8, 1.0]],
                &mut info,
                &mut right_tab,
                false,
            )
            .0;
        });
        output.textures_delta.clear();
        edits.extend(current);
    }
    assert!(
        edits.is_empty(),
        "无 Tempo lane 的双击不应产生编辑: {edits:?}"
    );
}

/// 双击锚点删除在文档中只提交一笔可撤销动作。
#[test]
fn double_click_anchor_delete_produces_single_history_action() {
    use yinhe_editor_core::document::Document;
    for tool in [Tool::Pencil, Tool::Select] {
        let panel = tempo_panel();
        let lane = tempo_lane(vec![(120, 120.0), (240, 120.0)]);
        let ctx = egui::Context::default();
        let edits = double_click_frames(&ctx, &panel, &lane, egui::pos2(120.0, 0.8), tool);
        assert_eq!(edits.len(), 1, "{tool:?}: {edits:?}");

        let mut doc = Document::empty();
        for tick in [120u32, 240] {
            doc.add_automation_event(
                0,
                AutomationTarget::Tempo,
                AutomationEvent {
                    id: 0,
                    tick,
                    value: 120.0,
                    shape: SegmentShape::Step,
                },
            )
            .expect("添加 Tempo 事件");
        }
        let before = doc.data.model.conductor.tempo.events.len();
        let actions = doc.apply_automation_edits(edits);
        assert_eq!(actions.len(), 1, "{tool:?} 应只产生一笔历史动作");
        assert_eq!(
            doc.data.model.conductor.tempo.events.len(),
            before - 1,
            "{tool:?} 应只删除一个锚点"
        );
    }
}

/// 回归：双击线段插入新点后不得残留 DragSegment，否则鼠标空闲移动时线段仍跟随鼠标。
#[test]
fn double_click_line_insert_clears_segment_drag() {
    for tool in [Tool::Pencil, Tool::Select] {
        let ctx = egui::Context::default();
        let panel = tempo_panel();
        let lane = linear_lane(vec![(0, 100.0), (200, 0.0)]);
        let pos = egui::pos2(120.0, 48.0);
        let _ = run_frame_full(&ctx, press_event(pos), &panel, &lane, tool);
        let _ = run_frame_full(&ctx, release_event(pos), &panel, &lane, tool);
        let _ = run_frame_full(&ctx, press_event(pos), &panel, &lane, tool);
        let (edits, _, _, _, _) = run_frame_full(&ctx, release_event(pos), &panel, &lane, tool);
        assert!(
            edits
                .iter()
                .any(|e| matches!(e, AutomationEdit::Add { tick: 120, .. })),
            "双击线段应在落点插入新锚点（{tool:?}），实际 {edits:?}"
        );
        // 鼠标抬起后移动：不得再有 ghost 跟随。
        let moved = egui::pos2(120.0, 20.0);
        let (_, _, _, _, ghost) = run_frame_full(&ctx, drag_event(moved), &panel, &lane, tool);
        assert!(
            ghost.is_none(),
            "双击加点后拖拽状态应清除，鼠标移动不得产生 ghost（{tool:?}）"
        );
    }
}

/// 多选锚点拖出面板上方：命中锚点已到上限 1.0 后，其他锚点仍随鼠标继续上行，
/// 最终各自夹在 0..1；不再因鼠标值和鼠标位置先触顶而阻断整组。
#[test]
fn select_move_anchors_continues_past_cap_when_dragged_outside_panel() {
    let ctx = egui::Context::default();
    let mut panel = cc_panel();
    panel.set_anchor_members([1, 2, 3]);
    let mut lane = cc_lane(vec![(100, 1.0), (200, 0.5), (300, 0.25)]);
    for (i, e) in lane.events.iter_mut().enumerate() {
        e.id = i as u32 + 1;
    }
    let press = egui::pos2(100.0, 0.0);
    let outside = egui::pos2(100.0, -20.0);
    let _ = run_cc_frame_full(&ctx, press_event(press), &panel, &lane, Tool::Select);
    let (_, _, _, _, ghost) =
        run_cc_frame_full(&ctx, drag_event(outside), &panel, &lane, Tool::Select);
    assert!(ghost.is_some(), "拖出面板上方仍应有 ghost 预览");
    let (edits, _, _, _, _) =
        run_cc_frame_full(&ctx, release_event(outside), &panel, &lane, Tool::Select);
    let moves = edits
        .iter()
        .find_map(|e| match e {
            AutomationEdit::MoveBatch { moves, .. } => Some(moves.clone()),
            _ => None,
        })
        .expect("松手应提交 MoveBatch");
    let value_at = |tick: u32| {
        moves
            .iter()
            .find(|(t, _, _)| *t == tick)
            .map(|(_, _, v)| *v)
            .expect("锚点移动")
    };
    assert!((value_at(100) - 1.0).abs() < 1e-5, "命中锚点夹在上限 1.0");
    assert!(
        (value_at(200) - 0.75).abs() < 1e-5,
        "0.5 + 越界增量 0.25 = 0.75，实际 {}",
        value_at(200)
    );
    assert!(
        (value_at(300) - 0.5).abs() < 1e-5,
        "0.25 + 越界增量 0.25 = 0.5，实际 {}",
        value_at(300)
    );
}

/// 单锚点拖出面板：预览与提交值仍夹在 0..1，不写出越界值。
#[test]
fn anchor_drag_outside_panel_clamps_to_value_cap() {
    let ctx = egui::Context::default();
    let panel = cc_panel();
    let lane = cc_lane(vec![(100, 1.0)]);
    let press = egui::pos2(100.0, 0.0);
    let outside = egui::pos2(100.0, -20.0);
    let _ = run_cc_frame_full(&ctx, press_event(press), &panel, &lane, Tool::Pencil);
    let (_, _, _, _, ghost) =
        run_cc_frame_full(&ctx, drag_event(outside), &panel, &lane, Tool::Pencil);
    assert!(ghost.is_some(), "锚点拖出面板应有 ghost");
    let (edits, _, _, _, _) =
        run_cc_frame_full(&ctx, release_event(outside), &panel, &lane, Tool::Pencil);
    let new_value = edits
        .iter()
        .find_map(|e| match e {
            AutomationEdit::Move { new_value, .. } => Some(*new_value),
            _ => None,
        })
        .expect("松手应提交 Move");
    assert!(
        (new_value - 1.0).abs() < 1e-5,
        "拖出面板上方值仍夹到 1.0，实际 {new_value}"
    );

    // 从低值拖到面板下方：提交值夹到 0.0。
    let ctx = egui::Context::default();
    let lane = cc_lane(vec![(100, 0.25)]);
    let press = egui::pos2(100.0, 60.0);
    let outside = egui::pos2(100.0, 120.0);
    let _ = run_cc_frame_full(&ctx, press_event(press), &panel, &lane, Tool::Pencil);
    let _ = run_cc_frame_full(&ctx, drag_event(outside), &panel, &lane, Tool::Pencil);
    let (edits, _, _, _, _) =
        run_cc_frame_full(&ctx, release_event(outside), &panel, &lane, Tool::Pencil);
    let new_value = edits
        .iter()
        .find_map(|e| match e {
            AutomationEdit::Move { new_value, .. } => Some(*new_value),
            _ => None,
        })
        .expect("松手应提交 Move");
    assert!(
        new_value.abs() < 1e-5,
        "拖出面板下方值夹到 0.0，实际 {new_value}"
    );
}

/// 线段拖动同样允许鼠标拖出面板：一端先到上限后另一端仍随增量继续到上限。
#[test]
fn segment_drag_outside_panel_continues_after_one_end_reaches_cap() {
    let ctx = egui::Context::default();
    let panel = cc_panel();
    let mut lane = cc_lane(vec![(0, 1.0), (200, 0.5)]);
    for e in &mut lane.events {
        e.shape = SegmentShape::linear_curve();
    }
    let press = egui::pos2(100.0, 20.0);
    let outside = egui::pos2(100.0, -20.0);
    let _ = run_cc_frame_full(&ctx, press_event(press), &panel, &lane, Tool::Select);
    let (_, _, _, _, ghost) =
        run_cc_frame_full(&ctx, drag_event(outside), &panel, &lane, Tool::Select);
    assert!(ghost.is_some(), "线段拖出面板应有 ghost");
    let (edits, _, _, _, ghost) =
        run_cc_frame_full(&ctx, release_event(outside), &panel, &lane, Tool::Select);
    assert!(ghost.is_some(), "松手帧应保留 ghost");
    let moves = edits
        .iter()
        .find_map(|e| match e {
            AutomationEdit::MoveBatch { moves, .. } => Some(moves.clone()),
            _ => None,
        })
        .expect("松手应提交 MoveBatch");
    assert_eq!(moves.len(), 2);
    assert!((moves[0].2 - 1.0).abs() < 1e-5, "左端夹到 1.0: {moves:?}");
    assert!(
        (moves[1].2 - 1.0).abs() < 1e-5,
        "右端 0.5+0.5 应到 1.0，而不是被旧钳制停在 0.75: {moves:?}"
    );
}
