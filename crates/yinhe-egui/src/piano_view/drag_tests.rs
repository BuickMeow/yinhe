use super::*;
use crate::widgets::selection_actions::{SelectionDragMode, store_drag_mode};
use yinhe_editor_core::quantize::QuantizePreset;
use yinhe_test_helpers::make_midi;

/// 构造测试用的钢琴卷帘视图：1px/tick、无滚动、key 高 10px。
fn test_view() -> yinhe_types::PianoRollView {
    yinhe_types::PianoRollView {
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
        viewport_h: 0.0,
        main_size: 0.0,
        orientation: yinhe_types::Orientation::Horizontal,
        layout: yinhe_types::PitchLayout::default(),
        scope_ticks: None,
        scope_viewport_w: 0.0,
        square_lock_ticks: None,
    }
}

fn content() -> egui::Rect {
    egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0))
}

#[test]
fn click_in_music_rect_moves_playhead() {
    let view = test_view();
    // 选框左侧远处、仍在 music_rect 内的点
    let pos = egui::pos2(200.0, 300.0);
    let result = cursor_tick_from_click(
        pos,
        content(),
        content(),
        &view,
        QuantizePreset::Fraction(1, 4),
        480,
        None,
    );
    assert!(result.is_some(), "music_rect 内的点击应正常定位");
}

#[test]
fn click_outside_music_rect_returns_none() {
    let view = test_view();
    let pos = egui::pos2(100.0, 700.0); // 超出 music_rect 下边界
    let result = cursor_tick_from_click(
        pos,
        content(),
        content(),
        &view,
        QuantizePreset::Fraction(1, 4),
        480,
        None,
    );
    assert_eq!(result, None);
}

/// 跑一帧 sel_drag_frame（Select 工具）。
/// 返回 (note_event, preview_reqs, pencil_drag)，供双击写音符/单音符伸缩测试断言。
#[allow(clippy::too_many_arguments)]
fn run_sel_frame(
    ctx: &egui::Context,
    raw: egui::RawInput,
    view: &mut yinhe_types::PianoRollView,
    midi: &dyn yinhe_types::NoteSource,
    selected: &mut yinhe_core::Selection,
    cursor_tick: &mut Option<f64>,
    note_drag_delta: &mut Option<crate::piano_view::NoteDragDelta>,
    note_resize_delta: &mut Option<(yinhe_editor_core::ResizeSide, i64)>,
    sel_rect: &mut yinhe_editor_core::edit_state::SelRectState,
    track_selected: &std::collections::HashSet<u16>,
    write_track: Option<u16>,
) -> (
    Option<(yinhe_core::NoteEvent, u16)>,
    Vec<crate::piano_view::PreviewReq>,
    Option<yinhe_types::PencilNoteDrag>,
) {
    let mut selection_scale_delta = None;
    let mut riff_repeat = None;
    let result = run_sel_frame_full(
        ctx,
        raw,
        view,
        midi,
        selected,
        cursor_tick,
        note_drag_delta,
        note_resize_delta,
        &mut selection_scale_delta,
        &mut riff_repeat,
        sel_rect,
        track_selected,
        write_track,
    );
    (result.note_event, result.previews, result.pencil_drag)
}

/// run_sel_frame_full 的返回值：一帧的全部拖拽输出。
struct SelFrameOutFull {
    note_event: Option<(yinhe_core::NoteEvent, u16)>,
    previews: Vec<crate::piano_view::PreviewReq>,
    pencil_drag: Option<yinhe_types::PencilNoteDrag>,
    scale_delta: Option<u64>,
    riff_repeat: Option<(i64, i64)>,
    warp: Option<(f64, f64, f32)>,
    velocity_delta: Option<i16>,
    ghost_count: usize,
    ghosts: Vec<(u32, u32, u8, u16, u8)>,
    hidden_count: usize,
    hidden: Vec<crate::piano_view::drag::HiddenNote>,
    velocity_ghosts: Vec<crate::piano_view::VelocityGhostNote>,
    riff_feedback: Option<crate::piano_view::drag::RiffDragFeedback>,
    warp_feedback: Option<crate::piano_view::drag::WarpDragFeedback>,
}

/// run_sel_frame 的完整版：额外返回选框整体变速 / Riff 的提交结果。
#[allow(clippy::too_many_arguments)]
fn run_sel_frame_full(
    ctx: &egui::Context,
    raw: egui::RawInput,
    view: &mut yinhe_types::PianoRollView,
    midi: &dyn yinhe_types::NoteSource,
    selected: &mut yinhe_core::Selection,
    cursor_tick: &mut Option<f64>,
    note_drag_delta: &mut Option<crate::piano_view::NoteDragDelta>,
    note_resize_delta: &mut Option<(yinhe_editor_core::ResizeSide, i64)>,
    selection_scale_delta: &mut Option<u64>,
    riff_repeat: &mut Option<(i64, i64)>,
    sel_rect: &mut yinhe_editor_core::edit_state::SelRectState,
    track_selected: &std::collections::HashSet<u16>,
    write_track: Option<u16>,
) -> SelFrameOutFull {
    run_sel_frame_full_quantize(
        ctx,
        raw,
        view,
        midi,
        selected,
        cursor_tick,
        note_drag_delta,
        note_resize_delta,
        selection_scale_delta,
        riff_repeat,
        sel_rect,
        track_selected,
        write_track,
        QuantizePreset::Fraction(1, 16),
    )
}

