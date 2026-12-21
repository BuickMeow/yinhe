//! 两版原型的共用控件绘制与布局入口。

use super::slots::reference_slots;
use super::{BUILTIN_ID, Engine, Geometry, Metrics, PickerItem, TrialState, list_tops, scaled};
use crate::mix::plugin_instance::PluginEntry;
use crate::mix::strip::PickerTab;
use eframe::egui;
use egui::Rect;
use rust_i18n::t;

fn frame_child<R>(
    ui: &mut egui::Ui,
    rect: Rect,
    layout: egui::Layout,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(layout));
    child.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
    add(&mut child)
}

fn tabs() -> [PickerTab; 4] {
    [
        PickerTab::All,
        PickerTab::Instrument,
        PickerTab::Effect,
        PickerTab::Extension,
    ]
}

fn tab_icon(tab: PickerTab) -> egui_material_icons::MaterialIcon {
    use egui_material_icons::icons::*;
    match tab {
        PickerTab::All => ICON_APPS,
        PickerTab::Instrument => ICON_PIANO,
        PickerTab::Effect => ICON_GRADIENT,
        PickerTab::Extension => ICON_EXTENSION,
    }
}

fn tab_label(tab: PickerTab) -> String {
    match tab {
        PickerTab::All => t!("mix.picker_tab_all").to_string(),
        PickerTab::Instrument => t!("mix.picker_tab_instrument").to_string(),
        PickerTab::Effect => t!("mix.picker_tab_effect").to_string(),
        PickerTab::Extension => t!("mix.picker_tab_extension").to_string(),
    }
}

fn paint_tab_button_content(
    ui: &mut egui::Ui,
    state: &mut TrialState,
    geo: &mut Geometry,
    index: usize,
) -> (egui::Response, PickerTab) {
    let tab = tabs()[index];
    let selected = state.tab == tab;
    let ctx = ui.ctx().clone();
    let color = if selected {
        crate::theme::accent_active()
    } else {
        crate::theme::text_label()
    };
    let tint =
        yinhe_theme::egui_colors::mix(crate::theme::app_bg(), crate::theme::accent_active(), 0.16);
    let sel_bg = selected.then_some(tint);
    let m = state.metrics;
    let resp = ui
        .push_id(("picker_tab", tab as usize), |ui| {
            crate::widgets::flat::flat_button_filled_ghost(
                ui,
                tab_icon(tab)
                    .rich_text()
                    .size(scaled(&ctx, 18.0))
                    .color(color),
                egui::vec2(m.tab_btn, m.tab_btn),
                sel_bg,
                true,
            )
        })
        .inner
        .on_hover_text(tab_label(tab));
    if geo.tabs.len() <= index {
        geo.tabs.resize(index + 1, Rect::NOTHING);
    }
    geo.tabs[index] = resp.rect;
    (resp, tab)
}

fn paint_tabs_flow(ui: &mut egui::Ui, state: &mut TrialState, geo: &mut Geometry, rect: Rect) {
    let m = state.metrics;
    frame_child(
        ui,
        rect,
        egui::Layout::top_down(egui::Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.y = m.tab_gap;
            ui.add_space(m.tab_pad_top);
            let mut clicked = None;
            for index in 0..tabs().len() {
                let (resp, tab) = paint_tab_button_content(ui, state, geo, index);
                if resp.clicked() {
                    clicked = Some(tab);
                }
            }
            if let Some(tab) = clicked {
                state.tab = tab;
                state.selected = None;
            }
        },
    );
}

fn paint_tab_button(
    ui: &mut egui::Ui,
    state: &mut TrialState,
    geo: &mut Geometry,
    index: usize,
    rect: Rect,
) {
    let (resp, tab) = frame_child(ui, rect, egui::Layout::top_down(egui::Align::Min), |ui| {
        paint_tab_button_content(ui, state, geo, index)
    });
    if resp.clicked() {
        state.tab = tab;
        state.selected = None;
    }
}

