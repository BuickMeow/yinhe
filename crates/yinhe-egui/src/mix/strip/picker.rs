//! 插件选择器与发送面板。

use eframe::egui;
use rust_i18n::t;
use yinhe_audio::InsertTarget;

use crate::mix::plugin_instance::PluginEntry;
use crate::ui_kit::controls::ButtonKind;
use crate::ui_kit::typography::TypeStyle;
use crate::ui_kit::{ColorRole, Tokens, components, controls, typography};
use egui_material_icons::icons::*;

use super::*;

/// 插件选择器窗口 id（打开动作与窗口声明共用一个来源）。
///
/// 乐器/效果器两个入口互斥，共用同一个窗口。
pub(crate) fn picker_viewport_id() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("mix_plugin_picker")
}

/// 选择器左侧分类页签。
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum PickerTab {
    /// 全部（所有插件 + 内置合成器）。
    #[default]
    All,
    /// 乐器（内置合成器 + 插件乐器）。
    Instrument,
    /// 效果器（插件效果器）。
    Effect,
    /// 扩展（全部已安装的 VST / CLAP 插件，不含内置）。
    Extension,
}

/// 选择器中内置合成器行的选中 id（非插件条目）。
const BUILTIN_SELECTED_ID: &str = "__builtin__";

impl PickerTab {
    const ALL: [Self; 4] = [Self::All, Self::Instrument, Self::Effect, Self::Extension];

    fn icon(self) -> egui_material_icons::MaterialIcon {
        use egui_material_icons::icons::*;
        match self {
            Self::All => ICON_APPS,
            Self::Instrument => ICON_PIANO,
            Self::Effect => ICON_GRADIENT,
            Self::Extension => ICON_EXTENSION,
        }
    }

    fn label(self) -> String {
        match self {
            Self::All => t!("mix.picker_tab_all").to_string(),
            Self::Instrument => t!("mix.picker_tab_instrument").to_string(),
            Self::Effect => t!("mix.picker_tab_effect").to_string(),
            Self::Extension => t!("mix.picker_tab_extension").to_string(),
        }
    }

    /// 该条目是否属于本分类。
    fn matches(self, plugin: &PluginEntry) -> bool {
        match self {
            Self::All => true,
            Self::Instrument => plugin.is_instrument,
            Self::Effect => plugin.is_effect,
            Self::Extension => true,
        }
    }

    /// 是否显示内置合成器项（全部 / 乐器分类）。
    fn shows_builtin(self) -> bool {
        matches!(self, Self::All | Self::Instrument)
    }
}

/// 选择器用途：效果器（insert 链）或乐器（MIDI 通道挂载）。
#[derive(Clone, Copy)]
enum PickerKind {
    /// 效果器：选中插件加到 `target` 的 insert 链。
    Effect { target: InsertTarget },
    /// 乐器：选中插件挂到 MIDI 通道；内置合成器项 = 清除插件挂载。
    Instrument { channel: u8 },
    /// 重新定位：把选中插件写回 `target` 的指定槽位（保留槽位顺序）。
    Relocate { target: InsertTarget, slot: usize },
}

impl PickerKind {
    fn viewport_id(self) -> egui::ViewportId {
        // 统一窗口：乐器/效果器共用（两入口互斥，同一时刻只开一个）。
        picker_viewport_id()
    }

    /// 语境是否允许加载该插件（效果器语境不接受乐器插件）。
    fn can_pick(self, plugin: &PluginEntry) -> bool {
        match self {
            Self::Effect { .. } | Self::Relocate { .. } => plugin.is_effect,
            Self::Instrument { .. } => true,
        }
    }

    /// 选中一个插件条目：按语境与插件类型分派——
    /// 乐器语境选乐器 = 挂到通道；乐器语境选效果器 = 加到该通道 insert 链；
    /// 效果器语境只接受效果器。
    fn pick_plugin(self, plugin: &PluginEntry, actions: &mut Vec<MixAction>) {
        match self {
            Self::Effect { target } if plugin.is_effect => actions.push(MixAction::AddInsert {
                target,
                plugin: plugin.clone(),
            }),
            Self::Relocate { target, slot } if plugin.is_effect => {
                actions.push(MixAction::RelocateInsert {
                    target,
                    slot,
                    plugin: plugin.clone(),
                })
            }
            Self::Instrument { channel } if plugin.is_instrument => {
                actions.push(MixAction::AssignInstrument {
                    channel,
                    plugin: plugin.clone(),
                })
            }
            Self::Instrument { channel } => actions.push(MixAction::AddInsert {
                target: yinhe_types::ChannelId::Ap(yinhe_types::ApChannelId::new(
                    yinhe_types::ApGroupId(u16::from(channel)),
                    0,
                )),
                plugin: plugin.clone(),
            }),
            _ => {}
        }
    }

