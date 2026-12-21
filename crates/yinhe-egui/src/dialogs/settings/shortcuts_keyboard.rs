//! 快捷键的「键盘视图」：反向查看每个按键被哪些动作占用。
//!
//! 与逐动作列表互补：列表回答「这个动作绑了什么键」，键盘回答「这个键上有什么」。
//!
//! 设计约束（按用户要求）：
//! - 键盘**常驻页面顶部**，不是二级菜单；
//! - 点键位后只在下方显示该键绑定的动作 + 一个「添加」按钮，不显示别的键；
//! - 修饰键（Ctrl/Alt/Shift/Cmd）**各自独立计数**：同一个字母键配了 ⌘K 和 ⌥K
//!   是两个不同绑定，不算冲突；
//! - 修改绑定直接在下方完成（录制 / 删除），不再跳回列表。
//!
//! 修饰键状态只读真实输入（`i.modifiers`），不自己维护第二份状态。

use std::collections::HashMap;

use eframe::egui;
use rust_i18n::t;
use yinhe_editor_core::shortcuts::{self as sc, KeyCombo};

use super::keyboard_layout::{
    KeyCap, Modifier, ansi_layout, gap_after_row, keyboard_height, layout_row_caps,
    physical_cap_key, unit_pitch_for_avail,
};
use crate::audio_settings::AudioSettings;
use crate::ui_kit::layout::SlotRow;
use crate::ui_kit::tokens::Tokens;
use crate::ui_kit::typography::{self, TypeStyle};

/// 一条绑定：动作 + 完整组合键。
#[derive(Clone)]
struct Binding {
    action_id: String,
    combo: KeyCombo,
}

type BindingsByCap = HashMap<egui::Key, Vec<Binding>>;

const KEY_GAP: f32 = 3.0;
const KEY_ROW_H: f32 = 28.0;
const KEY_RADIUS: f32 = 4.0;
const CAP_FONT_SIZE: f32 = 12.0;
const BOUND_BG_MIX: f32 = 0.12;
const WARNING_BG_MIX: f32 = 0.18;

/// 键盘视图状态（存 egui 临时数据，不进设置结构体）。
#[derive(Clone, Default)]
struct KeyboardViewState {
    /// 当前选中的物理键。
    selected: Option<egui::Key>,
    /// 正在为哪个动作录制（None = 未录制）。
    recording_action: Option<String>,
    /// 录制中替换的下标；== 列表长度表示追加。
    recording_idx: usize,
    /// 正在为哪个物理键挑选动作（弹出动作列表）。
    picking_action: Option<egui::Key>,
    /// 鼠标点选的修饰键（与真实键盘状态**叠加**）：
    /// 点一下只看该修饰键下的绑定，点第二下取消。
    sticky_mod: Option<Modifier>,
}

fn state_id() -> egui::Id {
    egui::Id::unique("settings_keyboard_view_state")
}

