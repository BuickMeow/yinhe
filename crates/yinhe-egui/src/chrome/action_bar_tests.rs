use super::*;
use crate::audio_settings::AudioSettings;
use crate::chrome::menu_actions::ViewAction;
use crate::file_loader::FileLoader;
use crate::view_interaction::FollowMode;
use crate::widgets::action_menu::{MenuGroup, PopupRowSpec, measure_menu_width, popup_menu_row};
use yinhe_editor_core::document::Document;

/// 回归测试：三个动作菜单宽度按内容测量（不同菜单各自定宽），
/// 中文环境实测 文件≈141 / 编辑≈133 / 播放≈160（旧固定值 220），
/// 长标签语言会自动撑宽。断言落在合理范围，防止测量逻辑回归
/// （如宽度退回常量、测量崩坏产生极端值）。
#[test]
fn menu_widths_are_content_aware() {
    let ctx = egui::Context::default();
    ctx.add_font(egui_material_icons::font_insert());
    // 先跑两帧：add_font 下一 pass 才生效，且 fonts 需 run() 初始化
    ctx.run_ui(Default::default(), |_| {})
        .drop_without_applying_deltas();
    ctx.run_ui(Default::default(), |_| {})
        .drop_without_applying_deltas();
    let settings = AudioSettings::default();
    let kbs = &settings.keybindings;
    let w_file = measure_menu_width(&ctx, &FILE_GROUPS, kbs);
    let w_edit = measure_menu_width(&ctx, &EDIT_GROUPS, kbs);
    let w_insert = measure_menu_width(&ctx, &crate::chrome::insert_actions::INSERT_GROUPS, kbs);
    let play_items = [
        PlayMenuAction::PlayPause { playing: false },
        PlayMenuAction::Stop,
        PlayMenuAction::Record { recording: false },
        PlayMenuAction::StepInput { active: false },
    ];
    let play = [MenuGroup::titled("menu.play.group.control", &play_items)];
    let w_play = measure_menu_width(&ctx, &play, kbs);
    // 视图菜单：跟随 / 方向 / 面板（视图组）。
    let follow_items = [ViewAction::Follow(FollowMode::None, true)];
    let control_items = [
        ViewAction::Orientation(yinhe_types::Orientation::Horizontal, true),
        ViewAction::AutomationPanels {
            show: false,
            enabled: true,
        },
        ViewAction::EditHud { show: true },
        ViewAction::EditHudRestingLine { show: true },
    ];
    let view = [
        MenuGroup::titled("menu.view.group.follow", &follow_items),
        MenuGroup::titled("menu.view.group.display", &control_items),
    ];
    let w_view = measure_menu_width(&ctx, &view, kbs);
    for (name, w) in [
        ("file", w_file),
        ("edit", w_edit),
        ("insert", w_insert),
        ("play", w_play),
        ("view", w_view),
    ] {
        assert!((60.0..=500.0).contains(&w), "{name} 菜单宽度异常: {w}");
    }
}