#[allow(clippy::too_many_arguments)]
fn run_sel_frame_full_quantize(
    ctx: &egui::Context,
    raw: egui::RawInput,
    view: &mut yinhe_types::PianoRollView,
    midi: &dyn yinhe_types::NoteSource,
    selected: &mut yinhe_core::Selection,
    cursor_tick: &mut Option<f64>,
    note_drag_delta: &mut Option<crate::piano_view::NoteDragDelta>,
    note_resize_delta: &mut Option<(yinhe_editor_core::ResizeSide, i64)>,
    selection_scale_delta: &mut Option<u64>,
    riff_repeat: &mut Option<(i64, i64)>,
    sel_rect: &mut yinhe_editor_core::edit_state::SelRectState,
    track_selected: &std::collections::HashSet<u16>,
    write_track: Option<u16>,
    quantize: QuantizePreset,
) -> SelFrameOutFull {
    let mut out = SelFrameOutFull {
        note_event: None,
        previews: Vec::new(),
        pencil_drag: None,
        scale_delta: None,
        riff_repeat: None,
        warp: None,
        velocity_delta: None,
        ghost_count: 0,
        ghosts: Vec::new(),
        hidden_count: 0,
        hidden: Vec::new(),
        velocity_ghosts: Vec::new(),
        riff_feedback: None,
        warp_feedback: None,
    };
    let mut selection_warp: Option<(f64, f64, f32)> = None;
    let mut selection_velocity_delta: Option<i16> = None;
    let mut velocity_ghost_notes: Vec<crate::piano_view::VelocityGhostNote> = Vec::new();
    let mut region_drag_preview: Option<(f64, f64)> = None;
    let mut transform_delta: Option<crate::piano_view::TransformDelta> = None;
    // run_ui 返回的 FullOutput 含字体纹理 delta，丢弃前必须 clear（epaint 断言）。
    let drag_mode = crate::widgets::selection_actions::load_drag_mode(ctx);
    ctx.run_ui(raw, |ui| {
        let (ghosts, hidden, previews, note_event, pencil_drag, _) = sel_drag_frame(
            ui,
            content(),
            content(),
            view,
            Some(midi),
            None,
            selected,
            quantize,
            480,
            None,
            10000.0,
            cursor_tick,
            note_drag_delta,
            note_resize_delta,
            selection_scale_delta,
            &mut transform_delta,
            riff_repeat,
            &mut selection_warp,
            &mut selection_velocity_delta,
            &mut velocity_ghost_notes,
            &mut region_drag_preview,
            sel_rect,
            &[[0.5, 0.5, 0.5, 1.0]],
            &[true],
            track_selected,
            &[],
            write_track,
            None,
            false,
            drag_mode,
            false,
            yinhe_editor_core::audio_settings::QuickDeleteMode::Off,
            None,
        );
        let live = crate::piano_view::drag::drag_feedback(ui.ctx());
        out = SelFrameOutFull {
            note_event,
            previews,
            pencil_drag,
            scale_delta: *selection_scale_delta,
            riff_repeat: *riff_repeat,
            warp: selection_warp,
            velocity_delta: selection_velocity_delta,
            ghost_count: ghosts.len(),
            ghosts: ghosts.clone(),
            hidden_count: hidden.len(),
            hidden,
            velocity_ghosts: std::mem::take(&mut velocity_ghost_notes),
            riff_feedback: live.riff,
            warp_feedback: live.warp,
        };
    })
    .textures_delta
    .clear();
    out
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

fn press_event_with_modifiers(pos: egui::Pos2, modifiers: egui::Modifiers) -> egui::RawInput {
    let mut raw = press_event(pos);
    raw.events
        .insert(0, egui::Event::ModifiersChanged(modifiers));
    if let Some(egui::Event::PointerButton { modifiers: m, .. }) = raw.events.last_mut() {
        *m = modifiers;
    }
    raw
}

fn delete_key_event() -> egui::RawInput {
    let mut raw = egui::RawInput::default();
    raw.events.push(egui::Event::Key {
        key: egui::Key::Delete,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::default(),
    });
    raw
}

/// 回归测试：移动音符后松开鼠标不得让演奏指示线跳到释放位置。
/// （release 帧 note_drag_origin 已被清 None，曾导致 marquee 的 simple-click
/// 路径把 cursor_tick 设为释放点，playhead 错误跳转。）
#[test]
fn release_after_note_move_does_not_move_playhead() {
    let ctx = egui::Context::default();
    let mut view = test_view();
    // 模拟已初始化的视口（viewport_h==0 时 clamp_scroll 会触发首次初始化，
    // 重算 key_height/scroll_y，干扰本测试的坐标假设）。
    view.viewport_h = 600.0;
    let midi = make_midi(vec![(100, 0, 480, 0, 100)]);
    // 选框覆盖音符 (tick 0..480, key 100)。key 100 → y = (127-100)*10 = 270。
    let mut selected = yinhe_core::Selection::default();
    selected.add_rect_track(0, 480, 100, 100, 0, 0);
    let mut sel_rect = yinhe_editor_core::edit_state::SelRectState::default();
    sel_rect.push_rect((0.0, 480.0, 100, 100), false);
    let mut cursor_tick: Option<f64> = None;
    let mut note_drag_delta: Option<crate::piano_view::NoteDragDelta> = None;
    let mut note_resize_delta: Option<(yinhe_editor_core::ResizeSide, i64)> = None;

    // 音符中间按下 → 拖到 tick 360（1/16 网格：间隔 120）→ 松开。
    let press = egui::pos2(240.0, 275.0);
    let release = egui::pos2(360.0, 275.0);
    let _ = run_sel_frame(
        &ctx,
        press_event(press),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        Some(0),
    );
    let _ = run_sel_frame(
        &ctx,
        drag_event(release),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        Some(0),
    );
    let _ = run_sel_frame(
        &ctx,
        release_event(release),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        Some(0),
    );

    assert_eq!(
        note_drag_delta,
        Some(crate::piano_view::NoteDragDelta::chromatic(120, 0, false)),
        "音符应移动 +120 tick"
    );
    assert_eq!(cursor_tick, None, "移动后松开不得把 playhead 跳到释放位置");
}

/// 音阶模式组拖：C E G 上移 1 行得到 D F A；高亮模式仍按半音拖到 D F# A。
#[test]
fn scale_mode_group_drag_uses_rows_while_highlight_uses_semitones() {
    let layout = yinhe_types::PitchLayout::new(
        128,
        yinhe_types::WorkingScale::C_MAJOR,
        yinhe_types::ScaleViewMode::Scale,
    );
    let midi = make_midi(vec![
        (60, 0, 480, 0, 100),
        (64, 0, 480, 0, 100),
        (67, 0, 480, 0, 100),
    ]);
    let run = |layout: yinhe_types::PitchLayout, drag_y: f32| {
        let ctx = egui::Context::default();
        let mut view = test_view();
        view.viewport_h = 600.0;
        view.layout = layout.clone();
        // 让 C4 行中心 y=395：音阶 row35 在顶部滚动 0；高亮 row60 需要 scroll_y=280。
        view.base.scroll_y = if layout.mode == yinhe_types::ScaleViewMode::Highlight {
            280.0
        } else {
            0.0
        };
        let mut selected = yinhe_core::Selection::default();
        selected.set_editable_keys(Some(layout.editable_keys()));
        selected.add_rect_track_keys(0, 480, 60, 67, 0, 0, Some(layout.editable_keys()));
        let mut sel_rect = yinhe_editor_core::edit_state::SelRectState::default();
        sel_rect.push_rect((0.0, 480.0, 60, 67), false);
        let mut cursor_tick: Option<f64> = None;
        let mut note_drag_delta: Option<crate::piano_view::NoteDragDelta> = None;
        let mut note_resize_delta: Option<(yinhe_editor_core::ResizeSide, i64)> = None;
        let press = egui::pos2(240.0, 395.0);
        let drag = egui::pos2(240.0, drag_y);
        let _ = run_sel_frame(
            &ctx,
            press_event(press),
            &mut view,
            &midi,
            &mut selected,
            &mut cursor_tick,
            &mut note_drag_delta,
            &mut note_resize_delta,
            &mut sel_rect,
            &std::collections::HashSet::new(),
            Some(0),
        );
        let _ = run_sel_frame(
            &ctx,
            drag_event(drag),
            &mut view,
            &midi,
            &mut selected,
            &mut cursor_tick,
            &mut note_drag_delta,
            &mut note_resize_delta,
            &mut sel_rect,
            &std::collections::HashSet::new(),
            Some(0),
        );
        let _ = run_sel_frame(
            &ctx,
            release_event(drag),
            &mut view,
            &midi,
            &mut selected,
            &mut cursor_tick,
            &mut note_drag_delta,
            &mut note_resize_delta,
            &mut sel_rect,
            &std::collections::HashSet::new(),
            Some(0),
        );
        (note_drag_delta, sel_rect.rects.clone())
    };

    let (delta, rects) = run(layout.clone(), 385.0);
    let delta = delta.expect("应产生拖动提交");
    assert_eq!(delta.delta_ticks, 0);
    match delta.pitch {
        yinhe_types::PitchShift::Rows {
            delta_rows,
            layout: l,
        } => {
            assert_eq!(delta_rows, 1);
            assert_eq!(l, layout);
        }
        other => panic!("音阶模式应按行移动，实际 {other:?}"),
    }
    assert_eq!(rects, vec![(0.0, 480.0, 62, 69)], "选框随行移动覆盖 D..A");

    let highlight = yinhe_types::PitchLayout::new(
        128,
        yinhe_types::WorkingScale::C_MAJOR,
        yinhe_types::ScaleViewMode::Highlight,
    );
    let (delta, _) = run(highlight, 375.0);
    let delta = delta.expect("高亮模式应产生拖动提交");
    assert_eq!(delta.pitch, yinhe_types::PitchShift::Semitones(2));
}

/// 回归测试：拖动选框右缘（按当前三联模式）时不得再拉起第二个 marquee。
///
/// 控制点已删除；右缘统一入口。曾因 `handle_sel_marquee` 的“拖拽进行中”
/// 判断漏掉 `sel_scale_state` / `sel_riff_state`：同一次按下既开始拖右缘，
/// 又开始画新选框，松手后选区里会多出一个框。
#[test]
fn selection_edge_drag_does_not_add_second_rect() {
    use crate::widgets::selection_actions::{SelectionDragMode, store_drag_mode};

    // (模式, 按下点, 释放点, 期望输出)
    let cases = [
        (
            SelectionDragMode::Gate,
            egui::pos2(480.0, 225.0),
            egui::pos2(600.0, 225.0),
        ),
        (
            SelectionDragMode::Scale,
            egui::pos2(480.0, 225.0),
            egui::pos2(600.0, 225.0),
        ),
        (
            SelectionDragMode::Riff,
            egui::pos2(480.0, 270.0),
            egui::pos2(600.0, 299.0),
        ),
    ];
    for (mode, press, release) in cases {
        let ctx = egui::Context::default();
        store_drag_mode(&ctx, mode);
        assert_eq!(
            crate::widgets::selection_actions::load_drag_mode(&ctx),
            mode,
            "拖动模式写入后应立即读回"
        );
        let mut view = test_view();
        view.viewport_h = 600.0;
        let midi = make_midi(vec![]);
        // 选框 (0..480, key 100..=110)，右缘 x=480。
        let mut selected = yinhe_core::Selection::default();
        selected.add_rect_track(0, 480, 100, 110, 0, 0);
        let mut sel_rect = yinhe_editor_core::edit_state::SelRectState::default();
        sel_rect.push_rect((0.0, 480.0, 100, 110), false);
        let mut cursor_tick: Option<f64> = None;
        let mut note_drag_delta: Option<crate::piano_view::NoteDragDelta> = None;
        let mut note_resize_delta: Option<(yinhe_editor_core::ResizeSide, i64)> = None;
        let mut selection_scale_delta: Option<u64> = None;
        let mut riff_repeat: Option<(i64, i64)> = None;

        let mut frame = |raw| {
            run_sel_frame_full(
                &ctx,
                raw,
                &mut view,
                &midi,
                &mut selected,
                &mut cursor_tick,
                &mut note_drag_delta,
                &mut note_resize_delta,
                &mut selection_scale_delta,
                &mut riff_repeat,
                &mut sel_rect,
                &std::collections::HashSet::new(),
                Some(0),
            )
        };
        let _ = frame(press_event(press));
        let _ = frame(drag_event(release));
        let out = frame(release_event(release));
        drop(frame);

        assert_eq!(
            sel_rect.rects.len(),
            1,
            "拖动右缘不得新增选框（mode={mode:?}, press={press:?}）"
        );
        assert_eq!(
            cursor_tick, None,
            "拖动右缘后松开不得把 playhead 跳到释放位置"
        );
        match mode {
            SelectionDragMode::Gate => {
                assert!(note_resize_delta.is_some(), "Gate 应提交批量长度");
                assert!(out.scale_delta.is_none(), "Gate 不应提交整体变速");
                assert!(out.riff_repeat.is_none(), "Gate 不应提交 Riff");
            }
            SelectionDragMode::Scale => {
                assert!(out.scale_delta.is_some(), "Scale 应提交整体变速");
                assert!(out.riff_repeat.is_none(), "Scale 不应提交 Riff");
            }
            SelectionDragMode::Riff => {
                assert!(out.riff_repeat.is_some(), "Riff 应提交重复");
                assert!(out.scale_delta.is_none(), "Riff 不应提交整体变速");
            }
        }
    }
}

/// 回归：右缘整体变速松手帧必须保留最终位置的 ghost/hidden 与选框预览，
/// 不能先闪回原位置等下一帧模型刷新。
#[test]
fn scale_drag_release_keeps_final_ghost_and_selection_preview() {
    let ctx = egui::Context::default();
    store_drag_mode(&ctx, SelectionDragMode::Scale);
    let mut view = test_view();
    view.viewport_h = 600.0;
    let midi = make_midi(vec![(100, 0, 240, 0, 100), (110, 240, 480, 0, 100)]);
    let mut selected = yinhe_core::Selection::default();
    selected.add_rect_track(0, 480, 100, 110, 0, 0);
    let mut sel_rect = yinhe_editor_core::edit_state::SelRectState::default();
    sel_rect.push_rect((0.0, 480.0, 100, 110), false);
    let mut cursor_tick = None;
    let mut note_drag_delta = None;
    let mut note_resize_delta = None;
    let mut selection_scale_delta = None;
    let mut riff_repeat = None;
    let mut frame = |raw| {
        run_sel_frame_full(
            &ctx,
            raw,
            &mut view,
            &midi,
            &mut selected,
            &mut cursor_tick,
            &mut note_drag_delta,
            &mut note_resize_delta,
            &mut selection_scale_delta,
            &mut riff_repeat,
            &mut sel_rect,
            &std::collections::HashSet::new(),
            Some(0),
        )
    };
    let press = egui::pos2(480.0, 225.0);
    let drag = egui::pos2(600.0, 225.0);
    let _ = frame(press_event(press));
    let drag_out = frame(drag_event(drag));
    assert_eq!(drag_out.ghost_count, 2, "拖动中应有变速 ghost");
    let out = frame(release_event(drag));
    assert_eq!(out.scale_delta, Some(600));
    assert_eq!(out.ghost_count, 2, "松手帧应保留最终 ghost 数量");
    assert_eq!(out.hidden_count, 2, "松手帧应继续隐藏原音符");
    let mut ghosts = out.ghosts;
    ghosts.sort_unstable();
    assert_eq!(
        ghosts,
        vec![(0, 300, 100, 0, 100), (300, 600, 110, 0, 100)],
        "松手帧 ghost 必须落在提交后的跨度位置"
    );
    assert_eq!(
        sel_rect.effective_rects(),
        vec![(0.0, 600.0, 100, 110)],
        "松手帧选框应显示最终跨度"
    );
    assert_eq!(
        sel_rect.rects,
        vec![(0.0, 480.0, 100, 110)],
        "正式选框仍为原值，由提交缩放正式落位"
    );
}

/// 回归：量化关闭时指针 tick 可为小数，拖动预览必须和提交使用同一个取整跨度。
/// 曾用未取整 span 计算 ghost，命中提交跨度取整后位置会差 1 tick。
#[test]
fn scale_drag_fractional_pointer_uses_committed_span() {
    let ctx = egui::Context::default();
    store_drag_mode(&ctx, SelectionDragMode::Scale);
    let mut view = test_view();
    view.viewport_h = 600.0;
    let midi = make_midi(vec![(100, 0, 240, 0, 100)]);
    let mut selected = yinhe_core::Selection::default();
    selected.add_rect_track(0, 480, 100, 110, 0, 0);
    let mut sel_rect = yinhe_editor_core::edit_state::SelRectState::default();
    sel_rect.push_rect((0.0, 480.0, 100, 110), false);
    let mut cursor_tick = None;
    let mut note_drag_delta = None;
    let mut note_resize_delta = None;
    let mut selection_scale_delta = None;
    let mut riff_repeat = None;
    let mut frame = |raw| {
        run_sel_frame_full_quantize(
            &ctx,
            raw,
            &mut view,
            &midi,
            &mut selected,
            &mut cursor_tick,
            &mut note_drag_delta,
            &mut note_resize_delta,
            &mut selection_scale_delta,
            &mut riff_repeat,
            &mut sel_rect,
            &std::collections::HashSet::new(),
            Some(0),
            QuantizePreset::Off,
        )
    };
    let press = egui::pos2(480.0, 225.0);
    // 拖到 600.5 tick：span=600.5，提交取整为 601。
    let drag = egui::pos2(600.5, 225.0);
    let _ = frame(press_event(press));
    let drag_out = frame(drag_event(drag));
    let out = frame(release_event(drag));
    assert_eq!(out.scale_delta, Some(601));
    assert_eq!(
        drag_out.ghosts, out.ghosts,
        "拖动帧 ghost 必须与松手提交帧一致（span=601）"
    );
    assert_eq!(
        out.ghosts,
        vec![(0, 301, 100, 0, 100)],
        "0..240 按 601/480 缩放后末点 = round(300.5) = 301"
    );
}

/// 回归：组拖越界时预览与核心提交一样把单个音符起点夹到 0，
/// 而不是丢弃越界音符导致预览少音符。
#[test]
fn note_drag_negative_offsets_clamp_ghosts_to_zero_like_commit() {
    let ctx = egui::Context::default();
    let mut view = test_view();
    view.viewport_h = 600.0;
    let midi = make_midi(vec![(90, 0, 120, 0, 100), (90, 120, 240, 0, 100)]);
    let mut selected = yinhe_core::Selection::default();
    selected.add_rect_track(0, 240, 90, 90, 0, 0);
    let mut sel_rect = yinhe_editor_core::edit_state::SelRectState::default();
    sel_rect.push_rect((0.0, 240.0, 90, 90), false);
    let mut cursor_tick = None;
    let mut note_drag_delta = None;
    let mut note_resize_delta = None;
    let mut selection_scale_delta = None;
    let mut riff_repeat = None;
    let mut frame = |raw| {
        run_sel_frame_full(
            &ctx,
            raw,
            &mut view,
            &midi,
            &mut selected,
            &mut cursor_tick,
            &mut note_drag_delta,
            &mut note_resize_delta,
            &mut selection_scale_delta,
            &mut riff_repeat,
            &mut sel_rect,
            &std::collections::HashSet::new(),
            Some(0),
        )
    };
    // press tick 180（选中音符内），拖到 tick 60 → dt = -120。
    let press = egui::pos2(180.0, 375.0);
    let drag = egui::pos2(60.0, 375.0);
    let _ = frame(press_event(press));
    let drag_out = frame(drag_event(drag));
    let out = frame(release_event(drag));
    let mut drag_ghosts = drag_out.ghosts.clone();
    drag_ghosts.sort_unstable();
    assert_eq!(
        drag_ghosts,
        vec![(0, 120, 90, 0, 100), (0, 120, 90, 0, 100)],
        "0..120 保持在 0..120，120..240 夹到 0..120"
    );
    assert_eq!(out.ghost_count, 2, "松手帧保留最终预览");
    assert_eq!(
        note_drag_delta,
        Some(crate::piano_view::NoteDragDelta::chromatic(-120, 0, false))
    );
}

/// Riff 拖动时选框必须像新建选框一样实时扩大，而不是等松手才更新。
#[test]
fn riff_drag_previews_expanded_selection_live() {
    let ctx = egui::Context::default();
    crate::widgets::selection_actions::store_drag_mode(
        &ctx,
        crate::widgets::selection_actions::SelectionDragMode::Riff,
    );
    let mut view = test_view();
    view.viewport_h = 600.0;
    let midi = make_midi(vec![]);
    let mut selected = yinhe_core::Selection::default();
    selected.add_rect_track(0, 480, 100, 110, 0, 0);
    let mut sel_rect = yinhe_editor_core::edit_state::SelRectState::default();
    sel_rect.push_rect((0.0, 480.0, 100, 110), false);
    let mut cursor_tick: Option<f64> = None;
    let mut note_drag_delta: Option<crate::piano_view::NoteDragDelta> = None;
    let mut note_resize_delta: Option<(yinhe_editor_core::ResizeSide, i64)> = None;
    let mut selection_scale_delta: Option<u64> = None;
    let mut riff_repeat: Option<(i64, i64)> = None;

    macro_rules! run_frame {
        ($raw:expr) => {
            run_sel_frame_full(
                &ctx,
                $raw,
                &mut view,
                &midi,
                &mut selected,
                &mut cursor_tick,
                &mut note_drag_delta,
                &mut note_resize_delta,
                &mut selection_scale_delta,
                &mut riff_repeat,
                &mut sel_rect,
                &std::collections::HashSet::new(),
                Some(0),
            )
        };
    }

    // 选框 (0..480, key 100..110)，右缘 x=480、底部 y=270。
    let press = egui::pos2(480.0, 270.0);
    // y=299 落在 key 98 的行内；y=300 正好是行边界，`y_to_key` 会归到下一行。
    let drag = egui::pos2(600.0, 299.0);
    let _ = run_frame!(press_event(press));
    let drag_out = run_frame!(drag_event(drag));
    let live = drag_out.riff_feedback.expect("Riff 拖动应写入实时反馈");
    assert_eq!((live.extent_ticks, live.extent_keys), (120, -2));
    assert_eq!((live.period_ticks, live.period_keys), (480, 11));
    assert_eq!(
        crate::piano_view::drag::riff_extent_breakdown(live.extent_ticks, live.period_ticks),
        (0, 120),
        "部分周期按实际余量显示，不四舍五入"
    );

    assert_eq!(
        sel_rect.rects,
        vec![(0.0, 480.0, 100, 110)],
        "拖动中不能把预览写进正式选框"
    );
    assert_eq!(
        sel_rect.effective_rects(),
        vec![(0.0, 600.0, 98, 110)],
        "拖动中选框应实时覆盖原选区 + 重复范围"
    );

    let out = run_frame!(release_event(drag));
    let released = out.riff_feedback.expect("松手帧保留最终实时反馈");
    assert_eq!((released.extent_ticks, released.extent_keys), (120, -2));
    assert_eq!(
        out.riff_repeat,
        Some((120, -2)),
        "松手应提交横向 +120 tick、纵向 -2 key 的 Riff"
    );
    assert_eq!(
        sel_rect.effective_rects(),
        vec![(0.0, 600.0, 98, 110)],
        "松手帧仍应显示扩大的选框，供本帧 overlay 绘制"
    );
}

/// 回归：选择工具单击未选中音符（不拖动）应选中它。
#[test]
fn click_note_selects_it_without_move() {
    let ctx = egui::Context::default();
    let mut view = test_view();
    view.viewport_h = 600.0;
    let midi = make_midi(vec![(100, 0, 480, 0, 100)]);
    let mut selected = yinhe_core::Selection::default();
    let mut sel_rect = yinhe_editor_core::edit_state::SelRectState::default();
    let mut cursor_tick: Option<f64> = None;
    let mut note_drag_delta: Option<crate::piano_view::NoteDragDelta> = None;
    let mut note_resize_delta: Option<(yinhe_editor_core::ResizeSide, i64)> = None;

    let pos = egui::pos2(240.0, 275.0);
    let _ = run_sel_frame(
        &ctx,
        press_event(pos),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        Some(0),
    );
    let (_, _, pencil) = run_sel_frame(
        &ctx,
        release_event(pos),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        Some(0),
    );
    assert!(pencil.is_none(), "单击不应提交移动");
    assert!(selected.contains(0, 0, 100), "单击音符应把它加入选区");
}

/// 双击空白处 → 创建音符（选择工具）。
#[test]
fn double_click_creates_note() {
    let ctx = egui::Context::default();
    let mut view = test_view();
    view.viewport_h = 600.0;
    let midi = make_midi(vec![]);
    let mut selected = yinhe_core::Selection::default();
    let mut sel_rect = yinhe_editor_core::edit_state::SelRectState::default();
    let mut cursor_tick: Option<f64> = None;
    let mut note_drag_delta: Option<crate::piano_view::NoteDragDelta> = None;
    let mut note_resize_delta: Option<(yinhe_editor_core::ResizeSide, i64)> = None;

    // 双击位置：tick 360（1/16 网格 480×4/16=120 的网格点）、key 90 → y = (127-90)*10 + 5 = 375。
    let pos = egui::pos2(360.0, 375.0);
    let _ = run_sel_frame(
        &ctx,
        press_event(pos),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        Some(0),
    );
    let _ = run_sel_frame(
        &ctx,
        release_event(pos),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        Some(0),
    );
    let _ = run_sel_frame(
        &ctx,
        press_event(pos),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        Some(0),
    );
    // egui 在第二击 release 帧判定 double-click。
    let (note_event, previews, _) = run_sel_frame(
        &ctx,
        release_event(pos),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        Some(0),
    );

    let (note, track) = note_event.expect("双击空白应创建音符");
    assert_eq!(track, 0);
    assert_eq!(note.start_tick, 360, "起点按量化 snap");
    assert_eq!(note.end_tick, 480, "长度 = 一个量化间隔");
    assert_eq!(note.key, 90);
    assert!(
        matches!(
            previews.first(),
            Some(crate::piano_view::PreviewReq::Note(_))
        ),
        "双击创建应触发听觉预览"
    );
}

/// 双击已有音符的位置 → 不创建（保持选择工具行为）。
#[test]
fn double_click_on_existing_note_does_not_create() {
    let ctx = egui::Context::default();
    let mut view = test_view();
    view.viewport_h = 600.0;
    let midi = make_midi(vec![(90, 300, 330, 0, 100)]);
    let mut selected = yinhe_core::Selection::default();
    let mut sel_rect = yinhe_editor_core::edit_state::SelRectState::default();
    let mut cursor_tick: Option<f64> = None;
    let mut note_drag_delta: Option<crate::piano_view::NoteDragDelta> = None;
    let mut note_resize_delta: Option<(yinhe_editor_core::ResizeSide, i64)> = None;

    // 音符 (tick 300..330, key 90)：中心点 (315, 375)。
    let pos = egui::pos2(315.0, 375.0);
    let _ = run_sel_frame(
        &ctx,
        press_event(pos),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        Some(0),
    );
    let _ = run_sel_frame(
        &ctx,
        release_event(pos),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        Some(0),
    );
    let _ = run_sel_frame(
        &ctx,
        press_event(pos),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        Some(0),
    );
    // egui 在第二击 release 帧判定 double-click。
    let (note_event, _, _) = run_sel_frame(
        &ctx,
        release_event(pos),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        Some(0),
    );

    assert!(note_event.is_none(), "双击已有音符不得创建新音符");
}

/// 无选中音轨时双击：PR 编辑目标 = None（不再回退到第一个非 Conductor 轨），
/// 不得创建音符。
#[test]
fn double_click_without_selection_creates_nothing() {
    let ctx = egui::Context::default();
    let mut view = test_view();
    view.viewport_h = 600.0;
    let midi = make_midi(vec![]);
    let mut selected = yinhe_core::Selection::default();
    let mut sel_rect = yinhe_editor_core::edit_state::SelRectState::default();
    let mut cursor_tick: Option<f64> = None;
    let mut note_drag_delta: Option<crate::piano_view::NoteDragDelta> = None;
    let mut note_resize_delta: Option<(yinhe_editor_core::ResizeSide, i64)> = None;

    let pos = egui::pos2(300.0, 375.0);
    let _ = run_sel_frame(
        &ctx,
        press_event(pos),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        None,
    );
    let _ = run_sel_frame(
        &ctx,
        release_event(pos),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        None,
    );
    let _ = run_sel_frame(
        &ctx,
        press_event(pos),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        None,
    );
    // egui 在第二击 release 帧判定 double-click。
    let (note_event, _, _) = run_sel_frame(
        &ctx,
        release_event(pos),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        None,
    );

    assert!(note_event.is_none(), "无选中音轨时双击不得创建音符");
}

/// 框选到音符 → 普通选框；框选空区域 → 自动变垂直选框（全 128 键）。
#[test]
fn empty_marquee_becomes_vertical_selection() {
    let ctx = egui::Context::default();
    let mut view = test_view();
    view.viewport_h = 600.0;
    // 音符在 key 100（tick 100..200），框选 key 85..95 区域 → 无音符。
    let midi = make_midi(vec![(100, 100, 200, 0, 100)]);
    let mut selected = yinhe_core::Selection::default();
    let mut sel_rect = yinhe_editor_core::edit_state::SelRectState::default();
    let mut cursor_tick: Option<f64> = None;
    let mut note_drag_delta: Option<crate::piano_view::NoteDragDelta> = None;
    let mut note_resize_delta: Option<(yinhe_editor_core::ResizeSide, i64)> = None;

    // key 85 → y=(127-85)*10=420；key 95 → y=(127-95)*10=320。
    let start = egui::pos2(50.0, 420.0);
    let end = egui::pos2(150.0, 320.0);
    let _ = run_sel_frame(
        &ctx,
        press_event(start),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        Some(0),
    );
    let _ = run_sel_frame(
        &ctx,
        drag_event(end),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        Some(0),
    );
    let _ = run_sel_frame(
        &ctx,
        release_event(end),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        Some(0),
    );

    assert_eq!(sel_rect.rects.len(), 1, "应有一个选框");
    let (t0, t1, kl, kh) = sel_rect.rects[0];
    assert_eq!((kl, kh), (0, 127), "空区域框选应变为全 128 键垂直选框");
    assert!(t0 < t1);
    assert!(
        sel_rect.has_auto_vertical(),
        "自动切换的垂直选框应打标记（拖动锁定上下）"
    );
    // 选中范围也应覆盖全键。
    assert!(
        selected.rects.iter().any(|r| r.2 == 0 && r.3 == 127),
        "selected 应包含全键范围"
    );
}

/// 回归测试：空区域框选自动生成的垂直选框拖动时上下锁定（与 SelectVertical 一致）。
/// （曾 bug：普通 Select 的垂直选框仍可上下移动，破坏全键 0..127 语义。）
#[test]
fn vertical_marquee_drag_locks_key() {
    let ctx = egui::Context::default();
    let mut view = test_view();
    view.viewport_h = 600.0;
    let midi = make_midi(vec![]);
    let mut selected = yinhe_core::Selection::default();
    let mut sel_rect = yinhe_editor_core::edit_state::SelRectState::default();
    // 自动生成的垂直选框（全键 0..127，tick 0..480）——空区域框选场景。
    sel_rect.push_rect((0.0, 480.0, 0, 127), true);
    let mut cursor_tick: Option<f64> = None;
    let mut note_drag_delta: Option<crate::piano_view::NoteDragDelta> = None;
    let mut note_resize_delta: Option<(yinhe_editor_core::ResizeSide, i64)> = None;

    // key 89 → y=(127-89)*10=380：选框内按下，拖到 y=480（key 79，即向下 10 键）。
    let press = egui::pos2(300.0, 380.0);
    let end = egui::pos2(420.0, 480.0);
    let _ = run_sel_frame(
        &ctx,
        press_event(press),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        Some(0),
    );
    let _ = run_sel_frame(
        &ctx,
        drag_event(end),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        Some(0),
    );
    let _ = run_sel_frame(
        &ctx,
        release_event(end),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        Some(0),
    );

    assert_eq!(
        note_drag_delta,
        Some(crate::piano_view::NoteDragDelta::chromatic(120, 0, false)),
        "垂直选框只能水平移动，dk 必须为 0"
    );
    assert_eq!(
        sel_rect.rects,
        vec![(120.0, 600.0, 0, 127)],
        "垂直选框移动后仍须保持全键 0..127"
    );
}

/// 回归测试：用户手动框选出的全键选框（0..127）仍可上下移动——
/// 只有空区域框选自动切换的垂直选框才锁定上下。
#[test]
fn manual_full_key_marquee_can_move_vertically() {
    let ctx = egui::Context::default();
    let mut view = test_view();
    view.viewport_h = 600.0;
    let midi = make_midi(vec![]);
    let mut selected = yinhe_core::Selection::default();
    let mut sel_rect = yinhe_editor_core::edit_state::SelRectState::default();
    // 手动全键选框（0..127，无自动垂直标记）。
    sel_rect.push_rect((0.0, 480.0, 0, 127), false);
    let mut cursor_tick: Option<f64> = None;
    let mut note_drag_delta: Option<crate::piano_view::NoteDragDelta> = None;
    let mut note_resize_delta: Option<(yinhe_editor_core::ResizeSide, i64)> = None;

    // key 89 → y=(127-89)*10=380：选框内按下，拖到 y=480（key 79，向下 10 键）。
    let press = egui::pos2(300.0, 380.0);
    let end = egui::pos2(420.0, 480.0);
    let _ = run_sel_frame(
        &ctx,
        press_event(press),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        Some(0),
    );
    let _ = run_sel_frame(
        &ctx,
        drag_event(end),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        Some(0),
    );
    let _ = run_sel_frame(
        &ctx,
        release_event(end),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        Some(0),
    );

    assert_eq!(
        note_drag_delta,
        Some(crate::piano_view::NoteDragDelta::chromatic(120, -10, false)),
        "手动全键选框应保留上下移动权利"
    );
    assert_eq!(
        sel_rect.rects,
        vec![(120.0, 600.0, 0, 117)],
        "手动全键选框上下移动后 key 范围随之偏移"
    );
}

/// 框选到音符 → 保持普通选框（不垂直化）。
#[test]
fn marquee_with_notes_stays_rectangular() {
    let ctx = egui::Context::default();
    let mut view = test_view();
    view.viewport_h = 600.0;
    // key 90（tick 100..200）在框选范围内。
    let midi = make_midi(vec![(90, 100, 200, 0, 100)]);
    let mut selected = yinhe_core::Selection::default();
    let mut sel_rect = yinhe_editor_core::edit_state::SelRectState::default();
    let mut cursor_tick: Option<f64> = None;
    let mut note_drag_delta: Option<crate::piano_view::NoteDragDelta> = None;
    let mut note_resize_delta: Option<(yinhe_editor_core::ResizeSide, i64)> = None;

    // key 85..95 区域框选（key 90 音符在内）。
    let start = egui::pos2(50.0, 420.0);
    let end = egui::pos2(150.0, 320.0);
    let _ = run_sel_frame(
        &ctx,
        press_event(start),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        Some(0),
    );
    let _ = run_sel_frame(
        &ctx,
        drag_event(end),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        Some(0),
    );
    let _ = run_sel_frame(
        &ctx,
        release_event(end),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        Some(0),
    );

    assert_eq!(sel_rect.rects.len(), 1);
    let (_, _, kl, kh) = sel_rect.rects[0];
    assert!(
        kl >= 85 && kh <= 95,
        "有音符的选框应保持矩形范围，实际 kl={kl} kh={kh}"
    );
}

/// 单音符边缘伸缩（不用先选中）：press 音符右边缘 → 拖 → release 提交。
#[test]
fn select_tool_resizes_single_note_without_selection() {
    let ctx = egui::Context::default();
    let mut view = test_view();
    view.viewport_h = 600.0;
    // 音符 (tick 300..330, key 90)：右边缘 x=330，key 90 → y=375。
    let midi = make_midi(vec![(90, 300, 330, 0, 100)]);
    let mut selected = yinhe_core::Selection::default();
    let mut sel_rect = yinhe_editor_core::edit_state::SelRectState::default();
    let mut cursor_tick: Option<f64> = None;
    let mut note_drag_delta: Option<crate::piano_view::NoteDragDelta> = None;
    let mut note_resize_delta: Option<(yinhe_editor_core::ResizeSide, i64)> = None;

    let press = egui::pos2(330.0, 375.0);
    let release = egui::pos2(360.0, 375.0);
    let _ = run_sel_frame(
        &ctx,
        press_event(press),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        Some(0),
    );
    let _ = run_sel_frame(
        &ctx,
        drag_event(release),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        Some(0),
    );
    let (_, _, pencil_drag) = run_sel_frame(
        &ctx,
        release_event(release),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        Some(0),
    );

    assert!(
        matches!(
            pencil_drag,
            Some(yinhe_types::PencilNoteDrag::ResizeRight {
                track: 0,
                start_tick: 300,
                key: 90,
                new_end_tick: 360,
                ..
            })
        ),
        "音符右边缘应从 330 伸到 360，实际 {pencil_drag:?}"
    );
    assert_eq!(note_drag_delta, None, "未选中时按音符边缘不得启动选区移动");
    assert!(selected.is_empty(), "选区不应被修改");
    assert!(sel_rect.is_empty(), "选框不应被修改");
}

/// 单音符左边缘伸缩（不用先选中）。
#[test]
fn select_tool_resizes_single_note_left_edge() {
    let ctx = egui::Context::default();
    let mut view = test_view();
    view.viewport_h = 600.0;
    // 音符 (tick 300..480, key 90)：左边缘 x=300，拖到 x=240（1/16 网格点）。
    let midi = make_midi(vec![(90, 300, 480, 0, 100)]);
    let mut selected = yinhe_core::Selection::default();
    let mut sel_rect = yinhe_editor_core::edit_state::SelRectState::default();
    let mut cursor_tick: Option<f64> = None;
    let mut note_drag_delta: Option<crate::piano_view::NoteDragDelta> = None;
    let mut note_resize_delta: Option<(yinhe_editor_core::ResizeSide, i64)> = None;

    let press = egui::pos2(300.0, 375.0);
    let release = egui::pos2(240.0, 375.0);
    let _ = run_sel_frame(
        &ctx,
        press_event(press),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        Some(0),
    );
    let _ = run_sel_frame(
        &ctx,
        drag_event(release),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        Some(0),
    );
    let (_, _, pencil_drag) = run_sel_frame(
        &ctx,
        release_event(release),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        Some(0),
    );

    assert!(
        matches!(
            pencil_drag,
            Some(yinhe_types::PencilNoteDrag::ResizeLeft {
                track: 0,
                start_tick: 300,
                key: 90,
                new_start_tick: 240,
                ..
            })
        ),
        "音符左边缘应从 300 缩到 240，实际 {pencil_drag:?}"
    );
    assert_eq!(cursor_tick, None, "伸缩后松开不得把 playhead 跳到释放位置");
}

/// 回归：未选中音轨（write_track=None）时，选框工具不得移动音符。
/// （之前 write_track 无选中时回退到第一个非 Conductor 轨，单音符移动仍可用。）
#[test]
fn select_tool_moves_nothing_without_selected_track() {
    let ctx = egui::Context::default();
    let mut view = test_view();
    view.viewport_h = 600.0;
    let midi = make_midi(vec![(90, 300, 330, 0, 100)]);
    let mut selected = yinhe_core::Selection::default();
    let mut sel_rect = yinhe_editor_core::edit_state::SelRectState::default();
    let mut cursor_tick: Option<f64> = None;
    let mut note_drag_delta: Option<crate::piano_view::NoteDragDelta> = None;
    let mut note_resize_delta: Option<(yinhe_editor_core::ResizeSide, i64)> = None;

    let press = egui::pos2(315.0, 375.0);
    let release = egui::pos2(435.0, 375.0);
    let _ = run_sel_frame(
        &ctx,
        press_event(press),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        None,
    );
    let _ = run_sel_frame(
        &ctx,
        drag_event(release),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        None,
    );
    let (_, _, pencil_drag) = run_sel_frame(
        &ctx,
        release_event(release),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        None,
    );

    assert!(
        pencil_drag.is_none(),
        "未选中音轨时不得移动音符，实际 {pencil_drag:?}"
    );
    assert_eq!(note_drag_delta, None, "未选中音轨时不得启动选区移动");
}

/// 单音符移动（有选中音轨，不用先选中音符）：press 音符中部 → 拖 → release 提交。
#[test]
fn select_tool_moves_single_note_without_selection() {
    let ctx = egui::Context::default();
    let mut view = test_view();
    view.viewport_h = 600.0;
    // 音符 (tick 300..330, key 90)：中心 (315, 375)，无任何选框。
    let midi = make_midi(vec![(90, 300, 330, 0, 100)]);
    let mut selected = yinhe_core::Selection::default();
    let mut sel_rect = yinhe_editor_core::edit_state::SelRectState::default();
    let mut cursor_tick: Option<f64> = None;
    let mut note_drag_delta: Option<crate::piano_view::NoteDragDelta> = None;
    let mut note_resize_delta: Option<(yinhe_editor_core::ResizeSide, i64)> = None;

    // press tick 315 → snap 360；release tick 435 → snap 480：dt = +120。
    let press = egui::pos2(315.0, 375.0);
    let release = egui::pos2(435.0, 375.0);
    let _ = run_sel_frame(
        &ctx,
        press_event(press),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        Some(0),
    );
    let _ = run_sel_frame(
        &ctx,
        drag_event(release),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        Some(0),
    );
    let (_, _, pencil_drag) = run_sel_frame(
        &ctx,
        release_event(release),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        Some(0),
    );

    assert!(
        matches!(
            pencil_drag,
            Some(yinhe_types::PencilNoteDrag::Move {
                track: 0,
                start_tick: 300,
                key: 90,
                delta_ticks: 120,
                delta_keys: 0,
                ..
            })
        ),
        "未选中音符应直接移动 +120 tick，实际 {pencil_drag:?}"
    );
    assert_eq!(note_drag_delta, None, "不得启动选区移动");
    assert!(selected.is_empty(), "选区不应被修改");
    assert!(sel_rect.is_empty(), "选框不应被修改");
}

/// bug 回归：框选作用域 = track_selected（只选中 track 5 时框选只作用于它）。
#[test]
fn marquee_respects_track_selected() {
    let ctx = egui::Context::default();
    let mut view = test_view();
    view.viewport_h = 600.0;
    // track 0 和 track 5 在框选区域内都有音符。
    let midi = make_midi(vec![(90, 100, 200, 0, 100), (90, 100, 200, 5, 100)]);
    let mut selected = yinhe_core::Selection::default();
    let mut sel_rect = yinhe_editor_core::edit_state::SelRectState::default();
    let mut cursor_tick: Option<f64> = None;
    let mut note_drag_delta: Option<crate::piano_view::NoteDragDelta> = None;
    let mut note_resize_delta: Option<(yinhe_editor_core::ResizeSide, i64)> = None;

    // 框选 tick 50..250、key 85..95 区域（两个音符都在内）。
    let start = egui::pos2(50.0, 420.0);
    let end = egui::pos2(250.0, 320.0);
    let _ = run_sel_frame(
        &ctx,
        press_event(start),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &[5u16].into_iter().collect(),
        Some(0),
    );
    let _ = run_sel_frame(
        &ctx,
        drag_event(end),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &[5u16].into_iter().collect(),
        Some(0),
    );
    let _ = run_sel_frame(
        &ctx,
        release_event(end),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &[5u16].into_iter().collect(),
        Some(0),
    );

    assert_eq!(selected.rects.len(), 1, "框选应只产生一个选区 rect");
    let (_, _, _, _, tl, th) = selected.rects[0];
    assert_eq!((tl, th), (5, 5), "框选应只作用于选中音轨 5");
    assert!(selected.contains(5, 100, 90), "选中音轨音符应被选中");
    assert!(!selected.contains(0, 100, 90), "未选中音轨的音符不得被选中");
}

/// 回归测试：按住 Alt 拖动未选中的单音符 → 走复制通道（note_drag_delta.alt == true），
/// 而不是普通移动。配合 document.duplicate_selected_to 的 revision bump（Bug 7）
/// 保证副本可见（Bug 9 的根因是复制后 GPU 缓存不失效，导致看起来'拖不动'）。
#[test]
fn select_tool_alt_copies_single_note() {
    let ctx = egui::Context::default();
    let mut view = test_view();
    view.viewport_h = 600.0;
    let midi = make_midi(vec![(90, 300, 330, 0, 100)]);
    let mut selected = yinhe_core::Selection::default();
    let mut sel_rect = yinhe_editor_core::edit_state::SelRectState::default();
    let mut cursor_tick: Option<f64> = None;
    let mut note_drag_delta: Option<crate::piano_view::NoteDragDelta> = None;
    let mut note_resize_delta: Option<(yinhe_editor_core::ResizeSide, i64)> = None;

    let mods = egui::Modifiers {
        alt: true,
        ..Default::default()
    };
    let press_evt = |pos: egui::Pos2| {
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
    };

    let press = egui::pos2(315.0, 375.0);
    let release = egui::pos2(435.0, 375.0);
    let _ = run_sel_frame(
        &ctx,
        press_evt(press),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        Some(0),
    );
    let _ = run_sel_frame(
        &ctx,
        drag_event(release),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        Some(0),
    );
    let (_, _, pencil_drag) = run_sel_frame(
        &ctx,
        release_event(release),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        Some(0),
    );

    // Alt+单音符拖动 → 复制通道（alt=true），并清除原选区、把该音符置为唯一选中；
    // 不得走铅笔移动通道（PencilNoteDrag）。
    assert_eq!(
        note_drag_delta,
        Some(crate::piano_view::NoteDragDelta::chromatic(120, 0, true)),
        "Alt 单音符拖动应走复制通道 (dt=120, dk=0, alt=true)"
    );
    assert!(pencil_drag.is_none(), "Alt 复制不得走铅笔移动通道");
}

/// 回归测试：选框拖拽状态机进行中（含 Alt 克隆）时 sel_drag_in_progress 必须为 true。
/// effective_tool 据此锁定选择工具——否则 Alt 克隆拖出音符原位后 hover 命中失败，
/// 会被临时切成铅笔工具、中断本次拖拽。
#[test]
fn sel_drag_in_progress_reflects_persisted_state() {
    let ctx = egui::Context::default();
    let raw = egui::RawInput::default();

    // run_ui 返回的 FullOutput 含字体纹理 delta，丢弃前必须 clear（epaint 断言）。
    let run = |raw: egui::RawInput, f: &mut dyn FnMut(&egui::Ui)| {
        let mut out = ctx.run_ui(raw, |ui| f(ui));
        out.textures_delta.clear();
    };

    // 无拖拽状态 → false
    let mut result = true;
    run(raw.clone(), &mut |ui| {
        result = sel_drag_in_progress(ui);
    });
    assert!(!result, "无拖拽状态时应为 false");

    // 写入"单音符移动（Alt 克隆）"持久化状态（跨帧保持）→ true
    run(raw.clone(), &mut |ui| {
        ui.data_mut(|d| {
            d.insert_persisted(
                ui.scope_id().with("sel_note_move_state"),
                Some((0u16, 300u32, 90u8, 330u32, 300.0f64, 0i32, true, 0u32)),
            )
        });
    });
    run(raw.clone(), &mut |ui| {
        result = sel_drag_in_progress(ui);
    });
    assert!(result, "Alt 克隆拖拽进行中应为 true");

    // 写入"选区整体移动（Alt 克隆）"持久化状态 → 同样为 true
    run(raw.clone(), &mut |ui| {
        ui.data_mut(|d| {
            d.insert_persisted(
                ui.scope_id().with("sel_note_move_state"),
                Option::<SelNoteMove>::None,
            );
            d.insert_persisted(
                ui.scope_id().with("note_drag_origin"),
                Some((300.0f64, 90.0f64, true)),
            );
        });
    });
    run(raw, &mut |ui| {
        result = sel_drag_in_progress(ui);
    });
    assert!(result, "选区 Alt 克隆拖拽进行中应为 true");
}

/// 跑一帧剪刀锚点线工具。
fn run_anchor_frame(
    ctx: &egui::Context,
    raw: egui::RawInput,
    view: &mut yinhe_types::PianoRollView,
    line: &mut Option<yinhe_editor_core::edit_state::AnchorLine>,
    id_suffix: &'static str,
) {
    // run_ui 返回的 FullOutput 含字体纹理 delta，丢弃前必须 clear（epaint 断言）。
    ctx.run_ui(raw, |ui| {
        crate::piano_view::anchor_line::frame(
            ui,
            content(),
            content(),
            view,
            line,
            QuantizePreset::Fraction(1, 16),
            480,
            None,
            10000.0,
            id_suffix,
        );
    })
    .textures_delta
    .clear();
}

/// 剪刀：单击空白清空线。
#[test]
fn scissors_click_clears_line() {
    let ctx = egui::Context::default();
    let mut view = test_view();
    view.viewport_h = 600.0;
    let mut line = Some(yinhe_editor_core::edit_state::AnchorLine {
        start: (120.0, 97),
        end: (360.0, 99),
    });
    let pos = egui::pos2(600.0, 300.0);

    run_anchor_frame(
        &ctx,
        press_event(pos),
        &mut view,
        &mut line,
        "scissors_drag",
    );
    run_anchor_frame(
        &ctx,
        release_event(pos),
        &mut view,
        &mut line,
        "scissors_drag",
    );
    assert!(line.is_none(), "剪刀单击空白应清空线");
}

/// 只关心 ghost 的旧测试入口；事件/永久对象测试用 `run_pen_frame_event`。
fn run_pen_frame(
    ctx: &egui::Context,
    raw: egui::RawInput,
    view: &mut yinhe_types::PianoRollView,
    region: &mut Option<yinhe_editor_core::region::Region>,
    region_links: &mut Vec<yinhe_editor_core::region_edit::EdgeLink>,
    active_region_id: &mut Option<yinhe_types::RegionId>,
    model: Option<&yinhe_core::YinModel>,
) -> Vec<(u32, u32, u8, u16, u8)> {
    run_pen_frame_event(
        ctx,
        raw,
        view,
        region,
        region_links,
        active_region_id,
        model,
    )
    .0
}

type PenFrameResult = (
    Vec<(u32, u32, u8, u16, u8)>,
    Option<crate::piano_view::PianoViewEvent>,
);

/// 跑一帧区域工具，返回（预览 ghost，向 App 提交的区域事件）。
fn run_pen_frame_event(
    ctx: &egui::Context,
    raw: egui::RawInput,
    view: &mut yinhe_types::PianoRollView,
    region: &mut Option<yinhe_editor_core::region::Region>,
    region_links: &mut Vec<yinhe_editor_core::region_edit::EdgeLink>,
    active_region_id: &mut Option<yinhe_types::RegionId>,
    model: Option<&yinhe_core::YinModel>,
) -> PenFrameResult {
    run_pen_frame_event_ex(
        ctx,
        raw,
        view,
        region,
        region_links,
        active_region_id,
        model,
        &[true],
        &[false],
        100,
        0,
    )
}

#[allow(clippy::too_many_arguments)]
fn run_pen_frame_event_ex(
    ctx: &egui::Context,
    raw: egui::RawInput,
    view: &mut yinhe_types::PianoRollView,
    region: &mut Option<yinhe_editor_core::region::Region>,
    region_links: &mut Vec<yinhe_editor_core::region_edit::EdgeLink>,
    active_region_id: &mut Option<yinhe_types::RegionId>,
    model: Option<&yinhe_core::YinModel>,
    track_visible: &[bool],
    track_locked: &[bool],
    write_velocity: u8,
    doc_id: u64,
) -> PenFrameResult {
    let mut ghosts = Vec::new();
    let mut event = None;
    let draft_id = egui::Id::NULL.with("pen_test_region_draft");
    let mut draft = ctx.data_mut(|d| {
        d.get_temp::<Option<yinhe_editor_core::region_draft::RegionDraft>>(draft_id)
            .unwrap_or(None)
    });
    ctx.run_ui(raw, |ui| {
        (ghosts, _) = crate::piano_view::region_tool::frame(
            ui,
            content(),
            content(),
            view,
            region,
            region_links,
            active_region_id,
            &mut draft,
            model,
            track_visible,
            track_locked,
            write_velocity,
            doc_id,
            QuantizePreset::Fraction(1, 16),
            480,
            None,
            10000.0,
            Some(0),
            &mut event,
        );
    })
    .textures_delta
    .clear();
    ctx.data_mut(|d| d.insert_temp(draft_id, draft));
    (ghosts, event)
}

/// 连点两下：产生两个角点，坐标按量化/行吸附。
#[test]
fn pen_click_creates_two_corner_anchors() {
    let ctx = egui::Context::default();
    let mut view = test_view();
    view.viewport_h = 600.0;
    let mut region = None;
    let mut region_links: Vec<yinhe_editor_core::region_edit::EdgeLink> = Vec::new();
    let mut active_region_id = None;
    let model = None;

    // key 68 行中心 y=595；key 72 行中心 y=555；tick 吸附 1/16@480 = 120。
    run_pen_frame(
        &ctx,
        press_event(egui::pos2(240.0, 295.0)),
        &mut view,
        &mut region,
        &mut region_links,
        &mut active_region_id,
        model,
    );
    run_pen_frame(
        &ctx,
        release_event(egui::pos2(240.0, 295.0)),
        &mut view,
        &mut region,
        &mut region_links,
        &mut active_region_id,
        model,
    );
    run_pen_frame(
        &ctx,
        press_event(egui::pos2(480.0, 255.0)),
        &mut view,
        &mut region,
        &mut region_links,
        &mut active_region_id,
        model,
    );
    run_pen_frame(
        &ctx,
        release_event(egui::pos2(480.0, 255.0)),
        &mut view,
        &mut region,
        &mut region_links,
        &mut active_region_id,
        model,
    );

    let region = region.expect("应有区域");
    let p = region.primary_contour().expect("应有轮廓");
    assert_eq!(p.anchors.len(), 2);
    assert_eq!(p.anchors[0].pos(), (240.0, 98.0));
    assert_eq!(p.anchors[1].pos(), (480.0, 102.0));
    assert!(
        p.anchors
            .iter()
            .all(|a| a.in_handle.is_none() && a.out_handle.is_none())
    );
}

/// 绘制中 press 后拖拽：新锚点成为平滑点，拖出对称手柄。
#[test]
fn pen_drag_creates_smooth_anchor_with_handles() {
    let ctx = egui::Context::default();
    let mut view = test_view();
    view.viewport_h = 600.0;
    let mut region = None;
    let mut region_links: Vec<yinhe_editor_core::region_edit::EdgeLink> = Vec::new();
    let mut active_region_id = None;
    let model = None;

    // 先单击空白进入绘制状态。
    run_pen_frame(
        &ctx,
        press_event(egui::pos2(240.0, 295.0)),
        &mut view,
        &mut region,
        &mut region_links,
        &mut active_region_id,
        model,
    );
    run_pen_frame(
        &ctx,
        release_event(egui::pos2(240.0, 295.0)),
        &mut view,
        &mut region,
        &mut region_links,
        &mut active_region_id,
        model,
    );
    // 绘制中按下并拖拽新锚点 → 拖出对称手柄。
    run_pen_frame(
        &ctx,
        press_event(egui::pos2(480.0, 255.0)),
        &mut view,
        &mut region,
        &mut region_links,
        &mut active_region_id,
        model,
    );
    run_pen_frame(
        &ctx,
        drag_event(egui::pos2(600.0, 245.0)),
        &mut view,
        &mut region,
        &mut region_links,
        &mut active_region_id,
        model,
    );
    run_pen_frame(
        &ctx,
        release_event(egui::pos2(600.0, 245.0)),
        &mut view,
        &mut region,
        &mut region_links,
        &mut active_region_id,
        model,
    );

    let region = region.expect("应有区域");
    let a = region.primary_contour().unwrap().anchors[1];
    assert_eq!(a.pos(), (480.0, 102.0));
    assert_eq!(a.out_handle, Some((120.0, 1.0)));
    assert_eq!(a.in_handle, Some((-120.0, -1.0)));
}

/// 未绘制时拖拽空白：生成闭合的普通区域（西侧起点 + 东侧默认 gate），不是单独的模式。
#[test]
fn pen_quick_drag_creates_closed_region() {
    let ctx = egui::Context::default();
    let mut view = test_view();
    view.viewport_h = 600.0;
    let mut region = None;
    let mut region_links: Vec<yinhe_editor_core::region_edit::EdgeLink> = Vec::new();
    let mut active_region_id = None;
    let model = None;

    run_pen_frame(
        &ctx,
        press_event(egui::pos2(240.0, 295.0)),
        &mut view,
        &mut region,
        &mut region_links,
        &mut active_region_id,
        model,
    );
    run_pen_frame(
        &ctx,
        drag_event(egui::pos2(480.0, 255.0)),
        &mut view,
        &mut region,
        &mut region_links,
        &mut active_region_id,
        model,
    );
    run_pen_frame(
        &ctx,
        release_event(egui::pos2(480.0, 255.0)),
        &mut view,
        &mut region,
        &mut region_links,
        &mut active_region_id,
        model,
    );

    let region = region.expect("拖拽应生成区域");
    let c = region.primary_contour().expect("应有轮廓");
    assert!(c.closed, "快速拖拽应直接闭合成区域");
    assert_eq!(c.anchors.len(), 4);
    assert_eq!(c.anchors[0].pos(), (240.0, 98.0));
    assert_eq!(c.anchors[1].pos(), (480.0, 102.0));
    // 默认 gate = 1/16@480 = 120 tick。
    assert_eq!(c.anchors[2].pos(), (600.0, 102.0));
    assert_eq!(c.anchors[3].pos(), (360.0, 98.0));
}

/// 快速拖拽松手自动提交 RegionCreate 事件（不再需要对号）。
#[test]
fn pen_quick_drag_emits_region_create_event() {
    let ctx = egui::Context::default();
    let mut view = test_view();
    view.viewport_h = 600.0;
    let mut region = None;
    let mut links = Vec::new();
    let mut active_id = None;

    for raw in [
        press_event(egui::pos2(240.0, 295.0)),
        drag_event(egui::pos2(480.0, 255.0)),
        release_event(egui::pos2(480.0, 255.0)),
    ] {
        let (_, event) = run_pen_frame_event(
            &ctx,
            raw,
            &mut view,
            &mut region,
            &mut links,
            &mut active_id,
            None,
        );
        if let Some(crate::piano_view::PianoViewEvent::RegionCreate {
            track,
            geometry,
            links: event_links,
            ..
        }) = event
        {
            assert_eq!(track, 0);
            assert_eq!(geometry, region.clone().unwrap());
            assert_eq!(event_links.len(), 1);
            assert_eq!(event_links, links);
        }
    }
    // 松手帧应已发出事件：用一次单独调用确认事件存在。
    let mut region2 = None;
    let mut links2 = Vec::new();
    let mut active2 = None;
    let mut got_create = false;
    for raw in [
        press_event(egui::pos2(240.0, 295.0)),
        drag_event(egui::pos2(480.0, 255.0)),
        release_event(egui::pos2(480.0, 255.0)),
    ] {
        let (_, event) = run_pen_frame_event(
            &ctx,
            raw,
            &mut view,
            &mut region2,
            &mut links2,
            &mut active2,
            None,
        );
        got_create |= matches!(
            event,
            Some(crate::piano_view::PianoViewEvent::RegionCreate { .. })
        );
    }
    assert!(got_create, "松手应发出自动创建事件");
}

/// 激活永久区域后拖动主线，松手发出 RegionUpdate（带 RegionId 与联动）。
#[test]
fn pen_active_region_drag_emits_region_update() {
    use yinhe_core::YinModel;
    use yinhe_types::region_edit::quick_link;
    use yinhe_types::{MirinaeRegion, RegionId};

    let geometry =
        yinhe_editor_core::region::Region::swept_line((0.0, 100.0), (480.0, 104.0), 120.0);
    let links: Vec<_> = geometry
        .primary_contour()
        .and_then(quick_link)
        .into_iter()
        .collect();
    let mut model = YinModel::default();
    model.meta.ppq = 480;
    model.tracks = vec![std::sync::Arc::new(yinhe_core::TrackData::new(0, 0))];
    model.regions.insert(
        RegionId(1),
        MirinaeRegion::new(RegionId(1), 0, geometry.clone(), 100),
    );
    let model = Some(&model);
    let ctx = egui::Context::default();
    let mut view = test_view();
    view.viewport_h = 600.0;
    let mut region = Some(geometry.clone());
    let mut region_links = links.clone();
    let mut active_id = Some(RegionId(1));

    // 主线 (0,100)->(480,104)：中点像素约 (240,255)，向下拖捏弯。
    let start = egui::pos2(240.0, 255.0);
    let drag = egui::pos2(240.0, 285.0);
    let mut got_update = false;
    for raw in [press_event(start), drag_event(drag), release_event(drag)] {
        let (_, event) = run_pen_frame_event(
            &ctx,
            raw,
            &mut view,
            &mut region,
            &mut region_links,
            &mut active_id,
            model,
        );
        if let Some(crate::piano_view::PianoViewEvent::RegionUpdate {
            id,
            geometry: updated,
            links: updated_links,
        }) = event
        {
            got_update = true;
            assert_eq!(id, RegionId(1));
            assert_eq!(updated, region.clone().unwrap());
            assert_eq!(updated_links, region_links);
        }
    }
    assert_ne!(region.as_ref().unwrap(), &geometry, "拖动应改变工作副本");
    assert!(got_update, "松手应发出 RegionUpdate");
}

/// 点击永久区域内部可重新激活；连续拖空白会提交新区域。
#[test]
fn pen_click_activates_permanent_region_and_blank_drag_creates_next() {
    use yinhe_core::YinModel;
    use yinhe_types::{MirinaeRegion, RegionId};

    let geometry =
        yinhe_editor_core::region::Region::swept_line((0.0, 100.0), (480.0, 104.0), 120.0);
    let mut model_owned = YinModel::default();
    model_owned.meta.ppq = 480;
    model_owned.tracks = vec![std::sync::Arc::new(yinhe_core::TrackData::new(0, 0))];
    model_owned.regions.insert(
        RegionId(1),
        MirinaeRegion::new(RegionId(1), 0, geometry.clone(), 100),
    );
    let model = Some(&model_owned);
    let ctx = egui::Context::default();
    let mut view = test_view();
    view.viewport_h = 600.0;
    let mut region = None;
    let mut links = Vec::new();
    let mut active_id = None;

    // 点内部（像素换算：x≈tick, y=(127-key)*10+5；取 key102 / tick300）。
    let inside = egui::pos2(300.0, 255.0);
    for raw in [press_event(inside), release_event(inside)] {
        let (_, _) = run_pen_frame_event(
            &ctx,
            raw,
            &mut view,
            &mut region,
            &mut links,
            &mut active_id,
            model,
        );
    }
    assert_eq!(active_id, Some(RegionId(1)));
    assert_eq!(region.as_ref(), Some(&geometry));

    // 在空白处继续拖一条新线：发出新的 RegionCreate，旧区域不被覆盖。
    let mut got = false;
    for raw in [
        press_event(egui::pos2(600.0, 400.0)),
        drag_event(egui::pos2(800.0, 350.0)),
        release_event(egui::pos2(800.0, 350.0)),
    ] {
        let (_, event) = run_pen_frame_event(
            &ctx,
            raw,
            &mut view,
            &mut region,
            &mut links,
            &mut active_id,
            model,
        );
        got |= matches!(
            event,
            Some(crate::piano_view::PianoViewEvent::RegionCreate { .. })
        );
    }
    assert!(got, "连续绘制应发出新的 RegionCreate");
    assert_eq!(model_owned.regions.len(), 1, "旧区域仍在工程模型");
}

/// 隐藏轨或锁定轨上的区域不能被点击激活；多轨重叠时优先可编辑轨。
#[test]
fn pen_region_activation_filters_hidden_and_locked_tracks() {
    use std::sync::Arc;
    use yinhe_core::{TrackData, YinModel};
    use yinhe_types::{MirinaeRegion, RegionId};

    let geometry =
        yinhe_editor_core::region::Region::swept_line((0.0, 100.0), (480.0, 104.0), 120.0);
    let mut model = YinModel::default();
    model.meta.ppq = 480;
    model.tracks = vec![
        Arc::new(TrackData::new(0, 0)),
        Arc::new(TrackData::new(0, 1)),
    ];
    model.regions.insert(
        RegionId(1),
        MirinaeRegion::new(RegionId(1), 0, geometry.clone(), 100),
    );
    model.regions.insert(
        RegionId(2),
        MirinaeRegion::new(RegionId(2), 1, geometry.clone(), 80),
    );
    let model = Some(&model);
    let ctx = egui::Context::default();
    let mut view = test_view();
    view.viewport_h = 600.0;
    let inside = egui::pos2(300.0, 255.0);

    // track1 隐藏：即使 id=2 更新，也只能激活可见的 track0 区域。
    let mut region = None;
    let mut links = Vec::new();
    let mut active_id = None;
    for raw in [press_event(inside), release_event(inside)] {
        let _ = run_pen_frame_event_ex(
            &ctx,
            raw,
            &mut view,
            &mut region,
            &mut links,
            &mut active_id,
            model,
            &[true, false],
            &[false, false],
            100,
            0,
        );
    }
    assert_eq!(active_id, Some(RegionId(1)), "隐藏轨区域不得被命中");

    // track1 可见但锁定：仍只能激活可编辑的 track0。
    let mut region = None;
    let mut links = Vec::new();
    let mut active_id = None;
    for raw in [press_event(inside), release_event(inside)] {
        let _ = run_pen_frame_event_ex(
            &ctx,
            raw,
            &mut view,
            &mut region,
            &mut links,
            &mut active_id,
            model,
            &[true, true],
            &[false, true],
            100,
            0,
        );
    }
    assert_eq!(active_id, Some(RegionId(1)), "锁定轨区域不得被命中");
}

/// 预览必须使用已提交区域自身的轨道与力度，而不是固定 100/当前写入轨。
#[test]
fn pen_preview_uses_region_track_and_velocity() {
    use std::sync::Arc;
    use yinhe_core::{TrackData, YinModel};
    use yinhe_types::region_edit::quick_link;
    use yinhe_types::{MirinaeRegion, RegionId};

    let geometry =
        yinhe_editor_core::region::Region::swept_line((0.0, 100.0), (480.0, 104.0), 120.0);
    let links: Vec<_> = geometry
        .primary_contour()
        .and_then(quick_link)
        .into_iter()
        .collect();
    let mut model = YinModel::default();
    model.meta.ppq = 480;
    model.tracks = vec![
        Arc::new(TrackData::new(0, 0)),
        Arc::new(TrackData::new(0, 1)),
    ];
    model.regions.insert(
        RegionId(1),
        MirinaeRegion::new(RegionId(1), 1, geometry.clone(), 77),
    );
    let model = Some(&model);
    let ctx = egui::Context::default();
    let mut view = test_view();
    view.viewport_h = 600.0;
    let mut region = Some(geometry);
    let mut region_links = links;
    let mut active_id = Some(RegionId(1));

    // 当前写入轨是 0（力度 100），但区域属于轨 1、力度 77。
    // 主线中点：key102 → y=(127-102)*10+5=255，tick≈240。
    let start = egui::pos2(240.0, 255.0);
    let drag = egui::pos2(240.0, 280.0);
    let mut ghosts = Vec::new();
    for raw in [press_event(start), drag_event(drag), release_event(drag)] {
        let (g, _) = run_pen_frame_event_ex(
            &ctx,
            raw,
            &mut view,
            &mut region,
            &mut region_links,
            &mut active_id,
            model,
            &[true, true],
            &[false, false],
            100,
            0,
        );
        if !g.is_empty() {
            ghosts = g;
        }
    }
    assert!(!ghosts.is_empty(), "拖动预览应产生 ghost");
    assert!(
        ghosts
            .iter()
            .all(|&(_, _, _, track, vel)| track == 1 && vel == 77),
        "预览轨道/力度应来自区域自身: {ghosts:?}"
    );
}

/// 单击锚点只选择；Delete 才删除选中锚点。
#[test]
fn pen_click_anchor_selects_then_delete_removes() {
    let ctx = egui::Context::default();
    let mut view = test_view();
    view.viewport_h = 600.0;
    let mut region = None;
    let mut region_links: Vec<yinhe_editor_core::region_edit::EdgeLink> = Vec::new();
    let mut active_region_id = None;
    let model = None;

    for pos in [egui::pos2(240.0, 295.0), egui::pos2(480.0, 255.0)] {
        run_pen_frame(
            &ctx,
            press_event(pos),
            &mut view,
            &mut region,
            &mut region_links,
            &mut active_region_id,
            model,
        );
        run_pen_frame(
            &ctx,
            release_event(pos),
            &mut view,
            &mut region,
            &mut region_links,
            &mut active_region_id,
            model,
        );
    }
    assert_eq!(region.as_ref().unwrap().contours[0].anchors.len(), 2);

    // 单击第二个锚点：只选中，不删除。
    run_pen_frame(
        &ctx,
        press_event(egui::pos2(480.0, 255.0)),
        &mut view,
        &mut region,
        &mut region_links,
        &mut active_region_id,
        model,
    );
    run_pen_frame(
        &ctx,
        release_event(egui::pos2(480.0, 255.0)),
        &mut view,
        &mut region,
        &mut region_links,
        &mut active_region_id,
        model,
    );
    assert_eq!(
        region.as_ref().unwrap().contours[0].anchors.len(),
        2,
        "单击锚点不得删除"
    );

    run_pen_frame(
        &ctx,
        delete_key_event(),
        &mut view,
        &mut region,
        &mut region_links,
        &mut active_region_id,
        model,
    );
    assert_eq!(region.as_ref().unwrap().contours[0].anchors.len(), 1);
    assert_eq!(
        region.as_ref().unwrap().contours[0].anchors[0].pos(),
        (240.0, 98.0)
    );
}

/// 单击绝不创建意外手柄：按住不动跨帧也不写入方向手柄（量化吸附差异不算拖动）。
#[test]
fn pen_click_never_creates_handles_without_drag() {
    let ctx = egui::Context::default();
    let mut view = test_view();
    view.viewport_h = 600.0;
    let mut region = None;
    let mut region_links: Vec<yinhe_editor_core::region_edit::EdgeLink> = Vec::new();
    let mut active_region_id = None;
    let model = None;

    // 第一个角点。
    run_pen_frame(
        &ctx,
        press_event(egui::pos2(240.0, 295.0)),
        &mut view,
        &mut region,
        &mut region_links,
        &mut active_region_id,
        model,
    );
    run_pen_frame(
        &ctx,
        release_event(egui::pos2(240.0, 295.0)),
        &mut view,
        &mut region,
        &mut region_links,
        &mut active_region_id,
        model,
    );
    // 第二点故意点在非网格位置 (490, 255)：锚点吸附到 (480,102)，但未拖动。
    run_pen_frame(
        &ctx,
        press_event(egui::pos2(490.0, 255.0)),
        &mut view,
        &mut region,
        &mut region_links,
        &mut active_region_id,
        model,
    );
    run_pen_frame(
        &ctx,
        egui::RawInput::default(),
        &mut view,
        &mut region,
        &mut region_links,
        &mut active_region_id,
        model,
    );
    run_pen_frame(
        &ctx,
        release_event(egui::pos2(490.0, 255.0)),
        &mut view,
        &mut region,
        &mut region_links,
        &mut active_region_id,
        model,
    );

    let c = &region.as_ref().unwrap().contours[0];
    assert_eq!(c.anchors[1].pos(), (480.0, 102.0));
    assert!(
        c.anchors
            .iter()
            .all(|a| a.in_handle.is_none() && a.out_handle.is_none()),
        "单击产生的折线不得有手柄: {:?}",
        c.anchors
    );
}

/// 拖拽快速区域后，主线捏弯会带动跟随边同步弯曲（保持 gate）。
#[test]
fn pen_dragging_main_bends_linked_follower() {
    let ctx = egui::Context::default();
    let mut view = test_view();
    view.viewport_h = 600.0;
    let mut region = None;
    let mut region_links: Vec<yinhe_editor_core::region_edit::EdgeLink> = Vec::new();
    let mut active_region_id = None;
    let model = None;
    for raw in [
        press_event(egui::pos2(240.0, 295.0)),
        drag_event(egui::pos2(480.0, 255.0)),
        release_event(egui::pos2(480.0, 255.0)),
    ] {
        run_pen_frame(
            &ctx,
            raw,
            &mut view,
            &mut region,
            &mut region_links,
            &mut active_region_id,
            model,
        );
    }
    // 主线中点 (360,275) 向下拖。
    run_pen_frame(
        &ctx,
        press_event(egui::pos2(360.0, 275.0)),
        &mut view,
        &mut region,
        &mut region_links,
        &mut active_region_id,
        model,
    );
    run_pen_frame(
        &ctx,
        drag_event(egui::pos2(360.0, 300.0)),
        &mut view,
        &mut region,
        &mut region_links,
        &mut active_region_id,
        model,
    );
    run_pen_frame(
        &ctx,
        release_event(egui::pos2(360.0, 300.0)),
        &mut view,
        &mut region,
        &mut region_links,
        &mut active_region_id,
        model,
    );
    let c = &region.as_ref().unwrap().contours[0];
    assert_eq!(c.anchors.len(), 4, "捏线不应插入锚点");
    assert_eq!(c.anchors[0].pos(), (240.0, 98.0));
    assert_eq!(c.anchors[1].pos(), (480.0, 102.0));
    assert!(c.anchors[0].out_handle.is_some());
    assert!(c.anchors[1].in_handle.is_some());
    assert!(
        c.anchors[2].out_handle.is_some() && c.anchors[3].in_handle.is_some(),
        "跟随边应同步获得对应手柄"
    );
}

/// 激活跟随边后可独立捏弯，主线保持不变。
#[test]
fn pen_drag_follower_keeps_main_unchanged() {
    let ctx = egui::Context::default();
    let mut view = test_view();
    view.viewport_h = 600.0;
    let mut region = None;
    let mut region_links: Vec<yinhe_editor_core::region_edit::EdgeLink> = Vec::new();
    let mut active_region_id = None;
    let model = None;
    for raw in [
        press_event(egui::pos2(240.0, 295.0)),
        drag_event(egui::pos2(480.0, 255.0)),
        release_event(egui::pos2(480.0, 255.0)),
    ] {
        run_pen_frame(
            &ctx,
            raw,
            &mut view,
            &mut region,
            &mut region_links,
            &mut active_region_id,
            model,
        );
    }
    // 跟随边中点 (480,275)：按下拖动，激活并独立塑形。
    for raw in [
        press_event(egui::pos2(480.0, 275.0)),
        drag_event(egui::pos2(480.0, 300.0)),
        release_event(egui::pos2(480.0, 300.0)),
    ] {
        run_pen_frame(
            &ctx,
            raw,
            &mut view,
            &mut region,
            &mut region_links,
            &mut active_region_id,
            model,
        );
    }
    let c = &region.as_ref().unwrap().contours[0];
    assert_eq!(c.anchors.len(), 4);
    assert!(c.anchors[2].out_handle.is_some());
    assert!(c.anchors[3].in_handle.is_some());
    assert!(
        c.anchors[0].out_handle.is_none(),
        "主线不应被跟随边拖动改坏"
    );
    assert!(c.anchors[1].in_handle.is_none(), "主线不应被跟随边拖动改坏");
}

/// Alt + 单击线段：清除两端对应手柄，恢复直线段。
#[test]
fn pen_alt_click_segment_straightens_it() {
    let ctx = egui::Context::default();
    let mut view = test_view();
    view.viewport_h = 600.0;
    let mut region = None;
    let mut region_links: Vec<yinhe_editor_core::region_edit::EdgeLink> = Vec::new();
    let mut active_region_id = None;
    let model = None;
    for raw in [
        press_event(egui::pos2(240.0, 295.0)),
        drag_event(egui::pos2(480.0, 255.0)),
        release_event(egui::pos2(480.0, 255.0)),
    ] {
        run_pen_frame(
            &ctx,
            raw,
            &mut view,
            &mut region,
            &mut region_links,
            &mut active_region_id,
            model,
        );
    }
    // 先捏弯主线。
    for raw in [
        press_event(egui::pos2(360.0, 275.0)),
        drag_event(egui::pos2(360.0, 300.0)),
        release_event(egui::pos2(360.0, 300.0)),
    ] {
        run_pen_frame(
            &ctx,
            raw,
            &mut view,
            &mut region,
            &mut region_links,
            &mut active_region_id,
            model,
        );
    }
    assert!(
        region.as_ref().unwrap().contours[0].anchors[0]
            .out_handle
            .is_some()
    );
    // Alt + 单击捏弯后的曲线（经过 (360,300) 附近）。
    let alt = egui::Modifiers {
        alt: true,
        ..Default::default()
    };
    let p = egui::pos2(360.0, 300.0);
    run_pen_frame(
        &ctx,
        press_event_with_modifiers(p, alt),
        &mut view,
        &mut region,
        &mut region_links,
        &mut active_region_id,
        model,
    );
    run_pen_frame(
        &ctx,
        release_event(p),
        &mut view,
        &mut region,
        &mut region_links,
        &mut active_region_id,
        model,
    );
    let c = &region.as_ref().unwrap().contours[0];
    assert!(c.anchors[0].out_handle.is_none());
    assert!(c.anchors[1].in_handle.is_none());
}

/// 双击轮廓插入锚点；联动边同步分割且形状保持。
#[test]
fn pen_double_click_segment_inserts_anchor_and_splits_link() {
    let ctx = egui::Context::default();
    let mut view = test_view();
    view.viewport_h = 600.0;
    let mut region = None;
    let mut region_links: Vec<yinhe_editor_core::region_edit::EdgeLink> = Vec::new();
    let mut active_region_id = None;
    let model = None;
    for raw in [
        press_event(egui::pos2(240.0, 295.0)),
        drag_event(egui::pos2(480.0, 255.0)),
        release_event(egui::pos2(480.0, 255.0)),
    ] {
        run_pen_frame(
            &ctx,
            raw,
            &mut view,
            &mut region,
            &mut region_links,
            &mut active_region_id,
            model,
        );
    }
    assert_eq!(region.as_ref().unwrap().contours[0].anchors.len(), 4);
    let mid = egui::pos2(360.0, 275.0);
    // 双击轮廓插入锚点，联动边同步分割为两段（4 + 2 = 6 锚点）。
    for (i, mut raw) in [
        press_event(mid),
        release_event(mid),
        press_event(mid),
        release_event(mid),
    ]
    .into_iter()
    .enumerate()
    {
        raw.time = Some(1.0 + i as f64 * 0.05);
        run_pen_frame(
            &ctx,
            raw,
            &mut view,
            &mut region,
            &mut region_links,
            &mut active_region_id,
            model,
        );
    }
    assert_eq!(region.as_ref().unwrap().contours[0].anchors.len(), 6);
}

/// 激活区域后内部单击不改变几何；拖动内部整体移动区域。
#[test]
fn pen_click_inside_keeps_draft_and_drag_moves_region() {
    use yinhe_types::{MirinaeRegion, RegionId};
    let geometry =
        yinhe_editor_core::region::Region::swept_line((0.0, 100.0), (480.0, 104.0), 480.0);
    let mut model_owned = yinhe_core::YinModel::default();
    model_owned.meta.ppq = 480;
    model_owned.tracks = vec![std::sync::Arc::new(yinhe_core::TrackData::new(0, 0))];
    model_owned.regions.insert(
        RegionId(1),
        MirinaeRegion::new(RegionId(1), 0, geometry.clone(), 100),
    );
    let model = Some(&model_owned);
    let ctx = egui::Context::default();
    let mut view = test_view();
    view.viewport_h = 600.0;
    let mut region = Some(geometry.clone());
    let mut region_links = Vec::new();
    let mut active_region_id = Some(RegionId(1));

    let before: Vec<_> = region.as_ref().unwrap().contours[0]
        .anchors
        .iter()
        .map(|a| a.pos())
        .collect();
    // 内部单击（避开轮廓线）不得改变几何。
    for raw in [
        press_event(egui::pos2(480.0, 255.0)),
        release_event(egui::pos2(480.0, 255.0)),
    ] {
        run_pen_frame(
            &ctx,
            raw,
            &mut view,
            &mut region,
            &mut region_links,
            &mut active_region_id,
            model,
        );
    }
    let after_click: Vec<_> = region.as_ref().unwrap().contours[0]
        .anchors
        .iter()
        .map(|a| a.pos())
        .collect();
    assert_eq!(before, after_click, "内部单击不得改变几何");

    // 内部拖动：整体平移 (+100 tick, key 不变)。
    for raw in [
        press_event(egui::pos2(480.0, 255.0)),
        drag_event(egui::pos2(580.0, 255.0)),
        release_event(egui::pos2(580.0, 255.0)),
    ] {
        run_pen_frame(
            &ctx,
            raw,
            &mut view,
            &mut region,
            &mut region_links,
            &mut active_region_id,
            model,
        );
    }
    let moved: Vec<_> = region.as_ref().unwrap().contours[0]
        .anchors
        .iter()
        .map(|a| a.pos())
        .collect();
    for (b, m) in before.iter().zip(moved.iter()) {
        assert!((m.0 - b.0 - 100.0).abs() < 1e-6, "{before:?} -> {moved:?}");
        assert!((m.1 - b.1).abs() < 1e-6);
    }
}

/// 绘制中点击首个锚点：闭合路径。
#[test]
fn pen_click_first_anchor_closes_path() {
    let ctx = egui::Context::default();
    let mut view = test_view();
    view.viewport_h = 600.0;
    let mut region = None;
    let mut region_links: Vec<yinhe_editor_core::region_edit::EdgeLink> = Vec::new();
    let mut active_region_id = None;
    let model = None;
    for pos in [
        egui::pos2(240.0, 295.0),
        egui::pos2(480.0, 255.0),
        egui::pos2(360.0, 175.0),
    ] {
        run_pen_frame(
            &ctx,
            press_event(pos),
            &mut view,
            &mut region,
            &mut region_links,
            &mut active_region_id,
            model,
        );
        run_pen_frame(
            &ctx,
            release_event(pos),
            &mut view,
            &mut region,
            &mut region_links,
            &mut active_region_id,
            model,
        );
    }
    assert_eq!(region.as_ref().unwrap().contours[0].anchors.len(), 3);

    run_pen_frame(
        &ctx,
        press_event(egui::pos2(240.0, 295.0)),
        &mut view,
        &mut region,
        &mut region_links,
        &mut active_region_id,
        model,
    );
    run_pen_frame(
        &ctx,
        release_event(egui::pos2(240.0, 295.0)),
        &mut view,
        &mut region,
        &mut region_links,
        &mut active_region_id,
        model,
    );
    assert!(
        region.as_ref().unwrap().contours[0].closed,
        "点击首锚点应闭合路径"
    );
    assert_eq!(region.as_ref().unwrap().contours[0].anchors.len(), 3);
}

/// 预览 ghost 音符与生成用的 note_slots 完全一致。
#[test]
fn pen_preview_ghosts_match_generated_slots() {
    let ctx = egui::Context::default();
    let mut view = test_view();
    view.viewport_h = 600.0;
    let mut region = None;
    let mut region_links: Vec<yinhe_editor_core::region_edit::EdgeLink> = Vec::new();
    let mut active_region_id = None;
    let model = None;

    run_pen_frame(
        &ctx,
        press_event(egui::pos2(240.0, 295.0)),
        &mut view,
        &mut region,
        &mut region_links,
        &mut active_region_id,
        model,
    );
    run_pen_frame(
        &ctx,
        drag_event(egui::pos2(480.0, 255.0)),
        &mut view,
        &mut region,
        &mut region_links,
        &mut active_region_id,
        model,
    );
    let ghosts = run_pen_frame(
        &ctx,
        release_event(egui::pos2(480.0, 255.0)),
        &mut view,
        &mut region,
        &mut region_links,
        &mut active_region_id,
        model,
    );

    assert!(!ghosts.is_empty(), "快速拖拽区域应产生预览 ghost");
    assert!(region.as_ref().unwrap().contours[0].closed);
    let expected: Vec<(u32, u32, u8, u16, u8)> = region
        .as_ref()
        .unwrap()
        .note_slots(480)
        .into_iter()
        .map(|(key, start, end)| (start, end, key, 0, 100))
        .collect();
    assert_eq!(ghosts, expected, "预览应与生成完全一致");
}

/// 双击线段插入锚点，保持原曲线；单击只选择不插点。
#[test]
fn pen_double_click_segment_inserts_anchor() {
    let ctx = egui::Context::default();
    let mut view = test_view();
    view.viewport_h = 600.0;
    let mut region = None;
    let mut region_links: Vec<yinhe_editor_core::region_edit::EdgeLink> = Vec::new();
    let mut active_region_id = None;
    let model = None;

    for pos in [egui::pos2(240.0, 295.0), egui::pos2(480.0, 255.0)] {
        run_pen_frame(
            &ctx,
            press_event(pos),
            &mut view,
            &mut region,
            &mut region_links,
            &mut active_region_id,
            model,
        );
        run_pen_frame(
            &ctx,
            release_event(pos),
            &mut view,
            &mut region,
            &mut region_links,
            &mut active_region_id,
            model,
        );
    }
    // 点击首锚点闭合轮廓后再编辑。
    run_pen_frame(
        &ctx,
        press_event(egui::pos2(240.0, 295.0)),
        &mut view,
        &mut region,
        &mut region_links,
        &mut active_region_id,
        model,
    );
    run_pen_frame(
        &ctx,
        release_event(egui::pos2(240.0, 295.0)),
        &mut view,
        &mut region,
        &mut region_links,
        &mut active_region_id,
        model,
    );
    assert!(region.as_ref().unwrap().contours[0].closed);
    assert_eq!(region.as_ref().unwrap().contours[0].anchors.len(), 2);

    let mid = egui::pos2(360.0, 275.0);
    // 双击 (360,275) → 插入第三个锚点。
    for (i, mut raw) in [
        press_event(mid),
        release_event(mid),
        press_event(mid),
        release_event(mid),
    ]
    .into_iter()
    .enumerate()
    {
        raw.time = Some(1.0 + i as f64 * 0.05);
        run_pen_frame(
            &ctx,
            raw,
            &mut view,
            &mut region,
            &mut region_links,
            &mut active_region_id,
            model,
        );
    }
    assert_eq!(region.as_ref().unwrap().contours[0].anchors.len(), 3);
}

/// 单击线段只激活边，不插入锚点。
#[test]
fn pen_click_segment_only_activates_edge() {
    let ctx = egui::Context::default();
    let mut view = test_view();
    view.viewport_h = 600.0;
    let mut region = None;
    let mut region_links: Vec<yinhe_editor_core::region_edit::EdgeLink> = Vec::new();
    let mut active_region_id = None;
    let model = None;

    for pos in [egui::pos2(240.0, 295.0), egui::pos2(480.0, 255.0)] {
        run_pen_frame(
            &ctx,
            press_event(pos),
            &mut view,
            &mut region,
            &mut region_links,
            &mut active_region_id,
            model,
        );
        run_pen_frame(
            &ctx,
            release_event(pos),
            &mut view,
            &mut region,
            &mut region_links,
            &mut active_region_id,
            model,
        );
    }
    for raw in [
        press_event(egui::pos2(240.0, 295.0)),
        release_event(egui::pos2(240.0, 295.0)),
    ] {
        run_pen_frame(
            &ctx,
            raw,
            &mut view,
            &mut region,
            &mut region_links,
            &mut active_region_id,
            model,
        );
    }
    let mid = egui::pos2(360.0, 275.0);
    for raw in [press_event(mid), release_event(mid)] {
        run_pen_frame(
            &ctx,
            raw,
            &mut view,
            &mut region,
            &mut region_links,
            &mut active_region_id,
            model,
        );
    }
    assert_eq!(region.as_ref().unwrap().contours[0].anchors.len(), 2);
}

/// 跑一帧刷子，返回 (ghost 数, release 事件)。
fn run_brush_frame(
    ctx: &egui::Context,
    raw: egui::RawInput,
    view: &mut yinhe_types::PianoRollView,
) -> (usize, Option<crate::piano_view::PianoViewEvent>) {
    let mut out = (0usize, None);
    ctx.run_ui(raw, |ui| {
        let (ghosts, event) = crate::piano_view::brush::brush_frame(
            ui,
            content(),
            content(),
            view,
            Some(0),
            &[true],
            None,
            QuantizePreset::Fraction(1, 16),
            480,
            10000.0,
        );
        out = (ghosts.len(), event);
    })
    .textures_delta
    .clear();
    out
}

/// 刷子：按住拖动按量化格落音符（Bresenham 补格），松手批量提交。
#[test]
fn brush_drag_emits_grid_notes_on_release() {
    let ctx = egui::Context::default();
    let mut view = test_view();
    view.viewport_h = 600.0;

    // 1/16 = 120 tick：press (100,300) → 格 1（start 120）；drag (350,300) → 格 3（start 360）。
    let (ghosts, event) = run_brush_frame(&ctx, press_event(egui::pos2(100.0, 300.0)), &mut view);
    assert_eq!(ghosts, 1, "按下即预览 1 格");
    assert!(event.is_none());

    let (ghosts, event) = run_brush_frame(&ctx, drag_event(egui::pos2(350.0, 300.0)), &mut view);
    assert_eq!(ghosts, 3, "路径填充 3 格（120/240/360）");
    assert!(event.is_none());

    let (_, event) = run_brush_frame(&ctx, release_event(egui::pos2(350.0, 300.0)), &mut view);
    match event {
        Some(crate::piano_view::PianoViewEvent::AddNotes { track, notes }) => {
            assert_eq!(track, 0);
            assert_eq!(notes.len(), 3);
            assert_eq!(notes[0].start_tick, 120);
            assert_eq!(notes[0].end_tick, 240);
            assert_eq!(notes[0].key, 97);
            assert_eq!(notes[2].start_tick, 360);
        }
        _ => panic!("刷子松手应产生 AddNotes"),
    }
}

/// 回归测试：框选物化后选区平移到落点，第二次拖动收集不得把落点处的
/// 路人音符（同 key 同 tick 区间）收编进拖动组。
/// （修复前 `Selection` 是纯矩形，移动提交 `offset` 后矩形覆盖到路人，
/// 再次按下拖动就把路人一起搬走。）
#[test]
fn marquee_members_not_hijacked_by_bystanders_after_move() {
    let ctx = egui::Context::default();
    let mut view = test_view();
    view.viewport_h = 600.0;
    // A: key 90, tick 100..200, v100（被框选）；B: key 90, tick 300..400, v80（落点路人）
    let midi = make_midi(vec![(90, 100, 200, 0, 100), (90, 300, 400, 0, 80)]);
    let mut selected = yinhe_core::Selection::default();
    let mut sel_rect = yinhe_editor_core::edit_state::SelRectState::default();
    let mut cursor_tick: Option<f64> = None;
    let mut note_drag_delta: Option<crate::piano_view::NoteDragDelta> = None;
    let mut note_resize_delta: Option<(yinhe_editor_core::ResizeSide, i64)> = None;

    // 从空白（tick 10）拖到 tick 250：选框 [0,240) 覆盖 A，press 点不命中音符。
    // key 90 → y ∈ [370,380]（music_rect 高 600）。
    let start = egui::pos2(10.0, 375.0);
    let end = egui::pos2(250.0, 375.0);
    for raw in [press_event(start), drag_event(end), release_event(end)] {
        let _ = run_sel_frame(
            &ctx,
            raw,
            &mut view,
            &midi,
            &mut selected,
            &mut cursor_tick,
            &mut note_drag_delta,
            &mut note_resize_delta,
            &mut sel_rect,
            &std::collections::HashSet::new(),
            Some(0),
        );
    }
    assert_eq!(
        selected.explicit_member_count(),
        Some(1),
        "PR 框选提交应物化成员位图（恰好命中 A）"
    );

    // 模拟第一次移动提交：选区矩形跟随到落点（+200 tick）。
    selected.offset(200, 0);
    // 移动后的模型：A 移到 300..400（id 不变、v100），B 仍在 300..400。
    let moved_midi = make_midi(vec![(90, 300, 400, 0, 100), (90, 300, 400, 0, 80)]);

    let collected = crate::selection::drag::collect_selected_notes(
        &selected,
        Some(&moved_midi as &dyn yinhe_types::NoteSource),
        &[true],
        &std::collections::HashSet::new(),
        &[],
    );
    assert_eq!(collected.len(), 1, "第二次拖动只能收集成员音符");
    assert_eq!(
        collected[0].velocity, 100,
        "收集到的必须是被框选的 A（v100），不能是落点路人 B（v80）"
    );
}

/// 新规则：未选音轨（write_track=None）时禁止框选与选框拖动——只保留点击空白清空。
#[test]
fn no_track_selection_blocks_marquee_and_drag() {
    let ctx = egui::Context::default();
    let mut view = test_view();
    let midi = make_midi(vec![(90, 100, 200, 0, 100)]);
    let mut selected = yinhe_core::Selection::default();
    let mut cursor_tick = None;
    let mut note_drag_delta = None;
    let mut note_resize_delta = None;
    let mut sel_rect = yinhe_editor_core::edit_state::SelRectState::default();
    let track_selected = std::collections::HashSet::new();

    // 1) 框选（press → drag → release），全程未选音轨 → 不得产生选区/选框。
    let start = egui::pos2(50.0, 300.0);
    let end = egui::pos2(300.0, 400.0);
    for raw in [press_event(start), drag_event(end), release_event(end)] {
        let _ = run_sel_frame(
            &ctx,
            raw,
            &mut view,
            &midi,
            &mut selected,
            &mut cursor_tick,
            &mut note_drag_delta,
            &mut note_resize_delta,
            &mut sel_rect,
            &track_selected,
            None,
        );
    }
    assert!(selected.is_empty(), "未选音轨时框选不得产生选区");
    assert!(sel_rect.is_empty(), "未选音轨时不得画出选框");

    // 2) 预置选框后在选框内拖动 → 不得启动选区拖动（release 也不产生 delta）。
    sel_rect.push_rect((100.0, 200.0, 80, 100), false);
    selected.add_rect_track(100, 200, 80, 100, 0, 0);
    let press = egui::pos2(150.0, 370.0); // tick 150 / key 90（选框内）
    let moved = egui::pos2(200.0, 370.0);
    for raw in [press_event(press), drag_event(moved), release_event(moved)] {
        let _ = run_sel_frame(
            &ctx,
            raw,
            &mut view,
            &midi,
            &mut selected,
            &mut cursor_tick,
            &mut note_drag_delta,
            &mut note_resize_delta,
            &mut sel_rect,
            &track_selected,
            None,
        );
    }
    assert!(note_drag_delta.is_none(), "未选音轨时不得启动选区拖动");
    assert_eq!(
        sel_rect.effective_rects()[0].0,
        100.0,
        "选框不得被拖动（新规则禁拖拽）"
    );
}

/// 回归：松手帧原位置与目标位置都不在视口内（ghost/hidden 都为空）时，
/// 框选移动仍必须发出 Stop，结束按下时开始的试听。
#[test]
fn note_drag_release_stops_preview_even_with_no_visible_ghost() {
    let ctx = egui::Context::default();
    let mut view = test_view();
    view.viewport_h = 600.0;
    let midi = make_midi(vec![(90, 0, 100, 0, 100)]);
    let mut selected = yinhe_core::Selection::default();
    selected.add_rect_track(0, 480, 80, 100, 0, 0);
    let mut sel_rect = yinhe_editor_core::edit_state::SelRectState::default();
    sel_rect.push_rect((0.0, 480.0, 80, 100), false);
    let mut cursor_tick = None;
    let mut note_drag_delta = None;
    let mut note_resize_delta = None;
    let mut selection_scale_delta = None;
    let mut riff_repeat = None;
    let track_selected = std::collections::HashSet::new();
    let mut frame = |view: &mut yinhe_types::PianoRollView, raw| {
        run_sel_frame_full(
            &ctx,
            raw,
            view,
            &midi,
            &mut selected,
            &mut cursor_tick,
            &mut note_drag_delta,
            &mut note_resize_delta,
            &mut selection_scale_delta,
            &mut riff_repeat,
            &mut sel_rect,
            &track_selected,
            Some(0),
        )
    };
    let press = egui::pos2(120.0, 375.0);
    let press_out = frame(&mut view, press_event(press));
    assert!(
        press_out
            .previews
            .iter()
            .any(|p| matches!(p, crate::piano_view::PreviewReq::Note(_))),
        "按下已选音符组应开始试听"
    );
    // 松手前视口滚到远处：原音符与目标音符都落在可见窗口外。
    view.base.scroll_x = 6000.0;
    let out = frame(&mut view, release_event(egui::pos2(0.0, 375.0)));
    assert_eq!(out.ghost_count, 0, "目标位置不在视口内");
    assert_eq!(out.hidden_count, 0, "原位置不在视口内");
    assert!(
        out.previews
            .iter()
            .any(|p| matches!(p, crate::piano_view::PreviewReq::Stop)),
        "即使没有可见 ghost/hidden，松手也必须 Stop"
    );
}

/// 回归：PR 预览产生点不再写死 velocity > 1；力度筛选只由 App 的音频设置决定。
#[test]
fn note_drag_preview_emits_velocity_one_for_app_filter() {
    let ctx = egui::Context::default();
    let mut view = test_view();
    view.viewport_h = 600.0;
    let midi = make_midi(vec![(90, 0, 100, 0, 1)]);
    let mut selected = yinhe_core::Selection::default();
    selected.add_rect_track(0, 480, 80, 100, 0, 0);
    let mut sel_rect = yinhe_editor_core::edit_state::SelRectState::default();
    sel_rect.push_rect((0.0, 480.0, 80, 100), false);
    let mut cursor_tick = None;
    let mut note_drag_delta = None;
    let mut note_resize_delta = None;
    let out = run_sel_frame(
        &ctx,
        press_event(egui::pos2(120.0, 375.0)),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        Some(0),
    );
    assert!(
        out.1
            .iter()
            .any(|p| matches!(p, crate::piano_view::PreviewReq::Note(n) if n.velocity == Some(1))),
        "力度 1 应交给 App 按设置决定是否可听"
    );
}

/// 回归：拖动 ghost 的视口裁剪必须与渲染层同源（方向感知 API + 内容区尺寸）。
/// 曾误用 `visible_tick_range(music_rect.width())` / `visible_cross_range(...height())`
/// —— music_rect 比 content_rect 少一个面板宽度，对应 tick 被当作视口外，
/// 缩小视图时 ghost 被大量误裁（表现为"拖动没有预览/ghost 不动"）。
#[test]
fn note_drag_ghost_survives_viewport_cull() {
    let ctx = egui::Context::default();
    let mut view = test_view();
    // 左侧键盘/轨道面板宽 200：music_rect 比 content_rect 窄（旧代码在此暴露）。
    view.base.left_panel_width = 200.0;
    let content_rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1400.0, 600.0));
    let music_rect = egui::Rect::from_min_size(egui::pos2(200.0, 0.0), egui::vec2(1200.0, 600.0));
    // 音符在 tick 1100（> 旧代码的 1000 视口右界，< 新代码的 1200）。
    let midi = make_midi(vec![(70, 1100, 1400, 0, 100)]);
    let mut selected = yinhe_core::Selection::default();
    selected.add_rect_track(0, 2000, 0, 127, 0, 0);
    let mut sel_rect = yinhe_editor_core::edit_state::SelRectState::default();
    sel_rect.push_rect((0.0, 2000.0, 0, 127), false);
    let mut cursor_tick = None;
    let mut note_drag_delta = None;
    let mut note_resize_delta = None;
    let mut selection_scale_delta = None;
    let mut riff_repeat = None;
    let mut selection_warp = None;
    let mut selection_velocity_delta = None;
    let mut velocity_ghost_notes = Vec::new();
    let mut region_drag_preview: Option<(f64, f64)> = None;
    let mut transform_delta: Option<crate::piano_view::TransformDelta> = None;
    let track_selected = std::collections::HashSet::new();

    // 屏幕坐标：tick 1100 → x = 200 + 1100 = 1300；key 70 → y = (127-70)*10 = 570。
    let press = egui::pos2(1300.0, 570.0);
    // 拖到视口内（避免触发 auto-scroll）：tick 1080→1050，位移 -30。
    let drag = egui::pos2(1250.0, 570.0);
    let mut run = |raw: egui::RawInput, inject: bool| {
        let mut out = (0usize, 0usize, Vec::<(u32, u32, u8, u16, u8)>::new());
        ctx.run_ui(raw, |ui| {
            let (ghosts, hidden, _, _, _, _) = sel_drag_frame(
                ui,
                content_rect,
                music_rect,
                &mut view,
                Some(&midi as &dyn yinhe_types::NoteSource),
                None,
                &mut selected,
                QuantizePreset::Fraction(1, 16),
                480,
                None,
                10000.0,
                &mut cursor_tick,
                &mut note_drag_delta,
                &mut note_resize_delta,
                &mut selection_scale_delta,
                &mut transform_delta,
                &mut riff_repeat,
                &mut selection_warp,
                &mut selection_velocity_delta,
                &mut velocity_ghost_notes,
                &mut region_drag_preview,
                &mut sel_rect,
                &[[0.5, 0.5, 0.5, 1.0]],
                &[true],
                &track_selected,
                &[],
                // write_track = Some → can_edit，走选区拖动分支（drag_notes 非空）。
                Some(0),
                None,
                false,
                crate::widgets::selection_actions::SelectionDragMode::Gate,
                false,
                yinhe_editor_core::audio_settings::QuickDeleteMode::Off,
                None,
            );
            out = (ghosts.len(), hidden.len(), ghosts.clone());
            if inject {
                // 在 sel_drag_frame 之后注入拖拽状态（覆盖本帧 save 的空状态）：
                // 绕开 press 分支细节，聚焦被测点——拖动帧的 ghost 视口裁剪。
                ui.data_mut(|d| {
                    d.insert_persisted(
                        ui.scope_id().with("note_drag_origin"),
                        Some((1100.0f64, 70.0f64, false)),
                    );
                    d.insert_persisted(
                        ui.scope_id().with("drag_notes"),
                        Some(std::sync::Arc::new(vec![
                            crate::selection::drag::CollectedNote {
                                id: 1,
                                track: 0,
                                start_tick: 1100,
                                end_tick: 1400,
                                key: 70,
                                velocity: 100,
                            },
                        ])),
                    );
                });
            }
        })
        .textures_delta
        .clear();
        out
    };
    // 帧 1：press 建立 pointer down 状态 + 注入拖拽状态。
    let _ = run(press_event(press), true);
    // 帧 2：拖动 → 产出 ghost/hidden。
    let (ghost_count, hidden_count, ghosts) = run(drag_event(drag), false);
    assert!(
        ghost_count > 0,
        "拖动帧必须产生 ghost 预览（视口裁剪不得误裁面板宽度对应的 tick）"
    );
    assert!(hidden_count > 0, "拖动帧必须隐藏原音符");
    // ghost 必须跟随拖动（tick/key 随指针/auto-scroll 变化，而非停在原位）。
    // 原位快照为 (1080, 1380, 70, 0, 100)（press 帧）；拖动到 (1250, 570) 后
    // tick/key 都应改变。
    assert_ne!(
        ghosts[0],
        (1080, 1380, 70, 0, 100),
        "ghost 应随拖动移动，实际 {ghosts:?}"
    );
}

