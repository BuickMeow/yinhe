use std::ops::RangeInclusive;

use eframe::egui;
use rust_i18n::t;
use yinhe_theme::base::Rgba;
use yinhe_theme::color::Oklch;
use yinhe_theme::config::{GRID_STRENGTH_DEFAULT, GRID_STRENGTH_MAX, TINT_CHROMA_MAX};
use yinhe_theme::egui_colors::{Theme, contrast_text, derive_theme_config, mix};
use yinhe_theme::{ThemeConfig, ThemeMode};

use super::{filter_tab, icon_segmented, section_kicker, set_card, set_row_slot, value_text};
use crate::audio_settings::AudioSettings;
use crate::ui_kit::controls;
use crate::ui_kit::layout::SlotRow;
use crate::ui_kit::tokens::Tokens;
use yinhe_editor_core::audio_settings::CustomTheme;

/// 强调色常用色块（点击直接替换固定原色）。
const ACCENT_SWATCHES: [Rgba; 7] = [
    Rgba::new(0x00, 0x78, 0xD4, 255),
    Rgba::new(0x7A, 0x6B, 0xE0, 255),
    Rgba::new(0xD6, 0x5A, 0x86, 255),
    Rgba::new(0xE5, 0x48, 0x4D, 255),
    Rgba::new(0xE0, 0x8A, 0x1E, 255),
    Rgba::new(0x1F, 0x9D, 0x6B, 255),
    Rgba::new(0x0E, 0x9A, 0xA7, 255),
];

fn localized_custom_name(locale: &str, id: u64) -> String {
    if locale.starts_with("zh") {
        format!("自定义 {id}")
    } else if locale.starts_with("ja") {
        format!("カスタム {id}")
    } else if locale.starts_with("ko") {
        format!("커스텀 {id}")
    } else {
        format!("Custom {id}")
    }
}

#[derive(Clone, Copy)]
enum ThemeCardMenu {
    ToggleFav,
    Copy,
    Rename,
    Delete,
}

fn build_theme_card_menu(
    fav_label: &str,
    copy_label: &str,
    rename_label: &str,
    delete_label: &str,
    is_custom: bool,
) -> crate::widgets::context_menu::Menu<ThemeCardMenu> {
    use crate::widgets::context_menu::{Menu, MenuItem};
    let mut menu = Menu::new();
    menu.item(MenuItem::new(fav_label, ThemeCardMenu::ToggleFav));
    menu.item(MenuItem::new(copy_label, ThemeCardMenu::Copy));
    if is_custom {
        menu.item(MenuItem::new(rename_label, ThemeCardMenu::Rename));
        menu.item(MenuItem::new(delete_label, ThemeCardMenu::Delete));
    }
    menu
}

/// 连续参数行：左标题，右「滑杆 + 数值」。返回本帧是否改动了数值。
fn slider_row(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    title: &str,
    value: &mut f32,
    range: RangeInclusive<f32>,
    default: f32,
    display: impl Fn(f32) -> String,
) -> bool {
    let slider_w = tokens.px(240.0);
    let value_w = tokens.px(64.0);
    let control_w = slider_w + tokens.px(8.0) + value_w;
    let mut v = *value;
    let shown = display(*value);
    let mut changed = false;
    set_row_slot(ui, title, control_w, |ui| {
        let row = SlotRow::new()
            .fixed(slider_w)
            .fixed(value_w)
            .gap(tokens.px(8.0))
            .height(tokens.px(32.0));
        row.show(ui, &[0.0, 0.0], |cells| {
            let resp = cells
                .child_centered(0, |ui| {
                    controls::slider(
                        ui,
                        tokens,
                        &mut v,
                        range.clone(),
                        240.0,
                        title,
                        true,
                        Some(default),
                    )
                })
                .expect("slider slot");
            cells
                .child_centered(1, |ui| {
                    let w = ui.available_width().max(1.0);
                    value_text(ui, &shown, w);
                })
                .expect("value slot");
            if resp.changed() {
                *value = v;
                changed = true;
            }
        });
    });
    changed
}

/// 开关行：左标题，右开关。返回本帧是否切换了值。
fn switch_row(ui: &mut egui::Ui, tokens: &Tokens, title: &str, value: &mut bool) -> bool {
    let control_w = tokens.px(40.0);
    let before = *value;
    set_row_slot(ui, title, control_w, |ui| {
        let row = SlotRow::new().fixed(control_w).height(tokens.px(32.0));
        row.show(ui, &[0.0], |cells| {
            cells
                .child_centered(0, |ui| controls::switch(ui, tokens, value, title, true))
                .expect("switch slot");
        });
    });
    *value != before
}