/// 回归测试：播放菜单各行的垂直间距必须一致。
/// 此前出现过"播放/暂停"与"停止"之间间距异常的问题。
#[test]
fn play_menu_rows_have_consistent_spacing() {
    let mut ys: Vec<f32> = Vec::new();
    let mut spacing_y = 0.0f32;
    let mut interact_y = 0.0f32;
    let ctx = egui::Context::default();
    // 注册 material icons 字体（popup_menu_row 用图标字体渲染）
    ctx.add_font(egui_material_icons::font_insert());
    let output = ctx.run_ui(Default::default(), |ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        ui.spacing_mut().interact_size.y = 24.0;
        spacing_y = ui.spacing().item_spacing.y;
        interact_y = ui.spacing().interact_size.y;
        ui.set_min_width(200.0);
        ui.set_max_width(200.0);
        // 带 shortcut（与真实 popup 一致：播放/暂停 Space、停止 Esc）
        // 覆盖全部播放菜单行（录音/步进/测速/写入自动化无快捷键）的间距一致性。
        let rows: [(PlayMenuAction, Option<&str>); 6] = [
            (PlayMenuAction::PlayPause { playing: false }, Some("Space")),
            (PlayMenuAction::Stop, Some("Esc")),
            (PlayMenuAction::Record { recording: false }, None),
            (PlayMenuAction::StepInput { active: false }, None),
            (PlayMenuAction::TapTempo, None),
            (PlayMenuAction::AutomationWrite { enabled: false }, None),
        ];
        for (r, shortcut) in rows {
            let (resp, _) = popup_menu_row(
                ui,
                PopupRowSpec {
                    icon: r.icon(),
                    icon_rotation: r.icon_rotation(),
                    label: &t!(r.label_key()),
                    shortcut,
                    enabled: true,
                    selected: r.is_selected(),
                    accent: r.icon_accent(),
                    pin: None,
                    pin_index: None,
                    chevron: false,
                },
            );
            ys.push(resp.rect.min.y);
        }
    });
    output.drop_without_applying_deltas();
    let gaps: Vec<f32> = ys.windows(2).map(|w| w[1] - w[0]).collect();
    assert!(
        gaps.iter().all(|g| (g - gaps[0]).abs() < 0.5),
        "播放菜单行间距不一致: {gaps:?}，ys={ys:?}"
    );
    // 行间距 = 共享控件高 + item_spacing 4（与菜单统一）
    let expected = crate::ui_kit::control::h(&ctx) + spacing_y;
    assert!(
        gaps.iter().all(|g| (g - expected).abs() < 1.5),
        "行间距异常: {gaps:?}（期望约 {expected}）"
    );
}

// ─────────────────────────────────────────────────────────────
// 双击空白区最大化 / 空白区拖拽窗口 的回归测试（egui_kittest 无头模拟）
// 空白区判定基于 egui hit test（点击未被任何 widget 消费 / 指针下
// 无任何可交互 widget），因此 transport bar 上透明隐藏按钮（图钉、
// hover 图标等）也会被正确排除，双击它们不会误触发最大化。
// ─────────────────────────────────────────────────────────────

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

/// 测试状态：记录隐藏按钮（模拟 transport bar 上的透明图标）是否被点击。
#[derive(Default)]
struct TbTestState {
    hidden_clicked: bool,
}

fn make_transport_harness_with_settings<'a>(
    doc: Option<&'a Document>,
    settings: AudioSettings,
) -> Harness<'a, ()> {
    make_transport_harness_sized(doc, settings, egui::vec2(1200.0, 60.0))
}

fn make_transport_harness_sized<'a>(
    doc: Option<&'a Document>,
    settings: AudioSettings,
    size: egui::Vec2,
) -> Harness<'a, ()> {
    let mut file_loader = FileLoader::new(yinhe_editor_core::progress::new_shared());
    let mut follow_mode = FollowMode::None;
    let mut settings = settings;

    let mut first_frame = true;
    Harness::builder()
        .allow_missing_glyphs()
        .with_size(size)
        .build_ui_state(
            move |ui, _| {
                // 第一帧只注册 material-icons 字体（add_font 下一 pass 才生效，
                // 若同帧渲染图标按钮会 panic），后续帧才渲染 transport bar。
                if first_frame {
                    first_frame = false;
                    ui.ctx().add_font(egui_material_icons::font_insert());
                    return;
                }
                let mut ctx = ActionBarContext {
                    file_loader: &mut file_loader,
                    doc,
                    follow_mode: &mut follow_mode,
                    settings: &mut settings,
                    is_recording: false,
                    step_input: false,
                    orientation_vertical: false,
                    selection_available: false,
                };
                show(ui, &mut ctx);
            },
            (),
        )
}

fn make_transport_harness<'a>(doc: Option<&'a Document>) -> Harness<'a, ()> {
    make_transport_harness_with_settings(doc, AudioSettings::default())
}

/// 清空默认 12 个操作图钉，得到“没有任何钉住动作”的设置。
fn settings_without_pins() -> AudioSettings {
    let mut settings = AudioSettings::default();
    settings.top_bar.items.clear();
    settings
}