/// 回归：音符拖动在一格量化内自由跟手；越过一格后即使缩回也保持量化。
#[test]
fn note_move_free_within_one_quantize_then_latches() {
    let run = |moves: &[egui::Pos2]| {
        let ctx = egui::Context::default();
        let mut view = test_view();
        view.viewport_h = 600.0;
        let midi = make_midi(vec![]);
        let mut selected = yinhe_core::Selection::default();
        selected.add_rect_track(0, 480, 100, 110, 0, 0);
        let mut sel_rect = yinhe_editor_core::edit_state::SelRectState::default();
        sel_rect.push_rect((0.0, 480.0, 100, 110), false);
        let mut cursor_tick: Option<f64> = None;
        let mut note_drag_delta: Option<crate::piano_view::NoteDragDelta> = None;
        let mut note_resize_delta: Option<(yinhe_editor_core::ResizeSide, i64)> = None;
        let mut selection_scale_delta: Option<u64> = None;
        let mut riff_repeat: Option<(i64, i64)> = None;
        let mut frame = |raw| {
            run_sel_frame_full(
                &ctx,
                raw,
                &mut view,
                &midi,
                &mut selected,
                &mut cursor_tick,
                &mut note_drag_delta,
                &mut note_resize_delta,
                &mut selection_scale_delta,
                &mut riff_repeat,
                &mut sel_rect,
                &std::collections::HashSet::new(),
                Some(0),
            )
        };
        let _ = frame(press_event(egui::pos2(100.0, 200.0)));
        for &p in moves {
            let _ = frame(drag_event(p));
        }
        let last = *moves.last().unwrap();
        let _ = frame(release_event(last));
        drop(frame);
        (note_drag_delta, sel_rect.effective_rects())
    };

    // 60px < 120 tick 一格：自由移动 60 tick。
    let (delta, rects) = run(&[egui::pos2(160.0, 200.0)]);
    assert_eq!(
        delta,
        Some(crate::piano_view::NoteDragDelta::chromatic(60, 0, false)),
        "一格内应自由跟手"
    );
    assert_eq!(rects, vec![(60.0, 540.0, 100, 110)], "选框也应自由移动");

    // 先拉出 150px（越过一格），再缩回 160px：锁存量化的 0 tick。
    let (delta, rects) = run(&[egui::pos2(250.0, 200.0), egui::pos2(160.0, 200.0)]);
    assert_eq!(
        delta.map(|d| d.delta_ticks),
        Some(0),
        "越过一格后缩回，仍应量化"
    );
    assert_eq!(rects, vec![(0.0, 480.0, 100, 110)], "选框应回到网格起点");
}