    /// 点击内置合成器（仅乐器）：清空该通道的插件乐器链（回到默认内置合成器）。
    fn pick_builtin(self, actions: &mut Vec<MixAction>) {
        if let Self::Instrument { channel } = self {
            actions.push(MixAction::ClearInstruments { channel });
        }
    }

    /// 窗口关闭后清理打开标记（两个入口共用同一窗口）。
    fn clear_open(self, app: &mut App) {
        app.mix_host.ui.picker_for = None;
        app.mix_host.ui.instrument_picker_for = None;
        app.mix_host.ui.relocate_picker_for = None;
    }
}

fn clear_instruments_confirm_id() -> egui::Id {
    egui::Id::unique("mix_picker_clear_instruments_confirm")
}

/// 当前选择会清空通道乐器链时，返回将被移除的插件乐器数量。
fn clear_instruments_count(app: &App, kind: PickerKind) -> usize {
    let PickerKind::Instrument { channel } = kind else {
        return 0;
    };
    if app.mix_host.ui.picker_selected.as_deref() != Some(BUILTIN_SELECTED_ID) {
        return 0;
    }
    let Some(idx) = app.docs.workspace().active_doc else {
        return 0;
    };
    app.docs
        .workspace()
        .documents
        .get(idx)
        .and_then(|doc| doc.mixer.racks.get(channel as usize))
        .map_or(0, |rack| rack.instruments.len())
}

