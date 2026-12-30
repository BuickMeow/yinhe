//! 设置窗口布局：纯函数解析窗口/标题栏/侧栏/内容区粗粒度矩形，
//! 右侧各分类统一进入 ScrollArea 渲染既有分类内容（外观与其他分类同一条路径）。

use eframe::egui;
use rust_i18n::t;

use crate::audio_settings::AudioSettings;

use crate::ui_kit::tokens::Tokens;
use crate::ui_kit::typography::TypeStyle;
use crate::ui_kit::{animation, components, controls, typography};

#[derive(Clone, Copy, Debug)]
pub(crate) struct SettingsSlots {
    #[cfg(test)]
    pub window: egui::Rect,
    pub titlebar: egui::Rect,
    pub sidebar: egui::Rect,
    pub content: egui::Rect,
}

/// 解析设置窗口的四块槽位：标题栏固定 32 高，下方左 176 侧栏 + 右侧内容区。
/// 与窗口尺寸线性相关，全部由纯函数计算，不依赖 DOM/约束树。
pub(crate) fn compute_slots(width: f32, height: f32) -> SettingsSlots {
    let window_w = width.max(0.0);
    let window_h = height.max(0.0);
    let titlebar_h = crate::ui_kit::tokens::density::TITLE_BAR_H.min(window_h);
    let body_h = (window_h - titlebar_h).max(0.0);
    let sidebar_w = 176.0_f32.min(window_w);
    let titlebar =
        egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(window_w, titlebar_h));
    let sidebar =
        egui::Rect::from_min_size(egui::pos2(0.0, titlebar_h), egui::vec2(sidebar_w, body_h));
    let content = egui::Rect::from_min_size(
        egui::pos2(sidebar_w, titlebar_h),
        egui::vec2((window_w - sidebar_w).max(0.0), body_h),
    );
    SettingsSlots {
        #[cfg(test)]
        window: egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(window_w, window_h)),
        titlebar,
        sidebar,
        content,
    }
}

fn slot_ui<R>(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    layout: egui::Layout,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    ui.scope_builder(egui::UiBuilder::new().max_rect(rect).layout(layout), add)
        .inner
}

const NAV_ICONS: [egui_material_icons::MaterialIcon; 12] = [
    egui_material_icons::icons::ICON_PALETTE,
    egui_material_icons::icons::ICON_DASHBOARD,
    egui_material_icons::icons::ICON_LANGUAGE,
    egui_material_icons::icons::ICON_SPEAKER,
    egui_material_icons::icons::ICON_FILE_DOWNLOAD,
    egui_material_icons::icons::ICON_EDIT,
    egui_material_icons::icons::ICON_KEYBOARD,
    egui_material_icons::icons::ICON_SAVE,
    egui_material_icons::icons::ICON_LIBRARY_MUSIC,
    egui_material_icons::icons::ICON_GRAPHIC_EQ,
    egui_material_icons::icons::ICON_FOLDER_OPEN,
    egui_material_icons::icons::ICON_SETTINGS,
];

#[derive(Clone, Copy)]
struct SettingsAnimState {
    frame: u64,
    /// 上一帧侧栏实际按 active_tab 绘制的分类。
    tab: usize,
    /// 上一帧右侧内容实际渲染的分类（点击分类可在同帧生效）。
    content_tab: usize,
}

fn anim_key(part: &'static str) -> egui::Id {
    egui::Id::unique(("yinhe_settings_page_anim", part))
}

/// 右侧内容淡入：分类实际变化时从 0 过渡到 1；首次或重新打开直接落到 1。
fn content_fade_opacity(ctx: &egui::Context, tab_changed: bool, reset: bool) -> f32 {
    let id = anim_key("content_fade");
    let state = animation::duration::STATE;
    if reset {
        let _ = animation::animate_f32(ctx, id, 1.0, 0.0, false);
        return animation::animate_f32(ctx, id, 1.0, state, false);
    }
    if tab_changed {
        let _ = animation::animate_f32(ctx, id, 0.0, state, false);
    }
    animation::animate_f32(ctx, id, 1.0, state, true)
}

