//! 统一「自定义面板」窗口：三容器（左栏/右栏/HUD）共用一个布局事务。
//!
//! 打开时记录快照；窗口内所有操作直接改 `settings.layout` 实时预览，
//! 不提前写盘。取消/Esc/遮罩只恢复三容器布局快照（不覆盖并行设置），
//! 完成一次性尝试写盘，失败保留窗口与可恢复布局并提示。

use eframe::egui;
use egui_material_icons::icons::{
    ICON_ARROW_DOWNWARD, ICON_ARROW_UPWARD, ICON_CLOSE, ICON_DRAG_HANDLE, ICON_EXPAND_LESS,
    ICON_EXPAND_MORE, ICON_KEEP,
};
use rust_i18n::t;
use yinhe_editor_core::audio_settings::AudioSettings;
use yinhe_editor_core::audio_settings::ui_session::{PanelContainer, PanelLayoutSnapshot};
use yinhe_editor_core::right_panel_layout::{
    PanelKind, RightPanelLayout, default_hud_layout, default_left_layout,
};

use crate::menu_model::{Menu, MenuItem, Submenu};
use crate::panel_catalog::{self, CatalogCategory, CatalogId};
use crate::ui_kit::Tokens;
use crate::ui_kit::controls::{self, ButtonKind, ButtonSize};

