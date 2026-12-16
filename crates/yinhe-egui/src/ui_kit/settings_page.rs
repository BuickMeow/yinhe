//! 设置窗口布局：纯函数解析窗口/标题栏/侧栏/内容区粗粒度矩形，
//! 右侧各分类统一进入 ScrollArea 渲染既有分类内容（外观与其他分类同一条路径）。

use eframe::egui;
use rust_i18n::t;

use crate::audio_settings::AudioSettings;

use super::controls;
use super::tokens::Tokens;
use super::typography::TypeStyle;
use super::{components, typography};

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

const NAV_ICONS: [egui_material_icons::MaterialIcon; 11] = [
    egui_material_icons::icons::ICON_PALETTE,
    egui_material_icons::icons::ICON_DASHBOARD,
    egui_material_icons::icons::ICON_LANGUAGE,
    egui_material_icons::icons::ICON_SPEAKER,
    egui_material_icons::icons::ICON_FILE_DOWNLOAD,
    egui_material_icons::icons::ICON_EDIT,
    egui_material_icons::icons::ICON_KEYBOARD,
    egui_material_icons::icons::ICON_SAVE,
    egui_material_icons::icons::ICON_LIBRARY_MUSIC,
    egui_material_icons::icons::ICON_FOLDER_OPEN,
    egui_material_icons::icons::ICON_SETTINGS,
];

fn draw_sidebar(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    settings: &mut AudioSettings,
    slots: &SettingsSlots,
    active_tab: usize,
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
    let resp = slot_ui(
        ui,
        search_rect,
        egui::Layout::top_down(egui::Align::Min),
        |ui| {
            controls::search_field(
                ui,
                tokens,
                &mut search,
                w / tokens.factor,
                &hint,
                "settings_kit_search",
                true,
            )
        },
    );
    if resp.changed() || search != settings.ui_session.settings_search {
        settings.ui_session.settings_search = search;
        *changed = true;
    }
    let kbd = typography::layout_no_wrap(
        ui.painter(),
        tokens,
        TypeStyle::Micro,
        tokens.palette.text_3,
        "⌘K",
    );
    ui.painter().galley(
        egui::pos2(
            search_rect.max.x - tokens.px(10.0) - kbd.size().x,
            search_rect.center().y - kbd.size().y * 0.5,
        ),
        kbd,
        tokens.palette.text_3,
    );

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
                        let (title_rect, _) = ui.allocate_exact_size(
                            egui::vec2(width, title_h),
                            egui::Sense::hover(),
                        );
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
                            if resp.clicked() && !active {
                                settings.ui_session.settings_tab = cat;
                                *changed = true;
                            }
                        }
                        ui.add_space(tokens.px(4.0));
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
    draw_sidebar(ui, tokens, settings, &slots, active_tab, &mut changed);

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
}
