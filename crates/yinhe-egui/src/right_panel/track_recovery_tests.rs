//! 第一批桌面 UI 恢复回归：真实右栏生产入口的音轨属性语义。
//!
//! 覆盖：自动化锚点分发、AP 端口/通道、取色器与颜色撤销、改名失焦提交撤销、
//! 小高度滚动与三栏独立滚动。

use std::sync::Arc;

use eframe::egui;
use egui_kittest::kittest::Queryable;
use rust_i18n::t;

use yinhe_editor_core::document::Document;
use yinhe_editor_core::profile::Profile;
use yinhe_editor_core::right_panel_layout::{PanelColumn, PanelKind, RightPanelLayout};
use yinhe_types::{ApGroupId, AutomationEvent, AutomationLane, AutomationTarget, SegmentShape};

use super::event_browser;
use crate::panel_state::{InfoContent, RightTab};

struct PanelState {
    doc: Document,
    info: Option<InfoContent>,
    layout: RightPanelLayout,
    tab: Option<RightTab>,
    browser: event_browser::EventBrowserState,
    ghost: Option<(u32, f32)>,
}

fn single_track_layout() -> RightPanelLayout {
    RightPanelLayout {
        columns: vec![PanelColumn::single(PanelKind::Track)],
    }
}

fn panel_harness(
    doc: Document,
    info: Option<InfoContent>,
    layout: RightPanelLayout,
    size: egui::Vec2,
) -> egui_kittest::Harness<'static, PanelState> {
    egui_kittest::Harness::builder()
        .allow_missing_glyphs()
        .with_accessibility_check(false)
        .with_size(size)
        .build_ui_state(
            |ui, state: &mut PanelState| {
                let PanelState {
                    doc,
                    info,
                    layout,
                    tab,
                    browser,
                    ghost,
                } = state;
                let mut width = 340.0;
                crate::right_panel::show(
                    ui,
                    ui.max_rect(),
                    &mut width,
                    tab,
                    layout,
                    &mut RightPanelLayout::default(),
                    false,
                    Profile::Daw,
                    Some(doc),
                    None,
                    None,
                    browser,
                    info,
                    *ghost,
                );
            },
            PanelState {
                doc,
                info,
                layout,
                tab: Some(RightTab::Info),
                browser: event_browser::EventBrowserState::default(),
                ghost: None,
            },
        )
}

fn track_document() -> Document {
    let mut doc = Document::empty();
    doc.edit.track_selected.clear();
    doc.edit.track_selected.insert(1);
    doc
}

fn label_trimmed(text: &str) -> String {
    text.trim_end_matches([':', '：', ' ']).to_owned()
}

fn text_y(h: &egui_kittest::Harness<'_, PanelState>, text: &str) -> Option<f32> {
    h.output().shapes.iter().find_map(|s| match &s.shape {
        egui::Shape::Text(t) if t.galley.text() == text => Some(t.pos.y),
        _ => None,
    })
}

fn scroll_wheel(h: &mut egui_kittest::Harness<'_, PanelState>, delta_y: f32) {
    h.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, delta_y),
        modifiers: egui::Modifiers::NONE,
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Unknown,
    });
    for _ in 0..8 {
        h.step();
    }
}

#[test]
fn track_panel_routes_automation_anchor_to_anchor_editor() {
    let mut doc = track_document();
    {
        let model = Arc::make_mut(&mut doc.data.model);
        let track = Arc::make_mut(&mut model.tracks[1]);
        track.automation_lanes.push(AutomationLane {
            target: AutomationTarget::CC { controller: 7 },
            track: 1,
            events: vec![AutomationEvent {
                id: 1,
                tick: 480,
                value: 0.5,
                shape: SegmentShape::Step,
            }],
        });
    }
    let info = Some(InfoContent::Anchor {
        track_idx: 1,
        lane_idx: 0,
        event_idx: 0,
        target: AutomationTarget::CC { controller: 7 },
        node: None,
    });
    let mut h = panel_harness(doc, info, single_track_layout(), egui::vec2(340.0, 620.0));
    h.run();

    let tick = label_trimmed(t!("anchor.tick").as_ref());
    assert!(
        h.query_all_by_label(&tick).next().is_some(),
        "选中自动化锚点时生产右栏必须显示锚点编辑器（tick 字段），而不是音轨样板"
    );
    let name_label = label_trimmed(t!("track.name").as_ref());
    assert!(
        h.query_all_by_label(&name_label).next().is_none(),
        "锚点选中时不应显示音轨名称字段"
    );
}