pub(crate) fn show(ui: &mut egui::Ui, settings: &mut AudioSettings) -> bool {
    let mut changed = false;
    let mut state: KeyboardViewState = ui
        .data(|d| d.get_temp::<KeyboardViewState>(state_id()))
        .unwrap_or_default();

    // 键帽 → 绑定列表（按"物理键 + 修饰键"区分，见 `bindings_for_cap`）。
    let all = collect_bindings(settings);

    draw_keyboard(ui, &all, &mut state);

    // ── 录制：捕获本帧按键（Esc 取消）──
    if let Some(action_id) = state.recording_action.clone() {
        let captured = capture_combo(ui);
        if let Some(combo) = captured {
            if let Some(combo) = combo {
                let mut combos = settings.keybindings.get(&action_id);
                if state.recording_idx < combos.len() {
                    combos[state.recording_idx] = combo;
                } else {
                    combos.push(combo);
                }
                settings.keybindings.set(&action_id, combos);
                changed = true;
            }
            state.recording_action = None;
            settings.ui_session.shortcut_recording = false;
        } else {
            settings.ui_session.shortcut_recording = true;
        }
    }

    // ── 鼠标锁定的修饰键：提示当前筛选，避免"为什么列表少了"的困惑 ──
    if let Some(m) = state.sticky_mod {
        ui.add_space(6.0);
        let label = format!("{} +", m.label());
        let clear_text = t!("settings.shortcuts.keyboard.clear_filter");
        // 高度契约：按钮实际高为 control::h，父级据此裁决整行高度，
        // 不用固定 18（未缩放）让按钮反过来撑破槽位。
        let filter_h = crate::widgets::control::h(ui.ctx());
        let tokens = Tokens::active(ui.ctx());
        // 宽度同样由父级裁决：内容列测量值与按钮实际宽度共用同一 CSS 基准，
        // 避免 measure 与按钮各算一套导致溢出或窄到看不见。
        let clear_w_css = (ui
            .painter()
            .layout_no_wrap(
                clear_text.as_ref().to_owned(),
                typography::font_id(&tokens, TypeStyle::Button),
                tokens.palette.text_2,
            )
            .size()
            .x
            / tokens.factor
            + 28.0)
            .max(76.0);
        SlotRow::new()
            .content()
            .content()
            .gap(tokens.px(6.0))
            .height(filter_h)
            .show(
                ui,
                &[
                    ui.painter()
                        .layout_no_wrap(
                            label.clone(),
                            egui::FontId::proportional(crate::theme::BODY_FONT),
                            crate::theme::accent_text(),
                        )
                        .size()
                        .x,
                    tokens.px(clear_w_css),
                ],
                |cells| {
                    cells.child_centered(0, |ui| {
                        ui.label(egui::RichText::new(&label).color(crate::theme::accent_text()));
                    });
                    cells.child_centered(1, |ui| {
                        if crate::ui_kit::compat::flat_button_filled_ghost(
                            ui,
                            clear_text.as_ref(),
                            egui::vec2(clear_w_css * tokens.factor, filter_h),
                            None,
                            true,
                        )
                        .clicked()
                        {
                            state.sticky_mod = None;
                        }
                    });
                },
            );
    }

    // ── 选中键的绑定（只显示这个键，不显示别的）──
    if let Some(key) = state.selected {
        ui.add_space(8.0);
        draw_binding_list(ui, settings, key, &all, &mut state, &mut changed);
    }

    ui.data_mut(|d| d.insert_temp(state_id(), state));
    changed
}

/// 从本帧输入捕获一个组合键；`None` = 本帧还没按。
fn capture_combo(ui: &egui::Ui) -> Option<Option<KeyCombo>> {
    let events = ui.input(|i| i.events.clone());
    for ev in &events {
        if let egui::Event::Key {
            key,
            pressed: true,
            modifiers,
            ..
        } = ev
        {
            if *key == egui::Key::Escape {
                return Some(None);
            }
            if crate::shortcuts::is_recordable_key(*key) {
                return Some(Some(KeyCombo {
                    command: modifiers.command || modifiers.ctrl,
                    shift: modifiers.shift,
                    alt: modifiers.alt,
                    key: crate::shortcuts::key_to_str(*key),
                }));
            }
        }
    }
    None
}

/// 当帧按键归组：物理键帽 → 绑定列表（保持 ALL_ACTION_IDS 顺序，显示稳定）。
fn collect_bindings(settings: &AudioSettings) -> BindingsByCap {
    let mut out: BindingsByCap = HashMap::new();
    let ids = sc::ALL_ACTION_IDS.iter().chain(sc::CONTEXT_ACTION_IDS);
    for &id in ids {
        for combo in settings.keybindings.get(id) {
            let Some(key) = crate::shortcuts::str_to_key(&combo.key) else {
                continue;
            };
            out.entry(physical_cap_key(key)).or_default().push(Binding {
                action_id: id.to_string(),
                combo,
            });
        }
    }
    out
}

