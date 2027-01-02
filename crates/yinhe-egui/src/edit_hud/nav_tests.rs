//! HUD 导航、首页搜索、最近使用与多组交互回归。

use super::*;
use eframe::egui::{Event, Key, Modifiers, PointerButton, Pos2, Role};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT as _, Queryable as _};
use yinhe_editor_core::right_panel_layout::{PanelColumn, RightPanelLayout};

pub(super) struct NavState {
    pub(super) prefs: EditHudPreferences,
    pub(super) host: EditHudHost,
    pub(super) context: HudContext,
    pub(super) rect: egui::Rect,
    pub(super) requests: Vec<nav::HudRequest>,
}

pub(super) fn make_harness(state: NavState) -> Harness<'static, NavState> {
    Harness::builder()
        .with_context_setup(|ctx| {
            crate::fonts::install(ctx, crate::fonts::WEIGHT_MEDIUM, "zh-CN");
            crate::theme::apply_to_ctx(ctx);
        })
        .allow_missing_glyphs()
        .with_accessibility_check(false)
        .with_size(egui::vec2(800.0, 520.0))
        .build_ui_state(
            |ui, st: &mut NavState| {
                let r = show_panel(
                    ui.ctx(),
                    st.rect,
                    &st.context,
                    Some(crate::selection::note_fields::FieldTargetKey {
                        doc_id: 1,
                        revision: 1,
                        selection_hash: 1,
                    }),
                    &mut st.prefs,
                    &mut st.host,
                );
                if !r.requests.is_empty() {
                    st.requests = r.requests;
                }
                if r.rect.is_positive() {
                    crate::view_interaction::register_hud_rect(ui.ctx(), r.rect);
                }
            },
            state,
        )
}

fn base_state(context: HudContext) -> NavState {
    let mut host = EditHudHost::default();
    host.nav.catalog_input = crate::panel_catalog::CatalogAvailabilityInput {
        has_doc: true,
        selection_available: false,
        active_task: None,
        commands_blocked: false,
    };
    NavState {
        prefs: EditHudPreferences::default(),
        host,
        context,
        rect: egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(600.0, 420.0)),
        requests: Vec::new(),
    }
}

fn key_label(kind: PanelKind) -> String {
    let key = kind.label_key();
    t!(key).to_string()
}

fn click_pos(h: &mut Harness<'static, NavState>, pos: Pos2) {
    h.event(Event::PointerMoved(pos));
    h.step();
    h.event(Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    });
    h.step();
    h.event(Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    });
    h.step();
    h.step();
}

#[test]
fn default_hud_has_nav_tabs_and_single_overall_collapse() {
    let mut h = make_harness(base_state(HudContext::Resting { project_notes: 7 }));
    h.run();
    h.run();
    assert_eq!(h.state().prefs.groups.columns.len(), 1);
    assert_eq!(
        h.state().prefs.groups.columns[0].active_kind(),
        Some(PanelKind::Smart)
    );
    for key in [
        "edit_hud.nav.home",
        "panel.category.transform",
        "edit_hud.nav.add",
        "edit_hud.action.collapse",
    ] {
        assert!(
            h.query_all_by_role_and_label(Role::Button, t!(key).as_ref())
                .next()
                .is_some(),
            "缺少导航按钮 {key}"
        );
    }
    for kind in [PanelKind::Smart, PanelKind::Notes, PanelKind::Mirinae] {
        let label = key_label(kind);
        assert!(
            h.query_all_by_role_and_label(Role::Tab, &label)
                .next()
                .is_some(),
            "默认标签缺失: {label}"
        );
    }
    assert!(
        h.query_all_by_role_and_label(Role::Button, t!("panel.menu.collapse_group").as_ref())
            .next()
            .is_none(),
        "单组不应出现第二套组收起箭头"
    );
    let collapse = h
        .get_by_role_and_label(Role::Button, t!("edit_hud.action.collapse").as_ref())
        .rect()
        .center();
    click_pos(&mut h, collapse);
    assert!(h.state().prefs.collapsed);
}

