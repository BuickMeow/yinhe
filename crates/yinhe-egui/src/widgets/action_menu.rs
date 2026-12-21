use eframe::egui;
use egui_material_icons::icons::*;
use rust_i18n::t;

use crate::ui_kit::layout::{Padding, SlotRow};

/// 菜单 popup 行的统一接口
pub trait PopupRow: Copy {
    fn pinned_index(self) -> usize;
    fn action_id(self) -> &'static str;
    fn icon(self) -> egui_material_icons::MaterialIcon;
    /// 图标旋转角（弧度）。同一字形表达两个方向时用（升八度/变速/垂直翻转）。
    fn icon_rotation(self) -> f32 {
        0.0
    }
    fn label_key(self) -> &'static str;
    fn is_enabled(self, has_active: bool, loading: bool) -> bool;
    /// 是否需要存在选择（PR 框选 / AR 框选 / 自动化锚点等）才可执行；
    /// true 时调用方在无选择状态下灰显该行（菜单与图钉按钮共用）。
    fn needs_selection(self) -> bool {
        false
    }
    fn has_pin(self) -> bool {
        true
    }
    fn icon_accent(self) -> Option<egui::Color32> {
        None
    }
    fn is_selected(self) -> bool {
        false
    }
}

pub struct PopupRowSpec<'a> {
    pub icon: egui_material_icons::MaterialIcon,
    pub icon_rotation: f32,
    pub label: &'a str,
    pub shortcut: Option<&'a str>,
    pub enabled: bool,
    pub selected: bool,
    pub accent: Option<egui::Color32>,
    pub pin: Option<bool>,
    pub pin_index: Option<usize>,
    pub chevron: bool,
}

/// 一个菜单分组：可选的副标题 + 条目列表。
///
/// 副标题存 i18n key（渲染时翻译），这样分组常量可以保持 `const`。
/// 组间统一画分割线；有标题的组在条目上方显示小号灰字标题。
pub struct MenuGroup<'a, T> {
    pub title: Option<&'static str>,
    pub items: &'a [T],
}

impl<'a, T> MenuGroup<'a, T> {
    /// 带小标题的组（`title` 为 i18n key）。
    pub const fn titled(title: &'static str, items: &'a [T]) -> Self {
        Self {
            title: Some(title),
            items,
        }
    }
}

pub const PIN_W: f32 = 26.0;
pub const MAIN_PIN_GAP: f32 = 2.0;