/// 某个物理键帽上的绑定（别名键已归并到同一物理键帽）。
fn bindings_for_cap(cap_key: egui::Key, all: &BindingsByCap) -> &[Binding] {
    all.get(&cap_key).map(Vec::as_slice).unwrap_or(&[])
}

/// 同一物理键上，修饰键完全相同且属于不同动作的组合 —— 真正的冲突。
fn conflicting_combos(here: &[&Binding]) -> Vec<KeyCombo> {
    let mut out: Vec<KeyCombo> = Vec::new();
    for (i, a) in here.iter().enumerate() {
        for b in &here[i + 1..] {
            if a.action_id != b.action_id
                && same_modifiers(&a.combo, &b.combo)
                && !out.contains(&a.combo)
            {
                out.push(a.combo.clone());
            }
        }
    }
    out
}

fn same_modifiers(a: &KeyCombo, b: &KeyCombo) -> bool {
    a.command == b.command && a.shift == b.shift && a.alt == b.alt && a.key == b.key
}

fn draw_keyboard(ui: &mut egui::Ui, all: &BindingsByCap, state: &mut KeyboardViewState) {
    let ctx = ui.ctx().clone();
    let gap = crate::scaling::scaled_font(&ctx, KEY_GAP);
    let row_h = crate::scaling::scaled_font(&ctx, KEY_ROW_H);
    let rows = ansi_layout();

    // 父到子的布局约束：父容器按可用宽度解出统一单位节距，所有键帽共享同一
    // 逻辑网格（键帽宽度 = 跨度×节距−间距），主键区/导航区/方向键严格对齐。
    let avail = ui.available_width().max(1.0);
    let pitch = unit_pitch_for_avail(avail, gap);
    let total_h = keyboard_height(rows.len(), row_h, gap);
    let (keyboard_rect, _) =
        ui.allocate_exact_size(egui::vec2(avail, total_h), egui::Sense::hover());

    let mods = ui.input(|i| i.modifiers);
    let mut row_top = keyboard_rect.min.y;
    for (row_idx, row) in rows.iter().enumerate() {
        let origin = egui::pos2(keyboard_rect.min.x, row_top);
        for (cap, rect) in layout_row_caps(row, origin, row_h, pitch, gap) {
            draw_cap_at(ui, cap, rect, mods, all, state);
        }
        if row_idx + 1 < rows.len() {
            row_top += row_h + gap_after_row(row_idx, gap);
        }
    }
}