#[derive(Clone, Copy)]
struct SidebarTransition {
    animate: bool,
    reset: bool,
}

fn draw_sidebar(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    settings: &mut AudioSettings,
    slots: &SettingsSlots,
    active_tab: usize,
    transition: SidebarTransition,
    changed: &mut bool,
) {
    let base = slots.sidebar;
    ui.painter()
        .rect_filled(base, 0.0, tokens.palette.bg_elevated);
    let x = base.min.x + tokens.px(10.0);
    let w = base.width() - tokens.px(20.0);
    let search_rect = egui::Rect::from_min_size(
        egui::pos2(x, base.min.y + tokens.px(8.0)),
        egui::vec2(w, tokens.px(32.0)),
    );
    let mut search = settings.ui_session.settings_search.clone();
    let hint = t!("settings.search_hint").to_string();
    let shortcut_label = crate::shortcuts::search_shortcut_label();
    let resp = slot_ui(
        ui,
        search_rect,
        egui::Layout::top_down(egui::Align::Min),
        |ui| {
            controls::search_field_with_shortcut(
                ui,
                tokens,
                &mut search,
                w / tokens.factor,
                &hint,
                controls::InputShortcut {
                    label: &shortcut_label,
                    key: egui::Key::K,
                },
                "settings_kit_search",
                true,
            )
        },
    );
    if resp.changed() || search != settings.ui_session.settings_search {
        settings.ui_session.settings_search = search;
        *changed = true;
    }

    // 分类导航独立纵向滚动：矮窗或大字号下仍能滚到并点击最后一个分类；
    // 搜索框固定在顶部不随导航滚动。
    let nav_rect = egui::Rect::from_min_max(
        egui::pos2(x, search_rect.max.y + tokens.px(8.0)),
        egui::pos2(base.max.x - tokens.px(10.0), base.max.y),
    );
    if nav_rect.width() <= 0.0 || nav_rect.height() <= 0.0 {
        return;
    }
    let nav_clip = nav_rect.intersect(ui.clip_rect());
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(nav_rect)
            .layout(egui::Layout::top_down(egui::Align::Min)),
        |ui| {
            ui.set_clip_rect(nav_clip);
            ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
            egui::ScrollArea::vertical()
                .id_salt("settings_nav_scroll")
                .auto_shrink([false; 2])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
                    // 选中背景先占位为 Noop，等所有分类项布局完成后回填，
                    // 保证移动背景始终绘制在图标/文字与悬停底色之下。
                    let painter = ui.painter().clone();
                    let indicator_slot = painter.add(egui::Shape::Noop);
                    let mut active_rect = None;
                    for (group_key, cats) in crate::dialogs::settings::CATEGORY_GROUPS.iter() {
                        let title = t!(*group_key).to_string();
                        let title_g = typography::layout_no_wrap(
                            ui.painter(),
                            tokens,
                            TypeStyle::SectionKicker,
                            tokens.palette.text_3,
                            &title,
                        );
                        let title_h = tokens.px(18.0);
                        let width = ui.available_width().max(1.0);
                        let (title_rect, _) = ui
                            .allocate_exact_size(egui::vec2(width, title_h), egui::Sense::hover());
                        ui.painter().galley(
                            egui::pos2(
                                title_rect.min.x + tokens.px(10.0),
                                title_rect.center().y - title_g.size().y * 0.5,
                            ),
                            title_g,
                            tokens.palette.text_3,
                        );
                        for &cat in *cats {
                            let label =
                                t!(crate::dialogs::settings::CATEGORY_KEYS[cat]).to_string();
                            let active = cat == active_tab;
                            let resp = components::nav_item_sized(
                                ui,
                                tokens,
                                NAV_ICONS[cat],
                                &label,
                                active,
                                27.0,
                            );
                            if active {
                                active_rect = Some(resp.rect);
                            }
                            if resp.clicked() && !active {
                                settings.ui_session.settings_tab = cat;
                                *changed = true;
                            }
                        }
                        ui.add_space(tokens.px(4.0));
                    }
                    if let Some(rect) = active_rect {
                        let indicator = if transition.reset {
                            // 重新打开设置页时清掉上次会话可能残留的过渡，直接贴合当前项。
                            let _ = animation::animate_rect(
                                ui.ctx(),
                                anim_key("indicator"),
                                rect,
                                0.0,
                                false,
                            );
                            animation::animate_rect(
                                ui.ctx(),
                                anim_key("indicator"),
                                rect,
                                animation::duration::STATE,
                                false,
                            )
                        } else {
                            animation::animate_rect(
                                ui.ctx(),
                                anim_key("indicator"),
                                rect,
                                animation::duration::STATE,
                                transition.animate,
                            )
                        };
                        let bar = egui::Rect::from_min_size(
                            egui::pos2(indicator.min.x, indicator.min.y + tokens.px(7.0)),
                            egui::vec2(
                                tokens.px(3.0),
                                (indicator.height() - tokens.px(14.0)).max(0.0),
                            ),
                        );
                        painter.set(
                            indicator_slot,
                            egui::Shape::Vec(vec![
                                egui::Shape::rect_filled(
                                    indicator,
                                    tokens.px(8.0),
                                    tokens.palette.accent_soft,
                                ),
                                egui::Shape::rect_filled(
                                    bar,
                                    tokens.px(3.0),
                                    tokens.palette.accent,
                                ),
                            ]),
                        );
                    }
                });
        },
    );
}