/// 回归：单音符原本在非网格 tick 493，垂直拖动时的横向抖动不得悄悄改时间。
#[test]
fn single_note_vertical_drag_ignores_horizontal_jitter() {
    let ctx = egui::Context::default();
    let mut view = test_view();
    view.viewport_h = 600.0;
    let midi = make_midi(vec![(90, 493, 593, 0, 100)]);
    let mut selected = yinhe_core::Selection::default();
    let mut sel_rect = yinhe_editor_core::edit_state::SelRectState::default();
    let mut cursor_tick: Option<f64> = None;
    let mut note_drag_delta: Option<crate::piano_view::NoteDragDelta> = None;
    let mut note_resize_delta: Option<(yinhe_editor_core::ResizeSide, i64)> = None;
    let press = egui::pos2(540.0, 375.0);
    // 横向抖 3px（小于 egui 拖动容差 6px），纵向移动一行。
    let drag = egui::pos2(543.0, 365.0);
    let _ = run_sel_frame(
        &ctx,
        press_event(press),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        Some(0),
    );
    let _ = run_sel_frame(
        &ctx,
        drag_event(drag),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        Some(0),
    );
    let (_, _, pencil_drag) = run_sel_frame(
        &ctx,
        release_event(drag),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        Some(0),
    );
    assert!(
        matches!(
            pencil_drag,
            Some(yinhe_types::PencilNoteDrag::Move {
                start_tick: 493,
                delta_ticks: 0,
                delta_keys: 1,
                ..
            })
        ),
        "垂直拖动应保持原 tick 493，只改音高，实际 {pencil_drag:?}"
    );
}