#[test]
fn manual_notes_page_stays_after_selection_changes_and_smart_tab_restores_follow() {
    let notes = HudContext::Notes {
        summary: SelectedNoteSummary {
            count: 2,
            ..Default::default()
        },
    };
    let mut state = base_state(notes);
    state.prefs.groups = RightPanelLayout {
        columns: vec![PanelColumn {
            tabs: vec![PanelKind::Smart, PanelKind::Notes, PanelKind::Mirinae],
            active: 0,
            height_weight: 1.0,
            collapsed: false,
        }],
    };
    let mut h = make_harness(state);
    h.run();
    h.run();
    let notes_label = key_label(PanelKind::Notes);
    let tab = h
        .get_by_role_and_label(Role::Tab, &notes_label)
        .rect()
        .center();
    click_pos(&mut h, tab);
    assert_eq!(
        h.state().prefs.groups.columns[0].active_kind(),
        Some(PanelKind::Notes)
    );
    // 选区丢失后手动页仍保留，不替换为其他对象。
    h.state_mut().context = HudContext::Resting { project_notes: 3 };
    h.step();
    h.step();
    assert_eq!(
        h.state().prefs.groups.columns[0].active_kind(),
        Some(PanelKind::Notes)
    );
    // 点击智能属性恢复自动跟随。
    let smart_label = key_label(PanelKind::Smart);
    let tab = h
        .get_by_role_and_label(Role::Tab, &smart_label)
        .rect()
        .center();
    click_pos(&mut h, tab);
    assert_eq!(
        h.state().prefs.groups.columns[0].active_kind(),
        Some(PanelKind::Smart)
    );
}

#[test]
fn home_search_keeps_disabled_quantize_entry_and_opens_task_when_selection_appears() {
    let mut h = make_harness(base_state(HudContext::Resting { project_notes: 7 }));
    h.run();
    h.run();
    let home = h
        .get_by_role_and_label(Role::Button, t!("edit_hud.nav.home").as_ref())
        .rect()
        .center();
    click_pos(&mut h, home);
    assert_eq!(h.state().host.nav.overlay, nav::HudOverlay::Home);
    let search = h
        .get_by_role_and_label(Role::TextInput, t!("panel.home.search").as_ref())
        .rect()
        .center();
    click_pos(&mut h, search);
    h.event(Event::Text("量化".into()));
    h.step();
    h.step();
    let label = key_label(PanelKind::QuantizeTask);
    let row = h
        .query_all_by_role_and_label(Role::Button, &label)
        .next()
        .expect("未选音符时仍应看到量化条目");
    assert!(
        row.accesskit_node().is_disabled(),
        "无选区时条目应禁用并保留原因"
    );
    assert_eq!(h.state().host.nav.home_query, "量化");

    // 鼠标选谱后保留查找结果并刷新可用状态。
    h.state_mut().host.nav.catalog_input.selection_available = true;
    h.step();
    h.step();
    let row = h
        .query_all_by_role_and_label(Role::Button, &label)
        .next()
        .expect("结果仍保留");
    assert!(!row.accesskit_node().is_disabled());
    let pos = row.rect().center();
    click_pos(&mut h, pos);
    assert!(
        h.state().requests.iter().any(|r| matches!(
            r,
            nav::HudRequest::StartTask {
                kind: PanelKind::QuantizeTask
            }
        )),
        "可用任务结果应发出启动请求: {:?}",
        h.state().requests
    );
    assert_eq!(h.state().host.nav.overlay, nav::HudOverlay::Home);
    assert_eq!(h.state().host.nav.home_query, "量化");

    // 再次点击首页恢复原布局。
    let home = h
        .get_by_role_and_label(Role::Button, t!("edit_hud.nav.home").as_ref())
        .rect()
        .center();
    click_pos(&mut h, home);
    assert_eq!(h.state().host.nav.overlay, nav::HudOverlay::None);
    assert_eq!(
        h.state().prefs.groups.columns[0].active_kind(),
        Some(PanelKind::Smart)
    );
}