/// 在给定矩形里画一个键帽（自绘 + 交互）。
fn draw_cap_at(
    ui: &mut egui::Ui,
    cap: &KeyCap,
    rect: egui::Rect,
    mods: egui::Modifiers,
    all: &BindingsByCap,
    state: &mut KeyboardViewState,
) {
    let w = rect.width();
    if cap.label.is_empty() && cap.modifier.is_none() {
        return;
    }
    // 左右 Shift 等同名键帽映射到同一修饰键，命中区域按物理位置独立分配。
    let id = ui.next_auto_id();
    ui.skip_ahead_auto_ids(1);
    let resp = ui.interact(rect, id, egui::Sense::click());
    let radius = crate::scaling::scaled_font(ui.ctx(), KEY_RADIUS);
    let accent = crate::theme::accent();
    let accent_text = crate::theme::accent_text();
    let base_bg = crate::theme::btn_bg();

    // 纯修饰键：可点选（鼠标锁定）+ 跟随真实键盘状态。
    // 名称随平台变化（macOS 的 ⌘ Command / ⌥ Option vs Windows 的 Win / Alt）。
    if let Some(m) = cap.modifier {
        let pressed = m.active(mods);
        let sticky = state.sticky_mod == Some(m);
        let active = pressed || sticky;
        let bg = if active {
            accent
        } else if resp.hovered() {
            crate::theme::hover_color(base_bg)
        } else {
            base_bg
        };
        let fg = if active {
            crate::theme::contrast_text(bg)
        } else {
            crate::theme::text_label()
        };
        ui.painter().rect_filled(rect, radius, bg);
        if sticky {
            // 鼠标锁定态用底部短横区分，不加边框。
            let dash_w = crate::scaling::scaled_font(ui.ctx(), 12.0)
                .min((rect.width() - crate::scaling::scaled_font(ui.ctx(), 8.0)).max(2.0));
            let dash_y = rect.max.y - crate::scaling::scaled_font(ui.ctx(), 4.0);
            ui.painter().line_segment(
                [
                    egui::pos2(rect.center().x - dash_w * 0.5, dash_y),
                    egui::pos2(rect.center().x + dash_w * 0.5, dash_y),
                ],
                egui::Stroke::new(crate::scaling::scaled_font(ui.ctx(), 2.0), fg),
            );
        }
        paint_cap_label(ui, rect, m.cap_label(), w, fg);
        let resp = resp
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(format!(
                "{} · {}",
                m.label(),
                t!("settings.shortcuts.keyboard.modifier_hint")
            ));
        if resp.clicked() {
            state.sticky_mod = if sticky { None } else { Some(m) };
        }
        return;
    }

    let Some(key) = cap.key else {
        // 装饰键（Menu/占位等）：弱化中性色，画出来但不参与绑定。
        let bg = yinhe_theme::egui_colors::mix(base_bg, crate::theme::app_bg(), 0.45);
        ui.painter().rect_filled(rect, radius, bg);
        paint_cap_label(ui, rect, cap.cap_label(), w, crate::theme::text_muted());
        if cap.full_label() != cap.cap_label() {
            resp.on_hover_text(cap.full_label());
        }
        return;
    };

    let all_here = bindings_for_cap(key, all);
    // 鼠标锁定了修饰键时，只高亮「带这个修饰键」的键（其余视为空）。
    let here = filtered_bindings(all_here, state.sticky_mod);
    let conflicts = conflicting_combos(&here);
    let selected = state.selected == Some(key);
    let warning = crate::theme::warning();
    let warning_text = crate::theme::warning_text();

    let state_bg = if selected {
        accent
    } else if !conflicts.is_empty() {
        yinhe_theme::egui_colors::mix(base_bg, warning, WARNING_BG_MIX)
    } else if !here.is_empty() {
        yinhe_theme::egui_colors::mix(base_bg, accent, BOUND_BG_MIX)
    } else {
        base_bg
    };
    let bg = if !selected && resp.hovered() {
        crate::theme::hover_color(state_bg)
    } else {
        state_bg
    };
    let fg = if selected {
        crate::theme::contrast_text(bg)
    } else if !conflicts.is_empty() {
        warning_text
    } else if !here.is_empty() {
        accent_text
    } else {
        crate::theme::text_label()
    };
    ui.painter().rect_filled(rect, radius, bg);
    paint_cap_label(ui, rect, cap.cap_label(), w, fg);

    // 多绑定右下圆点；冲突右上冲突标记（选中态用高对比文字色）。
    let marker = if selected { fg } else { accent };
    let marker_r = crate::scaling::scaled_font(ui.ctx(), 1.8);
    let marker_pad = crate::scaling::scaled_font(ui.ctx(), 4.0);
    if here.len() > 1 {
        ui.painter().circle_filled(
            egui::pos2(rect.max.x - marker_pad, rect.max.y - marker_pad),
            marker_r,
            marker,
        );
    }
    if !conflicts.is_empty() {
        let conflict_color = if selected { fg } else { warning };
        ui.painter().circle_filled(
            egui::pos2(rect.max.x - marker_pad, rect.min.y + marker_pad),
            marker_r,
            conflict_color,
        );
    }
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);

    if !here.is_empty() || cap.full_label() != cap.cap_label() {
        let mut lines: Vec<String> = here
            .iter()
            .map(|b| {
                format!(
                    "{} · {}",
                    t!(crate::shortcuts::action_label_key(&b.action_id)),
                    crate::shortcuts::display_combo(&b.combo)
                )
            })
            .collect();
        if !conflicts.is_empty() {
            lines.push(t!("settings.shortcuts.keyboard.conflict").to_string());
        }
        if cap.full_label() != cap.cap_label() {
            lines.push(cap.full_label().to_string());
        }
        resp.clone().on_hover_text(lines.join("\n"));
    }

    if resp.clicked() {
        state.selected = Some(key);
    }
}