#[test]
fn track_panel_ap_track_edits_port_and_channel() {
    let mut doc = track_document();
    assert!(
        doc.link_track_to_ap(1, ApGroupId::new(0)),
        "测试轨道应能切到 AP"
    );
    let mut h = panel_harness(doc, None, single_track_layout(), egui::vec2(340.0, 620.0));
    h.run();

    let port_channel = label_trimmed(t!("track.port_channel").as_ref());
    assert!(
        h.query_by_label(&port_channel).is_some(),
        "AP 轨必须显示端口/通道行"
    );

    // 端口 Port A -> Port C。
    let port_combo = h.get_by_role_and_label(egui::Role::ComboBox, "Port A");
    port_combo.click();
    h.step();
    h.step();
    let port_item: Vec<_> = h
        .query_all_by_role_and_label(egui::Role::Button, "Port C")
        .collect();
    assert!(!port_item.is_empty(), "下拉应列出 Port C");
    port_item[0].click();
    h.step();
    assert_eq!(h.state().doc.data.model.tracks[1].port, 2);

    // 通道 01 -> 05。
    let ch_combo = h.get_by_role_and_label(egui::Role::ComboBox, "01");
    ch_combo.click();
    h.step();
    h.step();
    let ch_items: Vec<_> = h
        .query_all_by_role_and_label(egui::Role::Button, "05")
        .collect();
    assert!(!ch_items.is_empty(), "下拉应列出 05 通道");
    ch_items[0].click();
    h.step();
    let track = h.state().doc.data.model.tracks[1].as_ref();
    assert_eq!(track.channel, 4);
    assert_eq!(track.port, 2);
    assert!(
        matches!(
            track.effective_audio_target(),
            Some(yinhe_core::TrackAudioTarget::Ap { ap }) if ap == ApGroupId::new(0x24)
        ),
        "改端口/通道后 AP 目标应同步为 0x24"
    );
}

#[test]
fn track_panel_rename_commits_single_undo_and_redo() {
    let doc = track_document();
    let mut h = panel_harness(doc, None, single_track_layout(), egui::vec2(340.0, 620.0));
    h.run();

    let input = h.get_by_role(egui::Role::TextInput);
    input.click();
    h.step();
    h.event(egui::Event::Text(" Lead".into()));
    h.step();
    h.key_press(egui::Key::Enter);
    h.step();
    h.step();

    let renamed = h.state().doc.data.model.tracks[1].name.clone();
    assert!(
        renamed.ends_with(" Lead"),
        "输入后音轨名称应更新，实际 {renamed:?}"
    );
    assert!(h.state().doc.history.can_undo(), "改名失焦后应写入撤销栈");

    assert!(h.state_mut().doc.undo(), "撤销应成功");
    assert_eq!(
        h.state().doc.data.model.tracks[1].name,
        "Track 1",
        "撤销应恢复原名称"
    );
    assert!(h.state_mut().doc.redo(), "重做应成功");
    assert_eq!(h.state().doc.data.model.tracks[1].name, renamed);
}

#[test]
fn track_panel_empty_name_title_uses_display_fallback() {
    let mut doc = track_document();
    {
        let model = Arc::make_mut(&mut doc.data.model);
        Arc::make_mut(&mut model.tracks[1]).name.clear();
    }
    doc.edit.track_cache.info[1].name.clear();
    let mut h = panel_harness(doc, None, single_track_layout(), egui::vec2(340.0, 620.0));
    h.run();

    assert!(
        text_y(&h, "Track 1").is_some(),
        "空轨名标题应回退显示 Track 1"
    );
    assert_eq!(
        h.state().doc.data.model.tracks[1].name,
        "",
        "标题回退不得写回模型"
    );
}

