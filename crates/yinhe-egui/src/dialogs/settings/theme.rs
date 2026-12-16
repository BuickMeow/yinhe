use eframe::egui;
use rust_i18n::t;
use yinhe_theme::base::{BaseColors, FIXED_WARNING, Rgba};
use yinhe_theme::egui_colors::derive_theme;

use super::{filter_tab, icon_segmented, text_link_button};
use crate::audio_settings::AudioSettings;
use crate::ui_kit::layout::SlotRow;
use yinhe_editor_core::audio_settings::CustomTheme;

// ── 各分类内容 ──

/// 配色摘要卡：三列由同一个父行矩形一次算出，色块中心与两行文字基线不逐列修补。
fn palette_summary_card(ui: &mut egui::Ui, base: &mut BaseColors, color_changed: &mut bool) {
    let ctx = ui.ctx().clone();
    let tokens = crate::ui_kit::tokens::Tokens::active(&ctx);
    let card_radius = tokens.px(12.0);
    let card_margin_x = tokens.px(16.0).round() as i8;
    let card_margin_y = tokens.px(14.0).round() as i8;
    egui::Frame::new()
        .fill(crate::theme::control_bg())
        .corner_radius(egui::CornerRadius::same(card_radius.round() as u8))
        .inner_margin(egui::Margin::symmetric(card_margin_x, card_margin_y))
        .show(ui, |ui| {
            let row_h = tokens.px(40.0);
            let row = SlotRow::new()
                .fraction(1.0)
                .fraction(1.0)
                .fraction(1.0)
                .gap(tokens.px(14.0))
                .height(row_h);
            row.show(ui, &[], |cells| {
                let items = [
                    (0usize, t!("settings.theme.bg").to_string(), &mut base.bg),
                    (
                        1usize,
                        t!("settings.theme.text").to_string(),
                        &mut base.text,
                    ),
                    (
                        2usize,
                        t!("settings.theme.accent").to_string(),
                        &mut base.accent,
                    ),
                ];
                for (index, name, rgba) in items {
                    cells.child(index, egui::Layout::top_down(egui::Align::Min), |ui| {
                        palette_item(ui, &tokens, &name, rgba, color_changed);
                    });
                }
            });
        });
}

fn palette_item(
    ui: &mut egui::Ui,
    tokens: &crate::ui_kit::tokens::Tokens,
    name: &str,
    rgba: &mut Rgba,
    changed: &mut bool,
) {
    let swatch = tokens.px(40.0);
    let row_h = tokens.px(40.0);
    let inner = SlotRow::new()
        .fixed(swatch)
        .fraction(1.0)
        .gap(tokens.px(11.0))
        .height(row_h);
    inner.show(ui, &[], |cells| {
        cells.child_centered(0, |ui| {
            let mut c = rgba.to_color32();
            if crate::widgets::color_picker::color_edit_button(
                ui,
                &mut c,
                egui::vec2(swatch, swatch),
                name,
            )
            .changed()
            {
                *rgba = Rgba::from_color32(c);
                *changed = true;
            }
        });
        let hex = format!("#{:02X}{:02X}{:02X}", rgba.r, rgba.g, rgba.b);
        cells.child(1, egui::Layout::top_down(egui::Align::Min), |ui| {
            let rect = ui.max_rect();
            let name_h = tokens.px(18.0);
            let hex_h = tokens.px(16.0);
            let line_gap = tokens.px(2.0);
            let total = name_h + line_gap + hex_h;
            let top = rect.center().y - total * 0.5;
            let painter = ui.painter().with_clip_rect(rect);
            let name_pos = egui::pos2(rect.min.x, top);
            let name_font = egui::FontId::new(
                tokens.px(crate::theme::BODY_FONT + 1.0),
                crate::ui_kit::typography::family_for_weight(650),
            );
            let name_galley =
                painter.layout_no_wrap(name.to_owned(), name_font, tokens.palette.text);
            let name_y = name_pos.y + (name_h - name_galley.size().y) * 0.5;
            painter.galley(
                egui::pos2(name_pos.x, name_y),
                name_galley,
                tokens.palette.text,
            );
            let hex_rect = egui::Rect::from_min_size(
                egui::pos2(rect.min.x, top + name_h + line_gap),
                egui::vec2(rect.width(), hex_h),
            );
            let _ = crate::ui_kit::typography::paint_line(
                &painter,
                tokens,
                crate::ui_kit::typography::TypeStyle::Micro,
                tokens.palette.text_3,
                &hex,
                hex_rect,
                false,
            );
        });
    });
}

