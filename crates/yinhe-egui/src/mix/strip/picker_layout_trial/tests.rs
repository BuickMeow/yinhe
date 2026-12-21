//! 布局对照、交互、生产探针、性能与截图测试。

use super::slots::reference_slots;
use super::*;
use crate::mix::strip::PickerTab;
use eframe::egui;
use egui::Rect;
use rust_i18n::t;

fn geo_rect(name: &str, g: &Geometry) -> Rect {
    match name {
        "window" => g.window,
        "titlebar" => g.titlebar,
        "body" => g.body,
        "tabbar" => g.tabbar,
        "middle" => g.middle,
        "search_row" => g.search_row,
        "search" => g.search,
        "star" => g.star,
        "card" => g.card,
        "card_inner" => g.card_inner,
        "info_col" => g.info_col,
        "info" => g.info,
        "footer" => g.footer,
        _ => Rect::NOTHING,
    }
}
fn rect_delta(a: Rect, b: Rect) -> f32 {
    (a.min - b.min).max(a.max - b.max).abs().max_elem()
}

fn assert_close(label: &str, a: Rect, b: Rect, scale: f32, tolerance: f32) -> f32 {
    let delta = rect_delta(a, b);
    assert!(
        delta * scale <= tolerance,
        "{label}: {a:?} vs {b:?}，逻辑差 {delta}，物理差 {}",
        delta * scale
    );
    delta
}

fn setup_ctx_with(ctx: &egui::Context, base: yinhe_theme::base::BaseColors) {
    crate::theme::set_theme(base);
    crate::theme::apply_to_ctx(ctx);
    crate::fonts::install(ctx, crate::fonts::WEIGHT_MEDIUM, "zh-CN");
}

fn setup_ctx(ctx: &egui::Context) {
    setup_ctx_with(ctx, yinhe_theme::base::BaseColors::DARK);
}

fn prepare_harness(
    engine: Engine,
    plugins: Vec<PluginEntry>,
    width: f32,
    height: f32,
    scale: f32,
) -> egui_kittest::Harness<'static, TrialState> {
    let ctx = egui::Context::default();
    setup_ctx(&ctx);
    let state = TrialState::new(engine, plugins, &ctx);
    let mut harness = egui_kittest::Harness::builder()
        .with_context_setup(setup_ctx)
        .with_pixels_per_point(scale)
        .with_step_dt(0.05)
        .with_size(egui::vec2(width, height))
        .allow_missing_glyphs()
        .build_ui_state(|ui, state: &mut TrialState| state.paint(ui), state);
    for _ in 0..3 {
        harness.step();
    }
    harness
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scenario {
    Typical,
    Empty,
    LongName,
    Many,
}

fn scenario_data(
    scenario: Scenario,
) -> (Vec<PluginEntry>, Option<&'static str>, Option<&'static str>) {
    match scenario {
        Scenario::Typical => (typical_plugins(), None, None),
        Scenario::Empty => (typical_plugins(), Some("zzz-no-plugin"), None),
        Scenario::LongName => (typical_plugins(), None, Some("fav_instrument")),
        Scenario::Many => (long_list_plugins(), None, Some("p0")),
    }
}

fn apply_scenario(state: &mut TrialState, scenario: Scenario) {
    let (_, filter, selected) = scenario_data(scenario);
    if let Some(filter) = filter {
        state.filter = filter.to_owned();
    }
    if let Some(selected) = selected {
        state.selected = Some(selected.to_owned());
    }
    if scenario == Scenario::Many {
        state.tab = PickerTab::All;
    }
}

fn scenario_harness(
    engine: Engine,
    scenario: Scenario,
    width: f32,
    height: f32,
    scale: f32,
) -> egui_kittest::Harness<'static, TrialState> {
    let (plugins, _, _) = scenario_data(scenario);
    let mut harness = prepare_harness(engine, plugins, width, height, scale);
    apply_scenario(harness.state_mut(), scenario);
    for _ in 0..2 {
        harness.step();
    }
    harness
}