fn paint_search_input(ui: &mut egui::Ui, state: &mut TrialState, geo: &mut Geometry, rect: Rect) {
    frame_child(ui, rect, egui::Layout::top_down(egui::Align::Min), |ui| {
        let start = ui.next_widget_position();
        let width = ui.available_width().max(1.0);
        let search_resp = crate::ui_kit::compat::control_text_input(
            ui,
            &mut state.filter,
            width,
            "trial_picker_search",
            Some(&t!("mix.search")),
        );
        geo.search = Rect::from_min_size(start, egui::vec2(width, state.metrics.search_h));
        search_resp.on_hover_text(t!("hint.mix.picker_search"));
    });
}

fn paint_star_button(ui: &mut egui::Ui, state: &mut TrialState, geo: &mut Geometry, rect: Rect) {
    let m = state.metrics;
    frame_child(ui, rect, egui::Layout::top_down(egui::Align::Min), |ui| {
        let fav_only = state.fav_only;
        let (icon, color) = if fav_only {
            (
                egui_material_icons::icons::ICON_STAR,
                crate::theme::warning_gold(),
            )
        } else {
            (
                egui_material_icons::icons::ICON_STAR.outlined(),
                crate::theme::text_secondary(),
            )
        };
        let star_resp = crate::widgets::flat::flat_button_filled_ghost(
            ui,
            icon.rich_text().size(crate::theme::ICON_FONT).color(color),
            egui::vec2(m.star_w, m.search_h),
            None,
            true,
        )
        .on_hover_text(t!("hint.mix.picker_fav_filter"))
        .accessible_name(t!("hint.mix.picker_fav_filter"));
        geo.star = star_resp.rect;
        if star_resp.clicked() {
            state.fav_only = !fav_only;
        }
    });
}

fn paint_vendor_header(ui: &mut egui::Ui, vendor: &str, rect: Rect) {
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    child.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
    let (header_rect, _) = child.allocate_exact_size(
        egui::vec2(child.available_width(), rect.height()),
        egui::Sense::hover(),
    );
    child.painter().text(
        egui::pos2(header_rect.min.x + 6.0, header_rect.center().y),
        egui::Align2::LEFT_CENTER,
        vendor,
        egui::FontId::proportional(crate::theme::SUB_TITLE_FONT),
        crate::theme::text_primary(),
    );
    child.painter().hline(
        header_rect.x_range(),
        header_rect.max.y - 0.5,
        egui::Stroke::new(1.0, crate::theme::line_fg()),
    );
}

/// 与生产 `plugin_row` 同几何、同绘制的行；只是额外把结果矩形与可点性带回调用方。
fn paint_plugin_row(
    ui: &mut egui::Ui,
    state: &TrialState,
    item: &PickerItem,
    rect: Rect,
) -> (egui::Response, Rect) {
    let ctx = ui.ctx().clone();
    let m = state.metrics;
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    child.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
    let (row_rect, resp) = child.allocate_exact_size(
        egui::vec2(child.available_width(), m.row_h),
        egui::Sense::click(),
    );
    let radius = scaled(&ctx, 8.0);
    let enabled = item.enabled;
    let selected = item.selected;
    let text_color = if !enabled {
        crate::theme::text_disabled()
    } else {
        crate::theme::text_primary()
    };
    if selected {
        let tint = yinhe_theme::egui_colors::mix(
            crate::theme::control_bg(),
            crate::theme::accent_active(),
            0.14,
        );
        child.painter().rect_filled(row_rect, radius, tint);
    } else if enabled && resp.hovered() {
        child.painter().rect_filled(
            row_rect,
            radius,
            crate::theme::hover_color(crate::theme::control_bg()),
        );
    }
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, enabled, selected, item.label.clone())
    });
    let fmt = match item.format {
        yinhe_mixer::PluginFormat::Clap => "CLAP".to_owned(),
        yinhe_mixer::PluginFormat::Vst3 => "VST3".to_owned(),
        yinhe_mixer::PluginFormat::Builtin => t!("mix.picker_format_builtin").to_string(),
    };
    let fmt_color = if enabled {
        crate::theme::text_label()
    } else {
        crate::theme::text_disabled()
    };
    let fmt_galley = child.painter().layout_no_wrap(
        fmt,
        egui::FontId::proportional(scaled(&ctx, crate::theme::SMALL_FONT)),
        fmt_color,
    );
    let name_max =
        (row_rect.width() - 2.0 * m.row_pad - fmt_galley.size().x - m.row_fmt_gap).max(1.0);
    let name_galley = child.painter().layout(
        item.label.clone(),
        egui::FontId::proportional(scaled(&ctx, crate::theme::SUB_TITLE_FONT)),
        text_color,
        name_max,
    );
    let name_pos = egui::pos2(
        row_rect.min.x + m.row_pad,
        row_rect.center().y - name_galley.size().y * 0.5,
    );
    child
        .painter()
        .with_clip_rect(row_rect)
        .galley(name_pos, name_galley, text_color);
    child.painter().galley(
        egui::pos2(
            row_rect.max.x - m.row_pad - fmt_galley.size().x,
            row_rect.center().y - fmt_galley.size().y * 0.5,
        ),
        fmt_galley,
        fmt_color,
    );
    let response = if enabled {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp.on_hover_cursor(egui::CursorIcon::NotAllowed)
    };
    (response, row_rect)
}