/// 十六进制输入框：颜色外部变化时同步文本，输入合法色号时实时更新颜色。
fn hex_field(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    color: &mut Rgba,
    width: f32,
    id_salt: &str,
) -> bool {
    let state_id = ui.make_persistent_id((id_salt, "hex_state"));
    let mut state: (String, Rgba) = ui
        .data(|d| d.get_temp(state_id))
        .unwrap_or_else(|| (color.to_hex_rgb(), *color));
    if state.1 != *color {
        state = (color.to_hex_rgb(), *color);
    }
    let mut text = state.0.clone();
    let resp = controls::text_field(
        ui,
        tokens,
        &mut text,
        width,
        "#RRGGBB",
        (id_salt, "field"),
        true,
    );
    let mut changed = false;
    if resp.changed() {
        state.0 = text.clone();
        if let Some(parsed) = Rgba::from_hex(&text) {
            if parsed != *color {
                *color = parsed;
                changed = true;
            }
            state.1 = parsed;
        }
    } else if resp.lost_focus() {
        state = (color.to_hex_rgb(), *color);
    } else if state.0 != text {
        state.0 = text;
    }
    ui.data_mut(|d| d.insert_temp(state_id, state));
    changed
}

/// 色块按钮：点击以后直接采用该色号。
fn color_swatch(ui: &mut egui::Ui, tokens: &Tokens, color: Rgba, selected: bool) -> bool {
    let side = tokens.px(20.0);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(side, side), egui::Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let hex = color.to_hex_rgb();
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, hex.clone()));
    if ui.is_rect_visible(rect) {
        let c = if resp.hovered() {
            crate::theme::hover_color(color.to_color32())
        } else {
            color.to_color32()
        };
        ui.painter()
            .rect_filled(rect, egui::CornerRadius::same(5), c);
        if selected {
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                egui_material_icons::icons::ICON_CHECK.codepoint,
                egui::FontId::new(
                    tokens.px(13.0),
                    egui_material_icons::icons::ICON_CHECK.font_family(),
                ),
                contrast_text(c),
            );
        }
    }
    resp.clicked()
}

/// 颜色输入行：色块取色器 + HEX 输入框。
fn color_row(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    title: &str,
    color: &mut Rgba,
    id_salt: &str,
) -> bool {
    let control_w = tokens.px(148.0);
    let mut changed = false;
    set_row_slot(ui, title, control_w, |ui| {
        ui.allocate_ui_with_layout(
            egui::vec2(ui.available_width().max(1.0), tokens.px(32.0)),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = tokens.px(6.0);
                let h = crate::widgets::control::h(ui.ctx());
                let mut c32 = color.to_color32();
                let picker = crate::widgets::color_picker::color_edit_button(
                    ui,
                    &mut c32,
                    egui::vec2(h, h),
                    title,
                );
                if picker.changed() {
                    *color = Rgba::from_color32(c32).opaque();
                    changed = true;
                }
                changed |= hex_field(ui, tokens, color, 84.0, id_salt);
            },
        );
    });
    changed
}

/// 强调色行：常用色块 + 自定义取色器 + HEX 输入框。
fn accent_row(ui: &mut egui::Ui, tokens: &Tokens, title: &str, color: &mut Rgba) -> bool {
    let control_w = tokens.px(300.0);
    let mut changed = false;
    set_row_slot(ui, title, control_w, |ui| {
        ui.allocate_ui_with_layout(
            egui::vec2(ui.available_width().max(1.0), tokens.px(32.0)),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = tokens.px(4.0);
                for sw in ACCENT_SWATCHES {
                    if color_swatch(ui, tokens, sw, *color == sw) {
                        *color = sw;
                        changed = true;
                    }
                }
                ui.add_space(tokens.px(2.0));
                let h = crate::widgets::control::h(ui.ctx());
                let mut c32 = color.to_color32();
                let picker = crate::widgets::color_picker::color_edit_button(
                    ui,
                    &mut c32,
                    egui::vec2(h, h),
                    title,
                );
                if picker.changed() {
                    *color = Rgba::from_color32(c32).opaque();
                    changed = true;
                }
                changed |= hex_field(ui, tokens, color, 78.0, "theme_accent_hex");
            },
        );
    });
    changed
}

/// 高级颜色设置折叠标题。返回本帧是否被点击。
fn advanced_toggle(ui: &mut egui::Ui, tokens: &Tokens, title: &str, open: bool) -> bool {
    let (rect, resp) = ui.allocate_exact_size(
        egui::vec2(ui.available_width().max(1.0), tokens.px(32.0)),
        egui::Sense::click(),
    );
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, title.to_owned()));
    if ui.is_rect_visible(rect) {
        if resp.hovered() {
            ui.painter().rect_filled(
                rect,
                egui::CornerRadius::same(8),
                tokens.palette.surface_hover,
            );
        }
        let font = egui::FontId::proportional(tokens.px(crate::theme::BODY_FONT));
        ui.painter().text(
            egui::pos2(rect.min.x + tokens.px(14.0), rect.center().y),
            egui::Align2::LEFT_CENTER,
            title,
            font.clone(),
            tokens.palette.text,
        );
        let icon = if open {
            egui_material_icons::icons::ICON_EXPAND_LESS
        } else {
            egui_material_icons::icons::ICON_EXPAND_MORE
        };
        ui.painter().text(
            egui::pos2(rect.max.x - tokens.px(14.0), rect.center().y),
            egui::Align2::RIGHT_CENTER,
            icon.codepoint.to_string(),
            egui::FontId::new(tokens.px(18.0), icon.font_family()),
            tokens.palette.text_3,
        );
    }
    resp.clicked()
}

