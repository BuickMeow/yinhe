//! HUD 导航/首页/变换/添加页与运行时展示状态（不落盘）。
//!
//! 首页和添加是临时覆盖层，不改底下各组选择、展开或滚动；固定操作才写
//! `EditHudPreferences::groups`。目录条目只负责收集动作，任务/工具/侧栏
//! 打开由 App 按统一目标规则执行。

use eframe::egui;
use egui_material_icons::icons::{ICON_CLOSE, ICON_EXPAND_LESS, ICON_EXPAND_MORE, ICON_KEEP};
use rust_i18n::t;
use yinhe_editor_core::audio_settings::layout::EditHudPreferences;
use yinhe_editor_core::audio_settings::ui_session::PanelContainer;
use yinhe_editor_core::right_panel_layout::PanelKind;

use crate::menu_model::{Menu, MenuItem};
use crate::panel_catalog::{
    self, CatalogAvailability, CatalogAvailabilityInput, CatalogCategory, CatalogEntry, CatalogId,
    CatalogSafety,
};
use crate::ui_kit::tokens::Tokens;
use crate::ui_kit::typography::{self, TypeStyle};

use super::EditHudHost;

/// HUD 临时覆盖页（不保存为业务对象）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub(crate) enum HudOverlay {
    #[default]
    None,
    Home,
    Transform,
    Add,
}

impl HudOverlay {
    pub(crate) fn title_key(self) -> Option<&'static str> {
        match self {
            Self::None => None,
            Self::Home => Some("edit_hud.nav.home"),
            Self::Transform => Some("panel.category.transform"),
            Self::Add => Some("edit_hud.nav.add"),
        }
    }
}

/// HUD 标签拖动状态（运行期，不落盘）。
#[derive(Clone, Copy, Debug)]
pub(crate) struct HudTabDrag {
    pub kind: PanelKind,
    pub started: bool,
}

/// HUD 分组拖动排序状态（拖出/ Esc 不改布局）。
#[derive(Clone, Copy, Debug)]
pub(crate) struct HudGroupDrag {
    pub from_group: usize,
    pub started: bool,
}

/// 首页结果拖到 HUD 页签（运行期）。
#[derive(Clone, Copy, Debug)]
pub(crate) struct CatalogDrag {
    pub id: CatalogId,
    pub started: bool,
}

/// HUD 运行时导航状态（不写工程、不跨启动恢复）。
#[derive(Clone, Debug)]
pub(crate) struct HudNav {
    pub overlay: HudOverlay,
    /// 临时查看的共享页面（未固定，不写布局；返回/点击标签即恢复）。
    pub temp_page: Option<PanelKind>,
    /// 首页搜索词（切到别的覆盖页不清空；只有明确清空/提交后按规则清）。
    pub home_query: String,
    pub add_query: String,
    /// 键盘当前高亮结果下标。
    pub selected_result: usize,
    /// 已折叠的分类。
    pub collapsed_categories: Vec<CatalogCategory>,
    /// 搜索框请求聚焦一次。
    pub focus_search: bool,
    /// IME 组合输入进行中：Enter 只确认候选，不执行结果。
    pub ime_preedit: bool,
    /// 首页结果拖动。
    pub catalog_drag: Option<CatalogDrag>,
    /// 标签拖动。
    pub tab_drag: Option<HudTabDrag>,
    /// 分组排序拖动。
    pub group_drag: Option<HudGroupDrag>,
    /// 任务是否临时显示在当前 HUD（点击别的页后置 false，任务仍保持活动）。
    pub temp_task_active: bool,
    /// 目录可用性输入（由 App 每帧按原目标规则更新）。
    pub catalog_input: CatalogAvailabilityInput,
    /// 首页字段结果定位：待滚动的 HUD 字段（仅内存，消费一次）。
    pub field_focus: Option<crate::panel_catalog::FieldFocus>,
    /// 各组内容自然高度（仅内存，供外框高度估算）。
    pub group_heights: Vec<f32>,
    /// 最近一次首页/目录渲染矩形，供拖放落点判断与测试。
    pub catalog_rect: egui::Rect,
    /// 最近一次标签栏/组头矩形（拖放落点）。
    pub tab_bar_rects: Vec<egui::Rect>,
}