const MODAL_ID: &str = "yinhe_panel_customize_modal";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ResetScope {
    Current(PanelContainer),
    All,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CustomAction {
    AddTab(PanelKind),
    RemoveTab(PanelKind),
    MoveFromOther(PanelKind),
    NewGroup(PanelKind),
    SetActive(PanelKind),
    ToggleCollapse(usize),
    MoveGroup {
        from: usize,
        to: usize,
    },
    MoveTab {
        kind: PanelKind,
        to_group: usize,
        insert: usize,
    },
    PinHud(PanelKind),
    UnpinHud(PanelKind),
    Reset(ResetScope),
}

#[derive(Clone, Copy, Debug)]
struct CustomDrag {
    container: PanelContainer,
    kind: Option<PanelKind>,
    from_group: usize,
}

fn snapshot(settings: &AudioSettings) -> PanelLayoutSnapshot {
    PanelLayoutSnapshot {
        left: settings.layout.left_panel_layout.clone(),
        right: settings.layout.right_panel_layout.clone(),
        hud: settings.layout.edit_hud.groups.clone(),
    }
}

fn restore(settings: &mut AudioSettings, snap: PanelLayoutSnapshot) {
    settings.layout.left_panel_layout = snap.left;
    settings.layout.right_panel_layout = snap.right;
    settings.layout.edit_hud.groups = snap.hud;
}

/// 打开统一自定义面板窗口（记录取消快照；重复打开不覆盖原快照）。
pub(crate) fn open(settings: &mut AudioSettings, source: PanelContainer) {
    if !settings.ui_session.show_panel_customize
        || settings.ui_session.panel_customize_original.is_none()
    {
        settings.ui_session.panel_customize_original = Some(snapshot(settings));
    }
    settings.ui_session.show_panel_customize = true;
    settings.ui_session.panel_customize_source = source;
    settings.ui_session.panel_customize_search.clear();
    settings.ui_session.panel_customize_error = None;
}

/// 取消：只恢复打开前的三容器布局，不覆盖音频/顶部栏/快捷键等并行设置。
pub(crate) fn cancel(settings: &mut AudioSettings) {
    if let Some(snap) = settings.ui_session.panel_customize_original.take() {
        restore(settings, snap);
    }
    settings.ui_session.show_panel_customize = false;
    settings.ui_session.panel_customize_search.clear();
    settings.ui_session.panel_customize_error = None;
}

/// 完成：一次提交写盘；失败保留窗口、布局与快照供重试/取消。返回是否成功关闭。
pub(crate) fn commit(settings: &mut AudioSettings) -> bool {
    match settings.try_save() {
        Ok(()) => {
            settings.ui_session.panel_customize_original = None;
            settings.ui_session.show_panel_customize = false;
            settings.ui_session.panel_customize_search.clear();
            settings.ui_session.panel_customize_error = None;
            true
        }
        Err(e) => {
            settings.ui_session.panel_customize_error = Some(e);
            false
        }
    }
}

fn layout_ref(settings: &AudioSettings, c: PanelContainer) -> &RightPanelLayout {
    match c {
        PanelContainer::Left => &settings.layout.left_panel_layout,
        PanelContainer::Right => &settings.layout.right_panel_layout,
        PanelContainer::Hud => &settings.layout.edit_hud.groups,
    }
}

fn layout_mut(settings: &mut AudioSettings, c: PanelContainer) -> &mut RightPanelLayout {
    match c {
        PanelContainer::Left => &mut settings.layout.left_panel_layout,
        PanelContainer::Right => &mut settings.layout.right_panel_layout,
        PanelContainer::Hud => &mut settings.layout.edit_hud.groups,
    }
}

fn other_sidebar(c: PanelContainer) -> Option<PanelContainer> {
    match c {
        PanelContainer::Left => Some(PanelContainer::Right),
        PanelContainer::Right => Some(PanelContainer::Left),
        PanelContainer::Hud => None,
    }
}

fn default_for(c: PanelContainer) -> RightPanelLayout {
    match c {
        PanelContainer::Left => default_left_layout(),
        PanelContainer::Right => RightPanelLayout::default(),
        PanelContainer::Hud => default_hud_layout(),
    }
}

fn container_label(c: PanelContainer) -> String {
    let key = match c {
        PanelContainer::Left => "panel.customize.left",
        PanelContainer::Right => "panel.customize.right",
        PanelContainer::Hud => "panel.customize.hud",
    };
    t!(key).to_string()
}

fn reset_conflicts(settings: &AudioSettings, c: PanelContainer) -> Vec<PanelKind> {
    let Some(other) = other_sidebar(c) else {
        return Vec::new();
    };
    let other_layout = layout_ref(settings, other);
    default_for(c)
        .columns
        .iter()
        .flat_map(|col| col.tabs.iter().copied())
        .filter(|kind| other_layout.contains(*kind))
        .collect()
}

fn apply_reset(settings: &mut AudioSettings, scope: ResetScope) {
    match scope {
        ResetScope::Current(c) => {
            if let Some(other) = other_sidebar(c) {
                let conflicts: Vec<PanelKind> = default_for(c)
                    .columns
                    .iter()
                    .flat_map(|col| col.tabs.iter().copied())
                    .collect();
                let other_layout = layout_mut(settings, other);
                for kind in conflicts {
                    other_layout.remove_tab(kind);
                }
            }
            *layout_mut(settings, c) = default_for(c);
        }
        ResetScope::All => {
            settings.layout.left_panel_layout = default_left_layout();
            settings.layout.right_panel_layout = RightPanelLayout::default();
            settings.layout.edit_hud.groups = default_hud_layout();
        }
    }
}

fn apply_action(
    settings: &mut AudioSettings,
    container: PanelContainer,
    action: CustomAction,
    active_task: Option<PanelKind>,
) {
    match action {
        CustomAction::AddTab(kind) => {
            if container != PanelContainer::Hud
                && let Some(other) = other_sidebar(container)
                && layout_mut(settings, other).contains(kind)
            {
                return;
            }
            let layout = layout_mut(settings, container);
            let target = layout
                .columns
                .iter()
                .position(|c| c.active_kind().is_some())
                .unwrap_or(0);
            layout.add_tab(kind, target);
        }
        CustomAction::RemoveTab(kind) => {
            if active_task == Some(kind) {
                return;
            }
            layout_mut(settings, container).remove_tab(kind);
        }
        CustomAction::MoveFromOther(kind) => {
            if active_task == Some(kind) {
                return;
            }
            if let Some(other) = other_sidebar(container) {
                layout_mut(settings, other).remove_tab(kind);
            }
            let layout = layout_mut(settings, container);
            layout.add_tab(kind, 0);
        }
        CustomAction::NewGroup(kind) => {
            if active_task == Some(kind) {
                return;
            }
            if let Some(other) = other_sidebar(container) {
                layout_mut(settings, other).remove_tab(kind);
            }
            let layout = layout_mut(settings, container);
            let at = layout.columns.len();
            layout.add_group_with(kind, at);
        }
        CustomAction::SetActive(kind) => {
            let layout = layout_mut(settings, container);
            if let Some((ci, ti)) = layout.find_tab(kind) {
                layout.columns[ci].active = ti;
                layout.columns[ci].collapsed = false;
            }
        }
        CustomAction::ToggleCollapse(ci) => {
            if let Some(col) = layout_mut(settings, container).columns.get_mut(ci) {
                col.collapsed = !col.collapsed;
            }
        }
        CustomAction::MoveGroup { from, to } => {
            layout_mut(settings, container).move_column(from, to);
        }
        CustomAction::MoveTab {
            kind,
            to_group,
            insert,
        } => {
            if active_task == Some(kind) {
                return;
            }
            let layout = layout_mut(settings, container);
            layout.move_tab(kind, to_group, insert);
        }
        CustomAction::PinHud(kind) => {
            let hud = &mut settings.layout.edit_hud.groups;
            if !hud.contains(kind) {
                hud.add_tab(kind, 0);
            }
        }
        CustomAction::UnpinHud(kind) => {
            if active_task != Some(kind) {
                settings.layout.edit_hud.groups.remove_tab(kind);
            }
        }
        CustomAction::Reset(scope) => {
            if active_task.is_none() {
                apply_reset(settings, scope);
            }
        }
    }
}

fn group_menu(
    container: PanelContainer,
    kind: PanelKind,
    gi: usize,
    layout: &RightPanelLayout,
    active_task: Option<PanelKind>,
    hud_pinned: bool,
) -> Menu<CustomAction> {
    let mut menu = Menu::new();
    let locked = active_task == Some(kind);
    menu.item(
        MenuItem::new(t!("panel.menu.remove_tab"), CustomAction::RemoveTab(kind)).enabled(!locked),
    );
    if container != PanelContainer::Hud {
        menu.separator();
        menu.item(
            MenuItem::new(
                if hud_pinned {
                    t!("panel.menu.unpin_hud").to_string()
                } else {
                    t!("panel.menu.pin_hud").to_string()
                },
                if hud_pinned {
                    CustomAction::UnpinHud(kind)
                } else {
                    CustomAction::PinHud(kind)
                },
            )
            .enabled(!locked),
        );
    }
    if layout.columns.len() > 1 {
        let mut groups = Menu::new();
        for (ti, col) in layout.columns.iter().enumerate() {
            if ti == gi {
                continue;
            }
            let key = col
                .tabs
                .first()
                .map(|k| k.label_key())
                .unwrap_or("panel.tab.unknown");
            let label = format!("{} · {}", t!("panel.menu.group_n", n = ti + 1), t!(key));
            groups.item(
                MenuItem::new(
                    label,
                    CustomAction::MoveTab {
                        kind,
                        to_group: ti,
                        insert: usize::MAX,
                    },
                )
                .enabled(!locked),
            );
        }
        menu.submenu(Submenu::new(t!("panel.menu.move_to_group"), groups));
    }
    menu
}

fn row_state_icon(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    icon: egui_material_icons::MaterialIcon,
    color: egui::Color32,
) {
    ui.label(icon.rich_text().size(tokens.px(16.0)).color(color));
}

fn small_icon_button(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    icon: egui_material_icons::MaterialIcon,
    label: &str,
    enabled: bool,
) -> bool {
    let resp = controls::icon_button_sized(ui, tokens, icon, label, false, enabled, 22.0);
    crate::widgets::hint::hover(ui.ctx(), &resp, label);
    resp.clicked()
}

struct FooterGrid {
    rows: Vec<Vec<usize>>,
    widths: Vec<f32>,
    row_h: f32,
    row_gap: f32,
    button_gap: f32,
    height: f32,
}

impl FooterGrid {
    fn layout(ui: &egui::Ui, tokens: &Tokens, labels: &[String], content_w: f32) -> Self {
        let button_gap = tokens.px(8.0);
        let row_gap = tokens.px(6.0);
        let row_h = crate::ui_kit::control::h(ui.ctx());
        let widths: Vec<f32> = labels
            .iter()
            .map(|label| {
                let galley = crate::ui_kit::typography::layout_no_wrap(
                    ui.painter(),
                    tokens,
                    crate::ui_kit::typography::TypeStyle::SmallButton,
                    tokens.palette.text_2,
                    label,
                );
                (galley.size().x + tokens.px(10.0) * 2.0).min(content_w.max(tokens.px(1.0)))
            })
            .collect();
        let mut rows: Vec<Vec<usize>> = Vec::new();
        let mut row: Vec<usize> = Vec::new();
        let mut row_w = 0.0f32;
        for (idx, &w) in widths.iter().enumerate() {
            let extra = if row.is_empty() { w } else { button_gap + w };
            if !row.is_empty() && row_w + extra > content_w + 0.01 {
                rows.push(std::mem::take(&mut row));
                row_w = w;
            } else {
                row_w += extra;
            }
            row.push(idx);
        }
        if !row.is_empty() {
            rows.push(row);
        }
        let height = if rows.is_empty() {
            0.0
        } else {
            rows.len() as f32 * row_h + (rows.len() - 1) as f32 * row_gap
        };
        Self {
            rows,
            widths,
            row_h,
            row_gap,
            button_gap,
            height,
        }
    }

    fn render(
        &self,
        ui: &mut egui::Ui,
        tokens: &Tokens,
        width: f32,
        labels: &[String],
        kinds: &[ButtonKind],
        enabled: &[bool],
    ) -> Vec<egui::Response> {
        let mut responses: Vec<Option<egui::Response>> = (0..labels.len()).map(|_| None).collect();
        for (ri, row) in self.rows.iter().enumerate() {
            if ri > 0 {
                ui.add_space(self.row_gap);
            }
            ui.allocate_ui_with_layout(
                egui::vec2(width, self.row_h),
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = self.button_gap;
                    for &idx in row.iter().rev() {
                        let resp = controls::button_ex(
                            ui,
                            tokens,
                            &labels[idx],
                            kinds[idx],
                            ButtonSize::Small,
                            Some(self.widths[idx] / tokens.factor),
                            enabled[idx],
                        );
                        responses[idx] = Some(resp);
                    }
                },
            );
        }
        responses
            .into_iter()
            .map(|r| {
                r.unwrap_or_else(|| ui.allocate_response(egui::Vec2::ZERO, egui::Sense::hover()))
            })
            .collect()
    }
}

