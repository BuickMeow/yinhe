//! P5 共享内容与任务宿主回归：侧栏字段写入、任务启动页、唯一交互正文。

use super::nav_tests::NavState;
use super::*;
use crate::tool::Tool;
use eframe::egui::{Event, Key, Role};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable as _;
use yinhe_editor_core::audio_settings::ui_session::PanelContainer;
use yinhe_editor_core::right_panel_layout::{PanelColumn, RightPanelLayout};

fn selected_doc() -> Document {
    use yinhe_core::NoteEvent;
    let mut doc = Document::empty();
    let track = 1u16;
    let n = doc.data.model.tracks.len();
    doc.edit.track_pianoroll_visible = vec![true; n];
    doc.edit.track_visible = vec![true; n];
    doc.edit.track_locked = vec![false; n];
    doc.edit.track_selected = [track].into_iter().collect();
    for (start, vel) in [(0u32, 40u8), (100u32, 80u8)] {
        doc.add_note(
            track,
            NoteEvent {
                id: 0,
                start_tick: start,
                end_tick: start + 100,
                key: 60,
                velocity: vel,
            },
        )
        .unwrap();
    }
    // 旁观音符：不在显式选区，任何编辑都不得修改。
    doc.add_note(
        track,
        NoteEvent {
            id: 0,
            start_tick: 400,
            end_tick: 500,
            key: 72,
            velocity: 77,
        },
    )
    .unwrap();
    doc.edit.selected.clear();
    doc.edit
        .selected
        .add_rect_track(0, 300, 60, 60, track, track);
    doc.edit.sel_rect.rects = vec![(0.0, 300.0, 60, 60)];
    doc
}

fn velocities(doc: &Document) -> Vec<u8> {
    let mut v: Vec<u8> = doc.data.model.notes[60]
        .iter()
        .map(|n| n.velocity)
        .collect();
    v.sort_unstable();
    v
}

struct SideState {
    doc: Document,
    host: EditHudHost,
    changes: usize,
    requests: Vec<nav::HudRequest>,
    task_action: Option<PrecisionTaskAction>,
}

#[test]
fn sidebar_notes_page_shares_parser_write_and_undo_once_without_touching_bystanders() {
    let mut state = SideState {
        doc: selected_doc(),
        host: EditHudHost::default(),
        changes: 0,
        requests: Vec::new(),
        task_action: None,
    };
    state.host.nav.catalog_input = crate::panel_catalog::CatalogAvailabilityInput {
        has_doc: true,
        selection_available: true,
        ..Default::default()
    };
    let mut h = Harness::builder()
        .with_context_setup(|ctx| {
            crate::fonts::install(ctx, crate::fonts::WEIGHT_MEDIUM, "zh-CN");
            crate::theme::apply_to_ctx(ctx);
        })
        .allow_missing_glyphs()
        .with_accessibility_check(false)
        .with_size(egui::vec2(360.0, 520.0))
        .build_ui_state(
            |ui, st: &mut SideState| {
                let out = show_sidebar_panel(
                    ui,
                    PanelKind::Notes,
                    &mut st.doc,
                    Tool::Select,
                    &mut st.host,
                    PanelContainer::Right,
                );
                st.changes += usize::from(out.doc_changed);
                if !out.requests.is_empty() {
                    st.requests = out.requests;
                }
            },
            state,
        );
    h.run();
    let label = crate::selection::note_fields::field_label(
        yinhe_editor_core::document::note_edit::NoteField::Velocity,
    )
    .to_string();
    h.get_by_role_and_label(Role::TextInput, &label).click();
    h.step();
    h.event(Event::Text("+10".into()));
    h.key_press(Key::Enter);
    h.step();
    h.step();
    assert!(h.state().changes >= 1);
    assert_eq!(velocities(&h.state().doc), vec![50, 90]);
    assert_eq!(h.state().doc.undo_past_len(), 1);
    let bystander = h.state().doc.data.model.notes[72]
        .iter()
        .find(|n| n.start_tick == 400)
        .unwrap()
        .velocity;
    assert_eq!(bystander, 77, "旁观音符不得被修改");
    assert!(h.state_mut().doc.undo());
    assert_eq!(velocities(&h.state().doc), vec![40, 80]);
}