#[test]
fn home_search_immediate_action_requires_explicit_run_and_ime_enter_does_not_execute() {
    let mut h = make_harness(base_state(HudContext::Resting { project_notes: 7 }));
    h.run();
    h.run();
    let home = h
        .get_by_role_and_label(Role::Button, t!("edit_hud.nav.home").as_ref())
        .rect()
        .center();
    click_pos(&mut h, home);
    let search = h
        .get_by_role_and_label(Role::TextInput, t!("panel.home.search").as_ref())
        .rect()
        .center();
    click_pos(&mut h, search);
    h.state_mut().host.nav.catalog_input.selection_available = true;
    h.event(Event::Text("网格切割".into()));
    h.step();
    h.step();
    let entry = crate::panel_catalog::entry_for_id(crate::panel_catalog::CatalogId::Action(
        crate::edit_action::EditAction::GridSplit,
    ))
    .unwrap();
    let label = entry.label();
    let row_pos = {
        let row = h
            .query_all_by_role_and_label(Role::Button, &label)
            .next()
            .expect("应有网格切割结果");
        assert!(!row.accesskit_node().is_disabled());
        row.rect().center()
    };
    click_pos(&mut h, row_pos);
    assert!(
        !h.state()
            .requests
            .iter()
            .any(|r| matches!(r, nav::HudRequest::ExecuteCatalog(_))),
        "点击结果行不得直接执行改谱动作"
    );
    let run_label = format!("{} · {}", label, t!("panel.action.execute"));
    let run_pos = h
        .query_all_by_role_and_label(Role::Button, &run_label)
        .next()
        .expect("立即改谱项应有明确动作名的二次执行控件")
        .rect()
        .center();
    click_pos(&mut h, run_pos);
    assert!(h.state().requests.iter().any(|r| matches!(
        r,
        nav::HudRequest::ExecuteCatalog(crate::panel_catalog::CatalogId::Action(
            crate::edit_action::EditAction::GridSplit
        ))
    )));

    // IME 组合输入期 Enter 只确认候选，不执行；Esc 依次清空搜索、退出首页。
    h.state_mut().host.nav.home_query.clear();
    h.step();
    let search = h
        .get_by_role_and_label(Role::TextInput, t!("panel.home.search").as_ref())
        .rect()
        .center();
    click_pos(&mut h, search);
    h.event(Event::Text("量化".into()));
    h.step();
    h.state_mut().host.nav.catalog_input.selection_available = true;
    h.step();
    h.event(Event::Ime(egui::ImeEvent::Preedit {
        text: "liang".into(),
        active_range_chars: None,
    }));
    h.step();
    h.event(Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    });
    h.step();
    h.step();
    assert!(
        !h.state()
            .requests
            .iter()
            .any(|r| matches!(r, nav::HudRequest::StartTask { .. })),
        "组合输入期 Enter 不得启动任务"
    );
    h.event(Event::Ime(egui::ImeEvent::Preedit {
        text: String::new(),
        active_range_chars: None,
    }));
    h.step();
    h.event(Event::Key {
        key: Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    });
    h.step();
    assert_eq!(h.state().host.nav.home_query, "", "第一次 Esc 清空搜索");
    assert_eq!(h.state().host.nav.overlay, nav::HudOverlay::Home);
    h.event(Event::Key {
        key: Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    });
    h.step();
    assert_eq!(h.state().host.nav.overlay, nav::HudOverlay::None);
}

#[test]
fn multi_group_collapse_keeps_weight_and_other_group_remains_operable() {
    let mut state = base_state(HudContext::Resting { project_notes: 9 });
    state.prefs.groups = RightPanelLayout {
        columns: vec![
            PanelColumn {
                tabs: vec![PanelKind::Smart],
                active: 0,
                height_weight: 2.0,
                collapsed: false,
            },
            PanelColumn {
                tabs: vec![PanelKind::Notes, PanelKind::Mirinae],
                active: 0,
                height_weight: 1.0,
                collapsed: false,
            },
        ],
    };
    let mut h = make_harness(state);
    h.run();
    h.run();
    h.run();
    let collapse_label = t!("panel.menu.collapse_group").to_string();
    let buttons: Vec<egui::Rect> = h
        .query_all_by_role_and_label(Role::Button, &collapse_label)
        .map(|n| n.rect())
        .collect();
    assert_eq!(buttons.len(), 2, "多组每组都应有独立收起箭头");
    let second = buttons[1].center();
    click_pos(&mut h, second);
    assert!(h.state().prefs.groups.columns[1].collapsed);
    assert_eq!(h.state().prefs.groups.columns[1].height_weight, 1.0);
    assert_eq!(h.state().prefs.groups.columns[0].height_weight, 2.0);
    for _ in 0..15 {
        h.step();
    }
    // 折叠组仍保留标签头和活动身份。
    assert_eq!(
        h.state().prefs.groups.columns[1].active_kind(),
        Some(PanelKind::Notes)
    );
    let expand_label = t!("panel.menu.expand_group").to_string();
    let expand = h
        .query_all_by_role_and_label(Role::Button, &expand_label)
        .next()
        .expect("折叠组头仍可展开")
        .rect()
        .center();
    click_pos(&mut h, expand);
    assert!(!h.state().prefs.groups.columns[1].collapsed);
}