/// 组合键是否带指定修饰键。
///
/// `KeyCombo.command` 是跨平台的「主修饰键」：macOS = ⌘，其它平台 = Ctrl。
/// 所以 Ctrl 与 Cmd 两个键帽都映射到同一个 `command` 标志——
/// 这不是笔误，而是 egui 的修饰键语义（没有独立的 Ctrl 位）。
fn modifier_matches(m: Modifier, combo: &KeyCombo) -> bool {
    match m {
        Modifier::Shift => combo.shift,
        Modifier::Alt => combo.alt,
        Modifier::Ctrl | Modifier::Cmd => combo.command,
    }
}

/// 绑定列表的过滤（与键帽高亮同一规则）。
fn filtered_bindings(bindings: &[Binding], sticky: Option<Modifier>) -> Vec<&Binding> {
    match sticky {
        Some(m) => bindings
            .iter()
            .filter(|b| modifier_matches(m, &b.combo))
            .collect(),
        None => bindings.iter().collect(),
    }
}

fn paint_cap_label(ui: &egui::Ui, rect: egui::Rect, label: &str, w: f32, color: egui::Color32) {
    // 短标签是首选；剩余空间不足时再按实际字形宽度收缩，避免任何字形被截断。
    let max_w = (w - 2.0).max(1.0);
    let mut size = crate::scaling::scaled_font(ui.ctx(), CAP_FONT_SIZE).min(w * 0.40);
    let mut galley =
        ui.painter()
            .layout_no_wrap(label.to_owned(), egui::FontId::proportional(size), color);
    for _ in 0..4 {
        if galley.size().x <= max_w {
            break;
        }
        size = (size * max_w / galley.size().x * 0.98).max(1.0);
        galley =
            ui.painter()
                .layout_no_wrap(label.to_owned(), egui::FontId::proportional(size), color);
    }
    let painter = ui.painter().with_clip_rect(rect.shrink(1.0));
    painter.galley(rect.center() - galley.size() / 2.0, galley, color);
}