fn paint_list_view(
    ui: &mut egui::Ui,
    state: &mut TrialState,
    geo: &mut Geometry,
    card_inner: Rect,
) {
    let m = state.metrics;
    let items = state.build_items();
    let (tops, total) = list_tops(&items, &m);
    geo.card_inner = card_inner;
    let mut clicked: Option<String> = None;
    let mut activated: Option<String> = None;
    let mut created = 0usize;
    let scroll_out = egui::ScrollArea::vertical()
        .id_salt("trial_plugin_picker_list")
        .auto_shrink([false, false])
        .show_viewport(ui, |ui, viewport| {
            ui.set_width(ui.available_width());
            ui.set_height(total.max(1.0));
            let content_origin = ui.max_rect().min;
            let content_w = ui.max_rect().width().max(1.0);
            if items.is_empty() {
                let empty_rect = Rect::from_min_size(content_origin, egui::vec2(content_w, 20.0));
                let mut child = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(empty_rect)
                        .layout(egui::Layout::top_down(egui::Align::Min)),
                );
                child.label(
                    egui::RichText::new(t!("mix.picker_empty").to_string())
                        .size(scaled(ui.ctx(), crate::theme::BODY_FONT))
                        .color(crate::theme::text_secondary()),
                );
                return;
            }
            let start = tops.partition_point(|&top| top < viewport.min.y);
            let mut index = start;
            while index < items.len() && tops[index] < viewport.max.y {
                let item = &items[index];
                let top = tops[index];
                let item_rect = Rect::from_min_size(
                    egui::pos2(content_origin.x, content_origin.y + top),
                    egui::vec2(content_w, item.height),
                );
                if item_rect.max.y >= viewport.min.y && item_rect.min.y <= viewport.max.y {
                    created += 1;
                    let label_for_record = if item.header {
                        format!("[{}]", item.label)
                    } else {
                        item.label.clone()
                    };
                    geo.visible_items
                        .push((label_for_record, item_rect, item.selected));
                    if item.header {
                        paint_vendor_header(ui, &item.label, item_rect);
                    } else {
                        let (resp, actual) = ui
                            .push_id(("trial_picker_item", item.id.as_str()), |ui| {
                                paint_plugin_row(ui, state, item, item_rect)
                            })
                            .inner;
                        geo.visible_items
                            .last_mut()
                            .expect("刚记录过")
                            .1
                            .clone_from(&actual);
                        let resp = if let Some(hover) = &item.hover {
                            resp.on_hover_text(hover)
                        } else {
                            resp
                        };
                        if item.enabled {
                            if resp.clicked() {
                                clicked = Some(item.id.clone());
                            }
                            if resp.double_clicked() {
                                activated = Some(item.id.clone());
                            }
                        }
                    }
                }
                index += 1;
            }
        });
    geo.list_viewport = scroll_out.inner_rect;
    geo.list_viewport = geo.list_viewport.intersect(card_inner);
    state.created_items = created;
    if let Some(id) = clicked {
        state.selected = Some(id);
    }
    if let Some(id) = activated {
        state.selected = Some(id.clone());
        state.picked = Some(id);
        state.closed = true;
    }
}