#[test]
fn track_panel_color_picker_edits_arbitrary_color_with_undo() {
    let doc = track_document();
    // 未自定义颜色时模型存 DEFAULT_TRACK_COLOR 哨兵，显示色由轨道调色板推导。
    let original = doc.edit.track_cache.colors[1];
    let mut h = panel_harness(doc, None, single_track_layout(), egui::vec2(340.0, 620.0));
    h.run();

    let color_hint = t!("hint.info.color").into_owned();
    let button = h.get_by_role_and_label(egui::Role::Button, &color_hint);
    button.click();
    h.step();
    h.step();

    let spins: Vec<_> = h.query_all_by_role(egui::Role::SpinButton).collect();
    assert!(
        spins.len() >= 7,
        "取色器应展开 RGBA/HSV 数值输入，实际仅有 {} 个数值框",
        spins.len()
    );

    // 修改 R 通道为 200（不再是固定的演示黄色）。
    let r: Vec<_> = h.query_all_by_role(egui::Role::SpinButton).collect();
    r[0].click();
    h.step();
    h.event(egui::Event::Text("200".into()));
    h.key_press(egui::Key::Enter);
    h.step();
    h.step();

    let color = h.state().doc.data.model.tracks[1].color;
    let expected_r = 200.0 / 255.0;
    assert!(
        (color[0] - expected_r).abs() < 0.01,
        "R 通道应变为 200/255，实际 {color:?}"
    );
    assert!(color != original, "颜色应离开原值，实际 {color:?}");
    assert!(
        h.state().doc.history.can_undo(),
        "取色结束后应写入颜色撤销项"
    );

    assert!(h.state_mut().doc.undo(), "颜色撤销应成功");
    assert_eq!(
        h.state().doc.data.model.tracks[1].color,
        original,
        "撤销应恢复编辑前显示的颜色"
    );
    assert!(h.state_mut().doc.redo(), "颜色重做应成功");
    let redone = h.state().doc.data.model.tracks[1].color;
    assert!((redone[0] - expected_r).abs() < 0.01);
}

#[test]
fn track_panel_color_picker_cancel_leaves_document_untouched() {
    let doc = track_document();
    let original = doc.data.model.tracks[1].color;
    let mut h = panel_harness(doc, None, single_track_layout(), egui::vec2(340.0, 620.0));
    h.run();

    let color_hint = t!("hint.info.color").into_owned();
    let button = h.get_by_role_and_label(egui::Role::Button, &color_hint);
    button.click();
    h.step();
    h.step();
    assert!(h.query_all_by_role(egui::Role::SpinButton).next().is_some());
    h.key_press(egui::Key::Escape);
    h.step();
    h.step();

    assert_eq!(
        h.state().doc.data.model.tracks[1].color,
        original,
        "未改色关闭取色器不应改工程"
    );
    assert!(!h.state().doc.history.can_undo(), "取消取色不应产生撤销项");
}

#[test]
fn track_panel_scrolls_at_small_height_to_last_row() {
    let doc = track_document();
    let mut h = panel_harness(doc, None, single_track_layout(), egui::vec2(340.0, 180.0));
    h.run();

    let title = "Track 1";
    let before_title = text_y(&h, title).expect("应渲染音轨标题");
    h.hover_at(egui::pos2(170.0, 120.0));
    h.step();
    scroll_wheel(&mut h, -300.0);

    if let Some(after_title) = text_y(&h, title) {
        assert!(
            after_title < before_title - 10.0,
            "小高度下滚轮应移动内容：标题 y {before_title:.1} -> {after_title:.1}"
        );
    } // 标题已滚出视口（None）同样说明发生了滚动。

    let color_label = label_trimmed(t!("track.color").as_ref());
    let y = text_y(&h, &color_label).expect("滚动到底后应渲染颜色行");
    assert!(
        (42.0..=180.0).contains(&y),
        "滚动到底后颜色行应位于可视区内，实际 y={y:.1}"
    );
}