pub fn show_theme_tab(
    ui: &mut egui::Ui,
    settings: &mut AudioSettings,
    main_ctx: &egui::Context,
) -> bool {
    let mut changed = false;

    let ctx = ui.ctx().clone();
    let scale = |v: f32| crate::scaling::scaled_font(&ctx, v);
    let mut new_base = settings.theme_base;
    let mut color_changed = false;
    let is_dark = settings.theme_base.is_dark();

    // ── 页头：18/26 标题 + 12 号副标题，右对齐带图标亮/暗分段 ──
    let title = t!("settings.theme.heading").to_string();
    let subtitle = t!("settings.theme.subtitle").to_string();
    let light = t!("settings.theme.light").to_string();
    let dark = t!("settings.theme.dark").to_string();
    let mut toggle_clicked = false;
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), scale(46.0)),
        egui::Layout::left_to_right(egui::Align::Min),
        |ui| {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = scale(2.0);
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(&title)
                            .size(scale(crate::theme::SUB_TITLE_FONT + 5.0))
                            .strong()
                            .color(crate::theme::text_primary()),
                    )
                    .truncate(),
                );
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(&subtitle)
                            .size(scale(crate::theme::BODY_FONT))
                            .color(crate::theme::text_secondary()),
                    )
                    .truncate(),
                );
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                let items = [
                    (egui_material_icons::icons::ICON_LIGHT_MODE, light.as_str()),
                    (egui_material_icons::icons::ICON_DARK_MODE, dark.as_str()),
                ];
                if let Some(idx) = icon_segmented(
                    ui,
                    &items,
                    Some(usize::from(is_dark)),
                    crate::widgets::control::h(ui.ctx()),
                    "theme_mode_segmented",
                ) {
                    toggle_clicked = (idx == 1) != is_dark;
                }
            });
        },
    );
    ui.add_space(scale(14.0));

    // ── 配色摘要卡：背景 / 主文字 / 强调色 ──
    palette_summary_card(ui, &mut new_base, &mut color_changed);

    if toggle_clicked {
        // 以选中项的原始基色为锚点，按新全局明暗单次 inverted，避免二次漂移
        let old_is_dark = settings.theme_base.is_dark();
        let new_is_dark = !old_is_dark;
        let orig_base: Option<BaseColors> = if let Ok(id) = settings.theme_preset.parse::<u64>() {
            settings
                .custom_themes
                .iter()
                .find(|c| c.id == id)
                .map(|c| c.base)
        } else {
            BaseColors::preset_by_name(&settings.theme_preset)
        };
        let new_base = if let Some(orig) = orig_base {
            if orig.is_dark() == new_is_dark {
                orig
            } else {
                orig.inverted()
            }
        } else {
            settings.theme_base.inverted()
        };
        settings.theme_base = new_base;
        crate::theme::set_theme(new_base);
        changed = true;
    }
    if color_changed {
        let is_custom = settings
            .theme_preset
            .parse::<u64>()
            .ok()
            .and_then(|id| settings.custom_themes.iter().find(|c| c.id == id))
            .is_some();
        if is_custom {
            if let Some(ct) = settings
                .custom_themes
                .iter_mut()
                .find(|c| c.id.to_string() == settings.theme_preset)
            {
                ct.base = new_base;
            }
            settings.theme_base = new_base;
            crate::theme::set_theme(new_base);
            changed = true;
        } else {
            let next_id = settings
                .custom_themes
                .iter()
                .map(|c| c.id)
                .max()
                .unwrap_or(0)
                + 1;
            let name = {
                let locale = settings.locale.clone();
                if locale.starts_with("zh") {
                    format!("自定义 {}", next_id)
                } else if locale.starts_with("ja") {
                    format!("カスタム {}", next_id)
                } else if locale.starts_with("ko") {
                    format!("커스텀 {}", next_id)
                } else {
                    format!("Custom {}", next_id)
                }
            };
            settings.custom_themes.push(CustomTheme {
                id: next_id,
                name,
                base: new_base,
            });
            settings.theme_base = new_base;
            settings.theme_preset = next_id.to_string();
            crate::theme::set_theme(new_base);
            changed = true;
        }
    }
    ui.add_space(crate::theme::GAP);

    // ── 构建统一主题列表（收藏置顶）──
    // id_str: 预设为 kebab 名，自定义为 id 字符串
    struct Item {
        id_str: String,
        base: BaseColors,
        display: String,
        is_custom: bool,
        custom_id: Option<u64>,
    }
    let mut all: Vec<Item> =
        Vec::with_capacity(settings.custom_themes.len() + BaseColors::PRESETS.len());
    for ct in &settings.custom_themes {
        all.push(Item {
            id_str: ct.id.to_string(),
            base: ct.base,
            display: ct.name.clone(),
            is_custom: true,
            custom_id: Some(ct.id),
        });
    }
    for (name, base) in BaseColors::PRESETS.iter() {
        let key = format!("settings.theme.{}", name.replace('-', "_"));
        let display = t!(key.as_str()).to_string();
        all.push(Item {
            id_str: (*name).to_string(),
            base: *base,
            display,
            is_custom: false,
            custom_id: None,
        });
    }
    // 按收藏分区：收藏的排前面，保持原相对顺序（稳定分区）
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
    let global_is_dark = settings.theme_base.is_dark();

    // ── 预设区标题行：主题预设 + 数量，右侧筛选（全部/收藏/查看全部）──
    let total_count = ordered.len();
    let filter_id = ui.scope_id().with("theme_favorite_only");
    let mut fav_only = ui.data(|d| d.get_temp::<bool>(filter_id)).unwrap_or(false);
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), scale(26.0)),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = scale(6.0);
            ui.label(
                egui::RichText::new(t!("settings.theme.presets_title").as_ref())
                    .size(scale(crate::theme::SUB_TITLE_FONT))
                    .strong()
                    .color(crate::theme::text_primary()),
            );
            ui.label(
                egui::RichText::new(format!("{total_count}"))
                    .size(scale(crate::theme::SMALL_FONT))
                    .color(crate::theme::text_muted()),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = scale(4.0);
                let view_label = t!("settings.theme.view_all", n = total_count).to_string();
                if text_link_button(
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
    ui.add_space(scale(12.0));
    if fav_only {
        ordered.retain(|it| settings.favorite_themes.contains(&it.id_str));
    }
    if fav_only && ordered.is_empty() {
        ui.label(
            egui::RichText::new(t!("settings.theme.empty_favorites").as_ref())
                .size(scale(crate::theme::BODY_FONT))
                .color(crate::theme::text_muted()),
        );
    }

    // ── 网格渲染（自适应列数）+ 星标 + 右键菜单（所有卡片按全局明暗统一显示为深/浅）──
    let mut to_apply: Option<(BaseColors, String)> = None;
    let mut to_toggle_fav: Option<String> = None;
    let mut to_copy: Option<(BaseColors, String)> = None;
    let mut to_delete: Option<u64> = None;
    let mut to_rename: Option<u64> = None;

    // 按实际可用宽度自适应列数，并把剩余宽度均分给卡片，避免最右列留白。
    // 最小卡片宽 158 决定列数；卡片实际宽度 = (可用宽 - 列间距) / 列数。
    let avail_w = ui.available_width();
    let spacing_x = 12.0;
    let min_card_w = 158.0;
    let cols = (((avail_w + spacing_x) / (min_card_w + spacing_x)).floor() as usize).clamp(1, 6);
    let card_w = ((avail_w - spacing_x * (cols.saturating_sub(1)) as f32) / cols as f32)
        .max(min_card_w.min(avail_w));
    let card_h = 102.0;
    egui::Grid::new("theme_cards_grid")
        .num_columns(cols)
        .spacing([12.0, 12.0])
        .show(ui, |ui| {
            let mut col = 0usize;
            for item in &ordered {
                let eff_base = if item.base.is_dark() == global_is_dark {
                    item.base
                } else {
                    item.base.inverted()
                };
                let is_selected =
                    settings.theme_preset == item.id_str && settings.theme_base == eff_base;
                let is_fav = settings.favorite_themes.contains(&item.id_str);
                // 渲染卡片（带星标）——按全局明暗统一显示
                let card_size = egui::vec2(card_w, card_h);
                let (card_rect, card_resp) =
                    ui.allocate_exact_size(card_size, egui::Sense::click());
                let preview = derive_theme(eff_base);
                let accent = crate::theme::accent_active();
                let surface = crate::theme::control_bg();
                let card_fill = if is_selected {
                    yinhe_theme::egui_colors::mix(surface, accent, 0.12)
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
                        let title_pos = card_rect.min + egui::vec2(10.0, 17.0);
                        painter.text(
                            title_pos,
                            egui::Align2::LEFT_CENTER,
                            &item.display,
                            egui::FontId::proportional(scale(crate::theme::BODY_FONT)),
                            crate::theme::text_primary(),
                        );
                    }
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
                    painter.rect_filled(
                        chip_rect,
                        egui::CornerRadius::same(3),
                        preview.accent_active,
                    );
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
                // 选中标记 + 星标（标题行右侧，不遮挡预览）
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
                            FIXED_WARNING.to_color32(),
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
                            scale(12.0),
                            egui_material_icons::icons::ICON_CHECK.font_family(),
                        ),
                        crate::theme::contrast_text(accent),
                    );
                }
                // 内联重命名文本框（仅 is_renaming 的卡）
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
                            .font(egui::FontId::proportional(crate::scaling::scaled_font(
                                ui.ctx(),
                                crate::theme::BODY_FONT,
                            )))
                            .hint_text(t!("settings.theme.custom_name").to_string()),
                    );
                    // 首次进入时自动聚焦
                    if resp.gained_focus() {
                        // 已聚焦
                    }
                    // 请求聚焦（首次）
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
                    if enter {
                        let new_name = settings.ui_session.rename_buffer.trim().to_string();
                        if !new_name.is_empty()
                            && let Some(cid) = item.custom_id
                            && let Some(ct) =
                                settings.custom_themes.iter_mut().find(|c| c.id == cid)
                        {
                            ct.name = new_name;
                            changed = true;
                        }
                        settings.ui_session.rename_custom_id = None;
                        settings.ui_session.rename_buffer.clear();
                    } else if esc {
                        settings.ui_session.rename_custom_id = None;
                        settings.ui_session.rename_buffer.clear();
                    } else if resp.lost_focus() && !enter && !esc {
                        // 失焦视为确认（点击别处）
                        let new_name = settings.ui_session.rename_buffer.trim().to_string();
                        if !new_name.is_empty()
                            && let Some(cid) = item.custom_id
                            && let Some(ct) =
                                settings.custom_themes.iter_mut().find(|c| c.id == cid)
                        {
                            ct.name = new_name;
                            changed = true;
                        }
                        settings.ui_session.rename_custom_id = None;
                        settings.ui_session.rename_buffer.clear();
                    }
                }
                let card_clicked = !is_renaming && card_resp.clicked() && !star_resp.clicked();
                if card_clicked {
                    to_apply = Some((eff_base, item.id_str.clone()));
                }
                // 右键菜单
                card_resp.context_menu(|ui| {
                    let is_fav_inner = settings.favorite_themes.contains(&item.id_str);
                    let fav_label = if is_fav_inner {
                        t!("settings.theme.unfavorite").to_string()
                    } else {
                        t!("settings.theme.favorite").to_string()
                    };
                    if crate::ui_kit::compat::flat_button(ui, fav_label).clicked() {
                        to_toggle_fav = Some(item.id_str.clone());
                        ui.close();
                    }
                    if crate::ui_kit::compat::flat_button(ui, t!("settings.theme.copy").to_string())
                        .clicked()
                    {
                        to_copy = Some((eff_base, item.display.clone()));
                        ui.close();
                    }
                    if item.is_custom {
                        if crate::ui_kit::compat::flat_button(
                            ui,
                            t!("settings.theme.rename").to_string(),
                        )
                        .clicked()
                        {
                            if let Some(cid) = item.custom_id {
                                to_rename = Some(cid);
                            }
                            ui.close();
                        }
                        if crate::ui_kit::compat::flat_button(
                            ui,
                            t!("settings.theme.delete").to_string(),
                        )
                        .clicked()
                        {
                            if let Some(cid) = item.custom_id {
                                to_delete = Some(cid);
                            }
                            ui.close();
                        }
                    }
                });
                // star 的右键也可触发同样菜单（复用）
                star_resp.context_menu(|ui| {
                    let is_fav_inner = settings.favorite_themes.contains(&item.id_str);
                    let fav_label = if is_fav_inner {
                        t!("settings.theme.unfavorite").to_string()
                    } else {
                        t!("settings.theme.favorite").to_string()
                    };
                    if crate::ui_kit::compat::flat_button(ui, fav_label).clicked() {
                        to_toggle_fav = Some(item.id_str.clone());
                        ui.close();
                    }
                    if crate::ui_kit::compat::flat_button(ui, t!("settings.theme.copy").to_string())
                        .clicked()
                    {
                        to_copy = Some((eff_base, item.display.clone()));
                        ui.close();
                    }
                    if item.is_custom {
                        if crate::ui_kit::compat::flat_button(
                            ui,
                            t!("settings.theme.rename").to_string(),
                        )
                        .clicked()
                        {
                            if let Some(cid) = item.custom_id {
                                to_rename = Some(cid);
                            }
                            ui.close();
                        }
                        if crate::ui_kit::compat::flat_button(
                            ui,
                            t!("settings.theme.delete").to_string(),
                        )
                        .clicked()
                        {
                            if let Some(cid) = item.custom_id {
                                to_delete = Some(cid);
                            }
                            ui.close();
                        }
                    }
                });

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
    if let Some((base, id_str)) = to_apply {
        settings.theme_base = base;
        settings.theme_preset = id_str;
        crate::theme::set_theme(base);
        changed = true;
    }
    if let Some((base, display)) = to_copy {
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
        let name = format!("{display}{suffix}");
        settings.custom_themes.push(CustomTheme {
            id: next_id,
            name: name.clone(),
            base,
        });
        // 复制后不自动切换，仅收藏排序会将其前置？保持当前选中不变
        changed = true;
    }
    if let Some(id) = to_delete {
        settings.custom_themes.retain(|c| c.id != id);
        settings.favorite_themes.retain(|s| s != &id.to_string());
        // 若删除的是当前选中，退回默认预设
        if settings.theme_preset == id.to_string() {
            settings.theme_base = BaseColors::DARK;
            settings.theme_preset = "ink-wash".to_string();
            crate::theme::set_theme(BaseColors::DARK);
        }
        changed = true;
    }
    if let Some(id) = to_rename
        && let Some(ct) = settings.custom_themes.iter().find(|c| c.id == id)
    {
        settings.ui_session.rename_custom_id = Some(id);
        settings.ui_session.rename_buffer = ct.name.clone();
    }

    let _ = main_ctx;
    changed
}