/// 面板主入口：外观基础项（明暗/亮度/强调色/网格强度）+ 预设卡 + 折叠高级颜色设置。
pub fn show_theme_tab(
    ui: &mut egui::Ui,
    settings: &mut AudioSettings,
    _main_ctx: &egui::Context,
) -> bool {
    let mut changed = false;
    super::page_heading(
        ui,
        t!("settings.theme.heading").as_ref(),
        t!("settings.theme.subtitle").as_ref(),
    );
    let ctx = ui.ctx().clone();
    let tokens = Tokens::active(&ctx);
    let mut mode = settings.theme_mode;
    let mut cfg = settings.active_theme_config().sanitize();
    let changed_mode_before = settings.theme_mode;

    // ── 外观基础卡（默认折叠之外）──
    let mut edited = false;
    set_card(ui, |ui| {
        let seg_h = crate::widgets::control::h(&ctx);
        let light = t!("settings.theme.light").to_string();
        let dark = t!("settings.theme.dark").to_string();
        let items = [
            (egui_material_icons::icons::ICON_LIGHT_MODE, light.as_str()),
            (egui_material_icons::icons::ICON_DARK_MODE, dark.as_str()),
        ];
        let mut mode_clicked = None;
        set_row_slot(
            ui,
            t!("settings.theme.mode").as_ref(),
            tokens.px(170.0),
            |ui| {
                if let Some(idx) = icon_segmented(
                    ui,
                    &items,
                    Some(usize::from(mode.is_dark())),
                    seg_h,
                    "theme_mode_segmented",
                ) && (idx == 1) != mode.is_dark()
                {
                    mode_clicked = Some(if idx == 1 {
                        ThemeMode::Dark
                    } else {
                        ThemeMode::Light
                    });
                }
            },
        );
        if let Some(next) = mode_clicked {
            mode = next;
        }

        let mut lightness = cfg.slot(mode).lightness;
        let (min_l, max_l) = mode.lightness_bounds();
        if slider_row(
            ui,
            &tokens,
            t!("settings.theme.lightness").as_ref(),
            &mut lightness,
            min_l..=max_l,
            ThemeConfig::GRAPHITE.slot(mode).lightness,
            |v| format!("{v:.2}"),
        ) {
            cfg.slot_mut(mode).lightness = lightness;
            edited = true;
        }
        if accent_row(
            ui,
            &tokens,
            t!("settings.theme.accent_color").as_ref(),
            &mut cfg.accent,
        ) {
            edited = true;
        }
        if slider_row(
            ui,
            &tokens,
            t!("settings.theme.grid_strength").as_ref(),
            &mut cfg.grid_strength,
            0.0..=GRID_STRENGTH_MAX,
            GRID_STRENGTH_DEFAULT,
            |v| format!("{:.0}%", v * 100.0),
        ) {
            edited = true;
        }
    });

    if mode != changed_mode_before {
        // 切换明暗模式只改显示设置，不创建/覆盖自定义主题。
        settings.theme_mode = mode;
        settings.theme_config = Some(cfg);
        crate::theme::set_theme_config(&cfg, mode);
        changed = true;
    }
    if edited {
        // 可读性吸附：把修改值立刻收拢到当前模式可行边界，再写入自定义主题。
        cfg = cfg.sanitize();
        let resolved_after = cfg.resolve(mode);
        cfg.slot_mut(mode).lightness = resolved_after.resolved_lightness;
        commit_edit(settings, cfg, mode);
        let _ = resolved_after;
        changed = true;
    } else if settings.theme_config.is_none() {
        settings.theme_config = Some(cfg);
    }

    // ── 预设卡列表（7 个环境色预设 + 自定义）──
    ui.add_space(tokens.px(16.0));
    section_kicker(ui, t!("settings.theme.presets_title").as_ref());

    struct Item {
        id_str: String,
        config: ThemeConfig,
        display: String,
        is_custom: bool,
        custom_id: Option<u64>,
    }
    let mut all: Vec<Item> =
        Vec::with_capacity(settings.custom_themes.len() + ThemeConfig::PRESETS.len());
    for ct in &settings.custom_themes {
        let config = ct
            .config
            .unwrap_or_else(|| ThemeConfig::from_base(ct.base))
            .sanitize();
        all.push(Item {
            id_str: ct.id.to_string(),
            config,
            display: ct.name.clone(),
            is_custom: true,
            custom_id: Some(ct.id),
        });
    }
    for (name, config) in ThemeConfig::PRESETS {
        let key = format!("settings.theme.{name}");
        let display = t!(key.as_str()).to_string();
        all.push(Item {
            id_str: (*name).to_string(),
            config: *config,
            display,
            is_custom: false,
            custom_id: None,
        });
    }
    let mut fav = Vec::new();
    let mut rest = Vec::new();
    for it in all {
        if settings.favorite_themes.contains(&it.id_str) {
            fav.push(it);
        } else {
            rest.push(it);
        }
    }
    let mut ordered = Vec::with_capacity(fav.len() + rest.len());
    ordered.extend(fav);
    ordered.extend(rest);

    let total_count = ordered.len();
    let filter_id = ui.scope_id().with("theme_favorite_only");
    let mut fav_only = ui.data(|d| d.get_temp::<bool>(filter_id)).unwrap_or(false);
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), tokens.px(26.0)),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = tokens.px(6.0);
            ui.label(
                egui::RichText::new(format!("{total_count}"))
                    .size(tokens.px(crate::theme::SMALL_FONT))
                    .color(crate::theme::text_muted()),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = tokens.px(4.0);
                let view_label = t!("settings.theme.view_all", n = total_count).to_string();
                if super::text_link_button(
                    ui,
                    &view_label,
                    egui_material_icons::icons::ICON_CHEVRON_RIGHT,
                )
                .clicked()
                    && fav_only
                {
                    fav_only = false;
                    ui.data_mut(|d| d.insert_temp(filter_id, false));
                }
                let fav_label = t!("settings.theme.filter_favorites").to_string();
                if filter_tab(ui, &fav_label, fav_only).clicked() && !fav_only {
                    fav_only = true;
                    ui.data_mut(|d| d.insert_temp(filter_id, true));
                }
                let all_label = t!("settings.theme.filter_all").to_string();
                if filter_tab(ui, &all_label, !fav_only).clicked() && fav_only {
                    fav_only = false;
                    ui.data_mut(|d| d.insert_temp(filter_id, false));
                }
            });
        },
    );
    ui.add_space(tokens.px(10.0));
    if fav_only {
        ordered.retain(|it| settings.favorite_themes.contains(&it.id_str));
    }
    if fav_only && ordered.is_empty() {
        ui.label(
            egui::RichText::new(t!("settings.theme.empty_favorites").as_ref())
                .size(tokens.px(crate::theme::BODY_FONT))
                .color(crate::theme::text_muted()),
        );
    }

    let mut to_apply: Option<(ThemeConfig, String)> = None;
    let mut to_toggle_fav: Option<String> = None;
    let mut to_copy: Option<(ThemeConfig, String)> = None;
    let mut to_delete: Option<u64> = None;
    let mut to_rename: Option<u64> = None;

    let avail_w = ui.available_width();
    let spacing_x = tokens.px(12.0);
    let min_card_w = tokens.px(158.0);
    let cols = (((avail_w + spacing_x) / (min_card_w + spacing_x)).floor() as usize).clamp(1, 6);
    let card_w = ((avail_w - spacing_x * (cols.saturating_sub(1)) as f32) / cols as f32)
        .max(min_card_w.min(avail_w));
    let card_h = tokens.px(102.0);
    egui::Grid::new("theme_cards_grid")
        .num_columns(cols)
        .spacing([spacing_x, tokens.px(12.0)])
        .show(ui, |ui| {
            let mut col = 0usize;
            for item in &ordered {
                let eff = item.config;
                let is_selected = settings.theme_preset == item.id_str;
                let is_fav = settings.favorite_themes.contains(&item.id_str);
                let card_size = egui::vec2(card_w, card_h);
                let (card_rect, card_resp) =
                    ui.allocate_exact_size(card_size, egui::Sense::click());
                let preview = derive_theme_config(&eff, mode);
                let accent = crate::theme::accent();
                let surface = crate::theme::control_bg();
                let card_fill = if is_selected {
                    mix(surface, accent, 0.28)
                } else if card_resp.hovered() {
                    crate::theme::hover_color(surface)
                } else {
                    surface
                };
                let is_renaming =
                    item.is_custom && settings.ui_session.rename_custom_id == item.custom_id;
                if ui.is_rect_visible(card_rect) {
                    let painter = ui.painter_at(card_rect);
                    painter.rect_filled(card_rect, egui::CornerRadius::same(11), card_fill);
                    if !is_renaming {
                        painter.text(
                            card_rect.min + egui::vec2(10.0, 17.0),
                            egui::Align2::LEFT_CENTER,
                            &item.display,
                            egui::FontId::proportional(tokens.px(crate::theme::BODY_FONT)),
                            crate::theme::text_primary(),
                        );
                    }
                    draw_preview(&painter, card_rect, &preview);
                }
                let star_rect = egui::Rect::from_min_max(
                    egui::pos2(card_rect.max.x - 27.0, card_rect.min.y + 6.0),
                    egui::pos2(card_rect.max.x - 9.0, card_rect.min.y + 24.0),
                );
                let star_id = ui.scope_id().with(format!("star_{}", item.id_str));
                let star_resp = ui.interact(star_rect, star_id, egui::Sense::click());
                if ui.is_rect_visible(star_rect) {
                    let painter = ui.painter_at(star_rect);
                    if star_resp.hovered() {
                        painter.rect_filled(
                            star_rect,
                            egui::CornerRadius::same(4),
                            preview.control_bg.gamma_multiply(0.9),
                        );
                    }
                    let (icon, color) = if is_fav {
                        (
                            egui_material_icons::icons::ICON_STAR,
                            yinhe_theme::base::FIXED_WARNING.to_color32(),
                        )
                    } else {
                        (
                            egui_material_icons::icons::ICON_STAR.outlined(),
                            crate::theme::text_secondary().gamma_multiply(0.75),
                        )
                    };
                    painter.text(
                        star_rect.center(),
                        egui::Align2::CENTER_CENTER,
                        icon.codepoint.to_string(),
                        egui::FontId::new(
                            crate::scaling::scaled_font(ui.ctx(), crate::theme::ICON_FONT),
                            icon.font_family(),
                        ),
                        color,
                    );
                }
                if star_resp.clicked() {
                    to_toggle_fav = Some(item.id_str.clone());
                }
                if is_selected && ui.is_rect_visible(card_rect) {
                    let badge_center = egui::pos2(card_rect.max.x - 43.0, card_rect.min.y + 15.0);
                    ui.painter().circle_filled(badge_center, 8.0, accent);
                    ui.painter().text(
                        badge_center,
                        egui::Align2::CENTER_CENTER,
                        egui_material_icons::icons::ICON_CHECK.codepoint,
                        egui::FontId::new(
                            tokens.px(12.0),
                            egui_material_icons::icons::ICON_CHECK.font_family(),
                        ),
                        contrast_text(accent),
                    );
                }
                if is_renaming {
                    let title_rect = egui::Rect::from_min_max(
                        card_rect.min + egui::vec2(6.0, 4.0),
                        egui::pos2(
                            card_rect.max.x - if is_selected { 50.0 } else { 30.0 },
                            card_rect.min.y + 28.0,
                        ),
                    );
                    let title_id = ui.scope_id().with(format!("rename_{}", item.id_str));
                    let mut buf = settings.ui_session.rename_buffer.clone();
                    let resp = ui.put(
                        title_rect,
                        egui::TextEdit::singleline(&mut buf)
                            .id(title_id)
                            .font(egui::FontId::proportional(
                                tokens.px(crate::theme::BODY_FONT),
                            ))
                            .hint_text(t!("settings.theme.custom_name").to_string()),
                    );
                    if settings.ui_session.rename_buffer == item.display {
                        ui.memory_mut(|mem| {
                            if mem.focused().is_none() {
                                mem.request_focus(title_id);
                            }
                        });
                    }
                    if resp.changed() {
                        settings.ui_session.rename_buffer = buf.clone();
                    }
                    let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
                    let esc = ui.input(|i| i.key_pressed(egui::Key::Escape));
                    if enter || esc || resp.lost_focus() {
                        if enter || resp.lost_focus() {
                            let new_name = settings.ui_session.rename_buffer.trim().to_string();
                            if !new_name.is_empty()
                                && let Some(cid) = item.custom_id
                                && let Some(ct) =
                                    settings.custom_themes.iter_mut().find(|c| c.id == cid)
                            {
                                ct.name = new_name;
                                changed = true;
                            }
                        }
                        settings.ui_session.rename_custom_id = None;
                        settings.ui_session.rename_buffer.clear();
                    }
                }
                let card_clicked = !is_renaming && card_resp.clicked() && !star_resp.clicked();
                if card_clicked {
                    to_apply = Some((eff, item.id_str.clone()));
                }
                let is_fav_inner = settings.favorite_themes.contains(&item.id_str);
                let fav_label = if is_fav_inner {
                    t!("settings.theme.unfavorite").to_string()
                } else {
                    t!("settings.theme.favorite").to_string()
                };
                let copy_label = t!("settings.theme.copy").to_string();
                let rename_label = t!("settings.theme.rename").to_string();
                let delete_label = t!("settings.theme.delete").to_string();
                let mut clicked =
                    crate::widgets::context_menu::show_for_response(&card_resp, || {
                        build_theme_card_menu(
                            fav_label.as_str(),
                            copy_label.as_str(),
                            rename_label.as_str(),
                            delete_label.as_str(),
                            item.is_custom,
                        )
                    });
                if clicked.is_none() {
                    clicked = crate::widgets::context_menu::show_for_response(&star_resp, || {
                        build_theme_card_menu(
                            fav_label.as_str(),
                            copy_label.as_str(),
                            rename_label.as_str(),
                            delete_label.as_str(),
                            item.is_custom,
                        )
                    });
                }
                match clicked {
                    Some(ThemeCardMenu::ToggleFav) => {
                        to_toggle_fav = Some(item.id_str.clone());
                    }
                    Some(ThemeCardMenu::Copy) => {
                        to_copy = Some((eff, item.display.clone()));
                    }
                    Some(ThemeCardMenu::Rename) => {
                        if let Some(cid) = item.custom_id {
                            to_rename = Some(cid);
                        }
                    }
                    Some(ThemeCardMenu::Delete) => {
                        if let Some(cid) = item.custom_id {
                            to_delete = Some(cid);
                        }
                    }
                    None => {}
                }

                col += 1;
                if col.is_multiple_of(cols) {
                    ui.end_row();
                }
            }
            if !col.is_multiple_of(cols) {
                ui.end_row();
            }
        });

    if let Some(id_str) = to_toggle_fav {
        if settings.favorite_themes.contains(&id_str) {
            settings.favorite_themes.retain(|s| s != &id_str);
        } else {
            settings.favorite_themes.push(id_str);
        }
        changed = true;
    }
    if let Some((config, id_str)) = to_apply {
        settings.theme_config = Some(config);
        settings.theme_preset = id_str;
        crate::theme::set_theme_config(&config, settings.theme_mode);
        changed = true;
    }
    if let Some((config, display)) = to_copy {
        let next_id = settings
            .custom_themes
            .iter()
            .map(|c| c.id)
            .max()
            .unwrap_or(0)
            + 1;
        let suffix = if settings.locale.starts_with("zh") {
            " 副本"
        } else if settings.locale.starts_with("ja") {
            " コピー"
        } else if settings.locale.starts_with("ko") {
            " 복사"
        } else {
            " Copy"
        };
        settings.custom_themes.push(CustomTheme {
            id: next_id,
            name: format!("{display}{suffix}"),
            base: yinhe_theme::base::BaseColors::DARK,
            config: Some(config),
        });
        changed = true;
    }
    if let Some(id) = to_delete {
        settings.custom_themes.retain(|c| c.id != id);
        settings.favorite_themes.retain(|s| s != &id.to_string());
        if settings.theme_preset == id.to_string() {
            settings.theme_config = Some(ThemeConfig::GRAPHITE);
            settings.theme_preset = "graphite".to_string();
            crate::theme::set_theme_config(&ThemeConfig::GRAPHITE, settings.theme_mode);
        }
        changed = true;
    }
    if let Some(id) = to_rename
        && let Some(ct) = settings.custom_themes.iter().find(|c| c.id == id)
    {
        settings.ui_session.rename_custom_id = Some(id);
        settings.ui_session.rename_buffer = ct.name.clone();
    }

    // ── 高级颜色设置（默认折叠）──
    ui.add_space(tokens.px(12.0));
    let open_id = ui.make_persistent_id("theme_advanced_open");
    let mut advanced_open = ui.data(|d| d.get_temp::<bool>(open_id)).unwrap_or(false);
    if advanced_toggle(
        ui,
        &tokens,
        t!("settings.theme.advanced").as_ref(),
        advanced_open,
    ) {
        advanced_open = !advanced_open;
        ui.data_mut(|d| d.insert_temp(open_id, advanced_open));
    }
    if advanced_open {
        // 预设卡可能在本帧刚刚切换主题，重新读取当前配置再绘制高级项。
        let mut adv_cfg = settings.active_theme_config().sanitize();
        let adv_resolved = adv_cfg.resolve(mode);
        let mut adv_edited = false;
        let mut reset_requested = false;
        ui.add_space(tokens.px(8.0));
        set_card(ui, |ui| {
            if slider_row(
                ui,
                &tokens,
                t!("settings.theme.contrast").as_ref(),
                &mut adv_cfg.contrast,
                yinhe_theme::config::CONTRAST_MIN..=yinhe_theme::config::CONTRAST_MAX,
                ThemeConfig::GRAPHITE.contrast,
                |v| format!("{v:.2}×"),
            ) {
                adv_edited = true;
            }

            // 界面底色：通过完整色号反推面板明度/环境染色，保留高级取色自由。
            let mut base_color = adv_resolved.app_bg;
            if color_row(
                ui,
                &tokens,
                t!("settings.theme.base_color").as_ref(),
                &mut base_color,
                "theme_base_color",
            ) {
                let ok = Oklch::from_rgba(base_color);
                if ok.c > 0.001 {
                    adv_cfg.tint_hue = ok.h;
                }
                adv_cfg.tint_chroma = ok.c.min(TINT_CHROMA_MAX);
                adv_cfg.slot_mut(mode).lightness = ok.l;
                adv_edited = true;
            }

            // 编辑画布：自动跟随主题/亮度，或自定义完整画布色号。
            let mut canvas_follow = adv_cfg.slot(mode).canvas_color.is_none();
            if switch_row(
                ui,
                &tokens,
                t!("settings.theme.canvas_follow").as_ref(),
                &mut canvas_follow,
            ) {
                adv_cfg.slot_mut(mode).canvas_color = if canvas_follow {
                    None
                } else {
                    Some(adv_resolved.canvas_bg)
                };
                adv_edited = true;
            }
            let mut canvas_color = adv_cfg
                .slot(mode)
                .canvas_color
                .unwrap_or(adv_resolved.canvas_bg);
            if color_row(
                ui,
                &tokens,
                t!("settings.theme.canvas_color").as_ref(),
                &mut canvas_color,
                "theme_canvas_color",
            ) {
                adv_cfg.slot_mut(mode).canvas_color = Some(canvas_color);
                adv_edited = true;
            }

            let mut reset_row = false;
            set_row_slot(ui, "", tokens.px(108.0), |ui| {
                let btn = controls::button(
                    ui,
                    &tokens,
                    t!("settings.theme.reset_defaults").as_ref(),
                    controls::ButtonKind::Secondary,
                    true,
                );
                if btn.clicked() {
                    reset_row = true;
                }
            });
            if reset_row {
                reset_requested = true;
            }
        });
        if reset_requested {
            settings.theme_config = Some(ThemeConfig::GRAPHITE);
            settings.theme_preset = "graphite".to_string();
            settings.theme_mode = mode;
            crate::theme::set_theme_config(&ThemeConfig::GRAPHITE, mode);
            changed = true;
        } else if adv_edited {
            adv_cfg = adv_cfg.sanitize();
            let res_after = adv_cfg.resolve(mode);
            adv_cfg.slot_mut(mode).lightness = res_after.resolved_lightness;
            commit_edit(settings, adv_cfg, mode);
            let _ = res_after;
            changed = true;
        }
    }

    changed
}