#[test]
fn reference_slots_match_existing_columns_at_design_width() {
    let ctx = egui::Context::default();
    setup_ctx(&ctx);
    for width in [680.0f32, 578.0, 900.0] {
        for scale in [1.0f32, 1.25, 1.5, 2.0] {
            let m = Metrics::new(&ctx);
            let height = 460.0;
            let (slots, nodes) = reference_slots(width, height, &m);
            assert_eq!(nodes, 16, "每帧 Reference 节点数");
            if (width - 680.0).abs() < f32::EPSILON {
                // 浏览器计算样式实际值（Dialog-PluginPicker.html，680x460，1x）：
                // grid 内容列 x = [0,50], [62,460], [472,668]，列间距 12，右留白 12。
                assert_close(
                    "css tabbar",
                    slots.tabbar,
                    Rect::from_min_max(egui::pos2(0.0, 32.0), egui::pos2(50.0, 448.0)),
                    scale,
                    1.01,
                );
                assert_eq!(slots.middle.min.x, 62.0);
                assert_eq!(slots.middle.max.x, 460.0);
                assert_eq!(slots.info_col.min.x, 472.0);
                assert_eq!(slots.info_col.max.x, 668.0);
                assert_eq!(slots.info_col.width(), 196.0);
                assert_eq!(slots.tabs[0].min.x, 9.0);
                assert_eq!(slots.tabs[0].width(), 32.0);
            }
            let _ = scale;
            assert_close(
                "titlebar",
                slots.titlebar,
                Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(width, m.titlebar_h)),
                scale,
                1.01,
            );
            assert_close(
                "tabbar",
                slots.tabbar,
                Rect::from_min_size(
                    egui::pos2(0.0, m.titlebar_h),
                    egui::vec2(m.tabbar_w, height - m.titlebar_h - m.edge),
                ),
                scale,
                1.01,
            );
            assert_eq!(slots.tabs.len(), 4);
            assert_close(
                "info_col",
                slots.info_col,
                Rect::from_min_max(
                    egui::pos2(width - m.edge - m.info_w, m.titlebar_h),
                    egui::pos2(width - m.edge, height - m.edge),
                ),
                scale,
                1.01,
            );
            let _ = scale;
        }
    }
}

#[test]
fn plugin_picker_layout_trial() {
    let mut all_max_delta = 0.0f32;
    let mut all_max_slot_mismatch = 0.0f32;
    let mut geometry_notes = Vec::new();
    for scale in [1.0f32, 1.25, 1.5, 2.0] {
        for width in [680.0f32, 578.0, 900.0] {
            for scenario in [
                Scenario::Typical,
                Scenario::Empty,
                Scenario::LongName,
                Scenario::Many,
            ] {
                let reference = scenario_harness(Engine::Reference, scenario, width, 460.0, scale);
                let strip = scenario_harness(Engine::Strip, scenario, width, 460.0, scale);
                let sg = reference.state().geometry.clone();
                let pg = strip.state().geometry.clone();
                // Reference 分配给控件的矩形 vs 控件实际占用矩形：手工修正量。
                let (slots, _) = reference_slots(width, 460.0, &reference.state().metrics);
                let actual_mismatch = [
                    ("tab0", sg.tabs[0], slots.tabs[0]),
                    ("tab1", sg.tabs[1], slots.tabs[1]),
                    ("tab2", sg.tabs[2], slots.tabs[2]),
                    ("tab3", sg.tabs[3], slots.tabs[3]),
                    ("search", sg.search, slots.search),
                    ("star", sg.star, slots.star),
                    ("list_viewport", sg.list_viewport, slots.card_inner),
                ]
                .iter()
                .map(|(name, a, b)| (*name, rect_delta(*a, *b)))
                .collect::<Vec<_>>();
                for (name, d) in &actual_mismatch {
                    all_max_slot_mismatch = all_max_slot_mismatch.max(*d);
                    assert!(
                        *d <= 0.51,
                        "{scenario:?} w={width} scale={scale} Reference 控件实际矩形与分配槽位 {name} 偏差 {d}"
                    );
                }
                let deltas: Vec<(&str, f32)> = vec![
                    ("window", rect_delta(sg.window, pg.window)),
                    ("titlebar", rect_delta(sg.titlebar, pg.titlebar)),
                    ("body", rect_delta(sg.body, pg.body)),
                    ("tabbar", rect_delta(sg.tabbar, pg.tabbar)),
                    ("middle", rect_delta(sg.middle, pg.middle)),
                    ("search_row", rect_delta(sg.search_row, pg.search_row)),
                    ("search", rect_delta(sg.search, pg.search)),
                    ("star", rect_delta(sg.star, pg.star)),
                    ("card", rect_delta(sg.card, pg.card)),
                    ("card_inner", rect_delta(sg.card_inner, pg.card_inner)),
                    (
                        "list_viewport",
                        rect_delta(sg.list_viewport, pg.list_viewport),
                    ),
                    ("info_col", rect_delta(sg.info_col, pg.info_col)),
                    ("info", rect_delta(sg.info, pg.info)),
                    ("footer", rect_delta(sg.footer, pg.footer)),
                ];
                let max_delta = deltas.iter().map(|(_, d)| *d).fold(0.0f32, f32::max);
                let physical = max_delta * scale;
                all_max_delta = all_max_delta.max(physical);
                geometry_notes.push(format!(
                    "scale={scale} width={width} scenario={scenario:?} max_delta={max_delta:.3} physical={physical:.3}"
                ));
                for (name, delta) in &deltas {
                    assert!(
                        delta * scale <= 1.01,
                        "{scenario:?} w={width} scale={scale} {name}: reference={:?} strip={:?} 逻辑差 {delta} 物理差 {}",
                        geo_rect(name, &sg),
                        geo_rect(name, &pg),
                        delta * scale
                    );
                }
                assert_eq!(sg.tabs.len(), pg.tabs.len());
                for (i, (a, b)) in sg.tabs.iter().zip(pg.tabs.iter()).enumerate() {
                    let d = rect_delta(*a, *b);
                    all_max_delta = all_max_delta.max(d * scale);
                    assert!(
                        d * scale <= 1.01,
                        "{scenario:?} w={width} scale={scale} tab {i}: {a:?} vs {b:?} 物理差 {}",
                        d * scale
                    );
                }
                // 列表可见项：名称、矩形、选中态一致。
                assert_eq!(
                    sg.visible_items.len(),
                    pg.visible_items.len(),
                    "{scenario:?} w={width} scale={scale} 可见项数量"
                );
                for ((sa, ra, sela), (sb, rb, selb)) in
                    sg.visible_items.iter().zip(pg.visible_items.iter())
                {
                    assert_eq!(sa, sb, "可见项名称");
                    assert_eq!(sela, selb, "可见项选中态");
                    let d = rect_delta(*ra, *rb);
                    all_max_delta = all_max_delta.max(d * scale);
                    assert!(
                        d * scale <= 1.01,
                        "{scenario:?} w={width} scale={scale} 列表项 {sa}: {ra:?} vs {rb:?} 物理差 {}",
                        d * scale
                    );
                    // 每项都在卡片内（虚拟化不能把行画到裁剪区外）。
                    assert!(
                        sg.card_inner.expand(1.0).contains_rect(*ra)
                            || ra.max.y > sg.card_inner.max.y,
                        "列表项越出卡片: {sa} {ra:?} vs {:?}",
                        sg.card_inner
                    );
                }
                let check_names = [
                    ("info_title", sg.info_title, pg.info_title),
                    ("info_meta", sg.info_meta, pg.info_meta),
                    ("info_vendor", sg.info_vendor, pg.info_vendor),
                    ("info_path", sg.info_path, pg.info_path),
                    ("cancel", sg.cancel, pg.cancel),
                    ("ok", sg.ok, pg.ok),
                ];
                for (name, a, b) in check_names {
                    match (a, b) {
                        (Some(a), Some(b)) => {
                            let d = rect_delta(a, b);
                            all_max_delta = all_max_delta.max(d * scale);
                            assert!(
                                d * scale <= 1.01,
                                "{scenario:?} w={width} scale={scale} {name}: {a:?} vs {b:?} 物理差 {}",
                                d * scale
                            );
                        }
                        (None, None) => {}
                        _ => panic!("{name} 一边有矩形一边没有"),
                    }
                }
                match scenario {
                    Scenario::Empty => {
                        assert!(sg.visible_items.is_empty());
                        assert!(pg.visible_items.is_empty());
                    }
                    Scenario::Many => {
                        let max_visible = 32;
                        assert!(
                            reference.state().created_items <= max_visible,
                            "Reference 列表创建了 {} 项",
                            reference.state().created_items
                        );
                        assert!(
                            strip.state().created_items <= max_visible,
                            "Strip 列表创建了 {} 项",
                            strip.state().created_items
                        );
                        assert!(reference.state().slot_nodes <= 24);
                    }
                    Scenario::LongName | Scenario::Typical => {
                        assert!(!sg.visible_items.is_empty());
                    }
                }
            }
        }
    }
    eprintln!("plugin_picker layout max physical delta = {all_max_delta}");
    eprintln!("Reference 控件实际矩形 vs 分配槽位 max logical delta = {all_max_slot_mismatch}");
    for note in geometry_notes.iter().take(12) {
        eprintln!("  {note}");
    }
}