impl Default for HudNav {
    fn default() -> Self {
        Self {
            overlay: HudOverlay::None,
            temp_page: None,
            home_query: String::new(),
            add_query: String::new(),
            selected_result: 0,
            collapsed_categories: Vec::new(),
            focus_search: false,
            ime_preedit: false,
            catalog_drag: None,
            tab_drag: None,
            group_drag: None,
            temp_task_active: false,
            catalog_input: CatalogAvailabilityInput::default(),
            field_focus: None,
            group_heights: Vec::new(),
            catalog_rect: egui::Rect::NOTHING,
            tab_bar_rects: Vec::new(),
        }
    }
}

impl HudNav {
    pub(crate) fn exit_overlay(&mut self) {
        self.overlay = HudOverlay::None;
        self.temp_page = None;
        self.catalog_drag = None;
    }
}

/// HUD 发给 App 的跨容器/执行请求。
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum HudRequest {
    /// 打开目录条目（面板/任务/工具/对话框；由 App 统一目标判定并更新最近使用）。
    ActivateCatalog { id: CatalogId, from_recent: bool },
    /// 立即改谱动作的显式二次执行按钮。
    ExecuteCatalog(CatalogId),
    /// 启动指定任务页（从首页结果或启动页按钮）。
    StartTask { kind: PanelKind },
    /// 在指定宿主容器启动任务（侧栏任务启动页）。
    StartTaskOn {
        kind: PanelKind,
        host: PanelContainer,
    },
    /// 定位/临时打开侧栏专属面板。
    OpenSidebar(PanelKind),
    /// 打开统一自定义面板窗口。
    OpenCustomize(PanelContainer),
    /// 聚焦实际承载任务的面板（HUD 或侧栏）。
    FocusTaskHost,
}

pub(crate) struct CatalogUiOut {
    pub request: Option<HudRequest>,
    pub changed: bool,
}

fn set_request(slot: &mut Option<HudRequest>, req: HudRequest) {
    if slot.is_none() {
        *slot = Some(req);
    }
}

pub(crate) fn panel_pinned(prefs: &EditHudPreferences, kind: PanelKind) -> bool {
    prefs.groups.contains(kind)
}

pub(crate) fn pin_to_group(
    prefs: &mut EditHudPreferences,
    kind: PanelKind,
    group: usize,
    new_group: bool,
) -> bool {
    if !kind.allows_hud() {
        return false;
    }
    let before = prefs.groups.clone();
    if new_group {
        let at = if prefs.groups.columns.is_empty() {
            0
        } else {
            (group + 1).min(prefs.groups.columns.len())
        };
        prefs.groups.add_group_with(kind, at);
    } else if prefs.groups.columns.is_empty() {
        prefs.groups.add_tab(kind, 0);
    } else {
        prefs
            .groups
            .add_tab(kind, group.min(prefs.groups.columns.len() - 1));
    }
    if let Some((ci, ti)) = prefs.groups.find_tab(kind) {
        prefs.groups.columns[ci].active = ti;
        prefs.groups.columns[ci].collapsed = false;
    }
    prefs.groups != before
}

pub(crate) fn unpin_from_hud(prefs: &mut EditHudPreferences, kind: PanelKind) -> bool {
    prefs.groups.remove_tab(kind)
}

pub(crate) fn activate_existing_tab(
    prefs: &mut EditHudPreferences,
    nav: &mut HudNav,
    kind: PanelKind,
) -> bool {
    let Some((ci, ti)) = prefs.groups.find_tab(kind) else {
        return false;
    };
    let mut changed = false;
    let col = &mut prefs.groups.columns[ci];
    if col.active != ti {
        col.active = ti;
        changed = true;
    }
    if col.collapsed {
        col.collapsed = false;
        changed = true;
    }
    nav.exit_overlay();
    nav.temp_task_active = false;
    changed
}

/// 首页字段结果定位到 HUD 已有标签：展开对应组/整体，退出覆盖页并登记待滚动字段。
pub(crate) fn focus_field_in_hud(
    prefs: &mut EditHudPreferences,
    nav: &mut HudNav,
    field: crate::panel_catalog::FieldId,
) -> bool {
    let panel = field.panel();
    let mut changed = prefs.collapsed || prefs.hidden;
    prefs.collapsed = false;
    prefs.hidden = false;
    changed |= activate_existing_tab(prefs, nav, panel);
    nav.field_focus = Some(crate::panel_catalog::FieldFocus { panel, field });
    changed
}

fn push_recent_pref(prefs: &mut EditHudPreferences, id: CatalogId) -> bool {
    let stable = id.stable_id();
    panel_catalog::push_recent(&mut prefs.recent_items, &stable)
}