/// 把连续调节写回设置：若当前选中自定义主题则就地更新，否则新建自定义主题并选中。
fn commit_edit(settings: &mut AudioSettings, cfg: ThemeConfig, mode: ThemeMode) {
    settings.theme_mode = mode;
    settings.theme_config = Some(cfg);
    crate::theme::set_theme_config(&cfg, mode);
    let selected_custom = settings
        .theme_preset
        .parse::<u64>()
        .ok()
        .and_then(|id| settings.custom_themes.iter_mut().find(|c| c.id == id));
    if let Some(ct) = selected_custom {
        ct.config = Some(cfg);
    } else {
        let next_id = settings
            .custom_themes
            .iter()
            .map(|c| c.id)
            .max()
            .unwrap_or(0)
            + 1;
        settings.custom_themes.push(CustomTheme {
            id: next_id,
            name: localized_custom_name(&settings.locale, next_id),
            base: yinhe_theme::base::BaseColors::DARK,
            config: Some(cfg),
        });
        settings.theme_preset = next_id.to_string();
    }
}

/// 卡片内的迷你主题预览：只读取解析结果字段，不再自行派生任何颜色。
fn draw_preview(painter: &egui::Painter, card_rect: egui::Rect, preview: &Theme) {
    let mock_rect = egui::Rect::from_min_max(
        card_rect.min + egui::vec2(10.0, 32.0),
        card_rect.max - egui::vec2(10.0, 10.0),
    );
    painter.rect_filled(mock_rect, egui::CornerRadius::same(7), preview.app_bg);
    painter.rect_stroke(
        mock_rect,
        egui::CornerRadius::same(7),
        egui::Stroke::new(1.0, preview.text_primary.gamma_multiply(0.07)),
        egui::StrokeKind::Inside,
    );
    let bar_w = mock_rect.width() - 16.0;
    let r1 = egui::Rect::from_min_size(
        mock_rect.min + egui::vec2(8.0, 8.0),
        egui::vec2(bar_w * 0.26, 4.0),
    );
    painter.rect_filled(r1, egui::CornerRadius::same(2), preview.text_primary);
    let r2 = egui::Rect::from_min_size(
        mock_rect.min + egui::vec2(8.0 + bar_w * 0.26 + 4.0, 8.0),
        egui::vec2(bar_w * 0.14, 4.0),
    );
    painter.rect_filled(
        r2,
        egui::CornerRadius::same(2),
        preview.text_secondary.gamma_multiply(0.55),
    );
    let chip_rect = egui::Rect::from_min_size(
        mock_rect.min + egui::vec2(8.0, 20.0),
        egui::vec2(10.0, 10.0),
    );
    painter.rect_filled(chip_rect, egui::CornerRadius::same(3), preview.accent);
    let r3 = egui::Rect::from_min_size(
        mock_rect.min + egui::vec2(24.0, 23.0),
        egui::vec2(bar_w * 0.40, 4.0),
    );
    painter.rect_filled(
        r3,
        egui::CornerRadius::same(2),
        preview.text_secondary.gamma_multiply(0.45),
    );
    let line_y = mock_rect.max.y - 10.0;
    painter.hline(
        mock_rect.min.x + 8.0..=mock_rect.max.x - 8.0,
        line_y,
        egui::Stroke::new(1.0, preview.text_primary.gamma_multiply(0.10)),
    );
}