/// 渲染标题栏空位 + 快捷操作栏后，返回主内容区可用的上沿 y。
fn render_main_top(settings: AudioSettings) -> f32 {
    let mut file_loader = FileLoader::new(yinhe_editor_core::progress::new_shared());
    let mut follow_mode = FollowMode::None;
    let mut settings = settings;
    let mut first_frame = true;
    let mut h = Harness::builder()
        .allow_missing_glyphs()
        .with_size(egui::vec2(1200.0, 200.0))
        .build_ui_state(
            move |ui, top: &mut f32| {
                if first_frame {
                    first_frame = false;
                    ui.ctx().add_font(egui_material_icons::font_insert());
                    return;
                }
                let mut ctx = ActionBarContext {
                    file_loader: &mut file_loader,
                    doc: None,
                    follow_mode: &mut follow_mode,
                    settings: &mut settings,
                    is_recording: false,
                    step_input: false,
                    orientation_vertical: false,
                    selection_available: false,
                };
                let _ = show(ui, &mut ctx);
                *top = ui.available_rect_before_wrap().min.y;
            },
            0.0f32,
        );
    h.step();
    h.step();
    *h.state()
}

/// 同 make_transport_harness，但在左侧空白区放一个透明按钮
/// （Button::new("").frame(false)）模拟"隐藏图标"——它渲染在
/// transport bar 之后（hit test 顶层），是真实存在的交互 widget。
fn make_harness_with_hidden_button<'a>(doc: Option<&'a Document>) -> Harness<'a, TbTestState> {
    let mut file_loader = FileLoader::new(yinhe_editor_core::progress::new_shared());
    let mut follow_mode = FollowMode::None;
    let mut settings = AudioSettings::default();

    let mut first_frame = true;
    Harness::builder()
        .allow_missing_glyphs()
        .with_size(egui::vec2(1200.0, 60.0))
        .build_ui_state(
            move |ui, state| {
                if first_frame {
                    first_frame = false;
                    ui.ctx().add_font(egui_material_icons::font_insert());
                    return;
                }
                let mut ctx = ActionBarContext {
                    file_loader: &mut file_loader,
                    doc,
                    follow_mode: &mut follow_mode,
                    settings: &mut settings,
                    is_recording: false,
                    step_input: false,
                    orientation_vertical: false,
                    selection_available: false,
                };
                show(ui, &mut ctx);
                // 透明隐藏按钮：位于左侧空白区 x 200..224、y 8..32
                let hidden_btn = ui
                    .put(
                        egui::Rect::from_min_size(egui::pos2(200.0, 8.0), egui::vec2(24.0, 24.0)),
                        egui::Button::new("").frame(false),
                    )
                    .accessible_name("hidden test button");
                if hidden_btn.clicked() {
                    state.hidden_clicked = true;
                }
            },
            TbTestState::default(),
        )
}

/// 在给定时间注入一个指针事件并渲染一帧。
fn event_at(h: &mut Harness<'_, ()>, time: f64, event: egui::Event) {
    h.input_mut().time = Some(time);
    h.event(event);
    h.step();
}

fn event_at_state(h: &mut Harness<'_, TbTestState>, time: f64, event: egui::Event) {
    h.input_mut().time = Some(time);
    h.event(event);
    h.step();
}

fn press_at(h: &mut Harness<'_, ()>, pos: egui::Pos2, time: f64) {
    event_at(h, time, egui::Event::PointerMoved(pos));
    event_at(
        h,
        time + 0.001,
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::default(),
        },
    );
}

fn press_at_state(h: &mut Harness<'_, TbTestState>, pos: egui::Pos2, time: f64) {
    event_at_state(h, time, egui::Event::PointerMoved(pos));
    event_at_state(
        h,
        time + 0.001,
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::default(),
        },
    );
}

fn release_at(h: &mut Harness<'_, ()>, pos: egui::Pos2, time: f64) {
    event_at(
        h,
        time,
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::default(),
        },
    );
}

fn release_at_state(h: &mut Harness<'_, TbTestState>, pos: egui::Pos2, time: f64) {
    event_at_state(
        h,
        time,
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::default(),
        },
    );
}

fn click_at(h: &mut Harness<'_, ()>, pos: egui::Pos2, time: f64) {
    press_at(h, pos, time);
    release_at(h, pos, time + 0.05);
}

fn click_at_state(h: &mut Harness<'_, TbTestState>, pos: egui::Pos2, time: f64) {
    press_at_state(h, pos, time);
    release_at_state(h, pos, time + 0.05);
}