/// 目录条目本地可完成的导航：已有标签展开激活；共享页未固定则临时查看；
/// 其余返回 App 请求。
pub(crate) fn activate_entry_local(
    prefs: &mut EditHudPreferences,
    nav: &mut HudNav,
    entry: &CatalogEntry,
    from_recent: bool,
    add_mode: bool,
) -> (Option<HudRequest>, bool) {
    let mut changed = false;
    match entry.id {
        CatalogId::Panel(kind) => {
            if add_mode {
                if !kind.allows_hud() {
                    return (None, false);
                }
                let target_group = prefs
                    .groups
                    .columns
                    .iter()
                    .position(|c| c.active_kind().is_some())
                    .unwrap_or(0);
                changed |= pin_to_group(prefs, kind, target_group, false);
                changed |= activate_existing_tab(prefs, nav, kind);
                if !nav.temp_task_active {
                    nav.temp_page = None;
                }
                changed |= push_recent_pref(prefs, entry.id);
                return (None, changed);
            }
            if kind.is_task() {
                // 任务由 App 统一判定可用性并启动；固定标签本身不启动。
                nav.temp_task_active = true;
                return (Some(HudRequest::StartTask { kind }), changed);
            }
            if kind.allows_hud() {
                if panel_pinned(prefs, kind) {
                    changed |= activate_existing_tab(prefs, nav, kind);
                } else {
                    nav.exit_overlay();
                    nav.temp_page = Some(kind);
                    nav.temp_task_active = false;
                }
                changed |= push_recent_pref(prefs, entry.id);
                (None, changed)
            } else {
                (Some(HudRequest::OpenSidebar(kind)), changed)
            }
        }
        CatalogId::Field(_) => (
            Some(HudRequest::ActivateCatalog {
                id: entry.id,
                from_recent,
            }),
            changed,
        ),
        CatalogId::Tool(_) | CatalogId::Action(_) | CatalogId::BatchDialog => {
            if entry.safety == CatalogSafety::Immediate {
                (None, changed)
            } else {
                (
                    Some(HudRequest::ActivateCatalog {
                        id: entry.id,
                        from_recent,
                    }),
                    changed,
                )
            }
        }
    }
}

fn category_collapsed(nav: &HudNav, cat: CatalogCategory) -> bool {
    nav.collapsed_categories.contains(&cat)
}

fn toggle_category(nav: &mut HudNav, cat: CatalogCategory) {
    if let Some(pos) = nav.collapsed_categories.iter().position(|c| *c == cat) {
        nav.collapsed_categories.remove(pos);
    } else {
        nav.collapsed_categories.push(cat);
    }
}

fn category_label(cat: CatalogCategory) -> String {
    let key = cat.label_key();
    t!(key).to_string()
}

fn valid_recent(prefs: &EditHudPreferences) -> Vec<CatalogEntry> {
    let mut seen = std::collections::HashSet::new();
    prefs
        .recent_items
        .iter()
        .filter_map(|id| panel_catalog::entry_for_stable(id))
        .filter(|e| seen.insert(e.id))
        .collect()
}

fn home_displayed_entries(prefs: &EditHudPreferences, nav: &HudNav) -> Vec<CatalogEntry> {
    let query = nav.home_query.trim();
    if !query.is_empty() {
        return panel_catalog::search_entries(query, None);
    }
    let mut out = valid_recent(prefs);
    let mut seen: std::collections::HashSet<_> = out.iter().map(|e| e.id).collect();
    for cat in CatalogCategory::ALL {
        if category_collapsed(nav, cat) {
            continue;
        }
        for entry in panel_catalog::search_entries("", Some(cat)) {
            if seen.insert(entry.id) {
                out.push(entry);
            }
        }
    }
    out
}

fn add_displayed_entries(nav: &HudNav) -> Vec<CatalogEntry> {
    panel_catalog::search_entries(&nav.add_query, None)
        .into_iter()
        .filter(|e| e.hud && e.pinnable)
        .collect()
}

fn transform_displayed_entries() -> Vec<CatalogEntry> {
    panel_catalog::search_entries("", Some(CatalogCategory::Transform))
}

fn row_shortcut(ctx: &egui::Context, entry: &CatalogEntry) -> Option<String> {
    if entry.action_id.is_empty() {
        return None;
    }
    crate::shortcuts::shortcut_text_for(ctx, entry.action_id)
}

fn show_reason_tooltip(ui: &egui::Ui, resp: &egui::Response, reason: &str) {
    let _ = resp.clone().on_hover_text(reason);
    if resp.has_focus() {
        let _ = egui::Tooltip::always_open(
            ui.ctx().clone(),
            resp.layer_id,
            resp.id,
            egui::PopupAnchor::ParentRect(resp.rect),
        )
        .show(|ui| {
            ui.label(reason);
        });
    }
    crate::widgets::hint::hover(ui.ctx(), resp, reason);
}