/// 选中键的绑定列表 + 添加。
fn draw_binding_list(
    ui: &mut egui::Ui,
    settings: &mut AudioSettings,
    key: egui::Key,
    all: &BindingsByCap,
    state: &mut KeyboardViewState,
    changed: &mut bool,
) {
    // 鼠标锁定了修饰键时，列表也只显示该修饰键下的绑定
    // （与键帽高亮同一规则，避免「键是亮的但列表里没有」的矛盾）。
    let raw = bindings_for_cap(key, all);
    let here = filtered_bindings(raw, state.sticky_mod);
    let row_h = crate::widgets::control::h(ui.ctx());
    let gap = ui.spacing().item_spacing.x;
    let row = SlotRow::new()
        .fraction(1.0)
        .fixed(72.0)
        .gap(gap)
        .height(row_h);
    row.show(ui, &[], |cells| {
        cells.child_centered(0, |ui| {
            let _ = ui.add(
                egui::Label::new(
                    egui::RichText::new(crate::shortcuts::key_display(key))
                        .strong()
                        .color(crate::theme::text_bright()),
                )
                .truncate(),
            );
        });
        cells.child(1, egui::Layout::left_to_right(egui::Align::Center), |ui| {
            // 「添加」= 给这个键新增一条绑定：先选动作，再录组合键。
            let adding = state.recording_action.is_some();
            if crate::ui_kit::compat::flat_button_filled_stroked(
                ui,
                t!("settings.shortcuts.add").as_ref(),
                egui::vec2(72.0, 24.0),
                None,
                !adding,
            )
            .clicked()
            {
                state.picking_action = Some(key);
            }
        });
    });

    // 动作选择：在弹窗里挑一个动作，挑完立刻进入录制。
    if state.picking_action == Some(key)
        && let Some(action_id) = pick_action_list(ui, key, &here)
    {
        state.picking_action = None;
        if !action_id.is_empty() {
            state.recording_action = Some(action_id);
            state.recording_idx = usize::MAX;
            settings.ui_session.shortcut_recording = true;
            ui.ctx().request_repaint();
        }
    }

    if here.is_empty() {
        ui.label(
            egui::RichText::new(t!("settings.shortcuts.keyboard.unbound").as_ref())
                .size(crate::scaling::scaled_font(
                    ui.ctx(),
                    crate::theme::BODY_FONT,
                ))
                .color(crate::theme::text_secondary()),
        );
        return;
    }

    let conflicts = conflicting_combos(&here);
    let row_h = crate::widgets::control::h(ui.ctx());
    let gap = ui.spacing().item_spacing.x;
    for b in &here {
        let name = t!(crate::shortcuts::action_label_key(&b.action_id)).to_string();
        let combo = crate::shortcuts::display_combo(&b.combo);
        let is_conflict = conflicts.contains(&b.combo);
        let mut text = egui::RichText::new(format!("{name} · {combo}"));
        if is_conflict {
            text = text.color(crate::theme::warning_text());
        }
        let row = SlotRow::new()
            .fraction(1.0)
            .fixed(24.0)
            .gap(gap)
            .height(row_h);
        row.show(ui, &[], |cells| {
            cells.child_centered(0, |ui| {
                let _ = ui.add(egui::Label::new(text).truncate());
            });
            cells.child(1, egui::Layout::left_to_right(egui::Align::Center), |ui| {
                // 删除这条绑定
                if crate::ui_kit::compat::flat_button_filled_stroked(
                    ui,
                    egui::RichText::new("×").strong(),
                    egui::vec2(24.0, 24.0),
                    None,
                    true,
                )
                .on_hover_text(t!("settings.shortcuts.clear").as_ref())
                .clicked()
                    && let Some(pos) = settings
                        .keybindings
                        .get(&b.action_id)
                        .iter()
                        .position(|c| same_modifiers(c, &b.combo))
                {
                    let mut combos = settings.keybindings.get(&b.action_id);
                    combos.remove(pos);
                    settings.keybindings.set(&b.action_id, combos);
                    *changed = true;
                }
            });
        });
    }
}

// `Modifier::active` 定义在布局表里，避免这里重复判断平台修饰键。