pub fn popup_menu_row(
    ui: &mut egui::Ui,
    spec: PopupRowSpec<'_>,
) -> (egui::Response, Option<egui::Response>) {
    let row_h = super::control::h(ui.ctx());
    let row_w = ui.available_width();
    let (row_rect, row_hover) =
        ui.allocate_exact_size(egui::vec2(row_w, row_h), egui::Sense::hover());

    let has_pin = spec.pin.is_some();
    let icon_color = spec.accent.unwrap_or_else(|| {
        if spec.enabled {
            crate::theme::status_bar_text()
        } else {
            crate::theme::text_disabled()
        }
    });
    // 菜单项悬停讲解（状态栏）：名称 + 快捷键；与快捷操作栏图钉按钮（pinned_action_buttons
    // 用 label）一致，给每项一个讲解。
    let item_hint = match spec.shortcut {
        Some(s) if !s.is_empty() => format!("{} · {}", spec.label, s),
        _ => spec.label.to_string(),
    };
    let row = if has_pin {
        SlotRow::new()
            .fraction(1.0)
            .fixed(PIN_W)
            .gap(MAIN_PIN_GAP)
            .height(row_h)
    } else {
        SlotRow::new().fraction(1.0).height(row_h)
    };
    // 列几何交给 SlotRow：主菜单项占弹性列，图钉占右侧固定列。
    let (main_resp, pin_resp) = row.show_in_rect(ui, row_rect, &[], |cells| {
        let Some(main_rect) = cells.slot_rect(0) else {
            return (None, None);
        };
        let main_w = main_rect.width();
        let main_resp = cells.child(0, egui::Layout::left_to_right(egui::Align::Center), |ui| {
            let main_btn = crate::widgets::menu::menu_item_button(
                ui,
                spec.selected,
                egui::RichText::new(spec.label).size(crate::theme::FILE_MENU_FONT),
            )
            .leading_icon(spec.icon, spec.icon_rotation)
            .leading_icon_color(icon_color)
            .min_size(egui::vec2(main_w, row_h))
            .wrap_mode(egui::TextWrapMode::Truncate)
            .shortcut_text(if spec.chevron {
                ICON_CHEVRON_RIGHT
                    .rich_text()
                    .size(crate::theme::FILE_MENU_FONT)
            } else {
                egui::RichText::new(spec.shortcut.unwrap_or(""))
            });
            ui.add(main_btn)
        });
        if let Some(resp) = &main_resp {
            crate::widgets::hint::hover_popup(cells.ui_ref().ctx(), resp, item_hint);
        }

        let mut pin_resp = None;
        if let (Some(is_pinned), Some(pin_rect)) = (spec.pin, cells.slot_rect(1)) {
            let ui_ref = cells.ui_ref();
            // 无背景，仅前景四态（与状态栏按钮一致），用 pin_index 固定 Id 避免错位
            let pin_id = if let Some(idx) = spec.pin_index {
                ui_ref.scope_id().with(("pin", idx))
            } else {
                ui_ref.scope_id().with("pin")
            };
            let resp = ui_ref.interact(pin_rect, pin_id, egui::Sense::click());
            crate::widgets::a11y::name_button(&resp, t!("hint.menu.pin"));
            crate::widgets::hint::hover_popup(ui_ref.ctx(), &resp, t!("hint.menu.pin"));
            let pin_color = if is_pinned {
                crate::theme::accent_active()
            } else if resp.is_pointer_button_down_on() {
                if crate::theme::dark_mode() {
                    crate::theme::text_primary()
                } else {
                    crate::theme::text_primary().gamma_multiply(0.88)
                }
            } else if resp.hovered() {
                if crate::theme::dark_mode() {
                    crate::theme::contrast_fg()
                } else {
                    crate::theme::text_primary()
                }
            } else {
                crate::theme::text_disabled()
            };
            ui_ref.painter().text(
                pin_rect.center(),
                egui::Align2::CENTER_CENTER,
                ICON_KEEP.codepoint.to_string(),
                egui::FontId::new(crate::theme::FILE_MENU_FONT, ICON_KEEP.font_family()),
                pin_color,
            );
            pin_resp = Some(resp);
        }
        (main_resp, pin_resp)
    });
    (main_resp.unwrap_or(row_hover), pin_resp)
}

pub fn measure_menu_width<T: PopupRow>(
    ctx: &egui::Context,
    groups: &[MenuGroup<'_, T>],
    keybindings: &yinhe_editor_core::shortcuts::Keybindings,
) -> f32 {
    use crate::widgets::menu::item_pad;

    let row_h = crate::widgets::control::h(ctx);
    let pad_x = item_pad(ctx, row_h) * 2.0;
    let shortcut_gap = crate::scaling::scaled_font(ctx, 4.0);
    let shortcut_font = egui::TextStyle::Button.resolve(&ctx.global_style());
    let title_font = egui::FontId::proportional(crate::theme::FILE_MENU_FONT - 1.0);
    let mut max_content = 0.0f32;
    for group in groups {
        if let Some(title) = group.title {
            let title = t!(title);
            let title_w = ctx.fonts_mut(|f| {
                f.layout_no_wrap(title.to_string(), title_font.clone(), egui::Color32::WHITE)
                    .size()
                    .x
            });
            max_content = max_content.max(title_w + pad_x);
        }
        for &action in group.items {
            let label = t!(action.label_key());
            let shortcut = keybindings
                .get(action.action_id())
                .first()
                .map(crate::shortcuts::display_combo)
                .unwrap_or_default();
            let job = crate::widgets::icon_text::icon_text(
                action.icon(),
                label.as_ref(),
                crate::theme::FILE_MENU_FONT,
                egui::Color32::WHITE,
            );
            let (icon_label_w, shortcut_w) = ctx.fonts_mut(|f| {
                let label_w = f.layout_job(job).size().x;
                let shortcut_w = if shortcut.is_empty() {
                    0.0
                } else {
                    f.layout_no_wrap(
                        shortcut.clone(),
                        shortcut_font.clone(),
                        egui::Color32::WHITE,
                    )
                    .size()
                    .x
                    .min(120.0)
                };
                (label_w, shortcut_w)
            });
            let row_w = icon_label_w
                + pad_x
                + if shortcut.is_empty() {
                    0.0
                } else {
                    shortcut_gap + shortcut_w
                };
            max_content = max_content.max(row_w);
        }
    }
    let has_pin = groups.iter().flat_map(|g| g.items).any(|a| a.has_pin());
    max_content + if has_pin { PIN_W + MAIN_PIN_GAP } else { 0.0 }
}

pub struct ActionMenuOutcome {
    pub pinned_changed: bool,
    pub popup_open: bool,
}

pub struct ActionMenuExtra<'a> {
    pub after_group: usize,
    pub min_width: f32,
    pub render: &'a mut dyn FnMut(&mut egui::Ui, bool),
}