#[allow(clippy::too_many_arguments)]
fn paint_catalog_row(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    entry: &CatalogEntry,
    avail: &CatalogAvailability,
    width: f32,
    selected: bool,
    pinned: bool,
    add_mode: bool,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
) -> (egui::Response, bool, bool) {
    let row_h = tokens.px(28.0);
    let label = entry.label();
    let (rect, resp) =
        ui.allocate_exact_size(egui::vec2(width, row_h), egui::Sense::click_and_drag());
    let enabled = avail.enabled;
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label.clone()));
    crate::ui_kit::a11y::set_command_id(&resp, &entry.stable_id());
    let hovered = resp.hovered();
    let focus = resp.has_focus();
    let bg = if selected || focus {
        tokens.palette.accent_soft
    } else if hovered {
        crate::theme::hover_color(crate::theme::island_bg())
    } else {
        egui::Color32::TRANSPARENT
    };
    if bg.a() > 0 {
        ui.painter().rect_filled(rect, tokens.px(4.0), bg);
    }
    let fg = if !enabled {
        tokens.palette.text_3
    } else if selected || hovered {
        tokens.palette.text
    } else {
        tokens.palette.text_2
    };
    let icon_size = tokens.px(16.0);
    let icon_pos = egui::pos2(rect.min.x + tokens.px(14.0), rect.center().y);
    ui.painter().text(
        icon_pos,
        egui::Align2::CENTER_CENTER,
        entry.icon.codepoint,
        egui::FontId::new(icon_size, entry.icon.font_family()),
        if enabled {
            tokens.palette.text_2
        } else {
            tokens.palette.text_3
        },
    );
    let mut right = rect.max.x - tokens.px(6.0);
    let explicit_immediate = entry.safety == CatalogSafety::Immediate;
    let mut run_clicked = false;
    let mut button_resp = None;
    if explicit_immediate {
        let galley = typography::layout_no_wrap(
            ui.painter(),
            tokens,
            TypeStyle::Label,
            if enabled {
                tokens.palette.text
            } else {
                tokens.palette.text_3
            },
            &label,
        );
        let btn_w = (galley.size().x + tokens.px(16.0)).min(tokens.px(112.0));
        let btn_rect = egui::Rect::from_center_size(
            egui::pos2(right - btn_w * 0.5, rect.center().y),
            egui::vec2(btn_w, tokens.px(22.0)),
        );
        let brect = ui.interact(
            btn_rect,
            ui.scope_id().with(("catalog_run", id_salt)),
            if enabled {
                egui::Sense::click()
            } else {
                egui::Sense::hover()
            },
        );
        let run_label = format!("{} · {}", label, t!("panel.action.execute"));
        brect.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, enabled, run_label.clone())
        });
        if brect.hovered() && enabled {
            ui.painter()
                .rect_filled(btn_rect, tokens.px(4.0), tokens.palette.surface_hover);
        } else if enabled {
            ui.painter()
                .rect_filled(btn_rect, tokens.px(4.0), tokens.palette.surface_2);
        }
        let clip = ui
            .painter()
            .with_clip_rect(btn_rect.shrink2(egui::vec2(tokens.px(6.0), 0.0)));
        let g = typography::layout_truncated(
            ui.painter(),
            tokens,
            TypeStyle::Label,
            if enabled {
                tokens.palette.text
            } else {
                tokens.palette.text_3
            },
            &label,
            btn_rect.width() - tokens.px(12.0),
        );
        clip.galley(
            egui::pos2(
                btn_rect.center().x - g.size().x * 0.5,
                btn_rect.center().y - g.size().y * 0.5,
            ),
            g,
            if enabled {
                tokens.palette.text
            } else {
                tokens.palette.text_3
            },
        );
        if let Some(reason) = avail.reason.as_deref() {
            show_reason_tooltip(ui, &brect, reason);
        }
        run_clicked = enabled && brect.clicked();
        right = btn_rect.min.x - tokens.px(6.0);
        button_resp = Some(brect);
    } else if pinned && !add_mode {
        let pin_rect = egui::Rect::from_center_size(
            egui::pos2(right - tokens.px(8.0), rect.center().y),
            egui::vec2(tokens.px(18.0), tokens.px(18.0)),
        );
        ui.painter().text(
            pin_rect.center(),
            egui::Align2::CENTER_CENTER,
            ICON_KEEP.codepoint,
            egui::FontId::new(tokens.px(13.0), ICON_KEEP.font_family()),
            tokens.palette.accent_text,
        );
        right = pin_rect.min.x - tokens.px(4.0);
    } else if add_mode && pinned {
        let label = t!("panel.menu.unpin_hud").to_string();
        let g = typography::layout_no_wrap(
            ui.painter(),
            tokens,
            TypeStyle::Caption,
            tokens.palette.text_3,
            &label,
        );
        let x = right - g.size().x;
        ui.painter().galley(
            egui::pos2(x, rect.center().y - g.size().y * 0.5),
            g,
            tokens.palette.text_3,
        );
        right = x - tokens.px(6.0);
    }
    if let Some(sc) = row_shortcut(ui.ctx(), entry).filter(|_| !explicit_immediate) {
        let g = typography::layout_no_wrap(
            ui.painter(),
            tokens,
            TypeStyle::Caption,
            tokens.palette.text_3,
            &sc,
        );
        let x = right - g.size().x;
        if x > rect.min.x + tokens.px(80.0) {
            ui.painter().galley(
                egui::pos2(x, rect.center().y - g.size().y * 0.5),
                g,
                tokens.palette.text_3,
            );
            right = x - tokens.px(6.0);
        }
    }
    let text_left = rect.min.x + tokens.px(28.0);
    let text_w = (right - text_left).max(1.0);
    let g = typography::layout_truncated(ui.painter(), tokens, TypeStyle::Body, fg, &label, text_w);
    ui.painter().galley(
        egui::pos2(text_left, rect.center().y - g.size().y * 0.5),
        g,
        fg,
    );
    if let Some(reason) = avail.reason.as_deref() {
        if button_resp.is_none() {
            show_reason_tooltip(ui, &resp, reason);
        }
        resp.ctx
            .accesskit_node_builder(resp.id, |node| node.set_description(reason));
    }
    if resp.has_focus() && button_resp.is_none() {
        ui.painter().rect_stroke(
            rect,
            tokens.px(4.0),
            egui::Stroke::new(tokens.px(1.5), tokens.palette.accent_border),
            egui::StrokeKind::Inside,
        );
    }
    let _ = button_resp;
    let clicked = resp.clicked();
    (resp, run_clicked, clicked)
}