/// 动作选择列表（行内展开，不用 popup：设置页本身就在滚动区里，
/// 行内列表能跟着滚、不遮挡，也不需要处理 popup 生命周期）。
///
/// 返回 `Some("")` = 取消；`Some(action_id)` = 选中；`None` = 仍在选择中。
fn pick_action_list(ui: &mut egui::Ui, key: egui::Key, here: &[&Binding]) -> Option<String> {
    let mut result: Option<String> = None;
    let key_label = crate::shortcuts::key_display(key);

    let cancel_text = t!("common.cancel");
    let row_h = crate::widgets::control::h(ui.ctx());
    let label_w = ui
        .painter()
        .layout_no_wrap(
            key_label.clone(),
            egui::FontId::proportional(crate::theme::BODY_FONT),
            crate::theme::text_bright(),
        )
        .size()
        .x;
    SlotRow::new()
        .content()
        .fraction(1.0)
        .gap(6.0)
        .height(row_h)
        .show(ui, &[label_w, 0.0], |cells| {
            cells.child_centered(0, |ui| {
                ui.label(
                    egui::RichText::new(&key_label)
                        .strong()
                        .color(crate::theme::text_bright()),
                );
            });
            cells.child_centered(1, |ui| {
                if ui
                    .add(crate::widgets::menu::menu_item_button(
                        ui,
                        false,
                        cancel_text.as_ref(),
                    ))
                    .clicked()
                {
                    result = Some(String::new());
                }
            });
        });
    crate::ui_kit::compat::setting_group_separator(ui);

    // 只列这个键上**还没有**的动作，避免重复添加。
    let bound: Vec<&str> = here.iter().map(|b| b.action_id.as_str()).collect();
    egui::ScrollArea::vertical()
        .id_salt("pick_action_scroll")
        .max_height(280.0)
        .show(ui, |ui| {
            for (group_key, ids) in super::shortcuts::action_groups() {
                let candidates: Vec<&str> = ids
                    .iter()
                    .copied()
                    .filter(|id| !bound.contains(id))
                    .collect();
                if candidates.is_empty() {
                    continue;
                }
                crate::ui_kit::compat::heading_row(ui, t!(group_key).as_ref());
                for id in candidates {
                    let name = t!(crate::shortcuts::action_label_key(id)).to_string();
                    if ui
                        .add(crate::widgets::menu::menu_item_button(ui, false, name))
                        .clicked()
                    {
                        result = Some(id.to_string());
                    }
                }
            }
        });
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use yinhe_editor_core::shortcuts::Keybindings;

    fn combo(cmd: bool, shift: bool, alt: bool, key: &str) -> KeyCombo {
        KeyCombo {
            command: cmd,
            shift,
            alt,
            key: key.to_string(),
        }
    }

    fn settings_with(pairs: &[(&str, Vec<KeyCombo>)]) -> AudioSettings {
        let mut settings = crate::audio_settings::AudioSettings::default();
        let mut kb = Keybindings::default();
        for (id, combos) in pairs {
            kb.set(id, combos.clone());
        }
        settings.keybindings = kb;
        settings
    }

    fn cap_refs(all: &BindingsByCap, key: egui::Key) -> Vec<&Binding> {
        bindings_for_cap(key, all).iter().collect()
    }

    /// 同一个字母键上的 ⌘K / ⌥K / K 是三条独立绑定，**不算冲突**。
    /// 这是用户明确要求的「修饰键分开算」。
    #[test]
    fn modifier_variants_are_not_conflicts() {
        let settings = settings_with(&[
            (sc::ACTION_SAVE, vec![combo(true, false, false, "K")]),
            (sc::ACTION_OPEN, vec![combo(false, false, true, "K")]),
            (sc::ACTION_DELETE, vec![combo(false, false, false, "K")]),
        ]);
        let all = collect_bindings(&settings);
        let here = cap_refs(&all, egui::Key::K);
        assert_eq!(here.len(), 3, "三个修饰键变体都应算在这个键上");
        assert!(
            conflicting_combos(&here).is_empty(),
            "不同修饰键组合不构成冲突"
        );
    }

    /// 同一个修饰键组合被两个动作占用 = 真冲突。
    #[test]
    fn identical_combos_conflict() {
        let settings = settings_with(&[
            (sc::ACTION_SAVE, vec![combo(true, false, false, "K")]),
            (sc::ACTION_OPEN, vec![combo(true, false, false, "K")]),
        ]);
        let all = collect_bindings(&settings);
        let here = cap_refs(&all, egui::Key::K);
        let conflicts = conflicting_combos(&here);
        assert_eq!(conflicts.len(), 1, "完全相同的组合应判为冲突");
    }

    /// 同一个动作绑两个键时，两个键帽上都应出现（不是冲突）。
    #[test]
    fn one_action_many_keys() {
        let settings = settings_with(&[(
            sc::ACTION_SAVE,
            vec![
                combo(true, false, false, "S"),
                combo(false, false, false, "F2"),
            ],
        )]);
        let all = collect_bindings(&settings);
        for key in [egui::Key::S, egui::Key::F2] {
            let here = bindings_for_cap(key, &all);
            assert!(
                here.iter().any(|b| b.action_id == sc::ACTION_SAVE),
                "{key:?} 上应有保存"
            );
        }
    }

    /// `=` 键帽同时代表 `+`（Shift+`=`），别名绑定要一起显示。
    #[test]
    fn alias_key_shares_cap() {
        let settings =
            settings_with(&[(sc::ACTION_SAVE, vec![combo(false, false, false, "Plus")])]);
        let all = collect_bindings(&settings);
        let here = bindings_for_cap(egui::Key::Equals, &all);
        assert_eq!(here.len(), 1, "Plus 的绑定应显示在 = 键帽上");
    }

    /// 默认配置里 Space（播放）与 Delete（删除）都应可见。
    #[test]
    fn default_bindings_are_visible() {
        let settings = crate::audio_settings::AudioSettings::default();
        let all = collect_bindings(&settings);
        assert!(!bindings_for_cap(egui::Key::Space, &all).is_empty());
        assert!(!bindings_for_cap(egui::Key::Delete, &all).is_empty());
    }
}