/// 两次单击，间隔 0.15s（小于 400ms 双击窗口）。
fn double_click_at(h: &mut Harness<'_, ()>, pos: egui::Pos2, time: f64) {
    click_at(h, pos, time);
    click_at(h, pos, time + 0.15);
}

fn double_click_at_state(h: &mut Harness<'_, TbTestState>, pos: egui::Pos2, time: f64) {
    click_at_state(h, pos, time);
    click_at_state(h, pos, time + 0.15);
}

fn has_command(h: &Harness<'_, ()>, cmd: &egui::ViewportCommand) -> bool {
    h.output()
        .viewport_output
        .get(&egui::ViewportId::ROOT)
        .is_some_and(|o| o.commands.iter().any(|c| c == cmd))
}

fn has_command_state(h: &Harness<'_, TbTestState>, cmd: &egui::ViewportCommand) -> bool {
    h.output()
        .viewport_output
        .get(&egui::ViewportId::ROOT)
        .is_some_and(|o| o.commands.iter().any(|c| c == cmd))
}

/// 回归测试：双击 transport bar 真空白区域应发送最大化命令。
#[test]
fn double_click_blank_area_toggles_maximize() {
    let doc = yinhe_test_helpers::make_test_document();
    let mut h = make_transport_harness(Some(&doc));
    double_click_at(&mut h, egui::pos2(200.0, 20.0), 1.0);
    assert!(
        has_command(&h, &egui::ViewportCommand::Maximized(true)),
        "双击空白区应发送 Maximized 命令，实际命令: {:?}",
        h.output()
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .map(|o| &o.commands)
    );
}

/// 回归测试：双击 transport bar 上的透明隐藏按钮（图钉/hover 图标等）
/// 不得触发最大化——空白区判定基于 hit test，隐藏按钮也是 widget。
#[test]
fn double_click_on_hidden_button_does_not_maximize() {
    let doc = yinhe_test_helpers::make_test_document();
    let mut h = make_harness_with_hidden_button(Some(&doc));
    // 隐藏按钮中心（x 200..224，y 8..32）
    double_click_at_state(&mut h, egui::pos2(212.0, 20.0), 1.0);
    assert!(
        !has_command_state(&h, &egui::ViewportCommand::Maximized(true)),
        "双击隐藏按钮不应触发最大化"
    );
}

/// 回归测试：隐藏按钮（透明图标）自身必须可点击——不被拖拽/双击逻辑吞掉。
#[test]
fn hidden_button_still_clickable() {
    let doc = yinhe_test_helpers::make_test_document();
    let mut h = make_harness_with_hidden_button(Some(&doc));
    assert!(!h.state().hidden_clicked);
    click_at_state(&mut h, egui::pos2(212.0, 20.0), 1.0);
    assert!(h.state().hidden_clicked, "隐藏按钮应响应单击");
}

/// 单击空白区不应触发最大化（防止单次点击误触发）。
#[test]
fn single_click_blank_area_does_not_maximize() {
    let doc = yinhe_test_helpers::make_test_document();
    let mut h = make_transport_harness(Some(&doc));
    click_at(&mut h, egui::pos2(200.0, 20.0), 1.0);
    assert!(!has_command(&h, &egui::ViewportCommand::Maximized(true)));
}

/// 空白区单击（无位移）不应启动窗口拖动——press 不立即 StartDrag，
/// 这是 click（进而双击）得以产生的保证。
#[test]
fn click_blank_area_does_not_start_drag() {
    let doc = yinhe_test_helpers::make_test_document();
    let mut h = make_transport_harness(Some(&doc));
    let pos = egui::pos2(200.0, 20.0);
    press_at(&mut h, pos, 3.0);
    assert!(
        !has_command(&h, &egui::ViewportCommand::StartDrag),
        "按下未移动时不应 StartDrag"
    );
    release_at(&mut h, pos, 3.05);
    assert!(!has_command(&h, &egui::ViewportCommand::StartDrag));
}