/// 绘制设置窗口：纯函数窗口槽位 + UI Kit 侧栏，右侧统一嵌入既有分类内容函数
///（外观页与搜索结果走同一条路径）。
pub(crate) fn show_category_page(
    ui: &mut egui::Ui,
    settings: &mut AudioSettings,
    main_ctx: &egui::Context,
    tokens: &Tokens,
    close: &mut bool,
) -> bool {
    let mut changed = false;
    let window = ui.max_rect();
    let slots = compute_slots(window.width(), window.height());
    ui.painter().rect_filled(window, 0.0, tokens.palette.bg);
    let title = t!("settings.title").to_string();
    slot_ui(
        ui,
        slots.titlebar,
        egui::Layout::top_down(egui::Align::Min),
        |ui| {
            components::dialog_titlebar(ui, tokens, &title, "settings_titlebar", true, close);
        },
    );
    let active_tab = settings.ui_session.settings_tab.min(
        crate::dialogs::settings::CATEGORY_KEYS
            .len()
            .saturating_sub(1),
    );
    settings.ui_session.settings_tab = active_tab;
    // 以根视口帧号判断当前是否为连续绘制：首次或隔帧后重新打开设置页直接落位，
    // 不播放无意义的过渡。同一 active_tab 的普通重绘/滚动只跟随目标矩形，不重播动画。
    let ctx = ui.ctx().clone();
    let frame = ctx.cumulative_frame_nr_for(egui::ViewportId::ROOT);
    let prev = ctx.data(|data| data.get_temp::<SettingsAnimState>(anim_key("state")));
    let continuous =
        prev.is_some_and(|state| state.frame == frame || state.frame.checked_add(1) == Some(frame));
    let sidebar_changed = continuous && prev.is_some_and(|state| state.tab != active_tab);
    let reset_session = !continuous;
    draw_sidebar(
        ui,
        tokens,
        settings,
        &slots,
        active_tab,
        SidebarTransition {
            animate: sidebar_changed,
            reset: reset_session,
        },
        &mut changed,
    );
    // 侧栏点击会在本帧修改 settings_tab；内容同帧切换时也要立刻从透明淡入，
    // 不能等下一帧再重播一次淡入导致先闪一帧全不透明内容。
    let content_tab = settings.ui_session.settings_tab.min(
        crate::dialogs::settings::CATEGORY_KEYS
            .len()
            .saturating_sub(1),
    );
    settings.ui_session.settings_tab = content_tab;
    let content_changed = continuous && prev.is_some_and(|state| state.content_tab != content_tab);
    ctx.data_mut(|data| {
        data.insert_temp(
            anim_key("state"),
            SettingsAnimState {
                frame,
                tab: active_tab,
                content_tab,
            },
        );
    });
    let content_opacity = content_fade_opacity(&ctx, content_changed, reset_session);

    let content_inner = egui::Rect::from_min_max(
        egui::pos2(
            slots.content.min.x + tokens.px(24.0),
            slots.content.min.y + tokens.px(20.0),
        ),
        egui::pos2(
            slots.content.max.x - tokens.px(24.0),
            slots.content.max.y - tokens.px(18.0),
        ),
    );
    let clip = content_inner.intersect(window);
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(content_inner)
            .layout(egui::Layout::top_down(egui::Align::Min)),
        |ui| {
            ui.set_clip_rect(clip);
            ui.set_width(content_inner.width().max(1.0));
            ui.multiply_opacity(content_opacity);
            egui::ScrollArea::vertical()
                .id_salt("settings_kit_content_scroll")
                .auto_shrink([false; 2])
                .show(ui, |ui| {
                    ui.set_width(ui.available_width().max(1.0));
                    ui.spacing_mut().item_spacing.y = tokens.px(8.0);
                    changed |=
                        crate::dialogs::settings::show_search_results(ui, settings, main_ctx);
                });
        },
    );
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::kittest::{NodeT as _, Queryable as _};

    fn anim_harness(tab: usize) -> egui_kittest::Harness<'static, AudioSettings> {
        anim_harness_sized(tab, egui::vec2(840.0, 620.0))
    }

    fn anim_harness_sized(
        tab: usize,
        size: egui::Vec2,
    ) -> egui_kittest::Harness<'static, AudioSettings> {
        let mut settings = AudioSettings::default();
        settings.ui_session.settings_tab = tab;
        settings.ui_session.settings_search.clear();
        egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_step_dt(1.0 / 60.0)
            .with_size(size)
            .build_ui_state(
                |ui, settings: &mut AudioSettings| {
                    let ctx = ui.ctx().clone();
                    let tokens = Tokens::new(&ctx, false);
                    let mut close = false;
                    let _ = show_category_page(ui, settings, &ctx, &tokens, &mut close);
                },
                settings,
            )
    }

    fn visit_shapes(shape: &egui::Shape, f: &mut impl FnMut(&egui::Shape)) {
        f(shape);
        if let egui::Shape::Vec(items) = shape {
            for item in items {
                visit_shapes(item, f);
            }
        }
    }

    fn sidebar_indicator_rect(
        h: &egui_kittest::Harness<'_, AudioSettings>,
        tokens: &Tokens,
    ) -> egui::Rect {
        let mut found = Vec::new();
        for clipped in &h.output().shapes {
            visit_shapes(&clipped.shape, &mut |shape| {
                if let egui::Shape::Rect(rect) = shape
                    && rect.fill == tokens.palette.accent_soft
                    && rect.rect.min.x >= 0.0
                    && rect.rect.max.x <= 176.0
                    && rect.rect.min.y >= 32.0
                {
                    found.push(rect.rect);
                }
            });
        }
        assert_eq!(found.len(), 1, "侧栏应只绘制一个选中背景：{found:?}");
        found[0]
    }

    fn content_text_max_alpha(h: &egui_kittest::Harness<'_, AudioSettings>) -> u8 {
        let mut max_alpha = 0;
        for clipped in &h.output().shapes {
            visit_shapes(&clipped.shape, &mut |shape| {
                if let egui::Shape::Text(text) = shape
                    && text.pos.x >= 200.0
                    && text.pos.y >= 52.0
                {
                    max_alpha = max_alpha.max(text.fallback_color.a());
                }
            });
        }
        max_alpha
    }

    fn content_rect_max_alpha(h: &egui_kittest::Harness<'_, AudioSettings>) -> u8 {
        let mut max_alpha = 0;
        for clipped in &h.output().shapes {
            visit_shapes(&clipped.shape, &mut |shape| {
                if let egui::Shape::Rect(rect) = shape
                    && rect.rect.min.x >= 200.0
                    && rect.rect.max.x <= 816.0
                    && rect.rect.min.y >= 52.0
                    && rect.rect.max.y <= 602.0
                {
                    max_alpha = max_alpha.max(rect.fill.a());
                }
            });
        }
        max_alpha
    }

    fn assert_rect_close(actual: egui::Rect, expected: egui::Rect, ctx: &str) {
        assert!(
            (actual.min - expected.min).length() < 0.5
                && (actual.max - expected.max).length() < 0.5,
            "{ctx}：actual={actual:?} expected={expected:?}"
        );
    }

    #[test]
    fn settings_slots_adapt_to_width() {
        for width in [840.0f32, 720.0, 600.0] {
            let slots = compute_slots(width, 620.0);
            assert_eq!(slots.window.width(), width);
            assert_eq!(
                slots.titlebar.height(),
                crate::ui_kit::tokens::density::TITLE_BAR_H
            );
            assert_eq!(slots.sidebar.width(), 176.0);
            assert_eq!(slots.sidebar.min.x, 0.0);
            assert_eq!(slots.content.min.x, 176.0);
            assert_eq!(slots.content.max.x, width);
        }
    }

    #[test]
    fn settings_search_shortcut_aligns_with_input_and_focuses_it() {
        use egui_kittest::kittest::Queryable;

        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(egui::vec2(840.0, 620.0))
            .build_ui_state(
                |ui, settings: &mut AudioSettings| {
                    let ctx = ui.ctx().clone();
                    let tokens = Tokens::new(&ctx, false);
                    let mut close = false;
                    let _ = show_category_page(ui, settings, &ctx, &tokens, &mut close);
                },
                AudioSettings::default(),
            );
        h.run();
        h.run();
        let hint = t!("settings.search_hint").to_string();
        let input = h.get_by_role_and_label(egui::Role::TextInput, hint.as_str());
        let input_rect = input.rect();
        let shortcut_label = crate::shortcuts::search_shortcut_label();
        let mut shortcut_rect = None;
        fn find_text(shape: &egui::Shape, text: &str, rect: &mut Option<egui::Rect>) {
            match shape {
                egui::Shape::Text(t) if t.galley.text() == text => {
                    *rect = Some(egui::Rect::from_min_size(t.pos, t.galley.size()));
                }
                egui::Shape::Vec(items) => {
                    for item in items {
                        find_text(item, text, rect);
                    }
                }
                _ => {}
            }
        }
        for clipped in &h.output().shapes {
            find_text(&clipped.shape, &shortcut_label, &mut shortcut_rect);
        }
        let shortcut_rect = shortcut_rect.expect("设置侧栏应绘制平台搜索快捷键");
        assert!(
            (shortcut_rect.center().y - input_rect.center().y).abs() < 0.5,
            "设置侧栏快捷键应与控件中心对齐：shortcut={shortcut_rect:?} input={input_rect:?}"
        );
        assert!(!input.is_focused());
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::K);
        h.step();
        h.step();
        assert!(
            h.get_by_role_and_label(egui::Role::TextInput, hint.as_str())
                .is_focused(),
            "设置侧栏按平台搜索快捷键应聚焦搜索框"
        );
    }

    #[test]
    fn nav_indicator_animates_between_categories_while_content_fades_in() {
        let mut h = anim_harness(0);
        h.step();
        let tokens = Tokens::new(&h.ctx, false);
        let label0 = t!(crate::dialogs::settings::CATEGORY_KEYS[0]).to_string();
        let label1 = t!(crate::dialogs::settings::CATEGORY_KEYS[1]).to_string();
        let item0 = h.get_by_role_and_label(egui::Role::Button, &label0).rect();
        assert_rect_close(
            sidebar_indicator_rect(&h, &tokens),
            item0,
            "首次打开侧栏选中背景应直接贴合当前分类",
        );
        assert_eq!(
            content_text_max_alpha(&h),
            255,
            "首次打开右侧内容应完全不透明"
        );

        h.state_mut().ui_session.settings_tab = 1;
        h.step();
        assert_rect_close(
            sidebar_indicator_rect(&h, &tokens),
            item0,
            "分类变化的起始帧应从旧分类背景开始移动",
        );
        assert_eq!(
            content_text_max_alpha(&h),
            0,
            "分类切换首帧内容淡入应从透明开始"
        );
        let slider_label = t!("settings.appearance.ui_scale").to_string();
        assert!(
            h.query_by_role_and_label(egui::Role::Slider, &slider_label)
                .is_some(),
            "淡入首帧右侧控件仍应保留可访问性树"
        );
        assert_eq!(
            h.get_by_role_and_label(egui::Role::Button, &label1)
                .accesskit_node()
                .toggled(),
            Some(egui::accesskit::Toggled::True),
            "新分类按钮应保留选中可访问状态"
        );

        h.step();
        let item1 = h.get_by_role_and_label(egui::Role::Button, &label1).rect();
        let mid = sidebar_indicator_rect(&h, &tokens);
        assert!(
            mid.min.y > item0.min.y + 0.5 && mid.min.y < item1.min.y - 0.5,
            "过渡中途选中背景应在旧/新分类之间：old={item0:?} mid={mid:?} new={item1:?}"
        );
        let mid_text_alpha = content_text_max_alpha(&h);
        let mid_rect_alpha = content_rect_max_alpha(&h);
        assert!(
            mid_text_alpha > 0 && mid_text_alpha < 255,
            "过渡中内容文本应处于半透明淡入：{mid_text_alpha}"
        );
        assert!(
            mid_rect_alpha > 0 && mid_rect_alpha < 255,
            "过渡中内容子控件应随文本一起淡入：{mid_rect_alpha}"
        );
        assert!(
            h.query_by_role_and_label(egui::Role::Slider, &slider_label)
                .is_some(),
            "淡入过程中右侧控件仍应可被读屏查询"
        );

        for _ in 0..12 {
            h.step();
        }
        assert_rect_close(
            sidebar_indicator_rect(&h, &tokens),
            item1,
            "过渡结束后选中背景应精确贴合新分类",
        );
        assert_eq!(
            content_text_max_alpha(&h),
            255,
            "过渡结束后内容文本应完全不透明"
        );
        assert_eq!(
            content_rect_max_alpha(&h),
            255,
            "过渡结束后内容子控件应完全恢复不透明"
        );

        // 同一 active_tab 的普通重绘不重播位移与淡入。
        h.step();
        h.step();
        assert_rect_close(
            sidebar_indicator_rect(&h, &tokens),
            item1,
            "普通重绘不应重播选中背景移动",
        );
        assert_eq!(content_text_max_alpha(&h), 255, "普通重绘不应重播内容淡入");
    }

    #[test]
    fn reopen_after_gap_snaps_indicator_and_skips_content_fade() {
        use std::cell::Cell;
        use std::rc::Rc;

        let show = Rc::new(Cell::new(true));
        let show_cb = show.clone();
        let mut settings = AudioSettings::default();
        settings.ui_session.settings_tab = 0;
        settings.ui_session.settings_search.clear();
        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_step_dt(1.0 / 60.0)
            .with_size(egui::vec2(840.0, 620.0))
            .build_ui_state(
                move |ui, settings: &mut AudioSettings| {
                    if !show_cb.get() {
                        return;
                    }
                    let ctx = ui.ctx().clone();
                    let tokens = Tokens::new(&ctx, false);
                    let mut close = false;
                    let _ = show_category_page(ui, settings, &ctx, &tokens, &mut close);
                },
                settings,
            );
        h.step();
        let tokens = Tokens::new(&h.ctx, false);
        let label0 = t!(crate::dialogs::settings::CATEGORY_KEYS[0]).to_string();
        let item0 = h.get_by_role_and_label(egui::Role::Button, &label0).rect();
        assert_rect_close(
            sidebar_indicator_rect(&h, &tokens),
            item0,
            "首次打开应直接贴合",
        );

        // 先进入一次过渡中段，再隐藏设置页若干帧。
        h.state_mut().ui_session.settings_tab = 1;
        h.step();
        h.step();
        show.set(false);
        h.step();
        h.step();

        // 关闭期间分类也变了：重新打开应直接落位、不播放淡入。
        h.state_mut().ui_session.settings_tab = 2;
        show.set(true);
        h.step();
        let label2 = t!(crate::dialogs::settings::CATEGORY_KEYS[2]).to_string();
        let item2 = h.get_by_role_and_label(egui::Role::Button, &label2).rect();
        assert_rect_close(
            sidebar_indicator_rect(&h, &tokens),
            item2,
            "重新打开设置页时选中背景应直接贴合当前分类",
        );
        assert_eq!(
            content_text_max_alpha(&h),
            255,
            "重新打开设置页时右侧内容不应重新淡入"
        );
        assert_eq!(
            content_rect_max_alpha(&h),
            255,
            "重新打开设置页时子控件不应重新淡入"
        );
    }

    #[test]
    fn nav_click_starts_same_frame_fade_without_flashing_opaque() {
        let mut h = anim_harness(0);
        h.step();
        let tokens = Tokens::new(&h.ctx, false);
        let label0 = t!(crate::dialogs::settings::CATEGORY_KEYS[0]).to_string();
        let label1 = t!(crate::dialogs::settings::CATEGORY_KEYS[1]).to_string();
        let item0 = h.get_by_role_and_label(egui::Role::Button, &label0).rect();

        // click 队列会依次处理悬停、按下、松开三帧；松开帧完成切换。
        h.get_by_role_and_label(egui::Role::Button, &label1).click();
        h.step();
        assert_eq!(h.state().ui_session.settings_tab, 1);
        assert_eq!(
            content_text_max_alpha(&h),
            0,
            "点击切换的分类内容应在同一帧从透明开始淡入，不能先全不透明闪一帧"
        );
        assert_rect_close(
            sidebar_indicator_rect(&h, &tokens),
            item0,
            "点击帧侧栏选中背景仍在旧分类，下一帧开始移动",
        );

        h.step();
        let mid_text_alpha = content_text_max_alpha(&h);
        assert!(
            mid_text_alpha > 0 && mid_text_alpha < 255,
            "点击后下一帧内容应处于淡入中间值：{mid_text_alpha}"
        );
        assert_rect_close(
            sidebar_indicator_rect(&h, &tokens),
            item0,
            "点击后移动动画首帧从旧分类出发",
        );

        h.step();
        let item1 = h.get_by_role_and_label(egui::Role::Button, &label1).rect();
        let mid_indicator = sidebar_indicator_rect(&h, &tokens);
        assert!(
            mid_indicator.min.y > item0.min.y + 0.5 && mid_indicator.min.y < item1.min.y - 0.5,
            "点击后选中背景应处于旧/新分类之间：old={item0:?} mid={mid_indicator:?} new={item1:?}"
        );

        for _ in 0..12 {
            h.step();
        }
        assert_rect_close(
            sidebar_indicator_rect(&h, &tokens),
            item1,
            "点击切换结束后选中背景应贴合新分类",
        );
        assert_eq!(content_text_max_alpha(&h), 255);
    }

    #[test]
    fn sidebar_indicator_follows_selected_item_while_scrolling() {
        let mut h = anim_harness_sized(1, egui::vec2(840.0, 300.0));
        h.step();
        let tokens = Tokens::new(&h.ctx, false);
        let label1 = t!(crate::dialogs::settings::CATEGORY_KEYS[1]).to_string();
        let before = h.get_by_role_and_label(egui::Role::Button, &label1).rect();
        assert_rect_close(
            sidebar_indicator_rect(&h, &tokens),
            before,
            "滚动前选中背景应贴合选中分类",
        );

        h.hover_at(egui::pos2(88.0, 200.0));
        h.step();
        for _ in 0..2 {
            h.event(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, -40.0),
                modifiers: egui::Modifiers::NONE,
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
            });
            h.step();
        }
        let after = h.get_by_role_and_label(egui::Role::Button, &label1).rect();
        assert!(
            after.min.y < before.min.y - 1.0,
            "侧栏导航应已向下滚动：before={before:?} after={after:?}"
        );
        assert_rect_close(
            sidebar_indicator_rect(&h, &tokens),
            after,
            "侧栏滚动时选中背景应即时跟随选中项，不能停在旧坐标",
        );
        assert_eq!(
            content_text_max_alpha(&h),
            255,
            "侧栏滚动属于同一 active_tab 的普通重绘，不应重播内容淡入"
        );
    }
}