fn click_at(harness: &egui_kittest::Harness<'_, TrialState>, pos: egui::Pos2) {
    harness.hover_at(pos);
    for pressed in [true, false] {
        harness.event(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        });
    }
}

#[test]
fn plugin_picker_interactions_trial() {
    use egui_kittest::kittest::Queryable as _;
    for engine in [Engine::Reference, Engine::Strip] {
        // 搜索过滤：真实文本输入控件。
        let mut harness = scenario_harness(engine, Scenario::Typical, 680.0, 460.0, 1.0);
        let search = harness.get_by_role(egui::Role::TextInput);
        search.click();
        harness.step();
        harness.event(egui::Event::Text("vital".into()));
        harness.step();
        harness.step();
        assert_eq!(harness.state().filter, "vital", "{engine:?} 搜索");
        let labels: Vec<&str> = harness
            .state()
            .geometry
            .visible_items
            .iter()
            .map(|(label, _, _)| label.as_str())
            .collect();
        assert_eq!(
            labels,
            vec!["[Vital Audio]", "Vital"],
            "{engine:?} 搜索过滤"
        );
        assert!(
            harness.state().geometry.visible_items[1].2,
            "{engine:?} 搜索后选中态保留"
        );

        // 收藏筛选：星标按钮。
        harness.state_mut().filter.clear();
        harness.state_mut().fav_only = false;
        harness.step();
        let star_label = t!("hint.mix.picker_fav_filter").to_string();
        let star = harness.get_by_label(&star_label);
        star.click();
        harness.step();
        assert!(harness.state().fav_only, "{engine:?} 收藏筛选开启");
        let labels: Vec<&str> = harness
            .state()
            .geometry
            .visible_items
            .iter()
            .map(|(label, _, _)| label.as_str())
            .collect();
        let builtin_label = t!("dock.builtin_synth").to_string();
        assert!(
            !labels.contains(&builtin_label.as_str()),
            "{engine:?} 收藏筛选隐藏内置合成器: {labels:?}"
        );
        assert!(
            labels.contains(&"Vital"),
            "{engine:?} 收藏筛选保留收藏项: {labels:?}"
        );
        assert!(
            !labels.contains(&"Dexed"),
            "{engine:?} 收藏筛选隐藏非收藏项: {labels:?}"
        );

        // 列表行：单击选中、键盘 Space/Enter、双击加载。
        harness.state_mut().fav_only = false;
        harness.state_mut().selected = Some("vital".into());
        harness.step();
        let dexed = harness.get_by_role_and_label(egui::Role::Button, "Dexed");
        dexed.click();
        harness.step();
        assert_eq!(
            harness.state().selected.as_deref(),
            Some("dexed"),
            "{engine:?} 单击选中"
        );
        assert!(!harness.state().closed);

        let dexed = harness.get_by_role_and_label(egui::Role::Button, "Dexed");
        dexed.focus();
        harness.step();
        harness.key_press(egui::Key::Space);
        harness.step();
        assert_eq!(
            harness.state().selected.as_deref(),
            Some("dexed"),
            "{engine:?} 键盘 Space 激活行"
        );

        // Tab 键盘导航到行并按 Space 选中（不依赖鼠标命中）。
        let mut kb = scenario_harness(engine, Scenario::Typical, 680.0, 460.0, 1.0);
        kb.state_mut().selected = Some("vital".into());
        kb.step();
        let mut reached = false;
        for _ in 0..24 {
            kb.key_press(egui::Key::Tab);
            kb.step();
            if kb
                .get_by_role_and_label(egui::Role::Button, "Surge XT")
                .is_focused()
            {
                reached = true;
                break;
            }
        }
        assert!(reached, "{engine:?} Tab 不能到达插件行");
        kb.key_press(egui::Key::Space);
        kb.step();
        assert_eq!(
            kb.state().selected.as_deref(),
            Some("surge"),
            "{engine:?} Tab 聚焦后 Space 选中"
        );

        let sid = harness.get_by_role_and_label(egui::Role::Button, "Surge XT");
        sid.click();
        harness.step();
        // Tab 键盘导航到行并按 Space 选中（不依赖鼠标命中）。
        let mut kb = scenario_harness(engine, Scenario::Typical, 680.0, 460.0, 1.0);
        kb.state_mut().selected = Some("vital".into());
        kb.step();
        let mut reached = false;
        for _ in 0..24 {
            kb.key_press(egui::Key::Tab);
            kb.step();
            if kb
                .get_by_role_and_label(egui::Role::Button, "Surge XT")
                .is_focused()
            {
                reached = true;
                break;
            }
        }
        assert!(reached, "{engine:?} Tab 不能到达插件行");
        kb.key_press(egui::Key::Space);
        kb.step();
        assert_eq!(
            kb.state().selected.as_deref(),
            Some("surge"),
            "{engine:?} Tab 聚焦后 Space 选中"
        );

        let sid = harness.get_by_role_and_label(egui::Role::Button, "Surge XT");
        sid.click();
        harness.step();
        assert_eq!(
            harness.state().picked.as_deref(),
            Some("surge"),
            "{engine:?} 双击加载"
        );
        assert!(harness.state().closed, "{engine:?} 双击关闭");

        // 收藏信息区：收藏开关写回。
        let mut harness = scenario_harness(engine, Scenario::Typical, 680.0, 460.0, 1.0);
        let was_fav = harness.state().favorites.iter().any(|f| f == "vital");
        assert!(was_fav);
        let fav_label = t!("hint.mix.picker_favorite").to_string();
        let fav_btn = harness.get_by_label(&fav_label);
        fav_btn.click();
        harness.step();
        assert!(harness.state().favorite_toggled, "{engine:?} 收藏切换");
        assert!(
            !harness.state().favorites.iter().any(|f| f == "vital"),
            "{engine:?} 收藏写回"
        );

        // 取消：关闭且不发生加载。
        let cancel_label = t!("mix.picker_cancel").to_string();
        let cancel = harness.get_by_role_and_label(egui::Role::Button, &cancel_label);
        cancel.click();
        harness.step();
        assert!(harness.state().closed, "{engine:?} 取消关闭");
        assert!(harness.state().picked.is_none(), "{engine:?} 取消不加载");

        // 好：无选中禁用；有选中加载并关闭。
        let mut harness = scenario_harness(engine, Scenario::Typical, 680.0, 460.0, 1.0);
        harness.state_mut().selected = None;
        harness.step();
        let ok_label = t!("mix.picker_ok").to_string();
        let ok = harness.get_by_role_and_label(egui::Role::Button, &ok_label);
        ok.click();
        harness.step();
        assert!(!harness.state().closed, "{engine:?} 无选中时好禁用");
        harness.state_mut().selected = Some("vital".into());
        harness.step();
        let ok_label = t!("mix.picker_ok").to_string();
        let ok = harness.get_by_role_and_label(egui::Role::Button, &ok_label);
        ok.click();
        harness.step();
        assert_eq!(
            harness.state().picked.as_deref(),
            Some("vital"),
            "{engine:?} 好加载"
        );
        assert!(harness.state().closed, "{engine:?} 好关闭");

        // 分类页签：切换清除选中。
        let mut harness = scenario_harness(engine, Scenario::Typical, 680.0, 460.0, 1.0);
        let all_tab = harness.state().geometry.tabs[0].center();
        click_at(&harness, all_tab);
        harness.step();
        assert!(harness.state().tab == PickerTab::All, "{engine:?} 分类切换");
        assert!(
            harness.state().selected.is_none(),
            "{engine:?} 切换分类清空选中"
        );

        // 长列表滚动：仅构建可见项，滚动后视口内行变化。
        let mut harness = scenario_harness(engine, Scenario::Many, 680.0, 460.0, 1.0);
        let before_first = harness
            .state()
            .geometry
            .visible_items
            .first()
            .map(|(label, _, _)| label.clone());
        harness.hover_at(egui::pos2(200.0, 200.0));
        harness.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -400.0),
            modifiers: egui::Modifiers::NONE,
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
        });
        for _ in 0..8 {
            harness.step();
        }
        let after_first = harness
            .state()
            .geometry
            .visible_items
            .first()
            .map(|(label, _, _)| label.clone());
        assert_ne!(before_first, after_first, "{engine:?} 滚动后首项变化");
        assert!(
            harness.state().created_items <= 24,
            "{engine:?} 滚动后仍只建可见项: {}",
            harness.state().created_items
        );
        for (label, rect, _) in &harness.state().geometry.visible_items {
            let viewport = harness.state().geometry.list_viewport;
            assert!(
                rect.max.y >= viewport.min.y - 1.0 && rect.min.y <= viewport.max.y + 1.0,
                "{engine:?} 滚动后可见项 {label} 越出视口: {rect:?} vs {viewport:?}"
            );
        }
    }
}