#[test]
fn home_shared_panel_opens_temporary_page_and_records_recent_without_layout_change() {
    let mut h = make_harness(base_state(HudContext::Resting { project_notes: 7 }));
    h.run();
    h.run();
    let before = h.state().prefs.groups.clone();
    let home = h
        .get_by_role_and_label(Role::Button, t!("edit_hud.nav.home").as_ref())
        .rect()
        .center();
    click_pos(&mut h, home);
    let search = h
        .get_by_role_and_label(Role::TextInput, t!("panel.home.search").as_ref())
        .rect()
        .center();
    click_pos(&mut h, search);
    h.event(Event::Text("工程统计".into()));
    h.step();
    h.step();
    let summary_key = PanelKind::Summary.label_key();
    let label = t!(summary_key).to_string();
    let pos = h
        .query_all_by_role_and_label(Role::Button, &label)
        .next()
        .expect("应找到工程统计")
        .rect()
        .center();
    click_pos(&mut h, pos);
    assert_eq!(h.state().host.nav.temp_page, Some(PanelKind::Summary));
    assert_eq!(h.state().prefs.groups, before, "临时查看不写布局");
    assert!(
        h.state()
            .prefs
            .recent_items
            .first()
            .is_some_and(|id| id == "panel.summary"),
        "成功打开应记录稳定身份"
    );
    // 点击常驻标签退出临时页，原布局恢复。
    let smart_key = PanelKind::Smart.label_key();
    let smart = t!(smart_key).to_string();
    let tab = h.get_by_role_and_label(Role::Tab, &smart).rect().center();
    click_pos(&mut h, tab);
    assert_eq!(h.state().host.nav.temp_page, None);
    assert_eq!(h.state().prefs.groups, before);
}

#[test]
fn home_field_result_requests_field_focus_without_executing() {
    let context = HudContext::RegionDefaults {
        defaults: yinhe_editor_core::edit_state::RegionCreateDefaults::default(),
        effective_velocity: 100,
        fallback_grid: yinhe_types::RegionGrid::new(120, yinhe_types::RegionGridAlign::Grid, 1.0),
    };
    let mut h = make_harness(base_state(context));
    h.run();
    h.run();
    let home = h
        .get_by_role_and_label(Role::Button, t!("edit_hud.nav.home").as_ref())
        .rect()
        .center();
    click_pos(&mut h, home);
    let search = h
        .get_by_role_and_label(Role::TextInput, t!("panel.home.search").as_ref())
        .rect()
        .center();
    click_pos(&mut h, search);
    h.event(Event::Text("网格步长".into()));
    h.step();
    h.step();
    let label = t!("edit_hud.region.grid_step").to_string();
    let row = h
        .query_all_by_role_and_label(Role::Button, &label)
        .next()
        .expect("字段别名应出现在首页搜索");
    assert!(!row.accesskit_node().is_disabled());
    let pos = row.rect().center();
    click_pos(&mut h, pos);
    assert!(
        h.state().requests.iter().any(|r| matches!(
            r,
            nav::HudRequest::ActivateCatalog {
                id: crate::panel_catalog::CatalogId::Field(
                    crate::panel_catalog::FieldId::RegionGridStep
                ),
                ..
            }
        )),
        "字段结果应请求 App 定位并滚动: {:?}",
        h.state().requests
    );
    assert!(
        !h.state()
            .requests
            .iter()
            .any(|r| matches!(r, nav::HudRequest::ExecuteCatalog(_))),
        "打开字段不得执行任何编辑动作"
    );
}