/// 空白区按住并移动超过点击阈值应启动窗口拖动。
#[test]
fn drag_blank_area_starts_window_drag() {
    let doc = yinhe_test_helpers::make_test_document();
    let mut h = make_transport_harness(Some(&doc));
    let start = egui::pos2(200.0, 20.0);
    press_at(&mut h, start, 2.0);
    assert!(!has_command(&h, &egui::ViewportCommand::StartDrag));
    // 移动 10px（超过 max_click_dist 默认 6px）→ 启动窗口拖动
    event_at(
        &mut h,
        2.1,
        egui::Event::PointerMoved(start + egui::vec2(10.0, 0.0)),
    );
    assert!(
        has_command(&h, &egui::ViewportCommand::StartDrag),
        "空白区拖动应发送 StartDrag"
    );
    release_at(&mut h, start + egui::vec2(10.0, 0.0), 2.15);
}

/// 隐藏按钮上按下并移动不应启动窗口拖动（隐藏按钮不是空白区）。
#[test]
fn drag_on_hidden_button_does_not_start_drag() {
    let doc = yinhe_test_helpers::make_test_document();
    let mut h = make_harness_with_hidden_button(Some(&doc));
    let start = egui::pos2(212.0, 20.0);
    press_at_state(&mut h, start, 2.0);
    event_at_state(
        &mut h,
        2.1,
        egui::Event::PointerMoved(start + egui::vec2(10.0, 0.0)),
    );
    assert!(
        !has_command_state(&h, &egui::ViewportCommand::StartDrag),
        "隐藏按钮上拖动不应启动窗口拖动"
    );
    release_at_state(&mut h, start + egui::vec2(10.0, 0.0), 2.15);
}

/// 回归：操作图钉岛左右视觉边距必须对称（首图标删除、末图标网格切割）。
#[test]
fn operation_island_horizontal_padding_is_symmetric() {
    let doc = yinhe_test_helpers::make_test_document();
    let mut h = make_transport_harness(Some(&doc));
    h.step();
    h.step();

    let mut frame: Option<egui::Rect> = None;
    let mut first: Option<(f32, f32)> = None;
    let mut last: Option<(f32, f32)> = None;
    fn walk(
        shape: &egui::Shape,
        frame: &mut Option<egui::Rect>,
        first: &mut Option<(f32, f32)>,
        last: &mut Option<(f32, f32)>,
    ) {
        match shape {
            egui::Shape::Rect(r) if r.rect.width() > 250.0 => *frame = Some(r.rect),
            egui::Shape::Text(t) => {
                let text = t.galley.text();
                if text == egui_material_icons::icons::ICON_DELETE.codepoint {
                    *first = Some((t.pos.x, t.galley.size().x));
                }
                if text == egui_material_icons::icons::ICON_GRID_ON.codepoint {
                    *last = Some((t.pos.x, t.galley.size().x));
                }
            }
            egui::Shape::Vec(v) => {
                for s in v {
                    walk(s, frame, first, last);
                }
            }
            _ => {}
        }
    }
    for cs in &h.output().shapes {
        walk(&cs.shape, &mut frame, &mut first, &mut last);
    }
    let frame = frame.expect("应绘制操作图钉岛外框");
    let (first_x, _) = first.expect("应绘制首个动作图标");
    let (last_x, last_w) = last.expect("应绘制最后一个动作图标");
    let left = first_x - frame.min.x;
    let right = frame.max.x - (last_x + last_w);
    assert!(
        (left - right).abs() <= 1.0,
        "左右边距应一致：left={left}, right={right}, frame={frame:?}"
    );
    // 默认 12 个 32px 按钮 + 11 个 2px 间距 + 左右各 2px 内边距。
    assert!(
        (frame.width() - pinned_island_width(12)).abs() <= 1.0,
        "操作岛宽应为 12 按钮 + 间距 + 内边距；实际 {}",
        frame.width()
    );
}

/// 收集当前帧所有以 island_bg 填充的矩形（岛外框）。
fn collect_islands(h: &Harness<'_, ()>) -> Vec<(egui::Rect, egui::CornerRadius, egui::Stroke)> {
    let mut islands: Vec<_> = h
        .output()
        .shapes
        .iter()
        .filter_map(|cs| match &cs.shape {
            egui::Shape::Rect(r) if r.fill == crate::theme::island_bg() => {
                Some((r.rect, r.corner_radius, r.stroke))
            }
            _ => None,
        })
        .collect();
    islands.sort_by(|a, b| a.0.min.x.total_cmp(&b.0.min.x));
    islands
}