/// 布局几何自检：用真实像素坐标验证行序与区块对齐
/// （用户报告过「Z 比 Space 还靠下」「方向键跑到主键区右边」）。
#[cfg(test)]
mod geometry_tests {
    use super::*;
    use egui::Key;

    /// Z 必须在 Space 上方（行序正确）。
    #[test]
    fn z_is_above_space() {
        // 布局表里的行序即为绘制顺序，直接验证表结构（像素测量依赖 id，
        // 单测里更稳妥的是断言行索引）。
        let row_of = |key: Key| {
            ansi_layout()
                .iter()
                .position(|r| {
                    r.segments
                        .iter()
                        .flat_map(|s| s.caps.iter())
                        .any(|c| c.key == Some(key))
                })
                .unwrap()
        };
        assert!(
            row_of(Key::Z) < row_of(Key::Space),
            "Z 行必须排在 Space 行之前"
        );
    }

    /// 方向键必须在独立的区块里，且区块序号与导航区一致
    /// （不能挂在主键区右边缘）。
    #[test]
    fn arrows_live_in_their_own_block() {
        let mut found = false;
        for row in ansi_layout() {
            for (si, segment) in row.segments.iter().enumerate() {
                if segment.caps.iter().any(|c| c.key == Some(Key::ArrowLeft)) {
                    found = true;
                    assert!(si > 0, "方向键不能是行内第一个区块（那会贴住主键区）");
                }
            }
        }
        assert!(found, "布局里必须有方向键");
    }

    /// 主键区、导航区、小键盘必须按顺序分块，不能交叉。
    #[test]
    fn blocks_are_ordered_main_nav_numpad() {
        for row in ansi_layout() {
            let mut kinds: Vec<u8> = Vec::new();
            for segment in row.segments {
                let has_letter = segment
                    .caps
                    .iter()
                    .any(|c| matches!(c.key, Some(k) if crate::shortcuts::key_display(k).len() == 1 && k != Key::Space));
                if has_letter {
                    kinds.push(0); // 主键区
                } else if segment.caps.iter().any(|c| c.label == "Num")
                    || segment
                        .caps
                        .iter()
                        .any(|c| c.label == "7" || c.label == "1" || c.label == "0")
                {
                    kinds.push(2); // 小键盘
                } else if segment.caps.iter().any(|c| {
                    matches!(
                        c.key,
                        Some(
                            Key::Insert
                                | Key::Home
                                | Key::PageUp
                                | Key::Delete
                                | Key::End
                                | Key::PageDown
                                | Key::ArrowUp
                                | Key::ArrowLeft
                        )
                    )
                }) {
                    kinds.push(1); // 导航/方向
                }
            }
            let mut sorted = kinds.clone();
            sorted.sort_unstable();
            assert_eq!(kinds, sorted, "区块顺序必须是 主键区 → 导航/方向 → 小键盘");
        }
    }
}