#[test]
fn collapsed_hud_group_expands_and_scrolls_field_focus_to_control() {
    struct FocusState {
        prefs: EditHudPreferences,
        host: EditHudHost,
        context: HudContext,
        rect: egui::Rect,
        field_rect: Option<egui::Rect>,
    }
    let context = HudContext::RegionDefaults {
        defaults: yinhe_editor_core::edit_state::RegionCreateDefaults::default(),
        effective_velocity: 100,
        fallback_grid: yinhe_types::RegionGrid::new(120, yinhe_types::RegionGridAlign::Grid, 1.0),
    };
    let mut prefs = EditHudPreferences {
        groups: RightPanelLayout {
            columns: vec![
                PanelColumn {
                    tabs: vec![PanelKind::Smart],
                    active: 0,
                    height_weight: 1.0,
                    collapsed: false,
                },
                PanelColumn {
                    tabs: vec![PanelKind::Mirinae],
                    active: 0,
                    height_weight: 1.0,
                    collapsed: true,
                },
            ],
        },
        ..Default::default()
    };
    let mut host = EditHudHost::default();
    host.nav.catalog_input = crate::panel_catalog::CatalogAvailabilityInput {
        has_doc: true,
        ..Default::default()
    };
    // 首页字段定位走 activation 路径：展开目标组并选中标签。
    assert!(nav::activate_existing_tab(
        &mut prefs,
        &mut host.nav,
        PanelKind::Mirinae
    ));
    assert!(!prefs.groups.columns[1].collapsed);
    assert_eq!(
        prefs.groups.columns[1].active_kind(),
        Some(PanelKind::Mirinae)
    );
    let initial = FocusState {
        prefs,
        host,
        context,
        rect: egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(600.0, 220.0)),
        field_rect: None,
    };
    let mut h = Harness::builder()
        .with_context_setup(|ctx| {
            crate::fonts::install(ctx, crate::fonts::WEIGHT_MEDIUM, "zh-CN");
            crate::theme::apply_to_ctx(ctx);
        })
        .allow_missing_glyphs()
        .with_accessibility_check(false)
        .with_size(egui::vec2(800.0, 300.0))
        .build_ui_state(
            |ui, st: &mut FocusState| {
                let _ = show_panel(
                    ui.ctx(),
                    st.rect,
                    &st.context,
                    Some(crate::selection::note_fields::FieldTargetKey {
                        doc_id: 1,
                        revision: 1,
                        selection_hash: 1,
                    }),
                    &mut st.prefs,
                    &mut st.host,
                );
                st.field_rect = crate::panel_catalog::field_rect(
                    ui.ctx(),
                    crate::panel_catalog::FieldId::RegionGradientEnd,
                );
            },
            initial,
        );
    h.run();
    for _ in 0..10 {
        h.step();
    }
    let first = h.state().field_rect.expect("目标字段应绘制并登记矩形");
    assert!(
        first.max.y > 220.0,
        "目标字段在可视区外，便于验证真实滚动: {first:?}"
    );
    h.state_mut().host.nav.field_focus = Some(crate::panel_catalog::FieldFocus {
        panel: PanelKind::Mirinae,
        field: crate::panel_catalog::FieldId::RegionGradientEnd,
    });
    h.step();
    assert!(h.state().host.nav.field_focus.is_none(), "定位目标消费一次");
    for _ in 0..45 {
        h.step();
    }
    let final_rect = h.state().field_rect.expect("滚动后字段仍绘制");
    assert!(
        final_rect.is_positive() && final_rect.min.y >= 0.0 && final_rect.max.y <= 220.0,
        "字段应滚入 HUD 可视区: first={first:?} final={final_rect:?}"
    );
    assert!(
        final_rect.min.y < first.min.y - 1.0,
        "字段位置应产生实际滚动偏移: first={first:?} final={final_rect:?}"
    );
}