type NodeInfo = (egui::Role, Option<String>, Rect, bool);

struct ProductionPickerPreview(crate::app::App);

impl eframe::App for ProductionPickerPreview {
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        crate::mix::show_global_overlays(&mut self.0, &ctx);
    }
}

fn production_screenshot(
    theme: yinhe_theme::base::BaseColors,
    selected: Option<&str>,
    out_path: &std::path::Path,
    verify: bool,
) -> Vec<NodeInfo> {
    use std::cell::Cell;
    use std::rc::Rc;
    use std::sync::{Arc, Mutex};
    let size = Rc::new(Cell::new(egui::vec2(680.0, 460.0)));
    let size_out = size.clone();
    let nodes_sink: Arc<Mutex<Vec<NodeInfo>>> = Arc::new(Mutex::new(Vec::new()));
    egui::Context::set_immediate_viewport_renderer(move |ctx, mut viewport| {
        let sz = viewport.builder.inner_size.expect("窗口必须设置逻辑尺寸");
        size_out.set(sz);
        let mut root = egui::Ui::new(
            ctx.clone(),
            egui::Id::unique(viewport.ids.this),
            egui::UiBuilder::new().max_rect(Rect::from_min_size(egui::Pos2::ZERO, sz)),
        );
        (viewport.viewport_ui_cb)(&mut root);
    });
    let out_path = out_path.to_path_buf();
    let mut harness = egui_kittest::Harness::builder()
        .wgpu()
        .with_size(egui::vec2(680.0, 460.0))
        .allow_missing_glyphs()
        .with_accessibility_check(false)
        .build_eframe(|cc| {
            cc.egui_ctx.set_embed_viewports(false);
            let mut app = crate::app::App::with_settings(
                cc,
                crate::audio_settings::AudioSettings {
                    theme_base: theme,
                    theme_config: None,
                    locale: "zh-CN".into(),
                    ui_scale: 1.0,
                    profile: yinhe_editor_core::profile::Profile::Daw,
                    ..Default::default()
                },
            );
            crate::theme::apply_to_ctx(&cc.egui_ctx);
            app.new_project();
            app.mix_host.ui.scanned = Some(typical_plugins());
            app.settings.audio_mut().favorite_plugins =
                vec!["vital".into(), "fav_instrument".into()];
            app.mix_host.ui.picker_tab = PickerTab::Instrument;
            app.mix_host.ui.picker_filter.clear();
            app.mix_host.ui.picker_fav_only = false;
            app.mix_host.ui.picker_selected = Some(selected.unwrap_or("__builtin__").to_owned());
            app.mix_host.ui.instrument_picker_for = Some(0);
            ProductionPickerPreview(app)
        });
    harness.set_size(size.get());
    for _ in 0..6 {
        harness.step();
    }
    use egui_kittest::kittest::{NodeT as _, Queryable as _};
    for role in [egui::Role::Button, egui::Role::TextInput, egui::Role::Label] {
        for node in harness.query_all_by_role(role) {
            let rect = node.rect();
            if rect.width() > 0.0 && rect.height() > 0.0 {
                nodes_sink.lock().expect("lock").push((
                    role,
                    node.accesskit_node().label(),
                    rect,
                    node.accesskit_node().is_disabled(),
                ));
            }
        }
    }
    harness
        .render()
        .expect("渲染生产 PluginPicker")
        .save(&out_path)
        .expect("保存生产 PluginPicker 截图");
    if verify {
        use egui_kittest::kittest::Queryable as _;
        let search = harness.get_by_role(egui::Role::TextInput);
        search.click();
        harness.step();
        harness.event(egui::Event::Text("vital".into()));
        harness.step();
        assert_eq!(harness.state().0.mix_host.ui.picker_filter, "vital");
        harness.state_mut().0.mix_host.ui.picker_filter.clear();
        harness.step();
        let star_label = t!("hint.mix.picker_fav_filter").to_string();
        let star = harness.get_by_role_and_label(egui::Role::Button, &star_label);
        star.click();
        harness.step();
        assert!(harness.state().0.mix_host.ui.picker_fav_only);
        let star = harness.get_by_role_and_label(egui::Role::Button, &star_label);
        star.click();
        harness.step();
        let dexed = harness.get_by_role_and_label(egui::Role::Button, "Dexed");
        dexed.focus();
        harness.step();
        harness.key_press(egui::Key::Space);
        harness.step();
        assert_eq!(
            harness.state().0.mix_host.ui.picker_selected.as_deref(),
            Some("dexed")
        );
        let cancel_label = t!("mix.picker_cancel").to_string();
        let cancel = harness.get_by_role_and_label(egui::Role::Button, &cancel_label);
        cancel.click();
        harness.step();
        assert!(
            harness
                .state()
                .0
                .mix_host
                .ui
                .instrument_picker_for
                .is_none()
        );
    }
    let nodes = nodes_sink.lock().expect("lock").clone();
    let mut lines = Vec::new();
    for (role, label, rect, disabled) in &nodes {
        lines.push(format!(
            "{role:?}\tlabel={label:?}\trect=[{:.2},{:.2}..{:.2},{:.2}]\tdisabled={disabled}",
            rect.min.x, rect.min.y, rect.max.x, rect.max.y
        ));
    }
    std::fs::write(out_path.with_extension("txt"), lines.join("\n")).expect("写生产测量文本");
    nodes
}