#[derive(Clone, Copy, Debug)]
enum HomeMenuAction {
    PinCurrent(CatalogId),
    PinNewGroup(CatalogId),
    Locate(CatalogId),
    OpenSidebar(PanelKind),
    Unpin(CatalogId),
}

fn build_home_result_menu(
    entry: &CatalogEntry,
    prefs: &EditHudPreferences,
    nav: &HudNav,
) -> Menu<HomeMenuAction> {
    let mut menu = Menu::new();
    let kind = entry.panel_kind();
    let pinned = kind.is_some_and(|k| panel_pinned(prefs, k));
    if let Some(kind) = kind {
        menu.item(MenuItem::new(
            t!("panel.menu.pin_current_group"),
            HomeMenuAction::PinCurrent(entry.id),
        ));
        menu.item(MenuItem::new(
            t!("panel.menu.pin_new_group"),
            HomeMenuAction::PinNewGroup(entry.id),
        ));
        menu.item(
            MenuItem::new(
                t!("panel.menu.locate_tab"),
                HomeMenuAction::Locate(entry.id),
            )
            .enabled(panel_pinned(prefs, kind)),
        );
    }
    if let Some(kind) = kind.filter(|k| k.allows_sidebar()) {
        menu.item(MenuItem::new(
            t!("panel.menu.open_sidebar"),
            HomeMenuAction::OpenSidebar(kind),
        ));
    }
    if kind.is_some() {
        menu.separator();
        menu.item(
            MenuItem::new(t!("panel.menu.unpin_hud"), HomeMenuAction::Unpin(entry.id))
                .enabled(pinned),
        );
    }
    let _ = nav;
    menu
}