#[cfg(test)]
mod tests {
    use egui_kittest::kittest::Queryable;

    use super::*;
    use yinhe_theme::ThemeLightness;

    fn theme_harness(settings: AudioSettings) -> egui_kittest::Harness<'static, AudioSettings> {
        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(egui::vec2(900.0, 900.0))
            .build_ui_state(
                move |ui, settings: &mut AudioSettings| {
                    let ctx = ui.ctx().clone();
                    show_theme_tab(ui, settings, &ctx);
                },
                settings,
            );
        h.step();
        h.step();
        h
    }

    #[test]
    fn theme_tab_exposes_primary_sliders_and_hides_low_level_parameters() {
        let h = theme_harness(AudioSettings::default());
        for key in ["settings.theme.lightness", "settings.theme.grid_strength"] {
            let label = t!(key).to_string();
            assert!(
                h.query_by_role_and_label(egui::Role::Slider, &label)
                    .is_some(),
                "主题页应有滑杆 {label}"
            );
        }
        for key in [
            "settings.theme.tint_hue",
            "settings.theme.tint_chroma",
            "settings.theme.accent_hue",
            "settings.theme.accent_chroma",
            "settings.theme.contrast",
            "settings.theme.canvas_lightness",
        ] {
            let label = t!(key).to_string();
            assert!(
                h.query_by_role_and_label(egui::Role::Slider, &label)
                    .is_none(),
                "底层参数 {label} 不应直接暴露"
            );
        }
        assert!(
            h.query_all_by_role(egui::Role::TextInput).next().is_some(),
            "强调色应提供 HEX 输入框"
        );
    }

    #[test]
    fn advanced_section_is_collapsed_until_clicked() {
        let mut h = theme_harness(AudioSettings::default());
        let adv = t!("settings.theme.advanced").to_string();
        let contrast = t!("settings.theme.contrast").to_string();
        assert!(
            h.query_by_role_and_label(egui::Role::Slider, &contrast)
                .is_none(),
            "高级设置默认折叠"
        );
        h.query_by_role_and_label(egui::Role::Button, &adv)
            .expect("应有高级设置折叠按钮")
            .click();
        h.step();
        h.step();
        assert!(
            h.query_by_role_and_label(egui::Role::Slider, &contrast)
                .is_some(),
            "展开后应显示对比度滑杆"
        );
        let canvas = t!("settings.theme.canvas_follow").to_string();
        assert!(
            h.query_by_role_and_label(egui::Role::CheckBox, &canvas)
                .is_some()
                || h.query_by_role_and_label(egui::Role::Button, &canvas)
                    .is_some(),
            "展开后应显示画布跟随开关"
        );
    }

    #[test]
    fn accent_swatch_updates_fixed_accent_color() {
        let mut h = theme_harness(AudioSettings::default());
        let swatch_hex = "#E5484D";
        h.query_by_role_and_label(egui::Role::Button, swatch_hex)
            .expect("应渲染常用强调色块")
            .click();
        h.step();
        h.step();
        let cfg = h.state().active_theme_config();
        assert_eq!(cfg.accent, Rgba::new(0xE5, 0x48, 0x4D, 255));
        // 修改强调色应生成自定义主题，且不改变网格/界面底色的依赖关系。
        assert!(h.state().theme_preset.parse::<u64>().ok().is_some());
        let resolved = cfg.resolve(h.state().theme_mode);
        assert_eq!(resolved.accent, cfg.accent);
    }

    #[test]
    fn slider_edit_creates_and_updates_single_custom_theme() {
        let mut settings = AudioSettings::default();
        let cfg = ThemeConfig {
            dark: ThemeLightness::follow(0.30),
            ..ThemeConfig::GRAPHITE
        };
        commit_edit(&mut settings, cfg, ThemeMode::Dark);
        assert_eq!(settings.custom_themes.len(), 1);
        assert_eq!(settings.theme_mode, ThemeMode::Dark);
        let id = settings.theme_preset.parse::<u64>().unwrap();
        let stored = settings.custom_themes[0].config.unwrap();
        assert_eq!(stored.dark.lightness, 0.30);
        assert_eq!(stored.light, ThemeConfig::GRAPHITE.light);
        assert_eq!(id, settings.custom_themes[0].id);

        // 再改一次亮色参数应更新同一条自定义主题，并保留暗色槽位
        let canvas = Rgba::new(40, 40, 40, 255);
        let cfg2 = ThemeConfig {
            grid_strength: 0.4,
            light: ThemeLightness {
                lightness: 0.88,
                canvas_color: Some(canvas),
            },
            ..cfg
        };
        commit_edit(&mut settings, cfg2, ThemeMode::Light);
        assert_eq!(settings.custom_themes.len(), 1);
        let stored = settings.custom_themes[0].config.unwrap();
        assert_eq!(stored.dark.lightness, 0.30);
        assert_eq!(stored.light.lightness, 0.88);
        assert_eq!(stored.light.canvas_color, Some(canvas));
        assert_eq!(stored.grid_strength, 0.4);
        assert_eq!(settings.theme_mode, ThemeMode::Light);
    }

    #[test]
    fn mode_switch_never_creates_custom_theme_and_keeps_per_mode_values() {
        let settings = AudioSettings {
            theme_preset: "forest".to_string(),
            theme_mode: ThemeMode::Dark,
            theme_config: Some(ThemeConfig {
                light: ThemeLightness::follow(0.82),
                dark: ThemeLightness::follow(0.25),
                ..ThemeConfig::FOREST
            }),
            ..AudioSettings::default()
        };
        let mut h = theme_harness(settings);
        assert_eq!(h.state().theme_mode, ThemeMode::Dark);
        assert_eq!(h.state().custom_themes.len(), 0);

        let light_label = t!("settings.theme.light").to_string();
        h.query_by_role_and_label(egui::Role::Button, &light_label)
            .expect("应渲染浅色模式按钮")
            .click();
        h.step();
        h.step();
        assert_eq!(h.state().theme_mode, ThemeMode::Light);
        assert_eq!(h.state().theme_preset, "forest");
        assert_eq!(
            h.state().custom_themes.len(),
            0,
            "切换模式不得创建自定义主题"
        );
        let cfg = h.state().active_theme_config();
        assert_eq!(cfg.light.lightness, 0.82);
        assert_eq!(cfg.dark.lightness, 0.25);

        let dark_label = t!("settings.theme.dark").to_string();
        h.query_by_role_and_label(egui::Role::Button, &dark_label)
            .expect("应渲染深色模式按钮")
            .click();
        h.step();
        h.step();
        assert_eq!(h.state().theme_mode, ThemeMode::Dark);
        assert_eq!(h.state().custom_themes.len(), 0);
        let cfg = h.state().active_theme_config();
        assert_eq!(cfg.light.lightness, 0.82);
        assert_eq!(cfg.dark.lightness, 0.25);
        assert!(crate::theme::dark_mode());
    }
}