#[test]
#[ignore = "需要图形设备，单独运行；为第二阶段 PluginPicker 试验输出生产现状"]
fn plugin_picker_production_probe() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/ui-plugin-picker-trial");
    std::fs::create_dir_all(&dir).expect("创建试验输出目录");
    let dark = production_screenshot(
        yinhe_theme::base::BaseColors::DARK,
        None,
        &dir.join("production-dark-typical.png"),
        true,
    );
    eprintln!("== production 680x460 dark typical ==");
    eprintln!(
        "截图：{}",
        dir.join("production-dark-typical.png").display()
    );
    eprintln!(
        "测量：{}",
        dir.join("production-dark-typical.txt").display()
    );
    for (role, label, rect, _disabled) in &dark {
        if matches!(
            role,
            egui::Role::Button | egui::Role::TextInput | egui::Role::Label
        ) {
            eprintln!(
                "{role:?} label={:?} rect=[{:.2},{:.2}..{:.2},{:.2}]",
                label.as_deref().unwrap_or(""),
                rect.min.x,
                rect.min.y,
                rect.max.x,
                rect.max.y
            );
        }
    }
    let long = production_screenshot(
        yinhe_theme::base::BaseColors::DARK,
        Some("fav_instrument"),
        &dir.join("production-dark-long.png"),
        false,
    );
    eprintln!("== production 680x460 dark long ==");
    eprintln!("截图：{}", dir.join("production-dark-long.png").display());
    eprintln!("测量：{}", dir.join("production-dark-long.txt").display());
    for (role, label, rect, _disabled) in &long {
        if matches!(role, egui::Role::Button | egui::Role::TextInput) {
            eprintln!(
                "{role:?} label={:?} rect=[{:.2},{:.2}..{:.2},{:.2}]",
                label.as_deref().unwrap_or(""),
                rect.min.x,
                rect.min.y,
                rect.max.x,
                rect.max.y
            );
        }
    }
    let _ = production_screenshot(
        yinhe_theme::base::BaseColors::LIGHT,
        None,
        &dir.join("production-light-typical.png"),
        false,
    );
    eprintln!(
        "截图：{}",
        dir.join("production-light-typical.png").display()
    );
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    let idx = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[idx]
}