/// 回归：快捷操作栏改为播放栏同款岛（island_bg + 6px 圆角、36px 高、无描边），
/// 默认设置钉住原 12 个操作动作，因此只显示一座操作岛并贴右缘。
#[test]
fn islands_follow_playback_style_and_align_right() {
    let doc = yinhe_test_helpers::make_test_document();
    let mut h = make_transport_harness(Some(&doc));
    h.step();
    h.step();

    let islands = collect_islands(&h);
    assert_eq!(
        islands.len(),
        1,
        "默认设置应只有钉住操作动作的一座岛：{islands:?}"
    );
    for (rect, corner_radius, stroke) in &islands {
        assert!(
            (rect.height() - crate::theme::PLAYBACK_ISLAND_H).abs() <= 0.01,
            "岛高应与播放栏一致（36px）：{rect:?}"
        );
        assert_eq!(
            *corner_radius,
            egui::CornerRadius::same(crate::theme::ISLAND_RADIUS as u8),
            "岛圆角应与播放栏一致"
        );
        assert_eq!(stroke.width, 0.0, "岛不应带描边");
    }
    assert!(
        (islands[0].0.width() - pinned_island_width(12)).abs() <= 0.01,
        "操作岛应含默认 12 个 32px 按钮：{:?}",
        islands[0].0
    );
    assert!(
        (islands[0].0.max.x - 1184.0).abs() <= 0.01,
        "整组应贴右缘（kittest 根 UI 留 8px 边距，面板右边距 8px → 岛右缘 1184）：实际右缘 {}",
        islands[0].0.max.x
    );
}

/// 回归：图钉动作按来源菜单分岛（文件/编辑/操作/播放），岛间 4px，整组贴右排列。
#[test]
fn pinned_actions_group_by_menu_and_align_right() {
    let doc = yinhe_test_helpers::make_test_document();
    let mut settings = AudioSettings::default();
    settings.top_bar.items.extend([
        "play.play_pause".to_string(),
        "play.stop".to_string(),
        "file.save".to_string(),
        "edit.undo".to_string(),
    ]);
    let mut h = make_transport_harness_with_settings(Some(&doc), settings);
    h.step();
    h.step();

    let islands = collect_islands(&h);
    assert_eq!(
        islands.len(),
        4,
        "应显示文件/编辑/操作/播放四座岛：{islands:?}"
    );
    let expected_counts = [1usize, 1, 12, 2];
    for ((rect, _, _), count) in islands.iter().zip(expected_counts) {
        assert!(
            (rect.width() - pinned_island_width(count)).abs() <= 0.01,
            "{count} 按钮岛宽异常：{rect:?}"
        );
    }
    for pair in islands.windows(2) {
        let gap = pair[1].0.min.x - pair[0].0.max.x;
        assert!(
            (gap - crate::theme::ISLAND_GAP).abs() <= 0.01,
            "岛间距应为 4px：实际 {gap}"
        );
    }
    assert!(
        (islands[3].0.max.x - 1184.0).abs() <= 0.01,
        "整组应贴右缘（面板右边距 8px → 岛右缘 1184）：实际右缘 {}",
        islands[3].0.max.x
    );
}

/// 回归：图钉按 `pinned_index()` 查表，而不是动作表枚举下标；黑乐谱不显示录音图钉。
#[test]
fn pinned_lookup_uses_pinned_index_and_filters_recording_only() {
    let doc = yinhe_test_helpers::make_test_document();
    let mut settings = settings_without_pins();
    settings.top_bar.items = vec![
        "file.import_midi".to_string(),
        "play.play_pause".to_string(),
        "play.loop".to_string(),
        "play.record".to_string(),
    ];
    settings.profile = yinhe_editor_core::profile::Profile::BlackMidi;
    let mut h = make_transport_harness_with_settings(Some(&doc), settings);
    h.step();
    h.step();

    assert!(
        h.query_by_label(t!("file.import_midi").as_ref()).is_some(),
        "pinned_index=13 应渲染导入 MIDI，而不是 FILE Array 下标 13 的退出"
    );
    assert!(
        h.query_by_label(t!("shortcuts.play_toggle").as_ref())
            .is_some(),
        "播放/暂停图钉应渲染"
    );
    assert!(
        h.query_by_label(t!("menu.loop").as_ref()).is_some(),
        "循环图钉（pinned_index=6）应渲染"
    );
    assert!(
        h.query_by_label(t!("menu.record").as_ref()).is_none(),
        "黑乐谱不显示录音图钉"
    );
}