#[allow(clippy::too_many_arguments)]
pub fn show_action_menu<T: PopupRow>(
    button: &egui::Response,
    groups: &[MenuGroup<'_, T>],
    has_active: bool,
    selection_available: bool,
    loading: bool,
    keybindings: &yinhe_editor_core::shortcuts::Keybindings,
    pinned: Option<&mut [bool]>,
    pending_action: &mut Option<T>,
    extra: Option<ActionMenuExtra<'_>>,
) -> ActionMenuOutcome {
    let extra_min_width = extra.as_ref().map(|e| e.min_width).unwrap_or(0.0);
    let menu_w = crate::widgets::popup::clamp_width(
        &button.ctx,
        measure_menu_width(&button.ctx, groups, keybindings).max(extra_min_width),
    );
    let mut pinned_changed = false;
    let mut pin_toggled: Option<usize> = None;
    let popup_response = egui::Popup::from_toggle_button_response(button)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .width(menu_w)
        .show(|ui| {
            crate::widgets::popup::fit_width(ui, menu_w);
            crate::widgets::menu::popup_scroll(ui, ("action_menu_scroll", button.id), |ui| {
                let hover_id = button.id.with("menu_extra_hover");
                let prev_row_hovered: bool =
                    ui.ctx().data_mut(|d| d.get_temp(hover_id)).unwrap_or(false);
                let mut any_row_hovered = false;
                let mut extra = extra;
                for (gi, group) in groups.iter().enumerate() {
                    // 组间统一分割线：有标题的组也画，避免菜单里一部分只有标题、
                    // 一部分只有线的割裂感。
                    if gi > 0 {
                        crate::widgets::menu::separator(ui);
                    }
                    if let Some(title) = group.title {
                        show_group_title(ui, t!(title).as_ref());
                    }
                    for &action in group.items {
                        let enabled = action.is_enabled(has_active, loading)
                            && (!action.needs_selection() || selection_available);
                        let is_pinned = pinned.as_ref().is_some_and(|p| {
                            p.get(action.pinned_index()).copied().unwrap_or(false)
                        });
                        let shortcut = keybindings
                            .get(action.action_id())
                            .first()
                            .map(crate::shortcuts::display_combo);
                        let (main_resp, pin_resp) = popup_menu_row(
                            ui,
                            PopupRowSpec {
                                icon: action.icon(),
                                icon_rotation: action.icon_rotation(),
                                label: &t!(action.label_key()),
                                shortcut: shortcut.as_deref(),
                                enabled,
                                selected: action.is_selected(),
                                accent: action.icon_accent(),
                                pin: if action.has_pin() {
                                    Some(is_pinned)
                                } else {
                                    None
                                },
                                pin_index: action.has_pin().then_some(action.pinned_index()),
                                chevron: false,
                            },
                        );
                        if main_resp.hovered() || pin_resp.as_ref().is_some_and(|r| r.hovered()) {
                            any_row_hovered = true;
                        }
                        crate::widgets::a11y::set_command_id(&main_resp, action.action_id());
                        if enabled && main_resp.clicked() {
                            *pending_action = Some(action);
                            ui.close();
                        }
                        if pin_resp.is_some_and(|r| r.clicked()) {
                            pin_toggled = Some(action.pinned_index());
                        }
                    }
                    if let Some(extra) = extra.take()
                        && gi == extra.after_group
                    {
                        (extra.render)(ui, prev_row_hovered);
                    }
                }
                ui.ctx()
                    .data_mut(|d| d.insert_temp(hover_id, any_row_hovered));
            });
        });
    if let Some(idx) = pin_toggled
        && let Some(p) = pinned
    {
        if let Some(v) = p.get_mut(idx) {
            *v = !*v;
        }
        pinned_changed = true;
    }
    ActionMenuOutcome {
        pinned_changed,
        popup_open: popup_response.is_some(),
    }
}

/// 分组副标题行：小号灰字、左缩进对齐条目文字（插入菜单等按类别分组的菜单用）。
fn show_group_title(ui: &mut egui::Ui, title: &str) {
    let row_h = crate::widgets::control::h(ui.ctx());
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), row_h),
        egui::Sense::hover(),
    );
    let pad = crate::widgets::menu::item_pad(ui.ctx(), row_h);
    let row = SlotRow::new().fraction(1.0).height(row_h).padding(Padding {
        left: pad,
        right: pad,
        ..Padding::default()
    });
    row.show_in_rect(ui, rect, &[], |cells| {
        let Some(text_rect) = cells.slot_rect(0) else {
            return;
        };
        cells.painter().text(
            egui::pos2(text_rect.min.x, text_rect.center().y),
            egui::Align2::LEFT_CENTER,
            title,
            egui::FontId::proportional(crate::theme::FILE_MENU_FONT - 1.0),
            crate::theme::text_disabled(),
        );
    });
}