/// 加载当前选中项（双击 / 「好」共用）：插件按语境分派，内置合成器清空乐器链。
fn pick_selected(app: &App, kind: PickerKind, actions: &mut Vec<MixAction>) {
    let Some(sel) = app.mix_host.ui.picker_selected.clone() else {
        return;
    };
    if sel == BUILTIN_SELECTED_ID {
        kind.pick_builtin(actions);
        return;
    }
    if let Some(p) = app
        .mix_host
        .ui
        .scanned
        .as_ref()
        .and_then(|list| list.iter().find(|p| p.id == sel))
        && p.error.is_none()
        && kind.can_pick(p)
    {
        kind.pick_plugin(p, actions);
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

#[derive(Clone)]
struct PickerRowView {
    id: String,
    label: String,
    format: yinhe_mixer::PluginFormat,
    enabled: bool,
    selected: bool,
    hover: Option<String>,
    header: bool,
    height: f32,
}

fn picker_rows(app: &App, kind: PickerKind, tokens: &Tokens) -> Vec<PickerRowView> {
    let filter = app.mix_host.ui.picker_filter.to_lowercase();
    let fav_only = app.mix_host.ui.picker_fav_only;
    let tab = app.mix_host.ui.picker_tab;
    let selected = app.mix_host.ui.picker_selected.as_deref();
    let favorites = &app.settings.audio().favorite_plugins;
    let builtin_label = t!("dock.builtin_synth").to_string();
    let builtin_matches = filter.is_empty()
        || builtin_label.to_lowercase().contains(&filter)
        || "builtin".contains(&filter)
        || "built-in".contains(&filter)
        || "built in".contains(&filter)
        || "synth".contains(&filter);
    let mut rows = Vec::new();
    if tab.shows_builtin() && !fav_only && builtin_matches {
        rows.push(PickerRowView {
            id: BUILTIN_SELECTED_ID.to_owned(),
            label: builtin_label,
            format: yinhe_mixer::PluginFormat::Builtin,
            enabled: true,
            selected: selected == Some(BUILTIN_SELECTED_ID),
            hover: Some(t!("hint.mix.picker_builtin").to_string()),
            header: false,
            height: tokens.px(36.0),
        });
    }
    if let Some(plugins) = app.mix_host.ui.scanned.as_ref() {
        let mut list: Vec<&PluginEntry> = plugins
            .iter()
            .filter(|p| tab.matches(p))
            .filter(|p| !fav_only || favorites.iter().any(|f| f == &p.id))
            .filter(|p| filter.is_empty() || p.name.to_lowercase().contains(&filter))
            .collect();
        list.sort_by(|a, b| a.vendor.cmp(&b.vendor).then_with(|| a.name.cmp(&b.name)));
        let mut last_vendor: Option<&str> = None;
        for p in list {
            if !p.vendor.is_empty() && last_vendor != Some(p.vendor.as_str()) {
                rows.push(PickerRowView {
                    id: String::new(),
                    label: p.vendor.clone(),
                    format: yinhe_mixer::PluginFormat::Builtin,
                    enabled: false,
                    selected: false,
                    hover: None,
                    header: true,
                    height: tokens.px(22.0),
                });
                last_vendor = Some(p.vendor.as_str());
            }
            let error = p.error.clone();
            let applicable = kind.can_pick(p);
            let enabled = error.is_none() && applicable;
            let hover = if let Some(err) = error {
                Some(err)
            } else if !applicable {
                Some(t!("mix.picker_not_applicable").to_string())
            } else {
                Some(t!("hint.mix.picker_plugin").to_string())
            };
            rows.push(PickerRowView {
                id: p.id.clone(),
                label: p.display_name(),
                format: p.format,
                enabled,
                selected: selected == Some(p.id.as_str()),
                hover,
                header: false,
                height: tokens.px(36.0),
            });
        }
    }
    rows
}

fn format_label(format: yinhe_mixer::PluginFormat) -> String {
    match format {
        yinhe_mixer::PluginFormat::Clap => "CLAP".to_owned(),
        yinhe_mixer::PluginFormat::Vst3 => "VST3".to_owned(),
        yinhe_mixer::PluginFormat::Builtin => t!("mix.picker_format_builtin").to_string(),
    }
}

fn plugin_kind_meta(p: &PluginEntry) -> String {
    let kind = if p.is_instrument {
        t!("mix.picker_tab_instrument")
    } else if p.is_effect {
        t!("mix.picker_tab_effect")
    } else {
        t!("mix.picker_tab_extension")
    };
    format!("{kind} · {}", format_label(p.format))
}

fn picker_star_button(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    rect: egui::Rect,
    active: bool,
    name: &str,
    enabled: bool,
) -> egui::Response {
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let mut resp = ui.interact(rect, ui.scope_id().with(("picker_star", name)), sense);
    if enabled {
        resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    }
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, enabled, active, name.to_owned())
    });
    if ui.is_rect_visible(rect) {
        let color = if !enabled {
            tokens.color(ColorRole::Disabled)
        } else if active {
            tokens.palette.warning
        } else {
            tokens.palette.text_2
        };
        if resp.hovered() && enabled {
            ui.painter()
                .rect_filled(rect, tokens.px(8.0), tokens.palette.surface_hover);
        }
        let icon = if active {
            ICON_STAR
        } else {
            ICON_STAR.outlined()
        };
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            icon.codepoint,
            egui::FontId::new(tokens.px(16.0), icon.font_family()),
            color,
        );
    }
    resp
}

fn picker_tabs_kit(ui: &mut egui::Ui, tokens: &Tokens, app: &mut App, area: egui::Rect) {
    let btn = tokens.px(32.0);
    let gap = tokens.px(6.0);
    let top = area.min.y + tokens.px(8.0);
    let x = area.min.x + (area.width() - btn).max(0.0) * 0.5;
    let mut chosen = None;
    for (index, tab) in PickerTab::ALL.into_iter().enumerate() {
        let rect = egui::Rect::from_min_size(
            egui::pos2(x, top + index as f32 * (btn + gap)),
            egui::vec2(btn, btn),
        );
        let name = tab.label();
        let active = app.mix_host.ui.picker_tab == tab;
        let resp = slot_ui(ui, rect, egui::Layout::top_down(egui::Align::Min), |ui| {
            controls::icon_button(ui, tokens, tab.icon(), name.as_str(), active, true)
        })
        .on_hover_text(name);
        if resp.clicked() {
            chosen = Some(tab);
        }
    }
    if let Some(tab) = chosen {
        app.mix_host.ui.picker_tab = tab;
        app.mix_host.ui.picker_selected = None;
    }
}

