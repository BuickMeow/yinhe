//! 自定义顶部栏大号模态：顶部栏作为真实实时预览，遮罩从顶部栏下方开始。
//!
//! 弹窗直接读写 `settings.top_bar`（唯一布局数据源）：勾选/取消、拖动排序、
//! 右键移除都与其他入口同步；取消/Esc/点击遮罩恢复打开前快照，完成后保存。

use eframe::egui;
use rust_i18n::t;

use yinhe_editor_core::audio_settings::top_bar::{TopBarIsland, TopBarLayout};

use super::top_bar_registry::{TopBarAction, all_registry_items};
use crate::audio_settings::AudioSettings;
use crate::ui_kit::Tokens;
use crate::ui_kit::controls::{self, ButtonKind};

pub(crate) const HOVER_FROM_BAR_ID: &str = "top_bar_hover_from_bar";
pub(crate) const HOVER_FROM_MODAL_ID: &str = "top_bar_hover_from_modal";
const MODAL_ID: &str = "yinhe_top_bar_customize_modal";

/// 打开自定义顶部栏（记录取消恢复快照）。
pub(crate) fn open(settings: &mut AudioSettings) {
    settings.ui_session.show_top_bar_customize = true;
    settings.ui_session.top_bar_customize_original = Some(settings.top_bar.items.clone());
    settings.ui_session.top_bar_customize_search.clear();
}

/// 关闭并恢复打开前布局（取消 / Esc / 点击遮罩）。
pub(crate) fn cancel(settings: &mut AudioSettings) {
    if let Some(original) = settings.ui_session.top_bar_customize_original.take() {
        settings.top_bar = TopBarLayout { items: original };
    }
    settings.ui_session.show_top_bar_customize = false;
    settings.ui_session.top_bar_customize_search.clear();
}

/// 关闭并保存当前布局（完成）。
pub(crate) fn commit(settings: &mut AudioSettings) {
    settings.ui_session.top_bar_customize_original = None;
    settings.ui_session.show_top_bar_customize = false;
    settings.ui_session.top_bar_customize_search.clear();
    settings.save();
}

fn hover_id(key: &str) -> egui::Id {
    egui::Id::unique(key)
}

/// 读取当前指针悬停的顶部栏项（来自顶部栏或弹窗，供双向高亮）。
pub(crate) fn hovered_item(ctx: &egui::Context, from_bar: bool) -> Option<String> {
    let id = egui::Id::unique(if from_bar {
        HOVER_FROM_BAR_ID
    } else {
        HOVER_FROM_MODAL_ID
    });
    ctx.data(|d| d.get_temp::<Option<String>>(id)).flatten()
}

/// 记录顶部栏悬停项（顶部栏每帧在绘制后调用）。
pub(crate) fn set_hovered_from_bar(ctx: &egui::Context, id: Option<String>) {
    ctx.data_mut(|d| d.insert_temp(hover_id(HOVER_FROM_BAR_ID), id));
}

fn set_hovered_from_modal(ctx: &egui::Context, id: Option<String>) {
    ctx.data_mut(|d| d.insert_temp(hover_id(HOVER_FROM_MODAL_ID), id));
}