/// 没有任何钉住动作时整栏消失、主区域上沿扩大；只有 DAW 可见的录音图钉不算有内容。
#[test]
fn empty_action_bar_hides_panel_and_grows_main_area() {
    let with_bar = render_main_top(AudioSettings::default());
    let without_bar = render_main_top(settings_without_pins());
    assert!(
        without_bar < with_bar,
        "无图钉时应不占顶部面板：with={with_bar} without={without_bar}"
    );
    assert!(
        (with_bar - without_bar - crate::theme::ACTION_BAR_H).abs() <= 0.5,
        "隐藏后主区域上沿应恰好回收快捷操作栏高度 {}：with={with_bar} without={without_bar}",
        crate::theme::ACTION_BAR_H
    );
    assert!(
        !has_any_pinned(&settings_without_pins()),
        "清空图钉后不应认为有钉住动作"
    );
    let mut non_daw = settings_without_pins();
    non_daw.top_bar.items.push("play.record".to_string());
    non_daw.profile = yinhe_editor_core::profile::Profile::BlackMidi;
    assert!(
        !has_any_pinned(&non_daw),
        "黑乐谱的录音图钉不可见，不应撑出操作栏"
    );
    let mut daw = settings_without_pins();
    daw.top_bar.items.push("play.record".to_string());
    assert!(has_any_pinned(&daw), "DAW 可见的录音图钉应撑出操作栏");
}

/// 顶部栏放不下时出现「更多」溢出按钮，配置本身不变。
#[test]
fn overflow_more_button_appears_when_pinned_items_exceed_width() {
    let doc = yinhe_test_helpers::make_test_document();
    let mut settings = AudioSettings::default();
    settings.top_bar.items = yinhe_editor_core::audio_settings::top_bar::TOP_BAR_ITEM_ORDER
        .iter()
        .map(|id| (*id).to_string())
        .collect();
    let mut h = make_transport_harness_sized(Some(&doc), settings, egui::vec2(900.0, 520.0));
    h.step();
    h.step();
    assert!(
        h.query_by_label(t!("hint.top_bar.more").as_ref()).is_some(),
        "超宽时应收拢进更多菜单"
    );
    h.get_by_label(t!("hint.top_bar.more").as_ref()).click();
    h.step();
    assert!(
        h.query_by_label(t!("hint.top_bar.more").as_ref()).is_some(),
        "更多按钮点击后仍用于菜单锚点"
    );
}

/// 回归：图钉图标用回旧快捷栏字形（不是改版后的箭头/展开图标），
/// 配色与播放栏播放/停止/循环一致：常态 status_bar_text 灰、20px 字号。
#[test]
fn pinned_icons_use_legacy_glyphs_and_playback_style() {
    use egui_material_icons::icons::*;

    let doc = yinhe_test_helpers::make_test_document();
    let mut h = make_transport_harness(Some(&doc));
    h.step();
    h.step();
    let mut texts: Vec<(String, Option<egui::Color32>, egui::Vec2)> = Vec::new();
    fn walk(shape: &egui::Shape, out: &mut Vec<(String, Option<egui::Color32>, egui::Vec2)>) {
        match shape {
            egui::Shape::Text(t) => out.push((
                t.galley.text().to_owned(),
                t.override_text_color,
                t.galley.size(),
            )),
            egui::Shape::Vec(v) => {
                for s in v {
                    walk(s, out);
                }
            }
            _ => {}
        }
    }
    for cs in &h.output().shapes {
        walk(&cs.shape, &mut texts);
    }
    for glyph in [
        ICON_DELETE.codepoint,
        ICON_CONTENT_COPY.codepoint,
        ICON_DOWNLOAD.codepoint,
        ICON_UPLOAD.codepoint,
        ICON_FLIP.codepoint,
        ICON_PERSON.codepoint,
        ICON_COMPARE_ARROWS.codepoint,
        ICON_LINE_STYLE.codepoint,
        ICON_GRID_ON.codepoint,
    ] {
        assert!(
            texts.iter().any(|(t, _, _)| t == glyph),
            "图钉图标 {glyph} 应使用旧快捷栏字形"
        );
    }
    assert!(
        !texts
            .iter()
            .any(|(t, _, _)| t == ICON_ARROW_UPWARD.codepoint || t == ICON_EXPAND.codepoint),
        "不应再出现改版后的移调/变速图标"
    );
    // 20px 图标字形的 galley 高度约 24（旧 18px 约 22）。
    let icon_h = texts
        .iter()
        .find(|(t, _, _)| t == ICON_DELETE.codepoint)
        .map(|(_, _, size)| size.y)
        .expect("删除图标应已绘制");
    assert!(
        (icon_h - 24.0).abs() <= 1.0,
        "图标应按播放栏 20px 字号渲染，实际 galley 高 {icon_h}"
    );
}