fn picker_info_kit(ui: &mut egui::Ui, tokens: &Tokens, app: &mut App, area: egui::Rect) {
    let selected = app.mix_host.ui.picker_selected.clone();
    let plugin = selected.as_deref().and_then(|id| {
        app.mix_host
            .ui
            .scanned
            .as_ref()
            .and_then(|list| list.iter().find(|p| p.id == id).cloned())
    });
    let is_fav = plugin.as_ref().is_some_and(|p| {
        app.settings
            .audio()
            .favorite_plugins
            .iter()
            .any(|f| f == &p.id)
    });
    let buttons_top = area.max.y - tokens.px(32.0);
    let clip = egui::Rect::from_min_max(
        area.min,
        egui::pos2(area.max.x, (buttons_top - tokens.px(6.0)).max(area.min.y)),
    );
    let painter = ui.painter().clone().with_clip_rect(clip);
    let top = area.min.y + tokens.px(4.0);
    let title_h = tokens.px(20.0);
    let mut toggle_fav = false;

    match selected.as_deref() {
        None => {
            let text = t!("mix.picker_info_empty").to_string();
            let g = typography::layout_wrapped(
                &painter,
                tokens,
                TypeStyle::Caption,
                tokens.palette.text_2,
                &text,
                area.width(),
            );
            painter.galley(top_pos(area, top), g, tokens.palette.text_2);
        }
        Some(BUILTIN_SELECTED_ID) => {
            let title = t!("dock.builtin_synth");
            let g = typography::layout_no_wrap(
                &painter,
                tokens,
                TypeStyle::H2,
                tokens.palette.text,
                title.as_ref(),
            );
            painter.galley(
                egui::pos2(area.min.x, top + (title_h - g.size().y) * 0.5),
                g,
                tokens.palette.text,
            );
            let meta_y = top + title_h + tokens.px(6.0);
            let meta = format!(
                "{} · {}",
                t!("mix.picker_tab_instrument"),
                t!("mix.picker_format_builtin")
            );
            let meta_g = typography::layout_truncated(
                &painter,
                tokens,
                TypeStyle::Micro,
                tokens.palette.text_3,
                &meta,
                area.width(),
            );
            painter.galley(
                egui::pos2(
                    area.min.x,
                    meta_y + (tokens.px(16.0) - meta_g.size().y) * 0.5,
                ),
                meta_g,
                tokens.palette.text_3,
            );
            let cap_y = meta_y + tokens.px(16.0) + tokens.px(6.0) + tokens.px(4.0);
            let text = t!("mix.picker_info_empty").to_string();
            let g = typography::layout_wrapped(
                &painter,
                tokens,
                TypeStyle::Caption,
                tokens.palette.text_2,
                &text,
                area.width(),
            );
            painter.galley(egui::pos2(area.min.x, cap_y), g, tokens.palette.text_2);
        }
        Some(_) => {
            let Some(p) = plugin.as_ref() else {
                return;
            };
            let star_size = tokens.px(24.0);
            let star_rect = egui::Rect::from_min_size(
                egui::pos2(area.max.x - star_size, top - tokens.px(2.0)),
                egui::vec2(star_size, star_size),
            );
            let hint = t!("hint.mix.picker_favorite").to_string();
            let star =
                picker_star_button(ui, tokens, star_rect, is_fav, &hint, true).on_hover_text(&hint);
            if star.clicked() {
                toggle_fav = true;
            }
            let title_max = (area.width() - star_size - tokens.px(6.0)).max(1.0);
            let g = typography::layout_truncated(
                &painter,
                tokens,
                TypeStyle::H2,
                tokens.palette.text,
                &p.name,
                title_max,
            );
            painter.galley(
                egui::pos2(area.min.x, top + (title_h - g.size().y) * 0.5),
                g,
                tokens.palette.text,
            );
            let meta_y = top + title_h + tokens.px(6.0);
            let meta = plugin_kind_meta(p);
            let meta_g = typography::layout_truncated(
                &painter,
                tokens,
                TypeStyle::Micro,
                tokens.palette.text_3,
                &meta,
                area.width(),
            );
            painter.galley(
                egui::pos2(
                    area.min.x,
                    meta_y + (tokens.px(16.0) - meta_g.size().y) * 0.5,
                ),
                meta_g,
                tokens.palette.text_3,
            );
            let mut y = meta_y + tokens.px(16.0) + tokens.px(6.0);
            if !p.vendor.is_empty() {
                let g = typography::layout_wrapped(
                    &painter,
                    tokens,
                    TypeStyle::Label,
                    tokens.palette.text_2,
                    &p.vendor,
                    area.width(),
                );
                let h = g.size().y;
                painter.galley(egui::pos2(area.min.x, y), g, tokens.palette.text_2);
                y += h + tokens.px(4.0);
            }
            let path = p.path.display().to_string();
            let g = typography::layout_wrapped(
                &painter,
                tokens,
                TypeStyle::Caption,
                tokens.palette.text,
                &path,
                area.width(),
            );
            let path_rect = egui::Rect::from_min_size(
                egui::pos2(area.min.x, y),
                egui::vec2(area.width(), g.size().y),
            );
            painter.galley(egui::pos2(area.min.x, y), g, tokens.palette.text);
            let hover = ui.interact(
                path_rect,
                ui.scope_id().with(("picker_path", p.id.as_str())),
                egui::Sense::hover(),
            );
            hover.on_hover_text(&path);
        }
    }

    if toggle_fav && let Some(p) = plugin.as_ref() {
        if is_fav {
            app.settings
                .audio_mut()
                .favorite_plugins
                .retain(|f| f != &p.id);
        } else {
            app.settings.audio_mut().favorite_plugins.push(p.id.clone());
        }
        app.settings.audio_mut().save();
    }
}