#[test]
fn field_focus_helper_expands_collapsed_hud_group_and_exits_overlay() {
    let mut prefs = EditHudPreferences {
        collapsed: true,
        hidden: false,
        groups: RightPanelLayout {
            columns: vec![
                PanelColumn {
                    tabs: vec![PanelKind::Smart],
                    active: 0,
                    height_weight: 1.0,
                    collapsed: false,
                },
                PanelColumn {
                    tabs: vec![PanelKind::Mirinae],
                    active: 0,
                    height_weight: 1.0,
                    collapsed: true,
                },
            ],
        },
        ..Default::default()
    };
    let mut nav = nav::HudNav {
        overlay: nav::HudOverlay::Home,
        temp_page: Some(PanelKind::Summary),
        ..Default::default()
    };
    let field = crate::panel_catalog::FieldId::RegionGradientEnd;
    let changed = nav::focus_field_in_hud(&mut prefs, &mut nav, field);
    assert!(changed);
    assert!(!prefs.collapsed && !prefs.hidden);
    assert!(!prefs.groups.columns[1].collapsed);
    assert_eq!(
        prefs.groups.columns[1].active_kind(),
        Some(PanelKind::Mirinae)
    );
    assert_eq!(
        prefs.groups.columns[0].active_kind(),
        Some(PanelKind::Smart)
    );
    assert_eq!(nav.overlay, nav::HudOverlay::None);
    assert_eq!(nav.temp_page, None);
    assert_eq!(
        nav.field_focus,
        Some(crate::panel_catalog::FieldFocus {
            panel: PanelKind::Mirinae,
            field,
        })
    );
}

#[test]
fn extreme_narrow_hud_keeps_nav_controls_reachable() {
    struct NarrowState {
        prefs: EditHudPreferences,
        host: EditHudHost,
        context: HudContext,
        rect: egui::Rect,
        requests: Vec<nav::HudRequest>,
    }
    let mut host = EditHudHost::default();
    host.nav.catalog_input = crate::panel_catalog::CatalogAvailabilityInput {
        has_doc: true,
        ..Default::default()
    };
    let state = NarrowState {
        prefs: EditHudPreferences::default(),
        host,
        context: HudContext::Resting { project_notes: 7 },
        rect: egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(200.0, 120.0)),
        requests: Vec::new(),
    };
    let mut h = Harness::builder()
        .with_context_setup(|ctx| {
            crate::fonts::install(ctx, crate::fonts::WEIGHT_MEDIUM, "zh-CN");
            crate::theme::apply_to_ctx(ctx);
        })
        .allow_missing_glyphs()
        .with_accessibility_check(false)
        .with_size(egui::vec2(220.0, 140.0))
        .build_ui_state(
            |ui, st: &mut NarrowState| {
                let r = show_panel(
                    ui.ctx(),
                    st.rect,
                    &st.context,
                    None,
                    &mut st.prefs,
                    &mut st.host,
                );
                if !r.requests.is_empty() {
                    st.requests = r.requests;
                }
            },
            state,
        );
    h.run();
    h.run();
    let in_bounds = |rect: egui::Rect| {
        rect.is_positive()
            && rect.min.x >= 0.0
            && rect.min.y >= 0.0
            && rect.max.x <= 220.0
            && rect.max.y <= 140.0
    };
    for key in [
        "edit_hud.nav.home",
        "edit_hud.nav.add",
        "edit_hud.action.collapse",
    ] {
        let label = t!(key).to_string();
        let rect = h
            .query_all_by_role_and_label(Role::Button, &label)
            .next()
            .unwrap_or_else(|| panic!("极窄窗缺少按钮 {key}"))
            .rect();
        assert!(in_bounds(rect), "极窄窗按钮越界 {key}: {rect:?}");
        let pos = rect.center();
        crate::test_support::click_at(&mut h, pos);
        if key == "edit_hud.nav.home" {
            assert_eq!(h.state().host.nav.overlay, nav::HudOverlay::Home);
        }
        if key == "edit_hud.action.collapse" {
            assert!(h.state().prefs.collapsed);
        }
    }
}