/// 渲染首页/变换/添加目录页。返回请求、布局/最近偏好变化。
#[allow(clippy::too_many_arguments)]
pub(crate) fn show_catalog_page(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    inner_w: f32,
    prefs: &mut EditHudPreferences,
    host: &mut EditHudHost,
    width: f32,
) -> CatalogUiOut {
    let overlay = host.nav.overlay;
    let mut request = None;
    let mut changed = false;
    let query_id = match overlay {
        HudOverlay::Home => "hud_home_query",
        HudOverlay::Add => "hud_add_query",
        _ => "hud_transform_query",
    };
    let search_hint = t!("panel.home.search").to_string();
    let focus_search = host.nav.focus_search;
    host.nav.focus_search = false;
    let mut clear_clicked = false;

    if matches!(overlay, HudOverlay::Home | HudOverlay::Add) {
        let search_w = (width - tokens.px(30.0)).max(tokens.px(80.0));
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = tokens.px(4.0);
            let text = match overlay {
                HudOverlay::Home => &mut host.nav.home_query,
                _ => &mut host.nav.add_query,
            };
            let resp = crate::ui_kit::controls::search_field(
                ui,
                tokens,
                text,
                search_w / tokens.factor,
                &search_hint,
                query_id,
                true,
            );
            if focus_search {
                resp.request_focus();
            }
            let has_text = !text.is_empty();
            if has_text {
                let label = t!("common.clear").to_string();
                if crate::ui_kit::controls::icon_button_sized(
                    ui, tokens, ICON_CLOSE, &label, false, true, 22.0,
                )
                .clicked()
                {
                    clear_clicked = true;
                }
            }
        });
        if clear_clicked {
            match overlay {
                HudOverlay::Home => host.nav.home_query.clear(),
                _ => host.nav.add_query.clear(),
            }
            host.nav.selected_result = 0;
            ui.ctx().request_repaint();
        }
        ui.add_space(tokens.px(2.0));
    }

    // 组合输入追踪：Preedit 非空表示 IME 组合中；Commit/空 Preedit 结束。
    let events = ui.input(|i| i.events.clone());
    for event in &events {
        match event {
            egui::Event::Ime(egui::ImeEvent::Preedit { text, .. }) => {
                host.nav.ime_preedit = !text.is_empty();
            }
            egui::Event::Ime(egui::ImeEvent::Commit(_)) => {
                host.nav.ime_preedit = false;
            }
            _ => {}
        }
    }

    let entries = match overlay {
        HudOverlay::Home => home_displayed_entries(prefs, &host.nav),
        HudOverlay::Transform => transform_displayed_entries(),
        HudOverlay::Add => add_displayed_entries(&host.nav),
        HudOverlay::None => Vec::new(),
    };
    if host.nav.selected_result >= entries.len() {
        host.nav.selected_result = entries.len().saturating_sub(1);
    }
    let query = match overlay {
        HudOverlay::Home => host.nav.home_query.trim().to_string(),
        HudOverlay::Add => host.nav.add_query.trim().to_string(),
        _ => String::new(),
    };
    let recent_ids: std::collections::HashSet<_> =
        if overlay == HudOverlay::Home && query.is_empty() {
            valid_recent(prefs).into_iter().map(|e| e.id).collect()
        } else {
            Default::default()
        };
    let available_h = (ui.available_height() - tokens.px(4.0)).max(tokens.px(60.0));
    let catalog_top = ui.cursor().min;
    let mut activated: Option<(CatalogEntry, bool)> = None;
    let mut explicit_exec: Option<CatalogId> = None;
    let mut drag_started: Option<CatalogId> = None;
    let mut clicked_index: Option<usize> = None;

    egui::ScrollArea::vertical()
        .id_salt(("hud_catalog_scroll", query_id))
        .max_height(available_h)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.set_width(inner_w);
            ui.spacing_mut().item_spacing.y = tokens.px(1.0);
            let mut index = 0usize;
            let mut drawn_categories = Vec::new();
            if overlay == HudOverlay::Home && query.is_empty() && !recent_ids.is_empty() {
                ui.horizontal(|ui| {
                    ui.add_space(tokens.px(4.0));
                    ui.label(
                        egui::RichText::new(t!("panel.home.recent").to_string())
                            .size(tokens.px(11.0))
                            .color(tokens.palette.text_3),
                    );
                });
            }
            for entry in &entries {
                if overlay == HudOverlay::Home
                    && query.is_empty()
                    && !recent_ids.contains(&entry.id)
                {
                    if !drawn_categories.contains(&entry.category) {
                        drawn_categories.push(entry.category);
                        let collapsed = category_collapsed(&host.nav, entry.category);
                        let label = category_label(entry.category);
                        let icon = if collapsed {
                            ICON_EXPAND_MORE
                        } else {
                            ICON_EXPAND_LESS
                        };
                        let (rect, resp) = ui.allocate_exact_size(
                            egui::vec2(inner_w, tokens.px(22.0)),
                            egui::Sense::click(),
                        );
                        if resp.hovered() {
                            ui.painter().rect_filled(
                                rect,
                                tokens.px(4.0),
                                crate::theme::hover_color(crate::theme::island_bg()),
                            );
                        }
                        ui.painter().text(
                            egui::pos2(rect.min.x + tokens.px(12.0), rect.center().y),
                            egui::Align2::CENTER_CENTER,
                            icon.codepoint,
                            egui::FontId::new(tokens.px(15.0), icon.font_family()),
                            tokens.palette.text_3,
                        );
                        ui.painter().text(
                            egui::pos2(rect.min.x + tokens.px(26.0), rect.center().y),
                            egui::Align2::LEFT_CENTER,
                            &label,
                            egui::FontId::proportional(tokens.px(11.0)),
                            tokens.palette.text_3,
                        );
                        crate::ui_kit::a11y::name_button(&resp, label);
                        if resp.clicked() {
                            toggle_category(&mut host.nav, entry.category);
                        }
                    }
                    if category_collapsed(&host.nav, entry.category) {
                        continue;
                    }
                }
                let avail = if overlay == HudOverlay::Add {
                    CatalogAvailability {
                        enabled: true,
                        reason: None,
                    }
                } else {
                    panel_catalog::availability(entry, host.nav.catalog_input)
                };
                let selected = index == host.nav.selected_result;
                let pinned = entry.panel_kind().is_some_and(|k| panel_pinned(prefs, k));
                let (resp, run_clicked, row_clicked) = paint_catalog_row(
                    ui,
                    tokens,
                    entry,
                    &avail,
                    inner_w,
                    selected,
                    pinned,
                    overlay == HudOverlay::Add,
                    (query_id, entry.id, index),
                );
                if run_clicked {
                    explicit_exec = Some(entry.id);
                } else if row_clicked {
                    clicked_index = Some(index);
                }
                if resp.drag_started() && entry.pinnable {
                    drag_started = Some(entry.id);
                }
                if overlay == HudOverlay::Home
                    && let Some(action) =
                        crate::widgets::context_menu::show_for_response(&resp, || {
                            build_home_result_menu(entry, prefs, &host.nav)
                        })
                {
                    match action {
                        HomeMenuAction::PinCurrent(id) => {
                            if let CatalogId::Panel(kind) = id {
                                let group = prefs
                                    .groups
                                    .columns
                                    .iter()
                                    .position(|c| c.active_kind().is_some())
                                    .unwrap_or(0);
                                changed |= pin_to_group(prefs, kind, group, false);
                            }
                        }
                        HomeMenuAction::PinNewGroup(id) => {
                            if let CatalogId::Panel(kind) = id {
                                changed |= pin_to_group(prefs, kind, 0, true);
                            }
                        }
                        HomeMenuAction::Locate(id) => {
                            if let CatalogId::Panel(kind) = id {
                                changed |= activate_existing_tab(prefs, &mut host.nav, kind);
                            }
                        }
                        HomeMenuAction::OpenSidebar(kind) => {
                            set_request(&mut request, HudRequest::OpenSidebar(kind));
                        }
                        HomeMenuAction::Unpin(id) => {
                            if let CatalogId::Panel(kind) = id {
                                changed |= unpin_from_hud(prefs, kind);
                            }
                        }
                    }
                }
                index += 1;
            }
            if entries.is_empty() {
                ui.add_space(tokens.px(8.0));
                ui.label(
                    egui::RichText::new(t!("panel.home.no_results").to_string())
                        .color(tokens.palette.text_3)
                        .size(tokens.px(12.0)),
                );
                if matches!(overlay, HudOverlay::Home | HudOverlay::Add) && !query.is_empty() {
                    let clear_label = t!("common.clear").to_string();
                    if crate::ui_kit::controls::button_ex(
                        ui,
                        tokens,
                        &clear_label,
                        crate::ui_kit::controls::ButtonKind::Ghost,
                        crate::ui_kit::controls::ButtonSize::Small,
                        None,
                        true,
                    )
                    .clicked()
                    {
                        match overlay {
                            HudOverlay::Home => host.nav.home_query.clear(),
                            _ => host.nav.add_query.clear(),
                        }
                        host.nav.selected_result = 0;
                    }
                }
            }
        });

    // 拖出结果到 HUD 页签：记录起点，由 show_panel 在页签/组头矩形上处理落点。
    if let Some(id) = drag_started {
        host.nav.catalog_drag = Some(CatalogDrag { id, started: true });
    }

    if let Some(index) = clicked_index
        && let Some(entry) = entries.get(index)
    {
        host.nav.selected_result = index;
        let avail = if overlay == HudOverlay::Add {
            CatalogAvailability {
                enabled: true,
                reason: None,
            }
        } else {
            panel_catalog::availability(entry, host.nav.catalog_input)
        };
        if avail.enabled && entry.safety != CatalogSafety::Immediate {
            activated = Some((*entry, recent_ids.contains(&entry.id)));
        }
    }
    if let Some(id) = explicit_exec {
        set_request(&mut request, HudRequest::ExecuteCatalog(id));
    }

    // 键盘：上下选择、Enter 打开可用项（立即改谱只选中不执行）、Esc 分层退出。
    if !host.nav.ime_preedit {
        let down = ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown));
        let up = ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp));
        if down && !entries.is_empty() {
            host.nav.selected_result = (host.nav.selected_result + 1).min(entries.len() - 1);
            ui.ctx().request_repaint();
        }
        if up {
            host.nav.selected_result = host.nav.selected_result.saturating_sub(1);
            ui.ctx().request_repaint();
        }
        let enter = ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
        if enter && let Some(entry) = entries.get(host.nav.selected_result) {
            let avail = if overlay == HudOverlay::Add {
                CatalogAvailability {
                    enabled: true,
                    reason: None,
                }
            } else {
                panel_catalog::availability(entry, host.nav.catalog_input)
            };
            if avail.enabled && entry.safety != CatalogSafety::Immediate {
                activated = Some((*entry, recent_ids.contains(&entry.id)));
            }
        }
    }
    let esc = ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
    if esc {
        if host.nav.ime_preedit {
            // 组合输入期 Esc 先交给输入法/只结束组合态，不清空也不退出。
            host.nav.ime_preedit = false;
        } else {
            let has_query = match overlay {
                HudOverlay::Home => !host.nav.home_query.is_empty(),
                HudOverlay::Add => !host.nav.add_query.is_empty(),
                _ => false,
            };
            if has_query {
                match overlay {
                    HudOverlay::Home => host.nav.home_query.clear(),
                    HudOverlay::Add => host.nav.add_query.clear(),
                    _ => {}
                }
                host.nav.selected_result = 0;
            } else {
                host.nav.exit_overlay();
            }
            ui.ctx().request_repaint();
        }
    }

    if let Some((entry, from_recent)) = activated {
        let (req, ch) = activate_entry_local(
            prefs,
            &mut host.nav,
            &entry,
            from_recent,
            overlay == HudOverlay::Add,
        );
        changed |= ch;
        if let Some(req) = req {
            set_request(&mut request, req);
        }
        // 打开后若仍停留在覆盖页（例如固定/定位），保持状态；若启动任务/侧栏则等 App。
        if !matches!(request, Some(HudRequest::StartTask { .. }))
            && let Some(search_id) = ui.memory(|m| m.focused())
        {
            ui.memory_mut(|m| m.surrender_focus(search_id));
        }
    }
    host.nav.catalog_rect = egui::Rect::from_min_max(
        catalog_top,
        egui::pos2(
            catalog_top.x + inner_w,
            ui.cursor().min.y.max(catalog_top.y),
        ),
    );
    CatalogUiOut { request, changed }
}