fn top_pos(area: egui::Rect, top: f32) -> egui::Pos2 {
    egui::pos2(area.min.x, top)
}

fn picker_buttons_kit(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    app: &mut App,
    kind: PickerKind,
    actions: &mut Vec<MixAction>,
    close: &mut bool,
    area: egui::Rect,
) {
    let ok_enabled = app.mix_host.ui.picker_selected.is_some();
    let mut cancel = false;
    let mut ok = false;
    slot_ui(
        ui,
        area,
        egui::Layout::right_to_left(egui::Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = tokens.px(8.0);
            let ok_text = t!("mix.picker_ok").to_string();
            let cancel_text = t!("mix.picker_cancel").to_string();
            let ok_resp = controls::button_sized(
                ui,
                tokens,
                ok_text.as_str(),
                ButtonKind::Primary,
                76.0,
                ok_enabled,
            );
            let cancel_resp = controls::button_sized(
                ui,
                tokens,
                cancel_text.as_str(),
                ButtonKind::Ghost,
                76.0,
                true,
            );
            ok = ok_resp.clicked();
            cancel = cancel_resp.clicked();
        },
    );
    if cancel {
        *close = true;
    }
    if ok {
        if clear_instruments_count(app, kind) > 0 {
            crate::dialogs::confirm::request(ui.ctx(), clear_instruments_confirm_id());
        } else {
            pick_selected(app, kind, actions);
            *close = true;
        }
    }
}