fn paint_card(ui: &mut egui::Ui, state: &mut TrialState, geo: &mut Geometry, rect: Rect) {
    let m = state.metrics;
    let ctx = ui.ctx().clone();
    let radius = scaled(&ctx, 12.0).round() as u8;
    ui.painter().rect_filled(
        rect,
        egui::CornerRadius::same(radius),
        crate::theme::control_bg(),
    );
    geo.card = rect;
    let inner = rect.shrink(m.card_pad);
    frame_child(ui, inner, egui::Layout::top_down(egui::Align::Min), |ui| {
        paint_list_view(ui, state, geo, inner);
    });
}

fn paint_card_flow(ui: &mut egui::Ui, state: &mut TrialState, geo: &mut Geometry) {
    let m = state.metrics;
    let ctx = ui.ctx().clone();
    let pad = m.card_pad;
    let list_h = (ui.available_height() - 2.0 * pad).max(1.0);
    let frame = egui::Frame::new()
        .fill(crate::theme::control_bg())
        .corner_radius(egui::CornerRadius::same(scaled(&ctx, 12.0).round() as u8))
        .inner_margin(egui::Margin::same(pad.round() as i8));
    let out = frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.set_min_height(list_h);
        paint_list_view(ui, state, geo, ui.max_rect());
    });
    geo.card = out.response.rect;
    geo.card_inner = out.response.rect.shrink(pad);
}

fn format_kind(entry: &PluginEntry) -> String {
    let kind = if entry.is_instrument {
        t!("mix.picker_tab_instrument")
    } else if entry.is_effect {
        t!("mix.picker_tab_effect")
    } else {
        t!("mix.picker_tab_extension")
    };
    let format = match entry.format {
        yinhe_mixer::PluginFormat::Clap => "CLAP".to_owned(),
        yinhe_mixer::PluginFormat::Vst3 => "VST3".to_owned(),
        yinhe_mixer::PluginFormat::Builtin => t!("mix.picker_format_builtin").to_string(),
    };
    format!("{kind} · {format}")
}