/// 回归：选框整体拖动同样在横向抖动时保留组内各音符的原始时间。
#[test]
fn group_drag_vertical_jitter_keeps_original_tick() {
    let ctx = egui::Context::default();
    let mut view = test_view();
    view.viewport_h = 600.0;
    let midi = make_midi(vec![(90, 493, 593, 0, 100)]);
    let mut selected = yinhe_core::Selection::default();
    selected.add_rect_track(493, 593, 90, 90, 0, 0);
    let mut sel_rect = yinhe_editor_core::edit_state::SelRectState::default();
    sel_rect.push_rect((493.0, 593.0, 90, 90), false);
    let mut cursor_tick: Option<f64> = None;
    let mut note_drag_delta: Option<crate::piano_view::NoteDragDelta> = None;
    let mut note_resize_delta: Option<(yinhe_editor_core::ResizeSide, i64)> = None;
    let press = egui::pos2(540.0, 375.0);
    let drag = egui::pos2(544.0, 365.0);
    let _ = run_sel_frame(
        &ctx,
        press_event(press),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        Some(0),
    );
    let _ = run_sel_frame(
        &ctx,
        drag_event(drag),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        Some(0),
    );
    let _ = run_sel_frame(
        &ctx,
        release_event(drag),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        Some(0),
    );
    let delta = note_drag_delta.expect("应提交选框整体移动");
    assert_eq!(delta.delta_ticks, 0, "垂直抖动不得移动时间");
    assert_eq!(delta.pitch, yinhe_types::PitchShift::Semitones(1));
    assert_eq!(sel_rect.effective_rects(), vec![(493.0, 593.0, 91, 91)]);
}