fn picker_middle_kit(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    app: &mut App,
    kind: PickerKind,
    actions: &mut Vec<MixAction>,
    close: &mut bool,
    area: egui::Rect,
) {
    let search_h = tokens.px(32.0);
    let search_rect = egui::Rect::from_min_size(area.min, egui::vec2(area.width(), search_h));
    let mut filter = app.mix_host.ui.picker_filter.clone();
    let mut fav_only = app.mix_host.ui.picker_fav_only;
    let hint = t!("mix.search").to_string();
    slot_ui(
        ui,
        search_rect,
        egui::Layout::top_down(egui::Align::Min),
        |ui| {
            controls::text_field(
                ui,
                tokens,
                &mut filter,
                search_rect.width() / tokens.factor,
                &hint,
                "mix_picker_search_kit",
                true,
            )
        },
    )
    .on_hover_text(t!("hint.mix.picker_search"));
    let star_rect = egui::Rect::from_min_size(
        egui::pos2(search_rect.max.x - tokens.px(32.0), search_rect.min.y),
        egui::vec2(tokens.px(32.0), tokens.px(32.0)),
    );
    let fav_hint = t!("hint.mix.picker_fav_filter").to_string();
    let star_resp = picker_star_button(ui, tokens, star_rect, fav_only, &fav_hint, true)
        .on_hover_text(&fav_hint);
    if star_resp.clicked() {
        fav_only = !fav_only;
    }
    app.mix_host.ui.picker_filter = filter;
    app.mix_host.ui.picker_fav_only = fav_only;

    let list_rect = egui::Rect::from_min_max(
        egui::pos2(area.min.x, search_rect.max.y + tokens.px(8.0)),
        area.max,
    );
    ui.painter()
        .rect_filled(list_rect, tokens.px(12.0), tokens.palette.surface);
    let card_inner = list_rect.shrink2(egui::vec2(tokens.px(6.0), tokens.px(6.0)));
    let rows = picker_rows(app, kind, tokens);
    let mut tops = Vec::with_capacity(rows.len());
    let mut y = 0.0f32;
    for row in &rows {
        tops.push(y);
        y += row.height;
    }
    let total = match rows.last() {
        Some(last) => tops[tops.len() - 1] + last.height,
        None => 0.0,
    };
    let mut clicked: Option<String> = None;
    let mut activated: Option<String> = None;
    slot_ui(
        ui,
        card_inner,
        egui::Layout::top_down(egui::Align::Min),
        |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
            egui::ScrollArea::vertical()
                .id_salt("mix_plugin_picker_list")
                .auto_shrink([false, false])
                .show_viewport(ui, |ui, viewport| {
                    ui.set_width(ui.available_width().max(1.0));
                    ui.set_height(total.max(1.0));
                    let origin = ui.max_rect().min;
                    let width = ui.max_rect().width().max(1.0);
                    if rows.is_empty() {
                        let text = t!("mix.picker_empty").to_string();
                        let g = typography::layout_wrapped(
                            ui.painter(),
                            tokens,
                            TypeStyle::Caption,
                            tokens.palette.text_2,
                            &text,
                            width,
                        );
                        ui.painter().galley(origin, g, tokens.palette.text_2);
                        return;
                    }
                    let start = tops.partition_point(|&top| top < viewport.min.y);
                    let mut index = start;
                    while index < rows.len() && tops[index] < viewport.max.y {
                        let row = &rows[index];
                        let top = tops[index];
                        let rect = egui::Rect::from_min_size(
                            egui::pos2(origin.x, origin.y + top),
                            egui::vec2(width, row.height),
                        );
                        if rect.max.y >= viewport.min.y && rect.min.y <= viewport.max.y {
                            if row.header {
                                let _ = typography::paint_line(
                                    ui.painter(),
                                    tokens,
                                    TypeStyle::SectionKicker,
                                    tokens.palette.text_3,
                                    &row.label,
                                    egui::Rect::from_min_max(
                                        egui::pos2(rect.min.x + tokens.px(6.0), rect.min.y),
                                        rect.max,
                                    ),
                                    false,
                                );
                            } else {
                                let right = format_label(row.format);
                                let mut child = ui.new_child(
                                    egui::UiBuilder::new()
                                        .max_rect(rect)
                                        .layout(egui::Layout::top_down(egui::Align::Min)),
                                );
                                child.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
                                let resp = components::list_row(
                                    &mut child,
                                    tokens,
                                    &row.label,
                                    right.as_str(),
                                    row.selected,
                                    row.enabled,
                                );
                                let resp = if let Some(hover) = &row.hover {
                                    resp.on_hover_text(hover)
                                } else {
                                    resp
                                };
                                if row.enabled {
                                    if resp.double_clicked() {
                                        activated = Some(row.id.clone());
                                    } else if resp.clicked() {
                                        clicked = Some(row.id.clone());
                                    }
                                }
                            }
                        }
                        index += 1;
                    }
                });
        },
    );
    if let Some(id) = clicked {
        app.mix_host.ui.picker_selected = Some(id);
    }
    if let Some(id) = activated {
        app.mix_host.ui.picker_selected = Some(id);
        if clear_instruments_count(app, kind) > 0 {
            crate::dialogs::confirm::request(ui.ctx(), clear_instruments_confirm_id());
        } else {
            pick_selected(app, kind, actions);
            *close = true;
        }
    }
}