fn paint_info_body(ui: &mut egui::Ui, state: &mut TrialState, geo: &mut Geometry, rect: Rect) {
    let ctx = ui.ctx().clone();
    let m = state.metrics;
    frame_child(ui, rect, egui::Layout::top_down(egui::Align::Min), |ui| {
        ui.add_space(crate::theme::GAP_SM);
        let Some(sel) = state.selected.clone() else {
            let resp = ui.label(
                egui::RichText::new(t!("mix.picker_info_empty").to_string())
                    .size(scaled(&ctx, crate::theme::BODY_FONT))
                    .color(crate::theme::text_secondary()),
            );
            geo.info_title = Some(resp.rect);
            return;
        };
        if sel == BUILTIN_ID {
            let title = ui.label(
                egui::RichText::new(t!("dock.builtin_synth").to_string())
                    .size(scaled(&ctx, crate::theme::SUB_TITLE_FONT))
                    .color(crate::theme::text_primary()),
            );
            let meta = ui.label(
                egui::RichText::new(format!(
                    "{} · {}",
                    t!("mix.picker_tab_instrument"),
                    t!("mix.picker_format_builtin")
                ))
                .size(scaled(&ctx, crate::theme::SMALL_FONT))
                .color(crate::theme::text_label()),
            );
            ui.add_space(crate::theme::GAP);
            let body = ui.label(
                egui::RichText::new(t!("mix.picker_info_empty").to_string())
                    .size(scaled(&ctx, crate::theme::BODY_FONT))
                    .color(crate::theme::text_secondary()),
            );
            geo.info_title = Some(title.rect);
            geo.info_meta = Some(meta.rect);
            geo.info_path = Some(body.rect);
            return;
        }
        let Some(p) = state.plugins.iter().find(|p| p.id == sel).cloned() else {
            return;
        };
        let is_fav = state.favorites.iter().any(|f| f == &p.id);
        let mut toggle_favorite = false;
        let title_rect = ui
            .horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = m.info_title_gap;
                let title = ui.label(
                    egui::RichText::new(&p.name)
                        .size(scaled(&ctx, crate::theme::SUB_TITLE_FONT))
                        .color(crate::theme::text_primary()),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let (icon, color) = if is_fav {
                        (
                            egui_material_icons::icons::ICON_STAR,
                            crate::theme::warning_gold(),
                        )
                    } else {
                        (
                            egui_material_icons::icons::ICON_STAR.outlined(),
                            crate::theme::text_secondary(),
                        )
                    };
                    let hint = t!("hint.mix.picker_favorite").to_string();
                    let resp = crate::widgets::flat::flat_button_filled_ghost(
                        ui,
                        icon.rich_text()
                            .size(scaled(&ctx, crate::theme::ICON_FONT))
                            .color(color),
                        egui::vec2(24.0, 24.0),
                        None,
                        true,
                    )
                    .on_hover_text(&hint)
                    .accessible_name(hint);
                    if resp.clicked() {
                        toggle_favorite = true;
                    }
                });
                title.rect
            })
            .inner;
        if toggle_favorite {
            if is_fav {
                state.favorites.retain(|f| f != &p.id);
            } else {
                state.favorites.push(p.id.clone());
            }
            state.favorite_toggled = true;
        }
        ui.add_space(crate::theme::GAP_SM);
        let meta = ui.label(
            egui::RichText::new(format_kind(&p))
                .size(scaled(&ctx, crate::theme::BODY_FONT))
                .color(crate::theme::text_secondary()),
        );
        let vendor = ui.label(
            egui::RichText::new(&p.vendor)
                .size(scaled(&ctx, crate::theme::BODY_FONT))
                .color(crate::theme::text_secondary()),
        );
        ui.add_space(crate::theme::GAP_SM);
        let path = p.path.display().to_string();
        let path_resp = ui
            .add(
                egui::Label::new(
                    egui::RichText::new(&path)
                        .size(scaled(&ctx, crate::theme::BODY_FONT))
                        .color(crate::theme::text_primary()),
                )
                .wrap(),
            )
            .on_hover_text(path);
        geo.info_title = Some(title_rect);
        geo.info_meta = Some(meta.rect);
        geo.info_vendor = Some(vendor.rect);
        geo.info_path = Some(path_resp.rect);
    });
}

fn paint_footer(ui: &mut egui::Ui, state: &mut TrialState, geo: &mut Geometry, rect: Rect) {
    let mut closed = false;
    frame_child(ui, rect, egui::Layout::top_down(egui::Align::Min), |ui| {
        ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
            let ok_text = t!("mix.picker_ok");
            let cancel_text = t!("mix.picker_cancel");
            let ok_enabled = state.selected.is_some();
            let responses = crate::chrome::dialog_buttons::dialog_button_row_responses(
                ui,
                &[
                    crate::chrome::dialog_buttons::DialogButton::ghost(cancel_text.as_ref()),
                    crate::chrome::dialog_buttons::DialogButton::primary(ok_text.as_ref())
                        .enabled(ok_enabled),
                ],
            );
            if responses.len() == 2 {
                geo.cancel = Some(responses[0].rect);
                geo.ok = Some(responses[1].rect);
                if responses[0].clicked() {
                    closed = true;
                    state.picked = None;
                }
                if responses[1].clicked() {
                    closed = true;
                    state.picked = state.selected.clone();
                }
            }
        });
    });
    if closed {
        state.closed = true;
    }
}

fn paint_titlebar(ui: &mut egui::Ui, state: &mut TrialState, geo: &mut Geometry, rect: Rect) {
    let mut closed = false;
    let title = t!("mix.picker_title").to_string();
    frame_child(ui, rect, egui::Layout::top_down(egui::Align::Min), |ui| {
        crate::chrome::dialog::title_bar(ui, title.as_ref(), &mut closed, true);
    });
    geo.titlebar = rect;
    if closed {
        state.closed = true;
    }
}