#[cfg(test)]
mod tests {
    use egui_kittest::kittest::Queryable;

    use super::*;

    fn painted_text_center_near(
        h: &egui_kittest::Harness<'_, AudioSettings>,
        text: &str,
        swatch: egui::Rect,
    ) -> (f32, f32) {
        let found: Vec<(f32, f32)> = h
            .output()
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Text(t) if t.galley.text() == text => {
                    let center = egui::pos2(
                        t.pos.x + t.galley.size().x * 0.5,
                        t.pos.y + t.galley.size().y * 0.5,
                    );
                    (center.x > swatch.max.x - 4.0 && (center.y - swatch.center().y).abs() < 24.0)
                        .then_some((center.x, center.y))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            found.len(),
            1,
            "色卡文字 {text:?} 应只绘制一次，实际 {found:?}"
        );
        found[0]
    }

    #[test]
    fn theme_color_swatches_share_center_and_baselines() {
        let settings = AudioSettings::default();
        let base = settings.theme_base;
        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_size(egui::vec2(1000.0, 800.0))
            .build_ui_state(
                move |ui, settings: &mut AudioSettings| {
                    let ctx = ui.ctx().clone();
                    show_theme_tab(ui, settings, &ctx);
                },
                settings,
            );
        h.step();
        h.step();

        let names = [
            t!("settings.theme.bg").to_string(),
            t!("settings.theme.text").to_string(),
            t!("settings.theme.accent").to_string(),
        ];
        let hexes = [
            format!("#{:02X}{:02X}{:02X}", base.bg.r, base.bg.g, base.bg.b),
            format!("#{:02X}{:02X}{:02X}", base.text.r, base.text.g, base.text.b),
            format!(
                "#{:02X}{:02X}{:02X}",
                base.accent.r, base.accent.g, base.accent.b
            ),
        ];
        let mut swatch_centers = Vec::new();
        let mut name_centers = Vec::new();
        let mut hex_centers = Vec::new();
        for (name, hex) in names.iter().zip(hexes.iter()) {
            let node = h.get_by_role_and_label(egui::Role::Button, name);
            let rect = node.rect();
            swatch_centers.push(rect.center().y);
            let (_, name_cy) = painted_text_center_near(&h, name, rect);
            let (_, hex_cy) = painted_text_center_near(&h, hex, rect);
            name_centers.push(name_cy);
            hex_centers.push(hex_cy);
        }
        for (i, c) in swatch_centers.iter().enumerate() {
            assert!(
                (c - swatch_centers[0]).abs() < 0.01,
                "三色块纵向中心应一致：{swatch_centers:?}（第 {i} 项）"
            );
            assert!(
                (name_centers[i] - name_centers[0]).abs() < 0.01,
                "三列名称应同基线：{name_centers:?}"
            );
            assert!(
                (hex_centers[i] - hex_centers[0]).abs() < 0.01,
                "三列 HEX 应同基线：{hex_centers:?}"
            );
        }
        let text_block_center = (name_centers[0] + hex_centers[0]) * 0.5;
        assert!(
            (text_block_center - swatch_centers[0]).abs() < 1.0,
            "文字两行整体应与色块同中心：text={text_block_center} swatch={}",
            swatch_centers[0]
        );
    }
}