/// 时间渐变：左缘上拉 120px → bend=-40，不提交 Gate/Scale/Riff。
#[test]
fn left_edge_vertical_drag_commits_time_warp() {
    let ctx = egui::Context::default();
    store_drag_mode(&ctx, SelectionDragMode::Gate);
    let mut view = test_view();
    view.viewport_h = 600.0;
    let midi = make_midi(vec![
        (100, 0, 120, 0, 100),
        (100, 240, 360, 0, 100),
        (100, 480, 600, 0, 100),
    ]);
    let mut selected = yinhe_core::Selection::default();
    selected.add_rect_track(0, 600, 100, 110, 0, 0);
    let mut sel_rect = yinhe_editor_core::edit_state::SelRectState::default();
    sel_rect.push_rect((0.0, 600.0, 100, 110), false);
    let mut cursor_tick = None;
    let mut note_drag_delta = None;
    let mut note_resize_delta = None;
    let mut selection_scale_delta = None;
    let mut riff_repeat = None;

    let mut frame = |raw| {
        run_sel_frame_full(
            &ctx,
            raw,
            &mut view,
            &midi,
            &mut selected,
            &mut cursor_tick,
            &mut note_drag_delta,
            &mut note_resize_delta,
            &mut selection_scale_delta,
            &mut riff_repeat,
            &mut sel_rect,
            &std::collections::HashSet::new(),
            Some(0),
        )
    };

    // 选框 y=170..280；左缘 x=0，上拉 120px。
    let press = egui::pos2(0.0, 225.0);
    let drag = egui::pos2(0.0, 105.0);
    let _ = frame(press_event(press));
    let drag_out = frame(drag_event(drag));
    assert!(
        drag_out.ghost_count > 0 && drag_out.hidden_count > 0,
        "拖动中应显示渐变 ghost 并隐藏原音符"
    );
    let live = drag_out.warp_feedback.expect("时间渐变拖动应写入实时反馈");
    assert_eq!((live.t0, live.t1), (0.0, 600.0));
    assert!((live.bend + 40.0).abs() < 1e-4);
    let (front, back) = yinhe_editor_core::time_warp::warp_front_back_percent(live.bend);
    assert_eq!((live.front_percent, live.back_percent), (front, back));
    let out = frame(release_event(drag));
    let released = out.warp_feedback.expect("松手帧保留最终渐变反馈");
    assert_eq!(
        (released.front_percent, released.back_percent),
        (front, back)
    );

    assert!(
        out.ghost_count > 0 && out.hidden_count > 0,
        "松手帧仍应保留最终渐变 ghost 并隐藏原音符"
    );
    let (t0, t1, bend) = out.warp.expect("上拉应提交时间渐变");
    assert_eq!((t0, t1), (0.0, 600.0));
    assert!((bend + 40.0).abs() < 1e-4, "上拉 120px 应到 bend=-40");
    assert!(out.scale_delta.is_none(), "渐变不得走整体变速");
    assert!(out.riff_repeat.is_none(), "渐变不得提交 Riff");
    assert!(note_resize_delta.is_none(), "渐变不得走 Gate");
    assert_eq!(sel_rect.rects, vec![(0.0, 600.0, 100, 110)], "选框范围不变");
}

/// 力度：下缘上拉 120px → +126，不改变选框。
#[test]
fn bottom_edge_vertical_drag_commits_velocity_delta() {
    let ctx = egui::Context::default();
    store_drag_mode(&ctx, SelectionDragMode::Gate);
    let mut view = test_view();
    view.viewport_h = 600.0;
    let midi = make_midi(vec![(100, 0, 120, 0, 100)]);
    let mut selected = yinhe_core::Selection::default();
    selected.add_rect_track(0, 480, 100, 110, 0, 0);
    let mut sel_rect = yinhe_editor_core::edit_state::SelRectState::default();
    sel_rect.push_rect((0.0, 480.0, 100, 110), false);
    let mut cursor_tick = None;
    let mut note_drag_delta = None;
    let mut note_resize_delta = None;
    let mut selection_scale_delta = None;
    let mut riff_repeat = None;

    let mut frame = |raw| {
        run_sel_frame_full(
            &ctx,
            raw,
            &mut view,
            &midi,
            &mut selected,
            &mut cursor_tick,
            &mut note_drag_delta,
            &mut note_resize_delta,
            &mut selection_scale_delta,
            &mut riff_repeat,
            &mut sel_rect,
            &std::collections::HashSet::new(),
            Some(0),
        )
    };

    // 选框下缘 y=280；在内侧 1px 按下，上拉 120px。
    let press = egui::pos2(240.0, 279.0);
    let drag = egui::pos2(240.0, 159.0);
    let _ = frame(press_event(press));
    let drag_out = frame(drag_event(drag));
    assert_eq!(
        drag_out.velocity_ghosts,
        vec![(0, 120, 100, 0, 127)],
        "拖动中应在原位置生成新力度 ghost"
    );
    assert!(drag_out.hidden_count > 0, "拖动中应暂时隐藏原音符");
    let out = frame(release_event(drag));

    assert_eq!(out.velocity_delta, Some(126), "上拉 120px 应 +126");
    assert_eq!(
        out.velocity_ghosts,
        vec![(0, 120, 100, 0, 127)],
        "松手帧仍应保留最终力度预览"
    );
    assert!(out.warp.is_none(), "力度拖动不得触发渐变");
    assert!(out.scale_delta.is_none(), "力度拖动不得走整体变速");
    assert_eq!(sel_rect.rects, vec![(0.0, 480.0, 100, 110)], "选框范围不变");
}

/// 4px 死区内松手：单击边缘不产生任何编辑。
#[test]
fn edge_deadzone_click_commits_nothing() {
    let ctx = egui::Context::default();
    store_drag_mode(&ctx, SelectionDragMode::Gate);
    let mut view = test_view();
    view.viewport_h = 600.0;
    let midi = make_midi(vec![(100, 0, 120, 0, 100)]);
    let mut selected = yinhe_core::Selection::default();
    selected.add_rect_track(0, 600, 100, 110, 0, 0);
    let mut sel_rect = yinhe_editor_core::edit_state::SelRectState::default();
    sel_rect.push_rect((0.0, 600.0, 100, 110), false);
    let mut cursor_tick = None;
    let mut note_drag_delta = None;
    let mut note_resize_delta = None;
    let mut selection_scale_delta = None;
    let mut riff_repeat = None;

    let mut frame = |raw| {
        run_sel_frame_full(
            &ctx,
            raw,
            &mut view,
            &midi,
            &mut selected,
            &mut cursor_tick,
            &mut note_drag_delta,
            &mut note_resize_delta,
            &mut selection_scale_delta,
            &mut riff_repeat,
            &mut sel_rect,
            &std::collections::HashSet::new(),
            Some(0),
        )
    };

    let press = egui::pos2(0.0, 225.0);
    let jitter = egui::pos2(2.0, 222.0);
    let _ = frame(press_event(press));
    let _ = frame(drag_event(jitter));
    let out = frame(release_event(jitter));

    assert!(out.warp.is_none());
    assert!(out.velocity_delta.is_none());
    assert!(out.scale_delta.is_none());
    assert!(out.riff_repeat.is_none());
    assert!(note_resize_delta.is_none());
}

/// 回归：Riff 模式必须保留上下拖动平铺，不能被时间渐变吃掉。
#[test]
fn riff_mode_vertical_drag_still_tiles() {
    let ctx = egui::Context::default();
    store_drag_mode(&ctx, SelectionDragMode::Riff);
    let mut view = test_view();
    view.viewport_h = 600.0;
    let midi = make_midi(vec![(100, 0, 120, 0, 100)]);
    let mut selected = yinhe_core::Selection::default();
    selected.add_rect_track(0, 480, 100, 110, 0, 0);
    let mut sel_rect = yinhe_editor_core::edit_state::SelRectState::default();
    sel_rect.push_rect((0.0, 480.0, 100, 110), false);
    let mut cursor_tick = None;
    let mut note_drag_delta = None;
    let mut note_resize_delta = None;
    let mut selection_scale_delta = None;
    let mut riff_repeat = None;

    let mut frame = |raw| {
        run_sel_frame_full(
            &ctx,
            raw,
            &mut view,
            &midi,
            &mut selected,
            &mut cursor_tick,
            &mut note_drag_delta,
            &mut note_resize_delta,
            &mut selection_scale_delta,
            &mut riff_repeat,
            &mut sel_rect,
            &std::collections::HashSet::new(),
            Some(0),
        )
    };

    // 右缘 x=480，纯垂直下拉：Riff 应只做 key 方向平铺。
    let press = egui::pos2(480.0, 270.0);
    let drag = egui::pos2(480.0, 299.0);
    let _ = frame(press_event(press));
    let _ = frame(drag_event(drag));
    let out = frame(release_event(drag));

    assert_eq!(out.riff_repeat, Some((0, -2)), "Riff 纵向平铺必须保留");
    assert!(out.warp.is_none(), "Riff 模式不得触发时间渐变");
}

/// 命中查询与移动端共用 yinhe-core 的 tick 窗口：长音、作用域、锁定轨。
#[test]
fn hit_test_note_uses_shared_window_and_scope() {
    let view = test_view();
    // key 90 上的长音：起点 0，按下点在 800 tick。
    let midi = make_midi(vec![(90, 0, 1000, 0, 100)]);
    let visible = vec![true];
    let locked = vec![false];
    let selected = std::collections::HashSet::new();
    let y = view.key_to_cross_px(90) + 5.0;

    let (mode, track, start, end, key) = super::hit_test_note(
        Some(&midi),
        &view,
        egui::pos2(800.0, y),
        &visible,
        &selected,
        &locked,
    )
    .expect("长音起点早于按下点也应命中");
    assert_eq!((track, start, end, key), (0, 0, 1000, 90));
    assert!(matches!(mode, crate::piano_view::pencil::HitMode::Move));

    // 超出音符右端（pad = 0）不命中。
    assert!(
        super::hit_test_note(
            Some(&midi),
            &view,
            egui::pos2(1200.0, y),
            &visible,
            &selected,
            &locked,
        )
        .is_none()
    );

    // 轨道作用域：只选其他轨时不命中。
    let other: std::collections::HashSet<u16> = [1].into_iter().collect();
    assert!(
        super::hit_test_note(
            Some(&midi),
            &view,
            egui::pos2(800.0, y),
            &visible,
            &other,
            &locked,
        )
        .is_none()
    );

    // 锁定轨不命中。
    assert!(
        super::hit_test_note(
            Some(&midi),
            &view,
            egui::pos2(800.0, y),
            &visible,
            &selected,
            &[true],
        )
        .is_none()
    );
}

/// 亿级工程组拖性能探针（手动运行）：
/// `YIN_PR_PERF_MODEL=/path/to/start.yin cargo test --release -p yinhe-egui perf_scale_group_drag_large_model -- --ignored --nocapture`
#[test]
#[ignore = "需要 YIN_PR_PERF_MODEL 指向大型 .yin/.mid 工程"]
fn perf_scale_group_drag_large_model() {
    use std::time::Instant;
    let Ok(path) = std::env::var("YIN_PR_PERF_MODEL") else {
        eprintln!("GUARD_SKIP: 未设置 YIN_PR_PERF_MODEL");
        return;
    };
    let t0 = Instant::now();
    let model = if path.ends_with(".yin") {
        yinhe_yin::load_yin(&path).expect("加载 .yin 失败")
    } else {
        yinhe_midi::parse_path(&path).expect("解析 .mid 失败")
    };
    println!(
        "[drag-perf] load={:?} notes={} tracks={} tick_length={}",
        t0.elapsed(),
        model.note_count,
        model.tracks.len(),
        model.tick_length
    );
    let mut lo = 255u8;
    let mut hi = 0u8;
    for key in 0..yinhe_types::KEY_COUNT {
        if !model.notes[key].is_empty() {
            lo = lo.min(key as u8);
            hi = hi.max(key as u8);
        }
    }
    let count = if hi > 127 {
        256
    } else if lo >= 21 && hi <= 108 {
        88
    } else {
        128
    };
    let layout = yinhe_types::PitchLayout::new(
        count,
        yinhe_types::WorkingScale::C_MAJOR,
        yinhe_types::ScaleViewMode::Scale,
    );
    // 选一个中间音域（C3..C5，不跨满键盘，才能按级上移 1 行）和全曲 tick。
    let sel_lo = 48u8;
    let sel_hi = 72u8;
    let mut view = test_view();
    view.viewport_h = 600.0;
    view.key_height = 10.0;
    view.base.pixels_per_tick = 5.0;
    view.layout = layout.clone();
    view.base.scroll_y = 0.0;
    // 找到 50000 tick 内的第一个音符起音，把视口滚到它附近。
    let mut sample_tick = None;
    'find: for key in sel_lo..=sel_hi {
        if let Some(n) = model.notes[key as usize].range(0, 50_000).next() {
            sample_tick = Some(n.start_tick);
            break 'find;
        }
    }
    let sample_tick = sample_tick.unwrap_or(0);
    view.base.scroll_x = (f64::from(sample_tick) * view.base.pixels_per_tick - 200.0).max(0.0);

    let max_tick = (model.tick_length as u64 + 1).min(u32::MAX as u64) as u32;
    let keys = layout.editable_keys();
    let mut selected = yinhe_core::Selection::default();
    selected.set_editable_keys(Some(keys));
    selected.add_rect_track_keys(0, max_tick, sel_lo, sel_hi, 0, u16::MAX, Some(keys));
    let mut sel_rect = yinhe_editor_core::edit_state::SelRectState::default();
    sel_rect.push_rect((0.0, max_tick as f64, sel_lo, sel_hi), false);
    let mut cursor_tick: Option<f64> = None;
    let mut note_drag_delta: Option<crate::piano_view::NoteDragDelta> = None;
    let mut note_resize_delta = None;
    let mut scale_delta = None;
    let mut riff = None;
    let ctx = egui::Context::default();
    let press = egui::pos2(240.0, 380.0);
    let drag = egui::pos2(240.0, 370.0); // 上移一行（key_height=10）
    let mut run = |raw| {
        let t = Instant::now();
        let out = run_sel_frame_full(
            &ctx,
            raw,
            &mut view,
            &model,
            &mut selected,
            &mut cursor_tick,
            &mut note_drag_delta,
            &mut note_resize_delta,
            &mut scale_delta,
            &mut riff,
            &mut sel_rect,
            &std::collections::HashSet::new(),
            Some(0),
        );
        (
            t.elapsed(),
            out.ghost_count,
            out.hidden_count,
            out.previews.len(),
        )
    };
    let range_key_notes: usize = (sel_lo..=sel_hi)
        .map(|k| model.notes[k as usize].len())
        .sum();
    let t_press = run(press_event(press));
    let t_drag = run(drag_event(drag));
    let mut steady_total = std::time::Duration::ZERO;
    for _ in 0..20 {
        steady_total += run(drag_event(drag)).0;
    }
    let t_drag_steady = steady_total / 20;
    let t_release = run(release_event(drag));
    let delta = note_drag_delta.expect("应产生拖动提交");
    let yinhe_types::PitchShift::Rows { delta_rows, .. } = delta.pitch else {
        panic!("音阶模式应按行移动");
    };
    println!(
        "[drag-perf] range_key_notes={range_key_notes} press={:?} ghosts={} hidden={} previews={} | drag_first={:?} ghosts={} hidden={} previews={} | drag_steady_avg={:?} | release={:?} ghosts={} hidden={} previews={} | delta_rows={delta_rows}",
        t_press.0,
        t_press.1,
        t_press.2,
        t_press.3,
        t_drag.0,
        t_drag.1,
        t_drag.2,
        t_drag.3,
        t_drag_steady,
        t_release.0,
        t_release.1,
        t_release.2,
        t_release.3,
    );
    assert_eq!(delta_rows, 1);

    // 对比基准：旧组拖路径在按下时全量收集选中音符 + 每帧遍历全量列表。
    let old_start = Instant::now();
    let old_notes = crate::selection::drag::collect_selected_notes(
        &selected,
        Some(&model),
        &[true],
        &std::collections::HashSet::new(),
        &[],
    );
    let old_collect = old_start.elapsed();
    let old_len = old_notes.len();
    let old_frame_start = Instant::now();
    let mut old_visible_velocity = 0usize;
    for info in old_notes.iter() {
        if info.velocity > 1 {
            old_visible_velocity += 1;
        }
    }
    let old_frame_scan = old_frame_start.elapsed();
    drop(old_notes);
    println!(
        "[drag-perf-old] collect={old_collect:?} old_selected_notes={old_len} single_frame_scan={old_frame_scan:?} audible={old_visible_velocity}"
    );
}