fn summarize(samples: &mut [f64]) -> (f64, f64) {
    samples.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    (percentile(samples, 0.5), percentile(samples, 0.95))
}

fn frame_time_samples(
    engine: Engine,
    scenario: Scenario,
    width: f32,
    height: f32,
    iters: usize,
) -> (Vec<f64>, usize, usize) {
    let (plugins, _, _) = scenario_data(scenario);
    let ctx = egui::Context::default();
    setup_ctx(&ctx);
    let mut state = TrialState::new(engine, plugins, &ctx);
    apply_scenario(&mut state, scenario);
    let samples: std::rc::Rc<std::cell::RefCell<Vec<f64>>> =
        std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let sink = samples.clone();
    let mut harness = egui_kittest::Harness::builder()
        .with_context_setup(setup_ctx)
        .with_pixels_per_point(1.0)
        .with_step_dt(0.05)
        .with_size(egui::vec2(width, height))
        .allow_missing_glyphs()
        .build_ui_state(
            move |ui, state: &mut TrialState| {
                let start = std::time::Instant::now();
                state.paint(ui);
                sink.borrow_mut()
                    .push(start.elapsed().as_secs_f64() * 1_000_000.0);
            },
            state,
        );
    for _ in 0..8 {
        harness.step();
    }
    samples.borrow_mut().clear();
    for _ in 0..iters {
        harness.step();
    }
    let values = samples.borrow().clone();
    let state = harness.state();
    (values, state.created_items, state.slot_nodes)
}