fn paint_strip_root(ui: &mut egui::Ui, state: &mut TrialState, m: &Metrics, geo: &mut Geometry) {
    let whole = ui.max_rect();
    geo.window = whole;
    geo.titlebar = Rect::from_min_size(whole.min, egui::vec2(whole.width(), m.titlebar_h));
    let mut title_closed = false;
    let title = t!("mix.picker_title").to_string();
    crate::chrome::dialog::title_bar(ui, title.as_ref(), &mut title_closed, true);
    if title_closed {
        state.closed = true;
    }
    // 与生产相同的 content Frame 内边距：左/上 0，右/下 12。
    egui::Frame::new()
        .inner_margin(egui::Margin {
            left: 0,
            right: m.edge.round() as i8,
            top: 0,
            bottom: m.edge.round() as i8,
        })
        .show(ui, |ui| {
            geo.body = ui.available_rect_before_wrap();
            crate::widgets::grid::three_columns(ui, m.col_gap, m.tabbar_w, m.info_w, |cells| {
                cells.cell(|ui| {
                    geo.tabbar = ui.available_rect_before_wrap();
                    paint_tabs_flow(ui, state, geo, geo.tabbar);
                });
                cells.cell(|ui| {
                    geo.middle = ui.available_rect_before_wrap();
                    ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
                    // 用 grid::fixed_columns 复刻生产搜索行（左右列）。
                    crate::widgets::grid::fixed_columns(
                        ui,
                        m.search_gap,
                        m.search_h,
                        &[
                            egui_extras::Size::remainder(),
                            egui_extras::Size::exact(m.star_w),
                        ],
                        |cells| {
                            cells.cell(|ui| {
                                geo.search_row = ui.available_rect_before_wrap();
                                paint_search_input(ui, state, geo, geo.search_row);
                            });
                            cells.cell(|ui| {
                                paint_star_button(ui, state, geo, ui.available_rect_before_wrap());
                            });
                        },
                    );
                    geo.search_row = Rect::from_min_size(
                        geo.search_row.min,
                        egui::vec2(geo.middle.width(), m.search_h),
                    );
                    ui.add_space(m.list_gap);
                    paint_card_flow(ui, state, geo);
                });
                cells.cell(|ui| {
                    geo.info_col = ui.available_rect_before_wrap();
                    crate::widgets::grid::content_footer(ui, 0.0, m.footer_h, |cells| {
                        cells.cell(|ui| {
                            geo.info = ui.available_rect_before_wrap();
                            paint_info_body(ui, state, geo, geo.info);
                        });
                        cells.cell(|ui| {
                            geo.footer = ui.available_rect_before_wrap();
                            paint_footer(ui, state, geo, geo.footer);
                        });
                    });
                });
            });
        });
}

fn paint_reference_root(
    ui: &mut egui::Ui,
    state: &mut TrialState,
    m: &Metrics,
    geo: &mut Geometry,
) {
    let whole = ui.max_rect();
    geo.window = whole;
    let (slots, nodes) = reference_slots(whole.width(), whole.height(), m);
    state.slot_nodes = nodes;
    geo.body = slots.body;
    geo.tabbar = slots.tabbar;
    geo.middle = slots.middle;
    geo.search_row = slots.search_row;
    geo.search = slots.search;
    geo.star = slots.star;
    geo.card = slots.card;
    geo.card_inner = slots.card_inner;
    geo.info_col = slots.info_col;
    geo.info = slots.info;
    geo.footer = slots.footer;
    paint_titlebar(ui, state, geo, slots.titlebar);
    for (index, tab_rect) in slots.tabs.into_iter().enumerate() {
        paint_tab_button(ui, state, geo, index, tab_rect);
    }
    paint_search_input(ui, state, geo, slots.search);
    paint_star_button(ui, state, geo, slots.star);
    paint_card(ui, state, geo, slots.card);
    paint_info_body(ui, state, geo, slots.info);
    paint_footer(ui, state, geo, slots.footer);
}

impl TrialState {
    pub(super) fn paint(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.metrics = Metrics::new(&ctx);
        self.closed = false;
        self.picked = None;
        let m = self.metrics;
        let mut geo = Geometry::default();
        let whole = ctx.input(|i| i.viewport_rect());
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(whole)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        child.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
        match self.engine {
            Engine::Strip => paint_strip_root(&mut child, self, &m, &mut geo),
            Engine::Reference => paint_reference_root(&mut child, self, &m, &mut geo),
        }
        self.geometry = geo;
    }
}