#[test]
fn sidebar_mirinae_empty_page_explains_target_and_only_switches_tool_on_explicit_action() {
    let state = SideState {
        doc: selected_doc(),
        host: EditHudHost::default(),
        changes: 0,
        requests: Vec::new(),
        task_action: None,
    };
    let mut h = Harness::builder()
        .with_context_setup(|ctx| {
            crate::fonts::install(ctx, crate::fonts::WEIGHT_MEDIUM, "zh-CN");
            crate::theme::apply_to_ctx(ctx);
        })
        .allow_missing_glyphs()
        .with_accessibility_check(false)
        .with_size(egui::vec2(360.0, 420.0))
        .build_ui_state(
            |ui, st: &mut SideState| {
                let out = show_sidebar_panel(
                    ui,
                    PanelKind::Mirinae,
                    &mut st.doc,
                    Tool::Select,
                    &mut st.host,
                    PanelContainer::Right,
                );
                if !out.requests.is_empty() {
                    st.requests = out.requests;
                }
            },
            state,
        );
    h.run();
    // 选区只有普通音符：仅浏览 MIRINAE 页不得切工具、不得写旧区域。
    assert!(h.state().requests.is_empty());
    let btn_label = t!("edit_hud.page.enter_region_tool").to_string();
    let btn = h
        .query_all_by_role_and_label(Role::Button, &btn_label)
        .next()
        .expect("空态应提供显式进入区域工具设置的入口")
        .rect()
        .center();
    crate::test_support::click_at(&mut h, btn);
    assert!(h.state().requests.iter().any(|r| matches!(
        r,
        nav::HudRequest::ActivateCatalog {
            id: crate::panel_catalog::CatalogId::Tool(Tool::Line),
            ..
        }
    )));
}

#[test]
fn sidebar_task_launch_page_does_not_start_until_explicit_button_and_keeps_host() {
    let state = SideState {
        doc: selected_doc(),
        host: EditHudHost::default(),
        changes: 0,
        requests: Vec::new(),
        task_action: None,
    };
    let mut h = Harness::builder()
        .with_context_setup(|ctx| {
            crate::fonts::install(ctx, crate::fonts::WEIGHT_MEDIUM, "zh-CN");
            crate::theme::apply_to_ctx(ctx);
        })
        .allow_missing_glyphs()
        .with_accessibility_check(false)
        .with_size(egui::vec2(360.0, 420.0))
        .build_ui_state(
            |ui, st: &mut SideState| {
                let out = show_sidebar_panel(
                    ui,
                    PanelKind::QuantizeTask,
                    &mut st.doc,
                    Tool::Select,
                    &mut st.host,
                    PanelContainer::Right,
                );
                st.requests.extend(out.requests);
                st.task_action = out.precision_action;
            },
            state,
        );
    h.run();
    assert!(h.state().host.precision_task.is_none());
    assert!(h.state().requests.is_empty());
    let start_label = t!("edit_hud.task.start").to_string();
    let start = h
        .query_all_by_role_and_label(Role::Button, &start_label)
        .next()
        .expect("任务启动页显示明确启动按钮")
        .rect()
        .center();
    crate::test_support::click_at(&mut h, start);
    assert!(
        h.state().host.precision_task.is_none(),
        "侧栏渲染本身不启动任务"
    );
    assert!(h.state().requests.iter().any(|r| matches!(
        r,
        nav::HudRequest::StartTaskOn {
            kind: PanelKind::QuantizeTask,
            host: PanelContainer::Right
        }
    )));
}