/// 右键空白区域应请求打开「自定义顶部栏」。
struct SecondaryHarnessState {
    customize: bool,
}

fn make_secondary_harness<'a>(doc: Option<&'a Document>) -> Harness<'a, SecondaryHarnessState> {
    let mut file_loader = FileLoader::new(yinhe_editor_core::progress::new_shared());
    let mut follow_mode = FollowMode::None;
    let mut settings = AudioSettings::default();
    let mut first_frame = true;
    Harness::builder()
        .allow_missing_glyphs()
        .with_size(egui::vec2(1200.0, 60.0))
        .build_ui_state(
            move |ui, state: &mut SecondaryHarnessState| {
                if first_frame {
                    first_frame = false;
                    ui.ctx().add_font(egui_material_icons::font_insert());
                    return;
                }
                let mut ctx = ActionBarContext {
                    file_loader: &mut file_loader,
                    doc,
                    follow_mode: &mut follow_mode,
                    settings: &mut settings,
                    is_recording: false,
                    step_input: false,
                    orientation_vertical: false,
                    selection_available: false,
                };
                let q = yinhe_editor_core::quantize::QuantizePreset::Fraction(1, 16);
                let top = crate::chrome::top_toolbar::TopToolbarState {
                    has_doc: doc.is_some(),
                    active_tool: crate::tool::Tool::Select,
                    quantize_arrange: yinhe_editor_core::quantize::QuantizePreset::Fraction(1, 4),
                    quantize_arrange_last: yinhe_editor_core::quantize::QuantizePreset::Fraction(
                        1, 4,
                    ),
                    quantize_pianoroll: q,
                    quantize_pianoroll_last: q,
                    ppq: 480,
                    ar_auto: q,
                    pr_auto: q,
                };
                let resp = show_with_top(ui, &mut ctx, Some(&top));
                state.customize |= resp.customize_top_bar;
            },
            SecondaryHarnessState { customize: false },
        )
}

fn secondary_click_at(h: &mut Harness<'_, SecondaryHarnessState>, pos: egui::Pos2, time: f64) {
    for (t, event) in [
        (time, egui::Event::PointerMoved(pos)),
        (
            time + 0.001,
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Secondary,
                pressed: true,
                modifiers: egui::Modifiers::default(),
            },
        ),
        (
            time + 0.05,
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Secondary,
                pressed: false,
                modifiers: egui::Modifiers::default(),
            },
        ),
    ] {
        h.input_mut().time = Some(t);
        h.event(event);
        h.step();
    }
}

#[test]
fn right_click_blank_area_opens_top_bar_customize() {
    let doc = yinhe_test_helpers::make_test_document();
    let mut h = make_secondary_harness(Some(&doc));
    h.step();
    h.step();
    // 左侧工具/量化岛（结束于 ~580）与右侧 12 个钉住动作岛（起点 ~774）之间为空白。
    secondary_click_at(&mut h, egui::pos2(680.0, 20.0), 1.0);
    assert!(h.state().customize, "右键顶部栏空白应请求打开自定义顶部栏");
}

#[test]
fn right_click_tool_button_does_not_open_top_bar_customize() {
    let doc = yinhe_test_helpers::make_test_document();
    let mut h = make_secondary_harness(Some(&doc));
    h.step();
    h.step();
    let tool = h.get_by_label(t!("tool.select").as_ref()).rect().center();
    secondary_click_at(&mut h, tool, 1.0);
    assert!(!h.state().customize, "右键工具按钮不应误开自定义顶部栏");
}