/// Cmd/Ctrl 点击重叠音符：循环单选候选，随后拖拽按候选 id 精确提交。
#[test]
fn cmd_click_cycles_overlapping_note_candidates_and_drag_uses_id() {
    let ctx = egui::Context::default();
    let mut view = test_view();
    view.viewport_h = 600.0;
    let midi = make_midi(vec![(90, 300, 330, 0, 100), (90, 300, 330, 0, 70)]);
    let mut selected = yinhe_core::Selection::default();
    let mut sel_rect = yinhe_editor_core::edit_state::SelRectState::default();
    let mut cursor_tick: Option<f64> = None;
    let mut note_drag_delta: Option<crate::piano_view::NoteDragDelta> = None;
    let mut note_resize_delta: Option<(yinhe_editor_core::ResizeSide, i64)> = None;
    let track_selected = std::collections::HashSet::new();
    let pos = egui::pos2(315.0, 375.0);

    let candidates = crate::piano_view::drag::stacked_note_candidates_at(
        Some(&midi),
        &view,
        pos,
        &[true],
        &track_selected,
        &[],
    );
    assert_eq!(candidates.len(), 2, "同点重叠音符都应列为候选");

    let cmd_raw = |p: egui::Pos2, pressed: bool| {
        let mut raw = egui::RawInput::default();
        raw.events
            .push(egui::Event::ModifiersChanged(egui::Modifiers {
                command: true,
                ..Default::default()
            }));
        raw.events.push(egui::Event::PointerMoved(p));
        raw.events.push(egui::Event::PointerButton {
            pos: p,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers {
                command: true,
                ..Default::default()
            },
        });
        raw
    };

    let _ = run_sel_frame(
        &ctx,
        cmd_raw(pos, true),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &track_selected,
        Some(0),
    );
    assert_eq!(
        selected.single_explicit_member(),
        Some(1),
        "第一次 Cmd 点击应选中首个候选 id"
    );
    assert!(
        selected.single_explicit_member().is_some(),
        "循环后应为显式单选候选"
    );
    let _ = run_sel_frame(
        &ctx,
        cmd_raw(pos, false),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &track_selected,
        Some(0),
    );

    // 再 Cmd 点击一次切到下一个候选（id 2）。
    let _ = run_sel_frame(
        &ctx,
        cmd_raw(pos, true),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &track_selected,
        Some(0),
    );
    assert_eq!(
        selected.single_explicit_member(),
        Some(2),
        "第二次 Cmd 点击应切到第二个候选 id"
    );
    let _ = run_sel_frame(
        &ctx,
        cmd_raw(pos, false),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &track_selected,
        Some(0),
    );

    // 普通拖拽 id 2：提交的 PencilNoteDrag 必须携带 id 2 且起点为 300。
    let mut plain_press = press_event(pos);
    plain_press
        .events
        .insert(0, egui::Event::ModifiersChanged(egui::Modifiers::default()));
    let _ = run_sel_frame(
        &ctx,
        plain_press,
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &track_selected,
        Some(0),
    );
    let _ = run_sel_frame(
        &ctx,
        drag_event(egui::pos2(435.0, 375.0)),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &track_selected,
        Some(0),
    );
    let (_, _, pencil_drag) = run_sel_frame(
        &ctx,
        release_event(egui::pos2(435.0, 375.0)),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &track_selected,
        Some(0),
    );
    assert!(
        matches!(
            pencil_drag,
            Some(yinhe_types::PencilNoteDrag::Move {
                id: 2,
                track: 0,
                start_tick: 300,
                key: 90,
                delta_ticks: 120,
                delta_keys: 0,
            })
        ),
        "拖拽应提交选中候选 id=2 的精确移动，实际 {pencil_drag:?}"
    );
}

/// 回归：同轨同 key 同起点的重音叠在一起时，只选中并拖动其中一条，
/// hidden 只能按身份隐藏被拖的那条，其他重音保持可见。
#[test]
fn moving_one_of_stacked_notes_hides_only_that_note_id() {
    use yinhe_types::{HiddenFilter, NoteSource};
    let ctx = egui::Context::default();
    let mut view = test_view();
    view.viewport_h = 600.0;
    let midi = make_midi(vec![(90, 0, 100, 0, 100), (90, 0, 100, 0, 70)]);
    let notes: Vec<yinhe_types::Note> = midi.key_notes(90).iter().copied().collect();
    assert_eq!(notes.len(), 2);
    let target = notes.iter().find(|n| n.velocity == 70).unwrap();
    let other = notes.iter().find(|n| n.velocity == 100).unwrap();
    assert_ne!(target.id, other.id);

    let mut selected = yinhe_core::Selection::default();
    selected.add_rect_track(0, 100, 90, 90, 0, 0);
    selected.set_members([target.id]);
    let mut sel_rect = yinhe_editor_core::edit_state::SelRectState::default();
    sel_rect.push_rect((0.0, 100.0, 90, 90), false);
    let mut cursor_tick = None;
    let mut note_drag_delta = None;
    let mut note_resize_delta = None;
    let track_selected = std::collections::HashSet::new();
    let pos = egui::pos2(50.0, 375.0); // key 90 行中心、tick 50
    let _ = run_sel_frame(
        &ctx,
        press_event(pos),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &track_selected,
        Some(0),
    );
    let out = run_sel_frame_full(
        &ctx,
        drag_event(egui::pos2(170.0, 375.0)),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut None,
        &mut None,
        &mut sel_rect,
        &track_selected,
        Some(0),
    );
    assert!(!out.hidden.is_empty(), "拖动帧应隐藏被拖音符");
    assert!(
        out.hidden.iter().all(|e| e.id == target.id && e.key == 90),
        "hidden 必须按 id 只隐藏目标音符，实际 {:?}",
        out.hidden
    );
    let mut hidden = yinhe_types::HiddenNotes::default();
    for entry in out.hidden {
        hidden.insert_entry(entry);
    }
    assert!(hidden.is_hidden(target, 90), "被拖音符应隐藏");
    assert!(!hidden.is_hidden(other, 90), "同位置旁观重音不得隐藏");
}

/// 点击选框内空白并松手：只在松手确认是单击时取消选择。
#[test]
fn click_inside_selection_blank_cancels_selection_on_release() {
    let ctx = egui::Context::default();
    let mut view = test_view();
    view.viewport_h = 600.0;
    let midi = make_midi(vec![(90, 0, 100, 0, 100)]);
    let mut selected = yinhe_core::Selection::default();
    selected.add_rect_track(0, 480, 80, 100, 0, 0);
    let mut sel_rect = yinhe_editor_core::edit_state::SelRectState::default();
    sel_rect.push_rect((0.0, 480.0, 80, 100), false);
    let mut cursor_tick = None;
    let mut note_drag_delta = None;
    let mut note_resize_delta = None;
    let pos = egui::pos2(300.0, 375.0); // tick 300 / key 90，选框内空白
    let _ = run_sel_frame(
        &ctx,
        press_event(pos),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        Some(0),
    );
    // 按下当帧保留选区，松手确认为单击后才取消。
    assert!(!selected.is_empty());
    assert!(!sel_rect.is_empty());
    let _ = run_sel_frame(
        &ctx,
        release_event(pos),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        Some(0),
    );
    assert!(selected.is_empty(), "选框内空白单击松手应取消选择");
    assert!(sel_rect.is_empty());
    assert!(note_drag_delta.is_none());
}

/// 从选框内空白有效拖动：保留原选区拖动行为，不误取消选择。
#[test]
fn drag_from_inside_selection_blank_keeps_selection_move() {
    let ctx = egui::Context::default();
    let mut view = test_view();
    view.viewport_h = 600.0;
    let midi = make_midi(vec![(90, 0, 100, 0, 100)]);
    let mut selected = yinhe_core::Selection::default();
    selected.add_rect_track(0, 480, 80, 100, 0, 0);
    let mut sel_rect = yinhe_editor_core::edit_state::SelRectState::default();
    sel_rect.push_rect((0.0, 480.0, 80, 100), false);
    let mut cursor_tick = None;
    let mut note_drag_delta = None;
    let mut note_resize_delta = None;
    let start = egui::pos2(300.0, 375.0);
    let end = egui::pos2(420.0, 375.0);
    for raw in [press_event(start), drag_event(end), release_event(end)] {
        let _ = run_sel_frame(
            &ctx,
            raw,
            &mut view,
            &midi,
            &mut selected,
            &mut cursor_tick,
            &mut note_drag_delta,
            &mut note_resize_delta,
            &mut sel_rect,
            &std::collections::HashSet::new(),
            Some(0),
        );
    }
    assert!(note_drag_delta.is_some(), "选框内空白拖动应提交选区移动");
    assert!(!selected.is_empty(), "有效拖动不应取消选择");
    assert_eq!(sel_rect.rects[0].0, 120.0, "选框应随拖动平移 +120");
}

/// 点击已选音符保留原逻辑；点击未选音符切换选择。
#[test]
fn click_selected_note_keeps_selection_and_unselected_note_switches() {
    let ctx = egui::Context::default();
    let mut view = test_view();
    view.viewport_h = 600.0;
    // 两个音符：已选的 A（key90 tick100..200）与未选的 B（key90 tick300..360）。
    let midi = make_midi(vec![(90, 100, 200, 0, 100), (90, 300, 360, 0, 100)]);
    let mut selected = yinhe_core::Selection::default();
    selected.add_rect_track(100, 200, 90, 90, 0, 0);
    let mut sel_rect = yinhe_editor_core::edit_state::SelRectState::default();
    sel_rect.push_rect((100.0, 200.0, 90, 90), false);
    let mut cursor_tick = None;
    let mut note_drag_delta = None;
    let mut note_resize_delta = None;
    let click_a = egui::pos2(150.0, 375.0);
    for raw in [press_event(click_a), release_event(click_a)] {
        let _ = run_sel_frame(
            &ctx,
            raw,
            &mut view,
            &midi,
            &mut selected,
            &mut cursor_tick,
            &mut note_drag_delta,
            &mut note_resize_delta,
            &mut sel_rect,
            &std::collections::HashSet::new(),
            Some(0),
        );
    }
    assert!(selected.contains(0, 150, 90), "点击已选音符应保留选区");
    assert!(!sel_rect.is_empty());

    let click_b = egui::pos2(330.0, 375.0);
    for raw in [press_event(click_b), release_event(click_b)] {
        let _ = run_sel_frame(
            &ctx,
            raw,
            &mut view,
            &midi,
            &mut selected,
            &mut cursor_tick,
            &mut note_drag_delta,
            &mut note_resize_delta,
            &mut sel_rect,
            &std::collections::HashSet::new(),
            Some(0),
        );
    }
    assert!(
        selected.contains(0, 330, 90),
        "点击未选音符应切换为选中该音符"
    );
    assert!(!selected.contains(0, 150, 90), "旧选区应被替换而不是叠加");
}

/// 选框内拖动中按 Esc：取消手势并恢复拖动前选框，松手不提交。
#[test]
fn escape_cancels_active_selection_drag_and_restores_rect() {
    let ctx = egui::Context::default();
    let mut view = test_view();
    view.viewport_h = 600.0;
    let midi = make_midi(vec![(90, 0, 100, 0, 100)]);
    let mut selected = yinhe_core::Selection::default();
    selected.add_rect_track(0, 480, 80, 100, 0, 0);
    let mut sel_rect = yinhe_editor_core::edit_state::SelRectState::default();
    sel_rect.push_rect((0.0, 480.0, 80, 100), false);
    let mut cursor_tick = None;
    let mut note_drag_delta = None;
    let mut note_resize_delta = None;
    let start = egui::pos2(300.0, 375.0);
    let end = egui::pos2(420.0, 375.0);
    let _ = run_sel_frame(
        &ctx,
        press_event(start),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        Some(0),
    );
    let _ = run_sel_frame(
        &ctx,
        drag_event(end),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        Some(0),
    );
    let before = sel_rect.rects.clone();
    crate::escape::request(&ctx);
    let (_, escape_previews, _) = run_sel_frame(
        &ctx,
        drag_event(egui::pos2(450.0, 375.0)),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        Some(0),
    );
    assert!(
        escape_previews
            .iter()
            .any(|p| matches!(p, crate::piano_view::PreviewReq::Stop)),
        "Esc 取消手势必须结束当前试听会话"
    );
    assert!(
        !crate::escape::finish_frame(&ctx),
        "活动拖动手势应消费 Esc 第 ④ 层"
    );
    assert_eq!(sel_rect.rects, before, "Esc 应恢复拖动前的选框");
    assert!(!selected.is_empty(), "取消手势不应清除选区");
    let _ = run_sel_frame(
        &ctx,
        release_event(egui::pos2(450.0, 375.0)),
        &mut view,
        &midi,
        &mut selected,
        &mut cursor_tick,
        &mut note_drag_delta,
        &mut note_resize_delta,
        &mut sel_rect,
        &std::collections::HashSet::new(),
        Some(0),
    );
    assert!(note_drag_delta.is_none(), "Esc 取消后松手不得提交移动");
}

/// 自由变换测试辅助：跑一帧 sel_drag_frame，返回 (ghost 数, hidden 数, 变换提交)。
#[allow(clippy::too_many_arguments)]
fn run_transform_frame(
    ctx: &egui::Context,
    raw: egui::RawInput,
    view: &mut yinhe_types::PianoRollView,
    midi: &dyn yinhe_types::NoteSource,
    selected: &mut yinhe_core::Selection,
    sel_rect: &mut yinhe_editor_core::edit_state::SelRectState,
    cursor_tick: &mut Option<f64>,
    transform_tool: bool,
) -> (usize, usize, Option<crate::piano_view::TransformDelta>) {
    let mut note_drag_delta = None;
    let mut note_resize_delta = None;
    let mut selection_scale_delta = None;
    let mut transform_delta = None;
    let mut riff_repeat = None;
    let mut selection_warp = None;
    let mut selection_velocity_delta = None;
    let mut velocity_ghost_notes = Vec::new();
    let mut region_drag_preview: Option<(f64, f64)> = None;
    let mut out = (0usize, 0usize, None);
    let content = content();
    ctx.run_ui(raw, |ui| {
        let (ghosts, hidden, _, _, _, _) = sel_drag_frame(
            ui,
            content,
            content,
            view,
            Some(midi),
            None,
            selected,
            QuantizePreset::Fraction(1, 16),
            480,
            None,
            10000.0,
            cursor_tick,
            &mut note_drag_delta,
            &mut note_resize_delta,
            &mut selection_scale_delta,
            &mut transform_delta,
            &mut riff_repeat,
            &mut selection_warp,
            &mut selection_velocity_delta,
            &mut velocity_ghost_notes,
            &mut region_drag_preview,
            sel_rect,
            &[[0.5, 0.5, 0.5, 1.0]],
            &[true],
            &std::collections::HashSet::new(),
            &[],
            Some(0),
            None,
            false,
            crate::widgets::selection_actions::SelectionDragMode::Gate,
            transform_tool,
            yinhe_editor_core::audio_settings::QuickDeleteMode::Off,
            None,
        );
        out = (ghosts.len(), hidden.len(), transform_delta);
    })
    .textures_delta
    .clear();
    out
}

fn transform_fixture() -> (
    yinhe_types::PianoRollView,
    yinhe_test_helpers::MockMidi,
    yinhe_core::Selection,
    yinhe_editor_core::edit_state::SelRectState,
) {
    let mut view = test_view();
    view.viewport_h = 600.0;
    let midi = make_midi(vec![(100, 100, 300, 0, 100), (110, 100, 300, 0, 100)]);
    let mut selected = yinhe_core::Selection::default();
    selected.add_rect_track(100, 300, 100, 110, 0, 0);
    let mut sel_rect = yinhe_editor_core::edit_state::SelRectState::default();
    sel_rect.push_rect((100.0, 300.0, 100, 110), false);
    (view, midi, selected, sel_rect)
}

/// 变换工具：拖右缘中点实时预览时间 ×2，松手提交一次，且不把松手当作点击寻址。
#[test]
fn transform_tool_right_handle_scales_time_live_and_commits_once() {
    let ctx = egui::Context::default();
    let (mut view, midi, mut selected, mut sel_rect) = transform_fixture();
    let mut cursor_tick = None;
    let bounds =
        crate::piano_view::transform_handle::union_bounds(sel_rect.effective_rects().as_slice())
            .unwrap();
    let pixel = crate::selection::drag::music_sel_to_pixel_rect(
        &view, bounds.0, bounds.1, bounds.2, bounds.3,
    );
    let press = crate::piano_view::transform_handle::TransformHandle::Right.center(pixel);
    let drag = egui::pos2(600.0, press.y);

    let _ = run_transform_frame(
        &ctx,
        press_event(press),
        &mut view,
        &midi,
        &mut selected,
        &mut sel_rect,
        &mut cursor_tick,
        true,
    );
    let (ghosts, hidden, delta) = run_transform_frame(
        &ctx,
        drag_event(drag),
        &mut view,
        &midi,
        &mut selected,
        &mut sel_rect,
        &mut cursor_tick,
        true,
    );
    assert!(delta.is_none(), "拖动中不提交");
    assert_eq!(ghosts, 2);
    assert_eq!(hidden, 2);
    assert_eq!(
        sel_rect.effective_rects(),
        vec![(100.0, 600.0, 100, 110)],
        "选框应实时预览变换后的范围"
    );

    let (release_ghosts, release_hidden, delta) = run_transform_frame(
        &ctx,
        release_event(drag),
        &mut view,
        &midi,
        &mut selected,
        &mut sel_rect,
        &mut cursor_tick,
        true,
    );
    assert_eq!(release_ghosts, 2, "松手帧应保留最终变换 ghost");
    assert_eq!(release_hidden, 2, "松手帧应继续隐藏原音符");
    assert_eq!(
        delta,
        Some(crate::piano_view::TransformDelta {
            time: Some((100.0, 2.5)),
            pitch: None,
        })
    );
    assert_eq!(cursor_tick, None, "变换松手不得移动播放位置");
}

/// 变换工具：拖顶边中点按音高轴缩放，角/边共享同一提交结构。
#[test]
fn transform_tool_top_handle_scales_pitch() {
    let ctx = egui::Context::default();
    let (mut view, midi, mut selected, mut sel_rect) = transform_fixture();
    let mut cursor_tick = None;
    let bounds =
        crate::piano_view::transform_handle::union_bounds(sel_rect.effective_rects().as_slice())
            .unwrap();
    let pixel = crate::selection::drag::music_sel_to_pixel_rect(
        &view, bounds.0, bounds.1, bounds.2, bounds.3,
    );
    let press = crate::piano_view::transform_handle::TransformHandle::Top.center(pixel);
    let drag = egui::pos2(press.x, 190.0);

    let _ = run_transform_frame(
        &ctx,
        press_event(press),
        &mut view,
        &midi,
        &mut selected,
        &mut sel_rect,
        &mut cursor_tick,
        true,
    );
    let (ghosts, _, delta) = run_transform_frame(
        &ctx,
        drag_event(drag),
        &mut view,
        &midi,
        &mut selected,
        &mut sel_rect,
        &mut cursor_tick,
        true,
    );
    assert!(delta.is_none());
    assert_eq!(ghosts, 2, "两个音高的音符都应生成变换预览");
    assert_eq!(
        sel_rect.effective_rects(),
        vec![(100.0, 300.0, 100, 108)],
        "顶边拖到 key 108 时高键 110 缩到 108、低键 100 固定"
    );

    let (_, _, delta) = run_transform_frame(
        &ctx,
        release_event(drag),
        &mut view,
        &midi,
        &mut selected,
        &mut sel_rect,
        &mut cursor_tick,
        true,
    );
    let delta = delta.expect("松手应提交变换");
    assert!(delta.time.is_none(), "顶边只改音高");
    let (anchor, factor) = delta.pitch.expect("音高轴应缩放");
    assert_eq!(anchor, 100.0);
    assert!((factor - 0.8).abs() < 1e-5);
}

fn key_event(key: egui::Key, modifiers: egui::Modifiers) -> egui::RawInput {
    let mut raw = egui::RawInput::default();
    raw.events.push(egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    });
    raw
}