/// 处理首页结果拖到 HUD 页签/组头的释放：返回是否改布局。
pub(crate) fn resolve_catalog_drop(
    ctx: &egui::Context,
    prefs: &mut EditHudPreferences,
    nav: &mut HudNav,
) -> bool {
    let Some(drag) = nav.catalog_drag else {
        return false;
    };
    let pointer = ctx.input(|i| i.pointer.clone());
    if crate::escape::cancel_gesture_if_requested(ctx, drag.started) {
        nav.catalog_drag = None;
        return false;
    }
    if !pointer.any_down() && !pointer.any_released() {
        nav.catalog_drag = None;
        return false;
    }
    if !pointer.any_released() {
        return false;
    }
    let release = pointer.interact_pos().or_else(|| pointer.hover_pos());
    nav.catalog_drag = None;
    let Some(pos) = release else {
        return false;
    };
    let CatalogId::Panel(kind) = drag.id else {
        return false;
    };
    if !kind.allows_hud() {
        return false;
    }
    let target = nav
        .tab_bar_rects
        .iter()
        .enumerate()
        .find_map(|(gi, rect)| rect.contains(pos).then_some((gi, rect)));
    let Some((gi, rect)) = target else {
        return false; // 拖出无合法落点：布局不变
    };
    // 粗略插入到目标组末尾；已有标签定位，不重复创建。
    let _ = rect;
    if panel_pinned(prefs, kind) {
        return activate_existing_tab(prefs, nav, kind);
    }
    pin_to_group(prefs, kind, gi, false)
}