/// 显示自定义顶部栏模态；返回 true 表示本帧关闭了弹窗。
pub(crate) fn show(ctx: &egui::Context, settings: &mut AudioSettings) -> bool {
    if !settings.ui_session.show_top_bar_customize {
        return false;
    }
    if settings.ui_session.top_bar_customize_original.is_none() {
        settings.ui_session.top_bar_customize_original = Some(settings.top_bar.items.clone());
    }
    let modal_id = egui::Id::unique(MODAL_ID);
    crate::view_interaction::modal_input::lock_application(ctx, modal_id);
    set_hovered_from_modal(ctx, None);

    let dark = crate::theme::dark_mode();
    let tokens = Tokens::new(ctx, dark);
    let screen = ctx.content_rect();
    let top_h = crate::chrome::title_bar::TITLE_BAR_HEIGHT + crate::theme::ACTION_BAR_H;
    let below = egui::Rect::from_min_max(
        egui::pos2(screen.min.x, (screen.min.y + top_h).min(screen.max.y)),
        screen.max,
    );

    // ── 遮罩：从顶部栏下方开始，顶部栏保持正常亮度与交互 ──
    let backdrop_id = modal_id.with("backdrop");
    let backdrop_resp = egui::Area::new(backdrop_id)
        .order(egui::Order::Foreground)
        .fixed_pos(below.min)
        .constrain(false)
        .show(ctx, |ui| {
            let (rect, resp) = ui.allocate_exact_size(below.size(), egui::Sense::click());
            ui.painter()
                .rect_filled(rect, 0.0, crate::chrome::modal::backdrop_color(dark));
            resp
        })
        .inner;
    let clicked_backdrop = backdrop_resp.clicked();
    if backdrop_resp.contains_pointer() {
        // 遮罩显示手型 / 普通指针，避免透出底层控件光标。
        if ctx.input(|i| i.pointer.any_down()) {
            ctx.set_cursor_icon(egui::CursorIcon::Default);
        }
    }

    let margin = tokens.px(24.0);
    let max_w = (below.width() - margin * 2.0).max(280.0);
    let max_h = (below.height() - margin * 2.0).max(220.0);
    let panel_w = tokens.px(760.0).min(max_w);
    let panel_h = tokens.px(560.0).min(max_h);
    let panel_pos = egui::pos2(
        below.center().x - panel_w * 0.5,
        (below.center().y - panel_h * 0.5).max(below.min.y + 4.0),
    );

    let mut done_clicked = false;
    let mut cancel_clicked = false;
    let mut draft = settings.top_bar.clone();
    let search_hint = t!("top_bar.customize.search").to_string();
    let title_text = t!("top_bar.customize.title").to_string();
    let restore_label = t!("top_bar.customize.restore_default").to_string();
    let cancel_label = t!("common.cancel").to_string();
    let done_label = t!("top_bar.customize.done").to_string();
    let from_bar_hover = hovered_item(ctx, true);

    let panel_resp = egui::Area::new(modal_id.with("panel"))
        .order(egui::Order::Tooltip)
        .fixed_pos(panel_pos)
        .movable(false)
        .constrain(false)
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(crate::theme::island_bg())
                .corner_radius(egui::CornerRadius::same(
                    crate::theme::ISLAND_RADIUS.round() as u8,
                ))
                .stroke(egui::Stroke::NONE)
                .shadow(egui::Shadow {
                    offset: [0, 6],
                    blur: 18,
                    spread: 0,
                    color: egui::Color32::from_black_alpha(if dark { 72 } else { 36 }),
                })
                .inner_margin(egui::Margin::same(tokens.px(18.0) as i8))
                .show(ui, |ui| {
                    let inner_w = panel_w - tokens.px(36.0);
                    let inner_h = panel_h - tokens.px(36.0);
                    ui.allocate_ui_with_layout(
                        egui::vec2(inner_w, inner_h),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.set_width(inner_w);
                            ui.set_height(inner_h);
                            ui.spacing_mut().item_spacing.y = 0.0;

                            // ── 固定标题区：整窗几何居中 ──
                            let header_h = tokens.px(28.0);
                            ui.allocate_ui_with_layout(
                                egui::vec2(inner_w, header_h),
                                egui::Layout::centered_and_justified(egui::Direction::LeftToRight),
                                |ui| {
                                    ui.label(
                                        egui::RichText::new(title_text)
                                            .size(crate::scaling::scaled_font(
                                                ui.ctx(),
                                                crate::theme::SUB_TITLE_FONT,
                                            ))
                                            .strong()
                                            .color(crate::theme::text_primary()),
                                    );
                                },
                            );
                            ui.add_space(tokens.px(12.0));

                            // ── 搜索框 ──
                            let search_h = crate::widgets::control::h(ui.ctx());
                            let mut search = settings.ui_session.top_bar_customize_search.clone();
                            controls::search_field(
                                ui,
                                &tokens,
                                &mut search,
                                inner_w / tokens.factor,
                                &search_hint,
                                "top_bar_customize_search",
                                true,
                            );
                            if search != settings.ui_session.top_bar_customize_search {
                                settings.ui_session.top_bar_customize_search = search;
                                ui.ctx().request_repaint();
                            }
                            ui.add_space(tokens.px(8.0));

                            let footer_h = crate::widgets::control::h(ui.ctx());
                            let body_h = (inner_h
                                - header_h
                                - tokens.px(12.0)
                                - search_h
                                - tokens.px(8.0)
                                - footer_h
                                - tokens.px(12.0))
                            .max(80.0);

                            // ── 可滚动正文：按功能分类列出全部可固定动作 ──
                            let query = settings
                                .ui_session
                                .top_bar_customize_search
                                .trim()
                                .to_lowercase();
                            let matches_query = |action: TopBarAction| {
                                query.is_empty()
                                    || action.label().to_lowercase().contains(&query)
                                    || action.top_bar_id().contains(&query)
                            };
                            let mut any_item = false;
                            egui::ScrollArea::vertical()
                                .id_salt("top_bar_customize_scroll")
                                .max_height(body_h)
                                .auto_shrink([false, false])
                                .show(ui, |ui| {
                                    ui.set_width(inner_w);
                                    let row_h = crate::widgets::control::h(ui.ctx());
                                    ui.spacing_mut().item_spacing.y = tokens.px(2.0);
                                    for island in TopBarIsland::ALL {
                                        let items: Vec<TopBarAction> = all_registry_items()
                                            .into_iter()
                                            .filter(|a| a.island() == island && matches_query(*a))
                                            .collect();
                                        if items.is_empty() {
                                            continue;
                                        }
                                        any_item = true;
                                        ui.add_space(tokens.px(6.0));
                                        ui.horizontal(|ui| {
                                            ui.add_space(tokens.px(4.0));
                                            ui.label(
                                                egui::RichText::new(
                                                    t!(island.title_key()).to_string(),
                                                )
                                                .size(crate::theme::SMALL_LABEL_FONT)
                                                .color(crate::theme::text_secondary()),
                                            );
                                        });
                                        ui.add_space(tokens.px(2.0));
                                        for action in items {
                                            let id = action.top_bar_id();
                                            let row_top = ui.cursor().min;
                                            let hovered_from_bar =
                                                from_bar_hover.as_deref() == Some(id);
                                            if hovered_from_bar {
                                                ui.painter().rect_filled(
                                                    egui::Rect::from_min_size(
                                                        row_top,
                                                        egui::vec2(inner_w, row_h),
                                                    ),
                                                    4.0,
                                                    crate::theme::accent_soft(),
                                                );
                                            }
                                            let icon_color = crate::theme::text_secondary();
                                            let mut checked = draft.contains(id);
                                            let mut row_rect = egui::Rect::NOTHING;
                                            ui.horizontal(|ui| {
                                                ui.set_min_height(row_h);
                                                let icon_resp = ui.label(
                                                    action
                                                        .icon()
                                                        .rich_text()
                                                        .size(crate::theme::ICON_FONT)
                                                        .color(icon_color),
                                                );
                                                ui.add_space(tokens.px(6.0));
                                                let cb = crate::ui_kit::compat::checkbox(
                                                    ui,
                                                    &mut checked,
                                                    action.label(),
                                                );
                                                row_rect = icon_resp.rect.union(cb.rect);
                                                if checked != draft.contains(id) {
                                                    draft.toggle(id);
                                                }
                                            });
                                            let row_rect = egui::Rect::from_min_size(
                                                row_top,
                                                egui::vec2(inner_w, row_h),
                                            );
                                            if ui.rect_contains_pointer(row_rect) {
                                                set_hovered_from_modal(ctx, Some(id.to_string()));
                                            }
                                            let _ = row_rect;
                                        }
                                    }
                                    if !any_item {
                                        ui.add_space(tokens.px(12.0));
                                        ui.label(
                                            egui::RichText::new(t!("common.none").to_string())
                                                .color(crate::theme::text_secondary()),
                                        );
                                    }
                                    ui.add_space(tokens.px(4.0));
                                });

                            // ── 固定底部操作区：恢复默认靠左，取消/完成靠右 ──
                            ui.add_space(tokens.px(12.0));
                            ui.allocate_ui_with_layout(
                                egui::vec2(inner_w, footer_h),
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    if controls::button(
                                        ui,
                                        &tokens,
                                        &restore_label,
                                        ButtonKind::Ghost,
                                        true,
                                    )
                                    .clicked()
                                    {
                                        draft = TopBarLayout::default();
                                    }
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if controls::button(
                                                ui,
                                                &tokens,
                                                &done_label,
                                                ButtonKind::Primary,
                                                true,
                                            )
                                            .clicked()
                                            {
                                                done_clicked = true;
                                            }
                                            ui.add_space(tokens.px(8.0));
                                            if controls::button(
                                                ui,
                                                &tokens,
                                                &cancel_label,
                                                ButtonKind::Ghost,
                                                true,
                                            )
                                            .clicked()
                                            {
                                                cancel_clicked = true;
                                            }
                                        },
                                    );
                                },
                            );
                        },
                    );
                });
        });

    let _ = panel_resp;
    settings.top_bar = draft;
    let escape = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
    if done_clicked {
        commit(settings);
        return true;
    }
    if cancel_clicked || clicked_backdrop || escape {
        cancel(settings);
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::kittest::Queryable as _;

    #[test]
    fn checkbox_updates_layout_live_and_cancel_restores_snapshot() {
        let mut settings = AudioSettings::default();
        let initial = settings.top_bar.clone();
        open(&mut settings);
        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(egui::vec2(900.0, 700.0))
            .build_ui_state(
                |ui, state: &mut AudioSettings| {
                    show(ui.ctx(), state);
                },
                settings,
            );
        h.step();
        h.step();
        let save_label = t!(crate::chrome::menu_actions::FileAction::Save.label_key()).to_string();
        h.get_by_label(save_label.as_str()).click();
        h.step();
        assert!(
            h.state().top_bar.contains("file.save"),
            "勾选应立即写入统一布局"
        );
        assert!(
            h.query_by_label(t!("top_bar.customize.title").as_ref())
                .is_some(),
            "弹窗打开时有居中标题"
        );
        h.get_by_label(t!("common.cancel").as_ref()).click();
        h.step();
        assert!(!h.state().ui_session.show_top_bar_customize);
        assert_eq!(h.state().top_bar, initial, "取消应恢复打开前布局");
    }

    #[test]
    fn restore_default_and_escape_cancel() {
        let mut settings = AudioSettings::default();
        settings.top_bar.items = vec!["file.save".into()];
        let initial = settings.top_bar.clone();
        open(&mut settings);
        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(egui::vec2(900.0, 700.0))
            .build_ui_state(
                |ui, state: &mut AudioSettings| {
                    show(ui.ctx(), state);
                },
                settings,
            );
        h.step();
        h.step();
        h.get_by_label(t!("top_bar.customize.restore_default").as_ref())
            .click();
        h.step();
        assert_eq!(
            h.state().top_bar,
            TopBarLayout::default(),
            "恢复默认立即反映到实时预览"
        );
        h.key_press(egui::Key::Escape);
        h.step();
        assert!(!h.state().ui_session.show_top_bar_customize);
        assert_eq!(h.state().top_bar, initial, "Esc 取消恢复快照");
    }
}
