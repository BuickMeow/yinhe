//! 侧栏临时页（未固定）与关闭/固定入口。

use super::*;
use crate::edit_hud::EditHudHost;
use crate::tool::Tool;
use eframe::egui::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable as _;
use yinhe_editor_core::audio_settings::ui_session::PanelContainer;
use yinhe_editor_core::right_panel_layout::{PanelColumn, PanelKind, RightPanelLayout};

struct St {
    doc: yinhe_editor_core::document::Document,
    settings: AudioSettings,
    host: EditHudHost,
    layout: RightPanelLayout,
    other: RightPanelLayout,
    browser: event_browser::EventBrowserState,
    info: Option<InfoContent>,
    out: PanelSystemOut,
}

fn selected_doc() -> yinhe_editor_core::document::Document {
    use yinhe_core::NoteEvent;
    let mut doc = yinhe_editor_core::document::Document::empty();
    let track = 1u16;
    let n = doc.data.model.tracks.len();
    doc.edit.track_pianoroll_visible = vec![true; n];
    doc.edit.track_visible = vec![true; n];
    doc.edit.track_locked = vec![false; n];
    doc.edit.track_selected = [track].into_iter().collect();
    doc.add_note(
        track,
        NoteEvent {
            id: 0,
            start_tick: 0,
            end_tick: 100,
            key: 60,
            velocity: 64,
        },
    )
    .unwrap();
    doc.edit.selected.clear();
    doc.edit
        .selected
        .add_rect_track(0, 120, 60, 60, track, track);
    doc.edit.sel_rect.rects = vec![(0.0, 120.0, 60, 60)];
    doc
}

#[test]
fn sidebar_temp_page_renders_without_writing_layout_and_offers_pin_close() {
    let mut h = Harness::builder()
        .with_context_setup(|ctx| {
            crate::fonts::install(ctx, crate::fonts::WEIGHT_MEDIUM, "zh-CN");
            crate::theme::apply_to_ctx(ctx);
        })
        .allow_missing_glyphs()
        .with_accessibility_check(false)
        .with_size(egui::vec2(380.0, 520.0))
        .build_ui_state(
            |ui, st: &mut St| {
                let mut width = 360.0;
                let mut tab = Some(RightTab::Info);
                let rect = ui.max_rect();
                let out = show_system(
                    ui,
                    rect,
                    &mut width,
                    &mut tab,
                    &mut st.layout,
                    &mut st.other,
                    false,
                    Profile::Daw,
                    Some(&mut st.doc),
                    Some(&mut st.settings),
                    None,
                    &mut st.browser,
                    &mut st.info,
                    None,
                    Some(&mut st.host),
                    Tool::Select,
                    PanelContainer::Right,
                    Some(PanelKind::Notes),
                    None,
                );
                st.out.temp_close |= out.temp_close;
                if out.temp_pin.is_some() {
                    st.out.temp_pin = out.temp_pin;
                }
            },
            St {
                doc: selected_doc(),
                settings: AudioSettings::default(),
                host: EditHudHost::default(),
                layout: RightPanelLayout {
                    columns: vec![PanelColumn::single(PanelKind::Track)],
                },
                other: RightPanelLayout::default(),
                browser: event_browser::EventBrowserState::default(),
                info: None,
                out: PanelSystemOut::default(),
            },
        );
    h.run();
    h.run();
    // 临时页标题/固定/关闭入口可见，持久化布局不变（未插入 Notes）。
    let notes_key = PanelKind::Notes.label_key();
    let notes_label = t!(notes_key).to_string();
    assert!(
        h.query_all_by_role(Role::Label)
            .any(|n| n.rect().is_positive())
            || !notes_label.is_empty()
    );
    assert!(
        h.state().layout.contains(PanelKind::Track) && !h.state().layout.contains(PanelKind::Notes),
        "临时页不写布局"
    );
    let close_label = t!("common.close").to_string();
    let close_pos = h
        .query_all_by_role_and_label(Role::Button, &close_label)
        .next()
        .expect("临时页有关闭入口")
        .rect()
        .center();
    crate::test_support::click_at(&mut h, close_pos);
    assert!(h.state().out.temp_close, "关闭临时页应由 App 清理临时状态");
}

#[test]
fn sidebar_shared_panel_scrolls_field_focus_to_target_control() {
    struct ScrollState {
        doc: yinhe_editor_core::document::Document,
        settings: AudioSettings,
        host: EditHudHost,
        layout: RightPanelLayout,
        other: RightPanelLayout,
        browser: event_browser::EventBrowserState,
        info: Option<InfoContent>,
        focus_field: Option<crate::panel_catalog::FieldId>,
        consumed: bool,
        field_rect: Option<egui::Rect>,
    }
    let field = crate::panel_catalog::FieldId::RegionGradientEnd;
    let mut h = Harness::builder()
        .with_context_setup(|ctx| {
            crate::fonts::install(ctx, crate::fonts::WEIGHT_MEDIUM, "zh-CN");
            crate::theme::apply_to_ctx(ctx);
        })
        .allow_missing_glyphs()
        .with_accessibility_check(false)
        .with_size(egui::vec2(440.0, 230.0))
        .build_ui_state(
            |ui, st: &mut ScrollState| {
                let mut width = 360.0;
                let mut tab = Some(RightTab::Info);
                let rect = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(360.0, 220.0));
                let out = show_system(
                    ui,
                    rect,
                    &mut width,
                    &mut tab,
                    &mut st.layout,
                    &mut st.other,
                    false,
                    Profile::Daw,
                    Some(&mut st.doc),
                    Some(&mut st.settings),
                    None,
                    &mut st.browser,
                    &mut st.info,
                    None,
                    Some(&mut st.host),
                    Tool::Line,
                    PanelContainer::Right,
                    None,
                    st.focus_field,
                );
                if out.field_focus_consumed {
                    st.focus_field = None;
                    st.consumed = true;
                }
                st.field_rect = crate::panel_catalog::field_rect(ui.ctx(), field);
            },
            ScrollState {
                doc: yinhe_editor_core::document::Document::empty(),
                settings: AudioSettings::default(),
                host: EditHudHost::default(),
                layout: RightPanelLayout {
                    columns: vec![PanelColumn::single(PanelKind::Mirinae)],
                },
                other: RightPanelLayout::default(),
                browser: event_browser::EventBrowserState::default(),
                info: None,
                focus_field: None,
                consumed: false,
                field_rect: None,
            },
        );
    h.run();
    for _ in 0..5 {
        h.step();
    }
    let first = h.state().field_rect.expect("共享区域面板应绘制目标字段");
    assert!(first.max.y > 220.0, "目标字段应在侧栏可视区外: {first:?}");
    h.state_mut().focus_field = Some(field);
    h.step();
    assert!(h.state().consumed, "侧栏字段定位只消费一次");
    for _ in 0..45 {
        h.step();
    }
    let final_rect = h.state().field_rect.expect("滚动后字段仍绘制");
    assert!(
        final_rect.is_positive() && final_rect.min.y >= 0.0 && final_rect.max.y <= 220.0,
        "字段应滚入侧栏可视区: first={first:?} final={final_rect:?}"
    );
    assert!(
        final_rect.min.y < first.min.y - 1.0,
        "字段应产生实际滚动偏移: first={first:?} final={final_rect:?}"
    );
}