#[test]
fn three_track_columns_scroll_independently() {
    let layout = RightPanelLayout {
        columns: (0..3)
            .map(|_| PanelColumn::single(PanelKind::Track))
            .collect(),
    };
    let doc = track_document();
    let mut h = panel_harness(doc, None, layout, egui::vec2(340.0, 600.0));
    h.run();

    let basic = t!("panel.track.group_basic").into_owned();
    let positions = |h: &egui_kittest::Harness<'_, PanelState>| -> Vec<(f32, f32)> {
        let mut out: Vec<(f32, f32)> = h
            .output()
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == basic => {
                    Some((s.clip_rect.center().y, t.pos.y))
                }
                _ => None,
            })
            .collect();
        out.sort_by(|a, b| a.0.total_cmp(&b.0));
        out
    };

    let before = positions(&h);
    assert_eq!(before.len(), 3, "三栏应各有一个「基本」分组标题");

    // 只在中栏滚动。
    h.hover_at(egui::pos2(170.0, 300.0));
    h.step();
    scroll_wheel(&mut h, -50.0);

    let after = positions(&h);
    assert_eq!(after.len(), 3);
    let moved: Vec<f32> = before
        .iter()
        .zip(after.iter())
        .map(|(b, a)| b.1 - a.1)
        .collect();
    assert!(moved[1] > 10.0, "中栏应滚动，实际位移 {moved:?}");
    assert!(
        moved[0].abs() < 0.5 && moved[2].abs() < 0.5,
        "邻栏不应随中栏滚动，位移 {moved:?}"
    );
}

/// DTOKENS 生产入口几何：右栏卡片内控件 20 高、分组间距 8。
#[test]
fn track_panel_uses_d5_compact_density() {
    use crate::ui_kit::tokens::density;
    let doc = track_document();
    let mut h = panel_harness(doc, None, single_track_layout(), egui::vec2(340.0, 600.0));
    h.run();
    let tokens = crate::ui_kit::Tokens::active(&h.ctx);
    let mut cards: Vec<egui::Rect> = h
        .output()
        .shapes
        .iter()
        .filter_map(|s| match &s.shape {
            egui::Shape::Rect(r)
                if r.fill == tokens.palette.surface
                    && r.rect.width() > 250.0
                    && r.rect.height() > 1.0 =>
            {
                Some(r.rect)
            }
            _ => None,
        })
        .collect();
    cards.sort_by(|a, b| a.min.y.total_cmp(&b.min.y));
    assert_eq!(cards.len(), 3, "普通 MIDI 轨应有基本信息/路由/外观三张卡片");
    for card in &cards {
        let expected = tokens.px(6.0 + density::COMPACT_CONTROL_H + 6.0);
        assert!(
            (card.height() - expected).abs() <= 0.5,
            "卡片高应为内边距 6 + 控件 {:.0} + 6 = {expected:.1}，实际 {:.1}",
            density::COMPACT_CONTROL_H,
            card.height()
        );
    }
    let headers = [
        (t!("panel.track.group_routing").into_owned(), cards[0]),
        (t!("panel.track.group_appearance").into_owned(), cards[1]),
    ];
    for (header, prev_card) in headers {
        let center_y = h
            .output()
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == header => {
                    Some(t.pos.y + t.galley.size().y * 0.5)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("未绘制分组标题 {header}"));
        let header_top = center_y - tokens.px(16.0) * 0.5;
        let gap = header_top - prev_card.max.y;
        assert!(
            (gap - tokens.px(density::COMPACT_GROUP_GAP)).abs() <= 1.0,
            "{header} 分组间距应为 {:.1}，实际 {gap:.1}",
            tokens.px(density::COMPACT_GROUP_GAP)
        );
    }
    let color_hint = t!("hint.info.color");
    let swatch = h.get_by_role_and_label(egui::Role::Button, color_hint.as_ref());
    assert!(
        (swatch.rect().height() - tokens.px(density::COMPACT_CONTROL_H)).abs() <= 0.5,
        "右栏色块按钮高应为 {:.1}，实际 {:.1}",
        tokens.px(density::COMPACT_CONTROL_H),
        swatch.rect().height()
    );
}