/// 按图钉数组渲染已钉住的菜单动作；返回网格切割按钮是否悬停（供 PR 网格预览）。
///
/// `pinned` 按 `action.pinned_index()` 索引，与菜单图钉写入的索引一致（与 `actions` 顺序无关）。
#[allow(clippy::too_many_arguments)]
pub fn pinned_action_buttons<T: PopupRow>(
    ui: &mut egui::Ui,
    id_prefix: &str,
    actions: &[T],
    pinned: &[bool],
    has_active: bool,
    selection_available: bool,
    loading: bool,
    hovered_hint: &mut Option<String>,
    pending: &mut Option<T>,
) -> bool {
    let btn_size = egui::vec2(crate::theme::ICON_BTN_SIZE, crate::theme::ICON_BTN_SIZE);
    let mut grid_hovered = false;
    for &action in actions {
        let pin_idx = action.pinned_index();
        if !pinned.get(pin_idx).copied().unwrap_or(false) {
            continue;
        }
        let enabled = action.is_enabled(has_active, loading)
            && (!action.needs_selection() || selection_available);
        let icon = action.icon();
        let font = egui::FontId::new(crate::theme::PLAYBACK_ICON_FONT, icon.font_family());
        let base_color = action
            .icon_accent()
            .unwrap_or(crate::theme::status_bar_text());
        let selected = action.is_selected();
        let sel_bg = if selected {
            action
                .icon_accent()
                .map(|c| c.gamma_multiply(0.18))
                .unwrap_or(crate::theme::control_selected_bg())
        } else {
            egui::Color32::TRANSPARENT
        };
        let label = t!(action.label_key());
        let rotation = action.icon_rotation();
        let resp = ui
            .push_id((id_prefix, pin_idx), |ui| {
                ui.add_enabled_ui(enabled, |ui| {
                    if rotation.abs() > f32::EPSILON {
                        crate::widgets::hover::hover_button_sized_rotated_with_bg(
                            ui,
                            icon.codepoint,
                            font,
                            btn_size,
                            base_color,
                            selected,
                            rotation,
                            sel_bg,
                            label.as_ref(),
                        )
                    } else {
                        crate::widgets::hover::hover_button_sized_with_bg(
                            ui,
                            icon.codepoint,
                            font,
                            btn_size,
                            base_color,
                            selected,
                            sel_bg,
                            label.as_ref(),
                        )
                    }
                })
                .inner
            })
            .inner;
        crate::widgets::a11y::name_button(&resp, t!(action.label_key()));
        crate::widgets::a11y::set_command_id(&resp, action.action_id());
        if resp.clicked() {
            *pending = Some(action);
        }
        if resp.hovered() {
            *hovered_hint = Some(t!(action.label_key()).to_string());
            if action.action_id() == yinhe_editor_core::shortcuts::ACTION_GRID_SPLIT {
                grid_hovered = true;
            }
        }
    }
    grid_hovered
}