#[allow(clippy::too_many_arguments)]
fn run_pen_frame_direct(
    ctx: &egui::Context,
    raw: egui::RawInput,
    view: &mut yinhe_types::PianoRollView,
    region: &mut Option<yinhe_editor_core::region::Region>,
    region_links: &mut Vec<yinhe_editor_core::region_edit::EdgeLink>,
    active_region_id: &mut Option<yinhe_types::RegionId>,
    draft: &mut Option<yinhe_editor_core::region_draft::RegionDraft>,
    model: Option<&yinhe_core::YinModel>,
    track_visible: &[bool],
    track_locked: &[bool],
    write_track: Option<u16>,
    write_velocity: u8,
    doc_id: u64,
) -> PenFrameResult {
    let mut ghosts = Vec::new();
    let mut event = None;
    ctx.run_ui(raw, |ui| {
        (ghosts, _) = crate::piano_view::region_tool::frame(
            ui,
            content(),
            content(),
            view,
            region,
            region_links,
            active_region_id,
            draft,
            model,
            track_visible,
            track_locked,
            write_velocity,
            doc_id,
            QuantizePreset::Fraction(1, 16),
            480,
            None,
            10000.0,
            write_track,
            &mut event,
        );
    })
    .textures_delta
    .clear();
    (ghosts, event)
}

/// 无选中/无效写入轨：不创建草稿、不拖动、不产生 ghost，也不激活其他区域。
#[test]
fn pen_without_write_track_rejects_new_drawing_and_ghost() {
    let ctx = egui::Context::default();
    let mut view = test_view();
    view.viewport_h = 600.0;
    let mut region = None;
    let mut links = Vec::new();
    let mut active_id = None;
    let mut draft = None;
    let pos = egui::pos2(240.0, 295.0);
    let p2 = egui::pos2(480.0, 255.0);

    for raw in [press_event(pos), drag_event(p2), release_event(p2)] {
        let (ghosts, event) = run_pen_frame_direct(
            &ctx,
            raw,
            &mut view,
            &mut region,
            &mut links,
            &mut active_id,
            &mut draft,
            None,
            &[true],
            &[false],
            None,
            100,
            0,
        );
        assert!(ghosts.is_empty(), "无写入目标不得产生 ghost");
        assert!(event.is_none(), "无写入目标不得发出创建事件");
    }
    assert!(region.is_none());
    assert!(links.is_empty());
    assert!(draft.is_none(), "无写入目标不得留下任何草稿");
}

/// 单击空白后按 Enter：单锚点保持绘制状态；补第二点后 Enter 才提交闭合轮廓。
#[test]
fn pen_single_anchor_enter_keeps_drawing_until_valid_close() {
    let ctx = egui::Context::default();
    let mut view = test_view();
    view.viewport_h = 600.0;
    let mut region = None;
    let mut links = Vec::new();
    let mut active_id = None;
    let mut draft = None;
    let p1 = egui::pos2(240.0, 295.0);
    let p2 = egui::pos2(480.0, 255.0);

    for raw in [press_event(p1), release_event(p1)] {
        let _ = run_pen_frame_direct(
            &ctx,
            raw,
            &mut view,
            &mut region,
            &mut links,
            &mut active_id,
            &mut draft,
            None,
            &[true],
            &[false],
            Some(0),
            100,
            0,
        );
    }
    assert!(draft.is_some(), "单击空白应创建草稿");
    assert_eq!(
        draft
            .as_ref()
            .unwrap()
            .geometry()
            .primary_contour()
            .unwrap()
            .anchors
            .len(),
        1
    );

    let (_, event) = run_pen_frame_direct(
        &ctx,
        key_event(egui::Key::Enter, egui::Modifiers::default()),
        &mut view,
        &mut region,
        &mut links,
        &mut active_id,
        &mut draft,
        None,
        &[true],
        &[false],
        Some(0),
        100,
        0,
    );
    assert!(event.is_none(), "单锚点 Enter 不得提交");
    assert!(draft.is_some(), "单锚点 Enter 后保持 Drawing 状态");
    assert!(!draft.as_ref().unwrap().geometry().is_empty());

    // 补第二点后 Enter：提交闭合轮廓且草稿不提前丢失（等 App 成功后清理）。
    for raw in [press_event(p2), release_event(p2)] {
        let _ = run_pen_frame_direct(
            &ctx,
            raw,
            &mut view,
            &mut region,
            &mut links,
            &mut active_id,
            &mut draft,
            None,
            &[true],
            &[false],
            Some(0),
            100,
            0,
        );
    }
    let (_, event) = run_pen_frame_direct(
        &ctx,
        key_event(egui::Key::Enter, egui::Modifiers::default()),
        &mut view,
        &mut region,
        &mut links,
        &mut active_id,
        &mut draft,
        None,
        &[true],
        &[false],
        Some(0),
        100,
        0,
    );
    match event {
        Some(crate::piano_view::PianoViewEvent::RegionCreate {
            track,
            velocity,
            geometry,
            ..
        }) => {
            assert_eq!((track, velocity), (0, 100));
            assert!(geometry.primary_contour().unwrap().closed);
            assert_eq!(geometry.primary_contour().unwrap().anchors.len(), 2);
        }
        _ => panic!("期望闭合 RegionCreate"),
    }
}

/// 逐点绘制目标在首笔固定：中途切换写入轨仍提交原轨；目标锁定则拒绝提交并保持草稿。
#[test]
fn pen_draft_target_is_fixed_at_start_and_invalid_target_blocks_submit() {
    let ctx = egui::Context::default();
    let mut view = test_view();
    view.viewport_h = 600.0;
    let mut region = None;
    let mut links = Vec::new();
    let mut active_id = None;
    let mut draft = None;
    let p1 = egui::pos2(240.0, 295.0);
    let p2 = egui::pos2(480.0, 255.0);
    for raw in [press_event(p1), release_event(p1)] {
        let _ = run_pen_frame_direct(
            &ctx,
            raw,
            &mut view,
            &mut region,
            &mut links,
            &mut active_id,
            &mut draft,
            None,
            &[true, true],
            &[false, false],
            Some(0),
            88,
            5,
        );
    }
    assert_eq!(draft.as_ref().unwrap().track, 0);
    assert_eq!(draft.as_ref().unwrap().doc_id, 5);
    // 中途切换写入轨到 track1，草稿仍绑定 track0；补第二点并闭合。
    for raw in [press_event(p2), release_event(p2)] {
        let _ = run_pen_frame_direct(
            &ctx,
            raw,
            &mut view,
            &mut region,
            &mut links,
            &mut active_id,
            &mut draft,
            None,
            &[true, true],
            &[false, false],
            Some(1),
            99,
            5,
        );
    }
    let (_, event) = run_pen_frame_direct(
        &ctx,
        key_event(egui::Key::Enter, egui::Modifiers::default()),
        &mut view,
        &mut region,
        &mut links,
        &mut active_id,
        &mut draft,
        None,
        &[true, true],
        &[false, false],
        Some(1),
        99,
        5,
    );
    match event {
        Some(crate::piano_view::PianoViewEvent::RegionCreate {
            track, velocity, ..
        }) => {
            assert_eq!((track, velocity), (0, 88), "必须使用首笔固定的轨道与力度");
        }
        _ => panic!("期望原轨 RegionCreate"),
    }

    // 目标轨被锁定后再 Enter：不得提交，草稿保持未闭合可编辑。
    let draft_before = draft.clone().unwrap();
    for raw in [press_event(p1), release_event(p1)] {
        let _ = run_pen_frame_direct(
            &ctx,
            raw,
            &mut view,
            &mut region,
            &mut links,
            &mut active_id,
            &mut draft,
            None,
            &[true, true],
            &[false, false],
            Some(0),
            88,
            5,
        );
    }
    assert_eq!(
        draft
            .as_ref()
            .unwrap()
            .geometry()
            .primary_contour()
            .unwrap()
            .anchors
            .len(),
        2
    );
    // 重新构造一个处于未闭合状态的草稿（上一步闭合预览用 reopen 模拟失败恢复）。
    draft.as_mut().unwrap().reopen();
    draft.as_mut().unwrap().set_preview(
        draft_before.geometry().clone(),
        draft_before.links().to_vec(),
    );
    let (_, event) = run_pen_frame_direct(
        &ctx,
        key_event(egui::Key::Enter, egui::Modifiers::default()),
        &mut view,
        &mut region,
        &mut links,
        &mut active_id,
        &mut draft,
        None,
        &[true, true],
        &[true, false],
        Some(0),
        88,
        5,
    );
    assert!(event.is_none(), "目标轨锁定不得提交区域");
    assert!(draft.is_some(), "提交失败保持可编辑草稿");
}

/// 切换文档保留各自草稿；切回后仍处于 Drawing 可继续加点。
#[test]
fn pen_document_switch_keeps_each_document_draft() {
    let ctx = egui::Context::default();
    let mut view = test_view();
    view.viewport_h = 600.0;
    let mut region = None;
    let mut links = Vec::new();
    let mut active_id = None;
    let mut draft_a = None;
    let mut draft_b = None;
    let p1 = egui::pos2(240.0, 295.0);
    let p2 = egui::pos2(480.0, 255.0);
    for raw in [press_event(p1), release_event(p1)] {
        let _ = run_pen_frame_direct(
            &ctx,
            raw,
            &mut view,
            &mut region,
            &mut links,
            &mut active_id,
            &mut draft_a,
            None,
            &[true],
            &[false],
            Some(0),
            100,
            1,
        );
    }
    assert!(draft_a.is_some());
    // 切到文档 B：B 无草稿，不继承 A 的绘制状态。
    let mut region_b = None;
    let mut links_b = Vec::new();
    let mut active_b = None;
    let (ghosts_b, event_b) = run_pen_frame_direct(
        &ctx,
        press_event(p2),
        &mut view,
        &mut region_b,
        &mut links_b,
        &mut active_b,
        &mut draft_b,
        None,
        &[true],
        &[false],
        None,
        100,
        2,
    );
    assert!(ghosts_b.is_empty());
    assert!(event_b.is_none());
    assert!(draft_b.is_none(), "文档 B 不应继承 A 的草稿");
    // 切回文档 A：草稿仍在，继续加点并闭合。
    for raw in [press_event(p2), release_event(p2)] {
        let _ = run_pen_frame_direct(
            &ctx,
            raw,
            &mut view,
            &mut region,
            &mut links,
            &mut active_id,
            &mut draft_a,
            None,
            &[true],
            &[false],
            Some(0),
            100,
            1,
        );
    }
    assert_eq!(
        draft_a
            .as_ref()
            .unwrap()
            .geometry()
            .primary_contour()
            .unwrap()
            .anchors
            .len(),
        2
    );
}

// ── MIRINAE 区域对象 PR 选择/拖动 ──

fn region_test_model() -> yinhe_core::YinModel {
    use std::sync::Arc;
    use yinhe_core::{TrackData, YinModel};
    use yinhe_types::{MirinaeRegion, Region, RegionId};
    let mut model = YinModel::new_empty_with_16_tracks();
    model.meta.ppq = 480;
    model.tracks = vec![Arc::new(TrackData::new(0, 0))];
    let geometry = Region::swept_line((100.0, 60.0), (300.0, 62.0), 120.0);
    assert!(model.insert_region(MirinaeRegion::new(RegionId(1), 0, geometry, 100)));
    model.bump_region_revision();
    model.rebuild_region_stats();
    model
}

/// 区域 key=120 中心在 y=75（默认 128 键、键高 10、无滚动）。
fn run_region_sel_frame(
    ctx: &egui::Context,
    raw: egui::RawInput,
    view: &mut yinhe_types::PianoRollView,
    model: &yinhe_core::YinModel,
    selected: &mut yinhe_core::Selection,
    sel_rect: &mut yinhe_editor_core::edit_state::SelRectState,
    cursor_tick: &mut Option<f64>,
) -> (Option<crate::piano_view::NoteDragDelta>, Option<(f64, f64)>) {
    let (delta, preview, _, _) =
        run_region_sel_frame_out(ctx, raw, view, model, selected, sel_rect, cursor_tick);
    (delta, preview)
}

/// 同上，但额外返回该帧的 ghost 与隐藏条目（断言区域拖动预览用）。
type RegionSelFrameOut = (
    Option<crate::piano_view::NoteDragDelta>,
    Option<(f64, f64)>,
    Vec<(u32, u32, u8, u16, u8)>,
    Vec<yinhe_types::HiddenNoteEntry>,
);

#[allow(clippy::too_many_arguments)]
fn run_region_sel_frame_out(
    ctx: &egui::Context,
    raw: egui::RawInput,
    view: &mut yinhe_types::PianoRollView,
    model: &yinhe_core::YinModel,
    selected: &mut yinhe_core::Selection,
    sel_rect: &mut yinhe_editor_core::edit_state::SelRectState,
    cursor_tick: &mut Option<f64>,
) -> RegionSelFrameOut {
    let mut note_drag_delta = None;
    let mut note_resize_delta = None;
    let mut selection_scale_delta = None;
    let mut transform_delta = None;
    let mut riff_repeat = None;
    let mut selection_warp = None;
    let mut selection_velocity_delta = None;
    let mut velocity_ghost_notes = Vec::new();
    let mut region_drag_preview = None;
    let mut ghosts_out = Vec::new();
    let mut hidden_out = Vec::new();
    ctx.run_ui(raw, |ui| {
        let frame_out = sel_drag_frame(
            ui,
            content(),
            content(),
            view,
            Some(model as &dyn yinhe_types::NoteSource),
            Some(model),
            selected,
            QuantizePreset::Off,
            480,
            None,
            10000.0,
            cursor_tick,
            &mut note_drag_delta,
            &mut note_resize_delta,
            &mut selection_scale_delta,
            &mut transform_delta,
            &mut riff_repeat,
            &mut selection_warp,
            &mut selection_velocity_delta,
            &mut velocity_ghost_notes,
            &mut region_drag_preview,
            sel_rect,
            &[[0.5, 0.5, 0.5, 1.0]],
            &[true],
            &std::collections::HashSet::new(),
            &[false],
            None,
            None,
            false,
            SelectionDragMode::Gate,
            false,
            yinhe_editor_core::audio_settings::QuickDeleteMode::Off,
            None,
        );
        ghosts_out = frame_out.0;
        hidden_out = frame_out.1;
    })
    .textures_delta
    .clear();
    (note_drag_delta, region_drag_preview, ghosts_out, hidden_out)
}

#[test]
fn pr_region_click_selects_region_and_drag_moves_group() {
    use yinhe_types::RegionId;
    let ctx = egui::Context::default();
    let mut view = test_view();
    // key 60 中心在 y=300，避免拖拽自动滚动/首次布局初始化干扰坐标断言。
    view.viewport_h = 600.0;
    view.base.scroll_y = 375.0;
    let model = region_test_model();
    let mut selected = yinhe_core::Selection::default();
    let mut sel_rect = yinhe_editor_core::edit_state::SelRectState::default();
    let mut cursor_tick = None;

    // 无有效写入目标（write_track=None）时仍可点击区域派生音符选中整个区域。
    let note_pos = egui::pos2(150.0, 300.0);
    run_region_sel_frame(
        &ctx,
        press_event(note_pos),
        &mut view,
        &model,
        &mut selected,
        &mut sel_rect,
        &mut cursor_tick,
    );
    assert!(
        selected.region_members_contains(RegionId(1)),
        "单击区域实际音符应选中整个区域"
    );
    assert!(selected.is_empty(), "区域选择不生成派生音符成员");
    let (delta, _) = run_region_sel_frame(
        &ctx,
        release_event(note_pos),
        &mut view,
        &model,
        &mut selected,
        &mut sel_rect,
        &mut cursor_tick,
    );
    assert!(delta.is_none_or(|d| d.delta_ticks == 0 && d.pitch.is_zero()));

    // 选中区域内按下拖动：提交共同位移并用区域轮廓预览。
    let start = egui::pos2(150.0, 300.0);
    let end = egui::pos2(200.0, 290.0);
    run_region_sel_frame(
        &ctx,
        press_event(start),
        &mut view,
        &model,
        &mut selected,
        &mut sel_rect,
        &mut cursor_tick,
    );
    let (_delta, preview) = run_region_sel_frame(
        &ctx,
        drag_event(end),
        &mut view,
        &model,
        &mut selected,
        &mut sel_rect,
        &mut cursor_tick,
    );
    assert_eq!(preview, Some((50.0, 1.0)));
    let (delta, preview) = run_region_sel_frame(
        &ctx,
        release_event(end),
        &mut view,
        &model,
        &mut selected,
        &mut sel_rect,
        &mut cursor_tick,
    );
    let delta = delta.expect("拖动松手应提交位移");
    assert_eq!(delta.delta_ticks, 50);
    assert_eq!(delta.pitch, yinhe_types::PitchShift::Semitones(1));
    assert_eq!(preview, Some((50.0, 1.0)));
}

/// 选择工具拖动区域成员：生成音符 ghost 跟随平移，原件同期进入隐藏集合，
/// 只显示一份；未拖动帧两者皆空。
#[test]
fn pr_region_member_drag_ghosts_generated_notes_and_hides_originals() {
    use yinhe_types::RegionId;
    let ctx = egui::Context::default();
    let mut view = test_view();
    view.viewport_h = 600.0;
    view.base.scroll_y = 375.0;
    let model = region_test_model();
    let mut selected = yinhe_core::Selection::default();
    let mut sel_rect = yinhe_editor_core::edit_state::SelRectState::default();
    let mut cursor_tick = None;

    // 单击区域派生音符选中整个区域。
    let note_pos = egui::pos2(150.0, 300.0);
    run_region_sel_frame(
        &ctx,
        press_event(note_pos),
        &mut view,
        &model,
        &mut selected,
        &mut sel_rect,
        &mut cursor_tick,
    );
    run_region_sel_frame(
        &ctx,
        release_event(note_pos),
        &mut view,
        &model,
        &mut selected,
        &mut sel_rect,
        &mut cursor_tick,
    );
    assert!(selected.region_members_contains(RegionId(1)));

    let region = model.region(RegionId(1)).expect("测试区域");
    let generated = region.generated_notes(480);
    assert!(!generated.is_empty(), "测试区域应生成音符");

    // 按下未移动：无 ghost、无隐藏（底图原件唯一）。
    let start = egui::pos2(150.0, 300.0);
    let (_d, _p, ghosts, hidden) = run_region_sel_frame_out(
        &ctx,
        press_event(start),
        &mut view,
        &model,
        &mut selected,
        &mut sel_rect,
        &mut cursor_tick,
    );
    assert!(
        ghosts.is_empty() && hidden.is_empty(),
        "按下静止帧不应有预览"
    );

    // 拖动 +50 tick、+1 音高：ghost 为平移后的生成音符，hidden 为原生成音符。
    let end = egui::pos2(200.0, 290.0);
    let (_d, preview, ghosts, hidden) = run_region_sel_frame_out(
        &ctx,
        drag_event(end),
        &mut view,
        &model,
        &mut selected,
        &mut sel_rect,
        &mut cursor_tick,
    );
    assert_eq!(preview, Some((50.0, 1.0)));
    let expected_hidden: Vec<yinhe_types::HiddenNoteEntry> = generated
        .iter()
        .map(|n| {
            yinhe_types::HiddenNoteEntry::from_note(
                0,
                n.key,
                n.start_tick,
                n.end_tick,
                0,
                n.velocity,
            )
        })
        .collect();
    assert_eq!(hidden, expected_hidden, "隐藏集合必须是区域原生成音符");
    let expected_ghosts: Vec<(u32, u32, u8, u16, u8)> = generated
        .iter()
        .map(|n| (n.start_tick + 50, n.end_tick + 50, n.key + 1, 0, n.velocity))
        .collect();
    assert_eq!(ghosts, expected_ghosts, "ghost 必须是平移后的生成音符");

    // 隐藏条目只命中生成音符（id=0），同几何普通音符是旁观者。
    use yinhe_types::HiddenFilter;
    let mut builder = yinhe_types::HiddenNotesBuilder::new();
    for entry in &hidden {
        builder.insert_entry(*entry);
    }
    let hidden_filter = builder.build();
    let first = &generated[0];
    let generated_note = yinhe_types::Note {
        id: 0,
        track: 0,
        start_tick: first.start_tick,
        end_tick: first.end_tick,
        velocity: first.velocity,
    };
    assert!(hidden_filter.is_hidden(&generated_note, first.key));
    let bystander = yinhe_types::Note {
        id: 99,
        ..generated_note
    };
    assert!(!hidden_filter.is_hidden(&bystander, first.key));
}

#[test]
fn pr_region_marquee_selects_by_start_point_without_write_track() {
    use yinhe_types::RegionId;
    let ctx = egui::Context::default();
    let mut view = test_view();
    view.viewport_h = 600.0;
    view.base.scroll_y = 375.0;
    let model = region_test_model();
    let mut selected = yinhe_core::Selection::default();
    let mut sel_rect = yinhe_editor_core::edit_state::SelRectState::default();
    let mut cursor_tick = None;
    // 空白起框，框包含起点 (100,120) 但不含其他目标。
    let start = egui::pos2(50.0, 300.0);
    let end = egui::pos2(130.0, 299.0);
    run_region_sel_frame(
        &ctx,
        press_event(start),
        &mut view,
        &model,
        &mut selected,
        &mut sel_rect,
        &mut cursor_tick,
    );
    run_region_sel_frame(
        &ctx,
        drag_event(end),
        &mut view,
        &model,
        &mut selected,
        &mut sel_rect,
        &mut cursor_tick,
    );
    run_region_sel_frame(
        &ctx,
        release_event(end),
        &mut view,
        &model,
        &mut selected,
        &mut sel_rect,
        &mut cursor_tick,
    );
    assert!(
        selected.region_members_contains(RegionId(1)),
        "框选包含区域起点时应选中区域"
    );
}