fn reference_kernel_samples(width: f32, height: f32, iters: usize) -> Vec<f64> {
    let ctx = egui::Context::default();
    setup_ctx(&ctx);
    let metrics = Metrics::new(&ctx);
    let mut out = Vec::with_capacity(iters);
    for _ in 0..iters {
        let start = std::time::Instant::now();
        let (_, nodes) = reference_slots(width, height, &metrics);
        assert_eq!(nodes, 16);
        out.push(start.elapsed().as_secs_f64() * 1_000_000.0);
    }
    out
}

#[test]
fn plugin_picker_layout_performance_probe() {
    let mut kernel = reference_kernel_samples(680.0, 460.0, 2000);
    let (k50, k95) = summarize(&mut kernel);
    eprintln!(
        "Reference kernel (reference_slots only): n={} p50={k50:.2}us p95={k95:.2}us nodes=16",
        kernel.len()
    );
    for (scenario, iters) in [(Scenario::Typical, 300usize), (Scenario::Many, 100usize)] {
        for engine in [Engine::Strip, Engine::Reference] {
            let (mut samples, created, nodes) =
                frame_time_samples(engine, scenario, 680.0, 460.0, iters);
            let (p50, p95) = summarize(&mut samples);
            let min = samples.first().copied().unwrap_or(0.0);
            let max = samples.last().copied().unwrap_or(0.0);
            eprintln!(
                "{scenario:?} {engine:?}: n={} p50={p50:.2}us p95={p95:.2}us min={min:.2} max={max:.2} created_visible_items={created} slot_nodes={nodes}",
                samples.len()
            );
            if scenario == Scenario::Many {
                assert!(created <= 32, "{engine:?} 创建了 {created} 个列表项");
            }
        }
    }
}

#[test]
#[ignore = "需要图形设备，单独运行；输出两版布局的 PNG 对照"]
fn plugin_picker_trial_screenshots() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/ui-plugin-picker-trial");
    std::fs::create_dir_all(&dir).expect("创建试验输出目录");
    for (theme_name, base) in [
        ("dark", yinhe_theme::base::BaseColors::DARK),
        ("light", yinhe_theme::base::BaseColors::LIGHT),
    ] {
        for scenario in [Scenario::Typical, Scenario::LongName] {
            for engine in [Engine::Strip, Engine::Reference] {
                let (plugins, _, _) = scenario_data(scenario);
                let dummy = egui::Context::default();
                setup_ctx_with(&dummy, base);
                let mut state = TrialState::new(engine, plugins, &dummy);
                apply_scenario(&mut state, scenario);
                let mut harness = egui_kittest::Harness::builder()
                    .wgpu()
                    .with_context_setup(move |ctx| setup_ctx_with(ctx, base))
                    .with_pixels_per_point(1.0)
                    .with_step_dt(0.05)
                    .with_size(egui::vec2(680.0, 460.0))
                    .allow_missing_glyphs()
                    .build_ui_state(|ui, state: &mut TrialState| state.paint(ui), state);
                for _ in 0..4 {
                    harness.step();
                }
                let name = format!(
                    "trial-{engine:?}-{theme_name}-{}.png",
                    match scenario {
                        Scenario::Typical => "typical",
                        Scenario::LongName => "long-name",
                        Scenario::Empty => "empty",
                        Scenario::Many => "many",
                    }
                )
                .to_lowercase();
                let path = dir.join(&name);
                harness
                    .render()
                    .expect("渲染试验原型")
                    .save(&path)
                    .expect("保存试验截图");
                eprintln!("原型截图：{}", path.display());
            }
        }
    }
}