/// 显示统一自定义面板窗口；返回本帧是否关闭（完成或取消）。
pub(crate) fn show(
    ctx: &egui::Context,
    settings: &mut AudioSettings,
    active_task: Option<PanelKind>,
) -> bool {
    if !settings.ui_session.show_panel_customize {
        return false;
    }
    if settings.ui_session.panel_customize_original.is_none() {
        settings.ui_session.panel_customize_original = Some(snapshot(settings));
    }
    let modal_id = egui::Id::unique(MODAL_ID);
    crate::view_interaction::modal_input::lock_application(ctx, modal_id);
    let dark = crate::theme::dark_mode();
    let tokens = Tokens::new(ctx, dark);
    let screen = ctx.content_rect();

    // 遮罩：覆盖全窗，点击取消。
    let backdrop_resp = egui::Area::new(modal_id.with("backdrop"))
        .order(egui::Order::Foreground)
        .fixed_pos(screen.min)
        .constrain(false)
        .show(ctx, |ui| {
            let (rect, resp) = ui.allocate_exact_size(screen.size(), egui::Sense::click());
            ui.painter()
                .rect_filled(rect, 0.0, crate::modal::backdrop_color(dark));
            resp
        })
        .inner;
    let clicked_backdrop = backdrop_resp.clicked();

    let margin = tokens
        .px(18.0)
        .min(screen.width().min(screen.height()) * 0.06)
        .max(tokens.px(6.0));
    let max_w = (screen.width() - margin * 2.0).max(1.0);
    let max_h = (screen.height() - margin * 2.0).max(1.0);
    let panel_w = tokens.px(860.0).min(max_w);
    let panel_h = tokens.px(640.0).min(max_h);
    let pos_x_min = screen.min.x + margin;
    let pos_x_max = (screen.max.x - panel_w - margin).max(pos_x_min);
    let pos_y_min = screen.min.y + margin;
    let pos_y_max = (screen.max.y - panel_h - margin).max(pos_y_min);
    let panel_pos = egui::pos2(
        (screen.center().x - panel_w * 0.5).clamp(pos_x_min, pos_x_max),
        (screen.center().y - panel_h * 0.5).clamp(pos_y_min, pos_y_max),
    );
    let inner_margin = tokens
        .px(18.0)
        .min(panel_w.min(panel_h) * 0.05)
        .max(tokens.px(8.0));

    let mut actions: Vec<CustomAction> = Vec::new();
    let mut done_clicked = false;
    let mut cancel_clicked = false;
    let mut search = settings.ui_session.panel_customize_search.clone();
    let mut container = settings.ui_session.panel_customize_source;
    let pending_reset_id = modal_id.with("pending_reset");
    let drag_id = modal_id.with("drag");
    let mut drag: Option<CustomDrag> = ctx
        .data(|d| d.get_temp::<Option<CustomDrag>>(drag_id))
        .flatten();
    let pointer = ctx.input(|i| i.pointer.clone());
    if drag.is_some() && !pointer.any_down() && !pointer.any_released() {
        drag = None;
    }
    let mut pending_reset: Option<ResetScope> = ctx
        .data(|d| d.get_temp::<Option<ResetScope>>(pending_reset_id))
        .flatten();
    let mut row_rects: Vec<(usize, egui::Rect, PanelKind)> = Vec::new();
    let mut group_rects: Vec<egui::Rect> = Vec::new();
    let mut drag_started_new: Option<CustomDrag> = None;
    let mut search_changed = false;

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
                .inner_margin(egui::Margin::same(inner_margin as i8))
                .show(ui, |ui| {
                    let inner_w = (panel_w - inner_margin * 2.0).max(1.0);
                    let inner_h = (panel_h - inner_margin * 2.0).max(1.0);
                    let compact = inner_h < tokens.px(380.0);
                    let vertical_gap = tokens.px(if compact { 4.0 } else { 10.0 });
                    ui.allocate_ui_with_layout(
                        egui::vec2(inner_w, inner_h),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.set_width(inner_w);
                            ui.set_height(inner_h);
                            ui.spacing_mut().item_spacing.y = 0.0;
                            let content_top = ui.cursor().min.y;

                            // 固定标题区：岛式居中标题。
                            let header_h = tokens.px(if compact { 24.0 } else { 28.0 });
                            ui.allocate_ui_with_layout(
                                egui::vec2(inner_w, header_h),
                                egui::Layout::centered_and_justified(egui::Direction::LeftToRight),
                                |ui| {
                                    ui.label(
                                        egui::RichText::new(t!("panel.customize.title").to_string())
                                            .size(crate::scaling::scaled_font(
                                                ui.ctx(),
                                                crate::theme::SUB_TITLE_FONT,
                                            ))
                                            .strong()
                                            .color(crate::theme::text_primary()),
                                    );
                                },
                            );
                            ui.add_space(vertical_gap);

                            // 三容器切换。
                            let tab_labels = [
                                container_label(PanelContainer::Left),
                                container_label(PanelContainer::Right),
                                container_label(PanelContainer::Hud),
                            ];
                            let refs: Vec<&str> = tab_labels.iter().map(|s| s.as_str()).collect();
                            let mut idx = match container {
                                PanelContainer::Left => 0usize,
                                PanelContainer::Right => 1,
                                PanelContainer::Hud => 2,
                            };
                            let tab_total: f32 = refs
                                .iter()
                                .map(|label| {
                                    let galley = crate::ui_kit::typography::layout_no_wrap(
                                        ui.painter(),
                                        &tokens,
                                        crate::ui_kit::typography::TypeStyle::SmallButton,
                                        tokens.palette.text_2,
                                        label,
                                    );
                                    galley.size().x + tokens.px(24.0)
                                })
                                .sum::<f32>()
                                + tokens.px(2.0) * 2.0 * (refs.len() as f32 - 1.0)
                                + tokens.px(4.0);
                            let mut changed_tab = false;
                            if tab_total <= inner_w {
                                changed_tab = controls::segmented_control(
                                    ui,
                                    &tokens,
                                    &refs,
                                    &mut idx,
                                    "panel_customize_tabs",
                                    true,
                                );
                            } else {
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing = egui::vec2(
                                        tokens.px(4.0),
                                        tokens.px(4.0),
                                    );
                                    for (i, label) in refs.iter().enumerate() {
                                        let kind = if idx == i {
                                            ButtonKind::Primary
                                        } else {
                                            ButtonKind::Secondary
                                        };
                                        if controls::button_ex(
                                            ui,
                                            &tokens,
                                            label,
                                            kind,
                                            ButtonSize::Small,
                                            None,
                                            true,
                                        )
                                        .clicked()
                                        {
                                            idx = i;
                                            changed_tab = true;
                                        }
                                    }
                                });
                            }
                            if changed_tab {
                                container = match idx {
                                    0 => PanelContainer::Left,
                                    1 => PanelContainer::Right,
                                    _ => PanelContainer::Hud,
                                };
                            }
                            ui.add_space(vertical_gap);

                            let footer_labels = [
                                t!("panel.customize.reset_current").to_string(),
                                t!("panel.customize.reset_all").to_string(),
                                t!("common.cancel").to_string(),
                                t!("panel.customize.done").to_string(),
                            ];
                            let footer_kinds = [
                                ButtonKind::Ghost,
                                ButtonKind::Ghost,
                                ButtonKind::Ghost,
                                ButtonKind::Primary,
                            ];
                            let footer_enabled = [
                                active_task.is_none(),
                                active_task.is_none(),
                                true,
                                true,
                            ];
                            let footer = FooterGrid::layout(ui, &tokens, &footer_labels, inner_w);
                            let consumed = ui.cursor().min.y - content_top;
                            let pending_h = if pending_reset.is_some() {
                                tokens.px(40.0)
                            } else {
                                0.0
                            };
                            let error_h = if settings.ui_session.panel_customize_error.is_some() {
                                tokens.px(18.0)
                            } else {
                                0.0
                            };
                            let body_h = (inner_h
                                - consumed
                                - pending_h
                                - error_h
                                - footer.height
                                - vertical_gap)
                                .max(0.0);

                            // 重置冲突确认条（若有）占用正文高度。
                            if let Some(scope) = pending_reset {
                                let conflicts = match scope {
                                    ResetScope::Current(c) => reset_conflicts(settings, c),
                                    ResetScope::All => Vec::new(),
                                };
                                let conflict_names: Vec<String> = conflicts
                                    .iter()
                                    .map(|k| {
                                        let key = k.label_key();
                                        t!(key).to_string()
                                    })
                                    .collect();
                                let message = if conflict_names.is_empty() {
                                    t!("panel.customize.reset_confirm").to_string()
                                } else {
                                    t!(
                                        "panel.customize.reset_conflicts",
                                        items = conflict_names.join(", ")
                                    )
                                    .to_string()
                                };
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing.x = tokens.px(6.0);
                                    ui.label(
                                        egui::RichText::new(message)
                                            .size(tokens.px(12.0))
                                            .color(tokens.palette.text_2),
                                    );
                                    if controls::button_ex(
                                        ui,
                                        &tokens,
                                        t!("common.confirm").as_ref(),
                                        ButtonKind::Primary,
                                        ButtonSize::Small,
                                        None,
                                        true,
                                    )
                                    .clicked()
                                    {
                                        actions.push(CustomAction::Reset(scope));
                                        pending_reset = None;
                                    }
                                    if controls::button_ex(
                                        ui,
                                        &tokens,
                                        t!("common.cancel").as_ref(),
                                        ButtonKind::Ghost,
                                        ButtonSize::Small,
                                        None,
                                        true,
                                    )
                                    .clicked()
                                    {
                                        pending_reset = None;
                                    }
                                });
                                ui.add_space(tokens.px(6.0));
                            }

                            let gap = tokens.px(14.0);
                            let two_cols = inner_w >= tokens.px(520.0) && !compact;
                            let col_w = if two_cols {
                                ((inner_w - gap) * 0.5).max(tokens.px(180.0))
                            } else {
                                inner_w
                            };

                            let draw_available = |ui: &mut egui::Ui,
                                                  container: PanelContainer,
                                                  search: &mut String,
                                                  actions: &mut Vec<CustomAction>,
                                                  search_changed: &mut bool| {
                                let search_hint = t!("panel.home.search").to_string();
                                let before = search.clone();
                                controls::search_field(
                                    ui,
                                    &tokens,
                                    search,
                                    (col_w - tokens.px(4.0)) / tokens.factor,
                                    &search_hint,
                                    "panel_customize_search",
                                    true,
                                );
                                if *search != before {
                                    *search_changed = true;
                                }
                                ui.add_space(tokens.px(6.0));
                                let layout = layout_ref(settings, container);
                                let other = other_sidebar(container);
                                let other_layout = other.map(|c| layout_ref(settings, c));
                                let hud_has = |kind: PanelKind| {
                                    settings.layout.edit_hud.groups.contains(kind)
                                };
                                let q = search.trim();
                                let row_h = crate::ui_kit::control::h(ui.ctx());
                                let search_h = crate::ui_kit::control::h(ui.ctx());
                                egui::ScrollArea::vertical()
                                    .id_salt(("panel_customize_available", container))
                                    .max_height((body_h - search_h - tokens.px(6.0)).max(tokens.px(1.0)))
                                    .auto_shrink([false, false])
                                    .show(ui, |ui| {
                                        ui.set_width(col_w);
                                        ui.spacing_mut().item_spacing.y = tokens.px(2.0);
                                        for cat in CatalogCategory::ALL {
                                            let entries: Vec<_> = PanelKind::ALL
                                                .into_iter()
                                                .filter_map(|kind| {
                                                    panel_catalog::entry_for_id(CatalogId::Panel(kind))
                                                })
                                                .filter(|e| e.category == cat)
                                                .filter(|e| q.is_empty() || e.matches_query(q))
                                                .collect();
                                            if entries.is_empty() {
                                                continue;
                                            }
                                            if q.is_empty() {
                                                ui.add_space(tokens.px(4.0));
                                                let key = cat.label_key();
                                                ui.label(
                                                    egui::RichText::new(t!(key).to_string())
                                                        .size(tokens.px(11.0))
                                                        .color(tokens.palette.text_3),
                                                );
                                            }
                                            for entry in entries {
                                                let kind = entry.panel_kind().unwrap();
                                                let in_current = layout.contains(kind);
                                                let in_other = other_layout
                                                    .is_some_and(|l| l.contains(kind));
                                                let allowed = if container == PanelContainer::Hud {
                                                    kind.allows_hud()
                                                } else {
                                                    kind.allows_sidebar()
                                                };
                                                let locked = active_task == Some(kind) && in_current;
                                                let mut checked = in_current;
                                                ui.horizontal(|ui| {
                                                    ui.set_min_height(row_h);
                                                    ui.spacing_mut().item_spacing.x = tokens.px(6.0);
                                                    let key = kind.label_key();
                                                    let label = t!(key).to_string();
                                                    let cb_enabled = allowed
                                                        && !in_other
                                                        && !(locked && checked);
                                                    let resp = ui.add_enabled(
                                                        cb_enabled,
                                                        egui::Checkbox::new(&mut checked, label.clone()),
                                                    );
                                                    let _ = resp;
                                                    if checked != in_current {
                                                        actions.push(if checked {
                                                            CustomAction::AddTab(kind)
                                                        } else {
                                                            CustomAction::RemoveTab(kind)
                                                        });
                                                    }
                                                    if in_other {
                                                        ui.label(
                                                            egui::RichText::new(t!(
                                                                "panel.customize.in_other_sidebar"
                                                            )
                                                            .to_string())
                                                            .size(tokens.px(11.0))
                                                            .color(tokens.palette.text_3),
                                                        );
                                                        if controls::button_ex(
                                                            ui,
                                                            &tokens,
                                                            t!("panel.customize.move_here").as_ref(),
                                                            ButtonKind::Ghost,
                                                            ButtonSize::Small,
                                                            None,
                                                            !locked,
                                                        )
                                                        .clicked()
                                                        {
                                                            actions.push(CustomAction::MoveFromOther(kind));
                                                        }
                                                    } else if container != PanelContainer::Hud
                                                        && hud_has(kind)
                                                    {
                                                        row_state_icon(
                                                            ui,
                                                            &tokens,
                                                            ICON_KEEP,
                                                            tokens.palette.accent_text,
                                                        );
                                                    }
                                                    if !allowed {
                                                        ui.label(
                                                            egui::RichText::new(t!(
                                                                "panel.customize.sidebar_only"
                                                            )
                                                            .to_string())
                                                            .size(tokens.px(11.0))
                                                            .color(tokens.palette.text_3),
                                                        );
                                                    } else if !locked {
                                                        let ng = t!("panel.menu.new_group").to_string();
                                                        if controls::button_ex(
                                                            ui,
                                                            &tokens,
                                                            &ng,
                                                            ButtonKind::Ghost,
                                                            ButtonSize::Small,
                                                            None,
                                                            true,
                                                        )
                                                        .clicked()
                                                        {
                                                            actions.push(CustomAction::NewGroup(kind));
                                                        }
                                                    }
                                                });
                                            }
                                        }
                                    });
                            };

                            let draw_current = |ui: &mut egui::Ui,
                                                container: PanelContainer,
                                                actions: &mut Vec<CustomAction>,
                                                row_rects: &mut Vec<(usize, egui::Rect, PanelKind)>,
                                                group_rects: &mut Vec<egui::Rect>,
                                                _drag: &mut Option<CustomDrag>,
                                                drag_started_new: &mut Option<CustomDrag>| {
                                let layout = layout_ref(settings, container);
                                let row_h = crate::ui_kit::control::h(ui.ctx());
                                if layout.columns.is_empty() {
                                    crate::widgets::hint::empty_hint(
                                        ui,
                                        t!("panel.customize.empty").as_ref(),
                                    );
                                    return;
                                }
                                egui::ScrollArea::vertical()
                                    .id_salt(("panel_customize_current", container))
                                    .max_height(body_h.max(tokens.px(1.0)))
                                    .auto_shrink([false, false])
                                    .show(ui, |ui| {
                                        ui.set_width(col_w);
                                        ui.spacing_mut().item_spacing.y = tokens.px(4.0);
                                        for (ci, col) in layout.columns.iter().enumerate() {
                                            let header_rect = ui
                                                .horizontal(|ui| {
                                                    ui.set_min_height(tokens.px(26.0));
                                                    ui.spacing_mut().item_spacing.x = tokens.px(2.0);
                                                    let drag_resp = ui.allocate_response(
                                                        egui::vec2(tokens.px(18.0), tokens.px(22.0)),
                                                        egui::Sense::click_and_drag(),
                                                    );
                                                    row_state_icon(
                                                        ui,
                                                        &tokens,
                                                        ICON_DRAG_HANDLE,
                                                        tokens.palette.text_3,
                                                    );
                                                    if drag_resp.drag_started() {
                                                        *drag_started_new = Some(CustomDrag {
                                                            container,
                                                            kind: None,
                                                            from_group: ci,
                                                        });
                                                    }
                                                    ui.label(
                                                        egui::RichText::new(
                                                            t!("panel.menu.group_n", n = ci + 1)
                                                                .to_string(),
                                                        )
                                                        .size(tokens.px(12.0))
                                                        .strong()
                                                        .color(tokens.palette.text),
                                                    );
                                                    let active_label = col
                                                        .active_kind()
                                                        .map(|k| {
                                                            let key = k.label_key();
                                                            t!(key).to_string()
                                                        })
                                                        .unwrap_or_default();
                                                    if !active_label.is_empty() {
                                                        ui.label(
                                                            egui::RichText::new(active_label)
                                                                .size(tokens.px(11.0))
                                                                .color(tokens.palette.text_3),
                                                        );
                                                    }
                                                    ui.with_layout(
                                                        egui::Layout::right_to_left(egui::Align::Center),
                                                        |ui| {
                                                            let collapse_label = if col.collapsed {
                                                                t!("panel.menu.expand_group").to_string()
                                                            } else {
                                                                t!("panel.menu.collapse_group").to_string()
                                                            };
                                                            let icon = if col.collapsed {
                                                                ICON_EXPAND_MORE
                                                            } else {
                                                                ICON_EXPAND_LESS
                                                            };
                                                            if small_icon_button(
                                                                ui,
                                                                &tokens,
                                                                icon,
                                                                &collapse_label,
                                                                true,
                                                            ) {
                                                                actions.push(CustomAction::ToggleCollapse(ci));
                                                            }
                                                            if small_icon_button(
                                                                ui,
                                                                &tokens,
                                                                ICON_ARROW_DOWNWARD,
                                                                t!("panel.menu.move_group_down").as_ref(),
                                                                ci + 1 < layout.columns.len(),
                                                            ) {
                                                                actions.push(CustomAction::MoveGroup {
                                                                    from: ci,
                                                                    to: ci + 1,
                                                                });
                                                            }
                                                            if small_icon_button(
                                                                ui,
                                                                &tokens,
                                                                ICON_ARROW_UPWARD,
                                                                t!("panel.menu.move_group_up").as_ref(),
                                                                ci > 0,
                                                            ) {
                                                                actions.push(CustomAction::MoveGroup {
                                                                    from: ci,
                                                                    to: ci.saturating_sub(1),
                                                                });
                                                            }
                                                        },
                                                    );
                                                })
                                                .response
                                                .rect;
                                            group_rects.push(header_rect);
                                            for (ti, &kind) in col.tabs.iter().enumerate() {
                                                let selected = ti == col.active;
                                                let (rect, resp) = ui.allocate_exact_size(
                                                    egui::vec2(col_w, row_h),
                                                    egui::Sense::click_and_drag(),
                                                );
                                                row_rects.push((ci, rect, kind));
                                                let hovered = resp.hovered();
                                                if selected || hovered {
                                                    ui.painter().rect_filled(
                                                        rect,
                                                        tokens.px(4.0),
                                                        if selected {
                                                            tokens.palette.accent_soft
                                                        } else {
                                                            crate::theme::hover_color(
                                                                crate::theme::island_bg(),
                                                            )
                                                        },
                                                    );
                                                }
                                                let mut row_ui = ui.new_child(
                                                    egui::UiBuilder::new()
                                                        .max_rect(rect)
                                                        .layout(egui::Layout::left_to_right(egui::Align::Center)),
                                                );
                                                row_ui.set_clip_rect(rect.intersect(ui.clip_rect()));
                                                row_ui.spacing_mut().item_spacing.x = tokens.px(6.0);
                                                row_ui.add_space(tokens.px(4.0));
                                                row_state_icon(
                                                    &mut row_ui,
                                                    &tokens,
                                                    panel_catalog::panel_icon(kind),
                                                    if selected {
                                                        tokens.palette.accent_text
                                                    } else {
                                                        tokens.palette.text_2
                                                    },
                                                );
                                                let key = kind.label_key();
                                                row_ui.label(
                                                    egui::RichText::new(t!(key).to_string())
                                                        .size(tokens.px(12.0))
                                                        .color(tokens.palette.text),
                                                );
                                                row_ui.with_layout(
                                                    egui::Layout::right_to_left(egui::Align::Center),
                                                    |ui| {
                                                        let locked = active_task == Some(kind);
                                                        let remove_label =
                                                            t!("panel.menu.remove_tab").to_string();
                                                        if small_icon_button(
                                                            ui,
                                                            &tokens,
                                                            ICON_CLOSE,
                                                            &remove_label,
                                                            !locked,
                                                        ) {
                                                            actions.push(CustomAction::RemoveTab(kind));
                                                        }
                                                        if small_icon_button(
                                                            ui,
                                                            &tokens,
                                                            ICON_ARROW_DOWNWARD,
                                                            t!("common.move_down").as_ref(),
                                                            ti + 1 < col.tabs.len(),
                                                        ) {
                                                            actions.push(CustomAction::MoveTab {
                                                                kind,
                                                                to_group: ci,
                                                                insert: ti + 2,
                                                            });
                                                        }
                                                        if small_icon_button(
                                                            ui,
                                                            &tokens,
                                                            ICON_ARROW_UPWARD,
                                                            t!("common.move_up").as_ref(),
                                                            ti > 0,
                                                        ) {
                                                            actions.push(CustomAction::MoveTab {
                                                                kind,
                                                                to_group: ci,
                                                                insert: ti.saturating_sub(1),
                                                            });
                                                        }
                                                        if selected {
                                                            row_state_icon(
                                                                ui,
                                                                &tokens,
                                                                ICON_KEEP,
                                                                tokens.palette.accent_text,
                                                            );
                                                        }
                                                    },
                                                );
                                                if resp.clicked() {
                                                    actions.push(CustomAction::SetActive(kind));
                                                }
                                                if resp.drag_started() {
                                                    *drag_started_new = Some(CustomDrag {
                                                        container,
                                                        kind: Some(kind),
                                                        from_group: ci,
                                                    });
                                                }
                                                if let Some(action) =
                                                    crate::widgets::context_menu::show_for_response(
                                                        &resp,
                                                        || {
                                                            group_menu(
                                                                container,
                                                                kind,
                                                                ci,
                                                                layout,
                                                                active_task,
                                                                settings
                                                                    .layout
                                                                    .edit_hud
                                                                    .groups
                                                                    .contains(kind),
                                                            )
                                                        },
                                                    )
                                                {
                                                    actions.push(action);
                                                }
                                            }
                                            ui.add_space(tokens.px(2.0));
                                        }
                                    });
                            };

                            if compact {
                                egui::ScrollArea::vertical()
                                    .id_salt(("panel_customize_compact_body", container))
                                    .max_height(body_h)
                                    .auto_shrink([false, false])
                                    .show(ui, |ui| {
                                        ui.set_width(inner_w);
                                        draw_available(
                                            ui,
                                            container,
                                            &mut search,
                                            &mut actions,
                                            &mut search_changed,
                                        );
                                        ui.add_space(tokens.px(8.0));
                                        draw_current(
                                            ui,
                                            container,
                                            &mut actions,
                                            &mut row_rects,
                                            &mut group_rects,
                                            &mut drag,
                                            &mut drag_started_new,
                                        );
                                    });
                            } else if two_cols {
                                ui.horizontal_top(|ui| {
                                    ui.spacing_mut().item_spacing.x = gap;
                                    ui.allocate_ui_with_layout(
                                        egui::vec2(col_w, body_h),
                                        egui::Layout::top_down(egui::Align::Min),
                                        |ui| {
                                            draw_available(
                                                ui,
                                                container,
                                                &mut search,
                                                &mut actions,
                                                &mut search_changed,
                                            );
                                        },
                                    );
                                    ui.allocate_ui_with_layout(
                                        egui::vec2(col_w, body_h),
                                        egui::Layout::top_down(egui::Align::Min),
                                        |ui| {
                                            draw_current(
                                                ui,
                                                container,
                                                &mut actions,
                                                &mut row_rects,
                                                &mut group_rects,
                                                &mut drag,
                                                &mut drag_started_new,
                                            );
                                        },
                                    );
                                });
                            } else {
                                let half = (body_h - tokens.px(8.0)) * 0.5;
                                ui.allocate_ui_with_layout(
                                    egui::vec2(inner_w, half),
                                    egui::Layout::top_down(egui::Align::Min),
                                    |ui| {
                                        draw_available(
                                            ui,
                                            container,
                                            &mut search,
                                            &mut actions,
                                            &mut search_changed,
                                        );
                                    },
                                );
                                ui.add_space(tokens.px(6.0));
                                ui.allocate_ui_with_layout(
                                    egui::vec2(inner_w, half),
                                    egui::Layout::top_down(egui::Align::Min),
                                    |ui| {
                                        draw_current(
                                            ui,
                                            container,
                                            &mut actions,
                                            &mut row_rects,
                                            &mut group_rects,
                                            &mut drag,
                                            &mut drag_started_new,
                                        );
                                    },
                                );
                            }

                            // 固定底栏：所有操作靠右，空间不足自动换行并保持右对齐。
                            ui.add_space(vertical_gap);
                            if let Some(err) = settings.ui_session.panel_customize_error.as_ref() {
                                ui.label(
                                    egui::RichText::new(err.clone())
                                        .size(tokens.px(11.0))
                                        .color(tokens.palette.danger),
                                );
                            }
                            let footer_responses = footer.render(
                                ui,
                                &tokens,
                                inner_w,
                                &footer_labels,
                                &footer_kinds,
                                &footer_enabled,
                            );
                            if active_task.is_some() {
                                let reason = t!("catalog.reason.task_active").to_string();
                                for idx in 0..2 {
                                    if let Some(resp) = footer_responses.get(idx) {
                                        crate::widgets::hint::hover(ui.ctx(), resp, &reason);
                                    }
                                }
                            }
                            if footer_responses.first().is_some_and(|r| r.clicked()) {
                                let scope = ResetScope::Current(container);
                                let conflicts = match scope {
                                    ResetScope::Current(c) => reset_conflicts(settings, c),
                                    ResetScope::All => Vec::new(),
                                };
                                if conflicts.is_empty() {
                                    actions.push(CustomAction::Reset(scope));
                                } else {
                                    pending_reset = Some(scope);
                                }
                            }
                            if footer_responses.get(1).is_some_and(|r| r.clicked()) {
                                actions.push(CustomAction::Reset(ResetScope::All));
                            }
                            if footer_responses.get(2).is_some_and(|r| r.clicked()) {
                                cancel_clicked = true;
                            }
                            if footer_responses.get(3).is_some_and(|r| r.clicked()) {
                                done_clicked = true;
                            }
                        },
                    );
                });
        });
    let _ = panel_resp;
    if drag.is_some() {
        if crate::escape::cancel_gesture_if_requested(ctx, true) {
            drag = None;
        } else if pointer.any_released() {
            let pos = pointer.interact_pos().or_else(|| pointer.hover_pos());
            let d = drag.take().unwrap();
            if let Some(pos) = pos
                && d.container == container
            {
                match d.kind {
                    Some(kind) => {
                        if let Some((to_group, _, _)) =
                            row_rects.iter().find(|(_, rect, _)| rect.contains(pos))
                        {
                            let insert = row_rects
                                .iter()
                                .filter(|(ci, rect, _)| ci == to_group && rect.center().y < pos.y)
                                .count();
                            actions.push(CustomAction::MoveTab {
                                kind,
                                to_group: *to_group,
                                insert,
                            });
                        } else if let Some(to_group) =
                            group_rects.iter().position(|rect| rect.contains(pos))
                        {
                            actions.push(CustomAction::MoveTab {
                                kind,
                                to_group,
                                insert: usize::MAX,
                            });
                        }
                    }
                    None => {
                        if let Some(to) = group_rects.iter().position(|rect| rect.contains(pos)) {
                            actions.push(CustomAction::MoveGroup {
                                from: d.from_group,
                                to,
                            });
                        }
                    }
                }
            }
        }
    }
    if let Some(d) = drag_started_new {
        drag = Some(d);
    }
    ctx.data_mut(|d| {
        if let Some(drag) = drag {
            d.insert_temp(drag_id, Some(drag));
        } else {
            d.remove::<Option<CustomDrag>>(drag_id);
        }
        if let Some(scope) = pending_reset {
            d.insert_temp(pending_reset_id, Some(scope));
        } else {
            d.remove::<Option<ResetScope>>(pending_reset_id);
        }
    });

    if search_changed {
        settings.ui_session.panel_customize_search = search;
    }
    if container != settings.ui_session.panel_customize_source {
        settings.ui_session.panel_customize_source = container;
    }
    for action in actions {
        apply_action(settings, container, action, active_task);
    }

    let escape = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
    if done_clicked {
        return commit(settings);
    }
    if cancel_clicked || clicked_backdrop || (escape && pending_reset.is_none()) {
        cancel(settings);
        return true;
    }
    if escape && pending_reset.is_some() {
        ctx.data_mut(|d| d.remove::<Option<ResetScope>>(pending_reset_id));
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use yinhe_editor_core::audio_settings::AudioSettings;

    #[test]
    fn open_cancel_restores_exact_three_container_snapshot_without_touching_other_settings() {
        let mut settings = AudioSettings::default();
        settings
            .layout
            .left_panel_layout
            .add_tab(PanelKind::Notes, 0);
        settings.top_bar.items = vec!["file.save".into()];
        settings.keybindings.map.clear();
        let left = settings.layout.left_panel_layout.clone();
        let right = settings.layout.right_panel_layout.clone();
        let hud = settings.layout.edit_hud.groups.clone();
        let top = settings.top_bar.clone();
        let keys = settings.keybindings.clone();
        open(&mut settings, PanelContainer::Hud);
        apply_action(
            &mut settings,
            PanelContainer::Hud,
            CustomAction::RemoveTab(PanelKind::Smart),
            None,
        );
        apply_action(
            &mut settings,
            PanelContainer::Left,
            CustomAction::MoveFromOther(PanelKind::EventBrowser),
            None,
        );
        assert_ne!(settings.layout.edit_hud.groups, hud);
        cancel(&mut settings);
        assert_eq!(settings.layout.left_panel_layout, left);
        assert_eq!(settings.layout.right_panel_layout, right);
        assert_eq!(settings.layout.edit_hud.groups, hud);
        assert_eq!(settings.top_bar, top);
        assert_eq!(settings.keybindings, keys);
        assert!(!settings.ui_session.show_panel_customize);
        assert!(settings.ui_session.panel_customize_original.is_none());
    }

    #[test]
    fn single_side_reset_reports_conflicts_and_moves_unique_tabs() {
        let mut settings = AudioSettings::default();
        // 把右栏默认的音轨属性移到左栏，单侧重置右栏会冲突。
        settings
            .layout
            .right_panel_layout
            .remove_tab(PanelKind::Track);
        settings
            .layout
            .left_panel_layout
            .add_tab(PanelKind::Track, 0);
        let conflicts = reset_conflicts(&settings, PanelContainer::Right);
        assert_eq!(conflicts, vec![PanelKind::Track]);
        apply_reset(&mut settings, ResetScope::Current(PanelContainer::Right));
        assert!(
            settings
                .layout
                .right_panel_layout
                .contains(PanelKind::Track)
        );
        assert!(!settings.layout.left_panel_layout.contains(PanelKind::Track));
        for kind in PanelKind::LEGACY_SIDEBAR {
            let n = usize::from(settings.layout.left_panel_layout.contains(kind))
                + usize::from(settings.layout.right_panel_layout.contains(kind));
            assert_eq!(n, 1, "重置后左右合计唯一: {kind:?}");
        }
    }

    #[test]
    fn reset_all_only_touches_panel_layouts_not_recent() {
        let mut settings = AudioSettings::default();
        settings.layout.edit_hud.recent_items = vec!["panel.summary".into()];
        settings.layout.edit_hud.groups.remove_tab(PanelKind::Smart);
        apply_reset(&mut settings, ResetScope::All);
        assert_eq!(settings.layout.left_panel_layout, default_left_layout());
        assert_eq!(
            settings.layout.right_panel_layout,
            RightPanelLayout::default()
        );
        assert_eq!(settings.layout.edit_hud.groups, default_hud_layout());
        assert_eq!(settings.layout.edit_hud.recent_items, vec!["panel.summary"]);
    }

    #[test]
    fn active_task_tab_cannot_be_removed_or_moved() {
        let mut settings = AudioSettings::default();
        let before = settings.layout.edit_hud.groups.clone();
        apply_action(
            &mut settings,
            PanelContainer::Hud,
            CustomAction::RemoveTab(PanelKind::Smart),
            Some(PanelKind::Smart),
        );
        assert_eq!(settings.layout.edit_hud.groups, before);
        apply_action(
            &mut settings,
            PanelContainer::Hud,
            CustomAction::NewGroup(PanelKind::Smart),
            Some(PanelKind::Smart),
        );
        assert_eq!(settings.layout.edit_hud.groups, before);
        // 非承载页仍可调整。
        apply_action(
            &mut settings,
            PanelContainer::Hud,
            CustomAction::RemoveTab(PanelKind::Notes),
            Some(PanelKind::Smart),
        );
        assert!(!settings.layout.edit_hud.groups.contains(PanelKind::Notes));
    }

    #[test]
    fn commit_failure_keeps_window_and_layout_for_retry_or_cancel() {
        let mut settings = AudioSettings::default();
        open(&mut settings, PanelContainer::Hud);
        let snap = snapshot(&settings);
        apply_action(
            &mut settings,
            PanelContainer::Hud,
            CustomAction::AddTab(PanelKind::Summary),
            None,
        );
        // 直接模拟写盘失败结果（与 try_save_to 返回路径一致）。
        settings.ui_session.panel_customize_error = Some("disk full".into());
        assert!(settings.ui_session.show_panel_customize);
        assert!(settings.ui_session.panel_customize_original.is_some());
        assert!(settings.layout.edit_hud.groups.contains(PanelKind::Summary));
        cancel(&mut settings);
        assert_eq!(snapshot(&settings), snap);
    }

    #[test]
    fn custom_window_checkbox_preview_and_cancel_restore_three_layouts() {
        use eframe::egui::Role;
        use egui_kittest::kittest::Queryable as _;
        let mut settings = AudioSettings::default();
        let initial_right = settings.layout.right_panel_layout.clone();
        open(&mut settings, PanelContainer::Right);
        let mut h = egui_kittest::Harness::builder()
            .with_context_setup(|ctx| {
                crate::fonts::install(ctx, crate::fonts::WEIGHT_MEDIUM, "zh-CN");
                crate::theme::apply_to_ctx(ctx);
            })
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(egui::vec2(920.0, 720.0))
            .build_ui_state(
                |ui, st: &mut AudioSettings| {
                    show(ui.ctx(), st, None);
                },
                settings,
            );
        h.run();
        h.run();
        let track_key = PanelKind::Track.label_key();
        let track_label = t!(track_key).to_string();
        let cb = h
            .query_all_by_role_and_label(Role::CheckBox, &track_label)
            .next()
            .expect("可用内容列表应有音轨属性复选框");
        cb.click();
        h.step();
        h.step();
        assert!(
            !h.state()
                .layout
                .right_panel_layout
                .contains(PanelKind::Track),
            "取消勾选实时预览应移除标签"
        );
        assert_eq!(
            h.state().layout.left_panel_layout,
            default_left_layout(),
            "其它容器不受单容器预览影响"
        );
        let cancel_label = t!("common.cancel").to_string();
        h.get_by_role_and_label(Role::Button, &cancel_label).click();
        h.step();
        h.step();
        assert!(!h.state().ui_session.show_panel_customize);
        assert_eq!(h.state().layout.right_panel_layout, initial_right);
        assert!(h.state().ui_session.panel_customize_original.is_none());
        assert!(h.state().ui_session.panel_customize_error.is_none());
    }

    #[test]
    fn custom_window_extreme_narrow_and_dual_theme_keep_actions_reachable() {
        use eframe::egui::Role;
        use egui_kittest::kittest::Queryable as _;
        for base in [
            yinhe_theme::base::BaseColors::DARK,
            yinhe_theme::base::BaseColors::LIGHT,
        ] {
            let mut settings = AudioSettings::default();
            open(&mut settings, PanelContainer::Hud);
            let mut h = egui_kittest::Harness::builder()
                .with_context_setup(move |ctx| {
                    crate::fonts::install(ctx, crate::fonts::WEIGHT_MEDIUM, "zh-CN");
                    crate::theme::set_theme(base);
                    crate::theme::apply_to_ctx(ctx);
                })
                .allow_missing_glyphs()
                .with_accessibility_check(false)
                .with_size(egui::vec2(320.0, 230.0))
                .build_ui_state(
                    |ui, st: &mut AudioSettings| {
                        show(ui.ctx(), st, None);
                    },
                    settings,
                );
            h.run();
            h.run();
            let cancel_label = t!("common.cancel").to_string();
            let done_label = t!("panel.customize.done").to_string();
            for label in [&cancel_label, &done_label] {
                let rect = h
                    .query_all_by_role_and_label(Role::Button, label)
                    .next()
                    .unwrap_or_else(|| panic!("极窄自定义窗口缺少按钮 {label}"))
                    .rect();
                assert!(
                    rect.is_positive()
                        && rect.min.x >= 0.0
                        && rect.min.y >= 0.0
                        && rect.max.x <= 320.0
                        && rect.max.y <= 230.0,
                    "极窄自定义窗口按钮越界 {label}: {rect:?}"
                );
            }
            let cancel = h
                .get_by_role_and_label(Role::Button, &cancel_label)
                .rect()
                .center();
            crate::test_support::click_at(&mut h, cancel);
            h.step();
            assert!(!h.state().ui_session.show_panel_customize);
        }
        crate::theme::set_theme(yinhe_theme::base::BaseColors::DARK);
        crate::theme::apply_to_ctx(&eframe::egui::Context::default());
    }

    #[test]
    fn custom_footer_wraps_long_translations_and_keeps_rows_within_width() {
        let ctx = eframe::egui::Context::default();
        crate::fonts::install(&ctx, crate::fonts::WEIGHT_MEDIUM, "de-DE");
        crate::theme::apply_to_ctx(&ctx);
        let labels = vec![
            "Aktuellen Container zurücksetzen".to_string(),
            "Alle zurücksetzen".to_string(),
            "Abbrechen".to_string(),
            "Fertig".to_string(),
        ];
        let mut layout = None;
        let mut out = ctx.run_ui(
            eframe::egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(360.0, 240.0),
                )),
                ..Default::default()
            },
            |ui| {
                let tokens = Tokens::active(ui.ctx());
                layout = Some(FooterGrid::layout(ui, &tokens, &labels, 280.0));
            },
        );
        out.textures_delta.clear();
        let grid = layout.expect("footer layout");
        assert!(grid.rows.len() >= 2, "长翻译在窄窗应换行: {:?}", grid.rows);
        let mut seen = Vec::new();
        for row in &grid.rows {
            let row_w: f32 = row.iter().map(|&i| grid.widths[i]).sum::<f32>()
                + grid.button_gap * (row.len().saturating_sub(1)) as f32;
            assert!(
                row_w <= 280.01,
                "换行后的每一行都不能超出正文宽度: row={row:?} row_w={row_w}"
            );
            seen.extend(row.iter().copied());
        }
        seen.sort_unstable();
        assert_eq!(seen, vec![0, 1, 2, 3], "所有操作都必须保留且仅出现一次");
    }
}