fn picker_window(
    app: &mut App,
    ctx: &egui::Context,
    kind: PickerKind,
    actions: &mut Vec<MixAction>,
) {
    let id = kind.viewport_id();
    crate::chrome::dialog::raise_on_open(ctx, id);
    let title = t!("mix.picker_title").to_string();
    let mut close = false;
    let tokens = Tokens::new(ctx, crate::theme::dark_mode());
    ctx.show_viewport_immediate(
        id,
        crate::chrome::dialog::centered_viewport_builder(ctx, title.as_ref(), [680.0, 460.0], true),
        |vctx, _class| {
            if vctx.input(|i| i.viewport().close_requested())
                || vctx.input(|i| i.key_pressed(egui::Key::Escape))
            {
                close = true;
            }
            let mut closed = close;
            egui::CentralPanel::default()
                .frame(
                    egui::Frame::new()
                        .fill(tokens.palette.bg)
                        .inner_margin(egui::Margin::same(0)),
                )
                .show(vctx, |ui| {
                    let window = ui.max_rect();
                    ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
                    ui.painter().rect_filled(window, 0.0, tokens.palette.bg);
                    components::dialog_titlebar(
                        ui,
                        &tokens,
                        title.as_ref(),
                        "picker_kit_title",
                        true,
                        &mut closed,
                    );
                    let content = egui::Rect::from_min_max(
                        egui::pos2(
                            window.min.x,
                            window.min.y + tokens.px(crate::theme::TITLE_BAR_H),
                        ),
                        window.max,
                    );
                    let edge = tokens.px(12.0);
                    let grid = egui::Rect::from_min_max(
                        content.min,
                        egui::pos2(content.max.x - edge, content.max.y),
                    );
                    let left_w = tokens.px(50.0);
                    let right_w = tokens.px(196.0);
                    let gap = tokens.px(12.0);
                    let middle_w = (grid.width() - left_w - right_w - 2.0 * gap).max(1.0);
                    let left_rect = egui::Rect::from_min_max(
                        grid.min,
                        egui::pos2(grid.min.x + left_w, grid.max.y),
                    );
                    let middle_rect = egui::Rect::from_min_max(
                        egui::pos2(grid.min.x + left_w + gap, grid.min.y),
                        egui::pos2(grid.min.x + left_w + gap + middle_w, grid.max.y),
                    );
                    let right_rect = egui::Rect::from_min_max(
                        egui::pos2(middle_rect.max.x + gap, grid.min.y),
                        egui::pos2(grid.max.x, grid.max.y),
                    );
                    picker_tabs_kit(ui, &tokens, app, left_rect);
                    picker_middle_kit(ui, &tokens, app, kind, actions, &mut closed, middle_rect);
                    picker_info_kit(ui, &tokens, app, right_rect);
                    let button_rect = egui::Rect::from_min_size(
                        egui::pos2(right_rect.min.x, right_rect.max.y - tokens.px(32.0)),
                        egui::vec2(right_rect.width(), tokens.px(32.0)),
                    );
                    picker_buttons_kit(ui, &tokens, app, kind, actions, &mut closed, button_rect);
                });
            let count = clear_instruments_count(app, kind);
            let confirm_id = clear_instruments_confirm_id();
            if count > 0 {
                let title = t!("confirm.clear_instruments.title");
                let message = t!("confirm.clear_instruments.message", count = count);
                if crate::dialogs::confirm::show_pending(
                    vctx.ctx(),
                    confirm_id,
                    title.as_ref(),
                    message.as_ref(),
                    t!("common.confirm").as_ref(),
                ) == Some(true)
                {
                    pick_selected(app, kind, actions);
                    closed = true;
                }
            } else {
                crate::dialogs::confirm::cancel(vctx.ctx(), confirm_id);
            }
            if closed {
                close = true;
            }
        },
    );
    if close {
        crate::chrome::dialog::mark_viewport_closed(ctx, id);
        kind.clear_open(app);
    }
}

pub(crate) fn plugin_picker(
    app: &mut App,
    ctx: &egui::Context,
    target: InsertTarget,
    actions: &mut Vec<MixAction>,
) {
    picker_window(app, ctx, PickerKind::Effect { target }, actions);
}

pub(crate) fn relocate_picker(
    app: &mut App,
    ctx: &egui::Context,
    target: InsertTarget,
    slot: usize,
    actions: &mut Vec<MixAction>,
) {
    picker_window(app, ctx, PickerKind::Relocate { target, slot }, actions);
}

pub(crate) fn instrument_picker(
    app: &mut App,
    ctx: &egui::Context,
    channel: u8,
    actions: &mut Vec<MixAction>,
) {
    picker_window(app, ctx, PickerKind::Instrument { channel }, actions);
}