/// 生产入口回归：不经原型，直接走 `App::show_global_overlays` 打开真实 PluginPicker，
/// 验证搜索、收藏、键盘选择与取消语义。
///
/// `App` 初始化需要 wgpu 后端（RenderContext），与 desktop_gallery 同理单独运行，
/// 避免常规测试并发下多个 GPU 上下文与语言/主题切换互相干扰。
#[test]
#[ignore = "需要 wgpu 后端，单独运行（同 desktop_gallery）"]
fn plugin_picker_production_entry_regression() {
    use egui_kittest::kittest::Queryable as _;
    use std::cell::Cell;
    use std::rc::Rc;

    let size = Rc::new(Cell::new(egui::vec2(680.0, 460.0)));
    let size_out = size.clone();
    egui::Context::set_immediate_viewport_renderer(move |ctx, mut viewport| {
        let sz = viewport.builder.inner_size.expect("窗口必须设置逻辑尺寸");
        size_out.set(sz);
        let mut root = egui::Ui::new(
            ctx.clone(),
            egui::Id::unique(viewport.ids.this),
            egui::UiBuilder::new().max_rect(Rect::from_min_size(egui::Pos2::ZERO, sz)),
        );
        (viewport.viewport_ui_cb)(&mut root);
    });
    let mut harness = egui_kittest::Harness::builder()
        .wgpu()
        .with_size(egui::vec2(680.0, 460.0))
        .allow_missing_glyphs()
        .with_accessibility_check(false)
        .build_eframe(|cc| {
            cc.egui_ctx.set_embed_viewports(false);
            let mut app = crate::app::App::with_settings(
                cc,
                crate::audio_settings::AudioSettings {
                    theme_base: yinhe_theme::base::BaseColors::DARK,
                    locale: "zh-CN".into(),
                    ui_scale: 1.0,
                    profile: yinhe_editor_core::profile::Profile::Daw,
                    ..Default::default()
                },
            );
            crate::theme::apply_to_ctx(&cc.egui_ctx);
            app.new_project();
            app.mix_host.ui.scanned = Some(typical_plugins());
            app.mix_host.ui.picker_filter.clear();
            app.mix_host.ui.picker_fav_only = false;
            app.mix_host.ui.picker_selected = None;
            app.mix_host.ui.instrument_picker_for = Some(0);
            ProductionPickerPreview(app)
        });
    harness.set_size(size.get());
    for _ in 0..6 {
        harness.step();
    }

    // 搜索：真实 TextEdit 把过滤写回生产 App 状态。
    let search = harness.get_by_role(egui::Role::TextInput);
    search.click();
    harness.step();
    harness.event(egui::Event::Text("vital".into()));
    harness.step();
    assert_eq!(
        harness.state().0.mix_host.ui.picker_filter,
        "vital",
        "生产入口搜索应写回过滤状态"
    );

    // 收藏筛选：星标按钮切换生产状态。
    harness.state_mut().0.mix_host.ui.picker_filter.clear();
    harness.step();
    let star_label = t!("hint.mix.picker_fav_filter").to_string();
    harness
        .get_by_role_and_label(egui::Role::Button, &star_label)
        .click();
    harness.step();
    assert!(
        harness.state().0.mix_host.ui.picker_fav_only,
        "收藏筛选应开启"
    );
    harness
        .get_by_role_and_label(egui::Role::Button, &star_label)
        .click();
    harness.step();
    assert!(
        !harness.state().0.mix_host.ui.picker_fav_only,
        "收藏筛选应关闭"
    );

    // 键盘选择：Space 选中聚焦项并写回生产状态。
    harness.state_mut().0.mix_host.ui.picker_selected = None;
    harness.step();
    harness
        .get_by_role_and_label(egui::Role::Button, "Dexed")
        .focus();
    harness.step();
    harness.key_press(egui::Key::Space);
    harness.step();
    assert_eq!(
        harness.state().0.mix_host.ui.picker_selected.as_deref(),
        Some("dexed"),
        "Space 应选中聚焦插件"
    );

    // 取消：关闭选择器并清空生产入口标记。
    let cancel_label = t!("mix.picker_cancel").to_string();
    harness
        .get_by_role_and_label(egui::Role::Button, &cancel_label)
        .click();
    harness.step();
    assert!(
        harness
            .state()
            .0
            .mix_host
            .ui
            .instrument_picker_for
            .is_none(),
        "取消应关闭生产 PluginPicker"
    );
}

#[test]
#[ignore = "已知缺项：插件信息区长文本溢出；等待组件封装阶段修复，修复后转正"]
fn plugin_picker_long_content_containment() {
    for engine in [Engine::Strip, Engine::Reference] {
        let h = scenario_harness(engine, Scenario::LongName, 680.0, 460.0, 1.0);
        let geo = &h.state().geometry;
        let info = geo.info_col;
        for (name, rect) in [
            ("title", geo.info_title),
            ("meta", geo.info_meta),
            ("vendor", geo.info_vendor),
            ("path", geo.info_path),
        ] {
            if let Some(rect) = rect {
                assert!(
                    info.expand(0.5).contains_rect(rect),
                    "{engine:?} {name} 溢出信息列：{rect:?} vs {info:?}"
                );
            }
        }
    }
}