#[test]
fn active_task_has_single_interactive_body_and_other_surface_offers_return() {
    let doc = selected_doc();
    let task = super::precision::QuantizeTask::start(
        &doc,
        egui::ViewportId::ROOT,
        &doc.edit.selected,
        doc.edit.sel_rect.clone(),
    )
    .expect("quantize task");
    let host = EditHudHost {
        precision_task: Some(PrecisionTask::Quantize(task)),
        task_host: PanelContainer::Right,
        ..Default::default()
    };
    let prefs = EditHudPreferences {
        groups: RightPanelLayout {
            columns: vec![PanelColumn {
                tabs: vec![PanelKind::QuantizeTask],
                active: 0,
                height_weight: 1.0,
                collapsed: false,
            }],
        },
        ..Default::default()
    };
    struct St {
        doc: Document,
        host: EditHudHost,
        prefs: EditHudPreferences,
        precision_action: Option<PrecisionTaskAction>,
    }
    let view = egui::Rect::from_min_max(egui::pos2(380.0, 0.0), egui::pos2(780.0, 400.0));
    let mut h = Harness::builder()
        .with_context_setup(|ctx| {
            crate::fonts::install(ctx, crate::fonts::WEIGHT_MEDIUM, "zh-CN");
            crate::theme::apply_to_ctx(ctx);
        })
        .allow_missing_glyphs()
        .with_accessibility_check(false)
        .with_size(egui::vec2(800.0, 420.0))
        .build_ui_state(
            move |ui, st: &mut St| {
                let panel_rect =
                    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(360.0, 400.0));
                let mut side_ui = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(panel_rect)
                        .id_salt("side_task_test"),
                );
                let side_out = show_sidebar_panel(
                    &mut side_ui,
                    PanelKind::QuantizeTask,
                    &mut st.doc,
                    Tool::Select,
                    &mut st.host,
                    PanelContainer::Right,
                );
                if side_out.precision_action.is_some() {
                    st.precision_action = side_out.precision_action;
                }
                st.host.nav.catalog_input = crate::panel_catalog::CatalogAvailabilityInput {
                    has_doc: true,
                    selection_available: true,
                    active_task: Some(PanelKind::QuantizeTask),
                    commands_blocked: false,
                };
                let context = HudContext::Notes {
                    summary: crate::selection::panel::summarize_selected_cached(ui.ctx(), &st.doc),
                };
                let _ = show_panel_with_doc(
                    ui.ctx(),
                    view,
                    &context,
                    Some(crate::selection::note_fields::FieldTargetKey::from_doc(
                        &st.doc,
                    )),
                    &mut st.prefs,
                    &mut st.host,
                    Some(&st.doc),
                );
            },
            St {
                doc,
                host,
                prefs,
                precision_action: None,
            },
        );
    h.run();
    h.run();
    let apply_label = t!("edit_hud.task.apply").to_string();
    let apply_count = h
        .query_all_by_role_and_label(Role::Button, &apply_label)
        .count();
    assert_eq!(apply_count, 1, "只应有一处可交互任务正文");
    let return_label = t!("edit_hud.task.return").to_string();
    assert!(
        h.query_all_by_role_and_label(Role::Button, &return_label)
            .next()
            .is_some(),
        "另一容器应显示返回当前任务入口"
    );
    let pos = h
        .get_by_role_and_label(Role::Button, &apply_label)
        .rect()
        .center();
    crate::test_support::click_at(&mut h, pos);
    assert_eq!(
        h.state().precision_action,
        Some(PrecisionTaskAction::Apply),
        "侧栏按钮产生统一任务动作，由 App 统一提交"
    );
    // 此时文档尚未被直接改写。
    assert_eq!(velocities(&h.state().doc), vec![40, 80]);
}

#[test]
fn fixed_hud_task_tab_does_not_auto_start_task() {
    let mut state = NavState {
        prefs: EditHudPreferences {
            groups: RightPanelLayout {
                columns: vec![PanelColumn {
                    tabs: vec![PanelKind::QuantizeTask],
                    active: 0,
                    height_weight: 1.0,
                    collapsed: false,
                }],
            },
            ..Default::default()
        },
        host: EditHudHost::default(),
        context: HudContext::Notes {
            summary: SelectedNoteSummary {
                count: 2,
                ..Default::default()
            },
        },
        rect: egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(600.0, 420.0)),
        requests: Vec::new(),
    };
    state.host.nav.catalog_input = crate::panel_catalog::CatalogAvailabilityInput {
        has_doc: true,
        selection_available: true,
        ..Default::default()
    };
    let mut h = super::nav_tests::make_harness(state);
    h.run();
    h.run();
    assert!(h.state().host.precision_task.is_none());
    assert!(h.state().requests.is_empty());
    let apply_label = t!("edit_hud.task.apply").to_string();
    assert!(
        h.query_all_by_role_and_label(Role::Button, &apply_label)
            .next()
            .is_none(),
        "固定标签激活不自动启动任务"
    );
    let start_label = t!("edit_hud.task.start").to_string();
    let pos = h
        .query_all_by_role_and_label(Role::Button, &start_label)
        .next()
        .expect("应显示明确启动按钮")
        .rect()
        .center();
    crate::test_support::click_at(&mut h, pos);
    assert!(h.state().requests.iter().any(|r| matches!(
        r,
        nav::HudRequest::StartTask {
            kind: PanelKind::QuantizeTask
        }
    )));
}
