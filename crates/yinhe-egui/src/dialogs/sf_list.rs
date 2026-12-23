use eframe::egui;
use egui_material_icons::icons::{ICON_ADD, ICON_DRAG_INDICATOR, ICON_REMOVE};
use rust_i18n::t;
use serde::{Deserialize, Serialize};

use yinhe_editor_core::audio_settings::FileDialogKind;
use yinhe_editor_core::config::SfEntry;

use crate::audio_settings::AudioSettings;
use crate::dialogs::settings::{ButtonTone, icon_text_button, icon_text_button_width};
use crate::ui_kit::controls;
use crate::ui_kit::tokens::Tokens;
use crate::ui_kit::typography::{self, TypeStyle};

/// 双行行高（名称 + 路径）。
const DETAILED_ROW_H: f32 = 40.0;
/// 紧凑单行行高（逻辑像素，随界面缩放）。
const COMPACT_ROW_H: f32 = 38.0;
/// 拖拽指针贴近可视区边缘时的自动滚动速度（px/帧）。
const AUTO_SCROLL_SPEED: f32 = 32.0;
/// 触发自动滚动的边缘距离。
const AUTO_SCROLL_MARGIN: f32 = 20.0;

/// 音色库列表行样式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SfListStyle {
    /// 名称 + 截断路径双行（每通道配置窗口）。
    Detailed,
    /// 名称 + 类型 + 启用状态单行（设置页 / 侧栏）。
    Compact,
}

/// 音色库列表配置。
#[derive(Clone, Copy, Debug)]
pub struct SfListOptions<'a> {
    /// 列表实例标识，区分不同列表的跨帧状态。
    pub salt: &'a str,
    /// 行样式。
    pub style: SfListStyle,
    /// 是否由列表自己创建滚动容器；调用方已有外层滚动时设为 `false`。
    pub own_scroll: bool,
    /// 是否启用 cmd/ctrl/shift 多选（多选行可一起拖动）。
    pub multi_select: bool,
}

impl<'a> SfListOptions<'a> {
    pub fn new(salt: &'a str, style: SfListStyle) -> Self {
        Self {
            salt,
            style,
            own_scroll: true,
            multi_select: true,
        }
    }
}

/// 列表跨帧状态：多选 + 拖拽排序。
/// `salt` 区分不同列表（全局/各 channel），防止状态串用。
#[derive(Default, Clone, Serialize, Deserialize)]
struct ListState {
    /// 选中的行（已排序）。
    selected: Vec<usize>,
    /// 最近一次点击的行（shift 范围选择的锚点）。
    last_click: Option<usize>,
    /// 拖拽进行中（状态/算法见 widgets::reorder）。
    drag: Option<crate::widgets::reorder::DragReorder>,
    /// 下一帧要追加的自动滚动量（px/帧）。
    pending_scroll: f32,
    /// 上一帧结束时的滚动偏移，用于计算自动滚动目标。
    last_scroll: f32,
}

/// 全局音色库工具栏：添加音色库（多选文件）+ 清空。
///
/// 设置页与侧栏音色库面板共用，保证两处入口操作与样式一致。
pub fn soundfont_toolbar(ui: &mut egui::Ui, settings: &mut AudioSettings) -> bool {
    let mut changed = false;
    let dialog_id = egui::Id::unique("yinhe_global_soundfont_dialog");
    if let Some(paths) = crate::file_dialog::take_ui_result(ui.ctx(), dialog_id)
        .and_then(crate::file_dialog::DialogAnswer::into_multiple)
    {
        for path in paths {
            let name = path
                .file_stem()
                .and_then(|n| n.to_str())
                .unwrap_or("SoundFont")
                .to_string();
            settings.global_sf_config.entries.push(SfEntry {
                path: path.to_string_lossy().to_string(),
                name,
                enabled: true,
            });
        }
        changed = true;
    }
    let confirm_id = ui.make_persistent_id("soundfont_clear_confirm");
    let mut clear_requested = false;
    let add_text = t!("soundfont.add");
    let clear_text = t!("common.clear");
    let add_w = icon_text_button_width(ui, Some(ICON_ADD), add_text.as_ref(), true);
    let clear_w = icon_text_button_width(ui, Some(ICON_REMOVE), clear_text.as_ref(), true);
    let gap = crate::scaling::scaled_font(ui.ctx(), 8.0);
    let h = crate::scaling::scaled_font(ui.ctx(), 28.0);
    crate::ui_kit::layout::SlotRow::new()
        .content()
        .content()
        .gap(gap)
        .height(h)
        .show(ui, &[add_w, clear_w], |cells| {
            cells.child_centered(0, |ui| {
                if icon_text_button(
                    ui,
                    Some(ICON_ADD),
                    add_text.as_ref(),
                    ButtonTone::Primary,
                    true,
                )
                .clicked()
                {
                    let dialog = crate::file_dialog::dialog(settings, FileDialogKind::SoundFont)
                        .add_filter("SoundFont", &["sf2", "sfz"]);
                    crate::file_dialog::request_ui(
                        ui.ctx(),
                        dialog_id,
                        crate::file_dialog::multiple(dialog.pick_files()),
                    );
                }
            });
            cells.child_centered(1, |ui| {
                if icon_text_button(
                    ui,
                    Some(ICON_REMOVE),
                    clear_text.as_ref(),
                    ButtonTone::Ghost,
                    true,
                )
                .clicked()
                    && !settings.global_sf_config.entries.is_empty()
                {
                    clear_requested = true;
                }
            });
        });
    if clear_requested {
        crate::dialogs::confirm::request(ui.ctx(), confirm_id);
    }
    let count = settings.global_sf_config.entries.len();
    let title = t!("confirm.clear_soundfonts.title");
    let message = t!("confirm.clear_soundfonts.message", count = count);
    if crate::dialogs::confirm::show_pending(
        ui.ctx(),
        confirm_id,
        title.as_ref(),
        message.as_ref(),
        t!("common.confirm").as_ref(),
    ) == Some(true)
    {
        settings.global_sf_config.entries.clear();
        changed = true;
    }
    changed
}

/// 可复用音色列表（多选 + 拖拽排序 + 启用开关 + 右键菜单）。
///
/// 默认配置：详细双行样式、自带滚动容器、允许多选（每通道配置窗口用）。
/// 返回 `true` 表示列表被修改（排序/切换/删除）。
pub fn sf_list(ui: &mut egui::Ui, entries: &mut Vec<SfEntry>, salt: &str) -> bool {
    sf_list_with(ui, entries, SfListOptions::new(salt, SfListStyle::Detailed))
}

/// 按配置渲染音色库列表。返回 `true` 表示列表被修改。
pub fn sf_list_with(
    ui: &mut egui::Ui,
    entries: &mut Vec<SfEntry>,
    opts: SfListOptions<'_>,
) -> bool {
    let state_id = ui.scope_id().with(("sf_list", opts.salt));
    let mut state: ListState = ui
        .data_mut(|d| d.get_persisted(state_id))
        .unwrap_or_default();

    // 列表可能被设置页/侧栏/工程切换等在外部增删：丢弃越界的选中与拖拽索引。
    let total = entries.len();
    state.selected.retain(|&i| i < total);
    if state.last_click.is_some_and(|i| i >= total) {
        state.last_click = None;
    }
    if state
        .drag
        .as_ref()
        .is_some_and(|d| d.indices.iter().any(|&i| i >= total))
    {
        state.drag = None;
    }

    let tokens = Tokens::active(ui.ctx());
    let row_h = match opts.style {
        SfListStyle::Detailed => DETAILED_ROW_H,
        SfListStyle::Compact => tokens.px(COMPACT_ROW_H),
    };
    let env = RowEnv {
        opts,
        row_h,
        tokens,
        viewport: None,
    };

    let scroll_id = ui.scope_id().with(("sf_scroll", opts.salt));
    let out = if opts.own_scroll {
        let pending_scroll = std::mem::take(&mut state.pending_scroll);
        let mut scroll_area = egui::ScrollArea::vertical()
            .id_salt(scroll_id)
            .auto_shrink([false, false]);
        if pending_scroll != 0.0 {
            scroll_area =
                scroll_area.vertical_scroll_offset((state.last_scroll + pending_scroll).max(0.0));
        }
        let scroll_out = scroll_area.show_viewport(ui, |ui, viewport| {
            let mut env = env;
            env.viewport = Some(viewport);
            render_rows(ui, entries, &mut state, &env)
        });
        state.last_scroll = scroll_out.state.clamped_offset().y;
        scroll_out.inner
    } else {
        // 外层已有滚动容器（如设置页）：不重复创建 ScrollArea。
        state.pending_scroll = 0.0;
        render_rows(ui, entries, &mut state, &env)
    };

    let mut changed = out.changed;
    if let Some(idx) = out.remove_idx {
        entries.remove(idx);
        // 删除后修正选中索引
        state.selected.retain(|&x| x != idx);
        for x in &mut state.selected {
            if *x > idx {
                *x -= 1;
            }
        }
        if state.last_click.is_some_and(|x| x == idx) {
            state.last_click = None;
        } else if let Some(x) = state.last_click.as_mut()
            && *x > idx
        {
            *x -= 1;
        }
        changed = true;
    }

    ui.data_mut(|d| d.insert_persisted(state_id, state));
    changed
}

/// 一帧渲染所需的常量上下文。
struct RowEnv<'a> {
    opts: SfListOptions<'a>,
    row_h: f32,
    tokens: Tokens,
    /// 自带滚动时的可视区（用于边缘自动滚动）；外层滚动时为 None。
    viewport: Option<egui::Rect>,
}

/// 一帧渲染结果。
struct RowsOut {
    changed: bool,
    remove_idx: Option<usize>,
}

/// 渲染行、开关、点击/拖拽与右键菜单。
fn render_rows(
    ui: &mut egui::Ui,
    entries: &mut Vec<SfEntry>,
    state: &mut ListState,
    env: &RowEnv<'_>,
) -> RowsOut {
    let tokens = env.tokens;
    let mut out = RowsOut {
        changed: false,
        remove_idx: None,
    };
    let mut item_rects: Vec<egui::Rect> = Vec::with_capacity(entries.len());

    let dragging = state.drag.is_some();
    let total = entries.len();
    // 行位置显式计算，不依赖光标推进（switch 的 ui.put 会推进光标，
    // 与行高无关）；循环结束后再把光标推进到列表末尾，保证 ScrollArea
    // 内容高度正确。
    let start_y = ui.available_rect_before_wrap().min.y;
    let mut row_y = start_y;
    let mut last_row_rect: Option<egui::Rect> = None;

    for i in 0..total {
        let row_rect = egui::Rect::from_min_size(
            egui::pos2(ui.available_rect_before_wrap().min.x, row_y),
            egui::vec2(ui.available_width(), env.row_h),
        );
        row_y += env.row_h;
        last_row_rect = Some(row_rect);
        item_rects.push(row_rect);

        let is_selected = env.opts.multi_select && state.selected.contains(&i);

        // ── 行背景：选中（含拖拽中）使用 UI Kit accent_soft，hover 用 surface_hover ──
        if is_selected {
            ui.painter()
                .rect_filled(row_rect, tokens.px(8.0), tokens.palette.accent_soft);
        } else if ui.rect_contains_pointer(row_rect) {
            ui.painter()
                .rect_filled(row_rect, tokens.px(8.0), tokens.palette.surface_hover);
        }

        let row_id = ui.scope_id().with(("sf_row", i));
        let resp = ui.interact(row_rect, row_id, egui::Sense::click_and_drag());

        match env.opts.style {
            SfListStyle::Detailed => paint_detailed_row(ui, &tokens, row_rect, &entries[i]),
            SfListStyle::Compact => paint_compact_row(ui, &tokens, row_rect, &entries[i]),
        }

        // ── 右侧：UI Kit 开关（38×22）──
        let sw_w = tokens.px(38.0);
        let sw_h = tokens.px(22.0);
        let sw_right = match env.opts.style {
            SfListStyle::Detailed => tokens.px(8.0),
            SfListStyle::Compact => tokens.px(10.0),
        };
        let sw_rect = egui::Rect::from_min_size(
            egui::pos2(
                row_rect.max.x - sw_right - sw_w,
                row_rect.center().y - sw_h * 0.5,
            ),
            egui::vec2(sw_w, sw_h),
        );
        let enabled_before = entries[i].enabled;
        ui.scope_builder(egui::UiBuilder::new().max_rect(sw_rect), |ui| {
            let mut on = enabled_before;
            let resp = controls::switch(ui, &tokens, &mut on, entries[i].name.as_str(), true);
            if resp.changed() {
                entries[i].enabled = on;
            }
            resp
        });
        if entries[i].enabled != enabled_before {
            out.changed = true;
        }

        // ── 点击选择（拖拽中不响应；关闭多选时无选中态）──
        if resp.clicked() && !dragging && env.opts.multi_select {
            handle_click(state, i, ui);
        }

        // ── 拖拽开始：多选时若拖起未选中行先单选，然后拖起整个选中集合；
        //    关闭多选时只拖当前行 ──
        if resp.drag_started() && !dragging {
            if env.opts.multi_select {
                if !is_selected {
                    state.selected.clear();
                    state.selected.push(i);
                    state.last_click = Some(i);
                }
                state.selected.sort();
                state.drag = Some(crate::widgets::reorder::DragReorder {
                    indices: state.selected.clone(),
                    insert_idx: i,
                });
            } else {
                state.drag = Some(crate::widgets::reorder::DragReorder {
                    indices: vec![i],
                    insert_idx: i,
                });
            }
        }

        // ── 右键菜单 ──
        let action = crate::widgets::context_menu::show_for_response(&resp, || {
            let mut menu = crate::widgets::context_menu::Menu::new();
            if i > 0 {
                menu.item(crate::widgets::context_menu::MenuItem::new(
                    t!("sf_list.move_up"),
                    SfAction::MoveUp,
                ));
            }
            if i + 1 < total {
                menu.item(crate::widgets::context_menu::MenuItem::new(
                    t!("sf_list.move_down"),
                    SfAction::MoveDown,
                ));
            }
            if i > 0 || i + 1 < total {
                menu.separator();
            }
            menu.item(crate::widgets::context_menu::MenuItem::new(
                t!("sf_list.delete"),
                SfAction::Remove,
            ));
            menu
        });
        match action {
            Some(SfAction::MoveUp) => {
                entries.swap(i, i - 1);
                swap_selection(state, i, i - 1);
                out.changed = true;
            }
            Some(SfAction::MoveDown) => {
                entries.swap(i, i + 1);
                swap_selection(state, i, i + 1);
                out.changed = true;
            }
            Some(SfAction::Remove) => out.remove_idx = Some(i),
            None => {}
        }
    }

    // 光标推进到列表末尾（含间距），ScrollArea 据此计算内容高度
    if let Some(r) = last_row_rect {
        ui.advance_cursor_after_rect(r);
    }

    // ── 拖拽中：插入线 + 自动滚动 + 释放排序 ──
    if state.drag.is_some() {
        let pointer = ui.ctx().input(|i| i.pointer.interact_pos());

        if let Some(p) = pointer {
            // 插入位置：指针越过剩余行的中线则后移一位（跳过被拖行）
            if let Some(drag) = &mut state.drag {
                drag.update_insert_idx(p.y, &item_rects);
            }

            // 自动滚动：指针贴近可视区边缘（仅列表自带滚动时）
            if let Some(viewport) = env.viewport {
                if p.y < viewport.top() + AUTO_SCROLL_MARGIN {
                    state.pending_scroll = -AUTO_SCROLL_SPEED;
                } else if p.y > viewport.bottom() - AUTO_SCROLL_MARGIN {
                    state.pending_scroll = AUTO_SCROLL_SPEED;
                }
            }
        }

        // 插入位置线
        if let Some(y) = state
            .drag
            .as_ref()
            .and_then(|d| d.insert_line_y(&item_rects))
            && let Some(first) = item_rects.first()
        {
            let x1 = first.left() + tokens.px(4.0);
            let x2 = first.right() - tokens.px(4.0);
            ui.painter().line_segment(
                [egui::pos2(x1, y), egui::pos2(x2, y)],
                egui::Stroke::new(3.0, tokens.palette.accent),
            );
        }

        // 释放：应用拖拽排序（保持被拖项相对顺序）
        if ui.input(|i| i.pointer.any_released())
            && let Some(drag) = state.drag.take()
        {
            crate::widgets::reorder::apply_reorder(entries, &drag.indices, drag.insert_idx);
            out.changed = true;
            state.selected.clear();
            state.last_click = None;
        }
    }

    out
}

/// 详细双行行内容：拖拽手柄 + 名称 + 截断路径。
fn paint_detailed_row(ui: &egui::Ui, tokens: &Tokens, row_rect: egui::Rect, entry: &SfEntry) {
    let name_color = tokens.palette.text;
    let label_color = tokens.palette.text_3;

    // ── 左侧拖拽手柄（Material 图标）──
    ui.painter().text(
        egui::pos2(row_rect.min.x + 12.0, row_rect.center().y),
        egui::Align2::CENTER_CENTER,
        ICON_DRAG_INDICATOR.codepoint,
        egui::FontId::new(tokens.px(18.0), ICON_DRAG_INDICATOR.font_family()),
        label_color,
    );

    // ── 名称 + 路径 ──
    let text_x = row_rect.min.x + 26.0;
    let text_max = (row_rect.max.x - tokens.px(8.0 + 38.0 + 10.0) - text_x).max(1.0);
    let name_galley = typography::layout_truncated(
        ui.painter(),
        tokens,
        TypeStyle::Button,
        name_color,
        &entry.name,
        text_max,
    );
    ui.painter().galley(
        egui::pos2(text_x, row_rect.min.y + 10.0 - name_galley.size().y * 0.5),
        name_galley,
        name_color,
    );
    let path_galley = typography::layout_truncated(
        ui.painter(),
        tokens,
        TypeStyle::Micro,
        label_color,
        &truncate_path(&entry.path),
        text_max,
    );
    ui.painter().galley(
        egui::pos2(text_x, row_rect.min.y + 28.0 - path_galley.size().y * 0.5),
        path_galley,
        label_color,
    );
}

/// 紧凑单行行内容：拖拽手柄 + 名称 + 类型 + 启用状态。
fn paint_compact_row(ui: &egui::Ui, tokens: &Tokens, row_rect: egui::Rect, entry: &SfEntry) {
    let center_y = row_rect.center().y;

    // ── 左侧拖拽手柄 ──
    ui.painter().text(
        egui::pos2(row_rect.min.x + tokens.px(14.0), center_y),
        egui::Align2::CENTER_CENTER,
        ICON_DRAG_INDICATOR.codepoint,
        egui::FontId::new(tokens.px(18.0), ICON_DRAG_INDICATOR.font_family()),
        tokens.palette.text_3,
    );

    let sw_left = row_rect.max.x - tokens.px(10.0) - tokens.px(38.0);

    // ── 类型（SF2 / SFZ；启用状态由右侧开关表达，不再写文字）──
    let type_text = sf_type(&entry.path);
    let type_color = tokens.palette.text_2;
    let type_galley = typography::layout_no_wrap(
        ui.painter(),
        tokens,
        TypeStyle::Label,
        type_color,
        &type_text,
    );
    let type_x = sw_left - tokens.px(10.0) - type_galley.size().x;
    ui.painter().galley(
        egui::pos2(type_x, center_y - type_galley.size().y * 0.5),
        type_galley,
        type_color,
    );

    // ── 名称（剩余宽度截断）──
    let text_x = row_rect.min.x + tokens.px(28.0);
    let text_max = (type_x - tokens.px(10.0) - text_x).max(1.0);
    let name_galley = typography::layout_truncated(
        ui.painter(),
        tokens,
        TypeStyle::Button,
        tokens.palette.text,
        &entry.name,
        text_max,
    );
    ui.painter().galley(
        egui::pos2(text_x, center_y - name_galley.size().y * 0.5),
        name_galley,
        tokens.palette.text,
    );
}

/// 取路径扩展名作为音色库类型（大写；无扩展名回退 "SF"）。
fn sf_type(path: &str) -> String {
    std::path::Path::new(path)
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_uppercase())
        .unwrap_or_else(|| "SF".to_string())
}

#[derive(Clone, Copy, PartialEq)]
enum SfAction {
    Remove,
    MoveUp,
    MoveDown,
}

/// 点击选择：无修饰键单选；cmd/ctrl 切换；shift 范围选择（以 last_click 为锚点）。
fn handle_click(state: &mut ListState, i: usize, ui: &egui::Ui) {
    let mods = ui.input(|i| i.modifiers);
    if mods.command || mods.ctrl {
        if let Some(pos) = state.selected.iter().position(|&x| x == i) {
            state.selected.remove(pos);
        } else {
            state.selected.push(i);
        }
    } else if mods.shift {
        let anchor = state.last_click.unwrap_or(i);
        let (lo, hi) = (anchor.min(i), anchor.max(i));
        for x in lo..=hi {
            if !state.selected.contains(&x) {
                state.selected.push(x);
            }
        }
        state.selected.sort();
    } else {
        state.selected.clear();
        state.selected.push(i);
    }
    state.last_click = Some(i);
}

/// 右键上移/下移后，选中索引与行一起交换。
fn swap_selection(state: &mut ListState, a: usize, b: usize) {
    for x in &mut state.selected {
        if *x == a {
            *x = b;
        } else if *x == b {
            *x = a;
        }
    }
    state.last_click = match state.last_click {
        Some(x) if x == a => Some(b),
        Some(x) if x == b => Some(a),
        other => other,
    };
}

/// 截断音色库路径用于显示：超过 40 字符时保留尾部 37 字符、前缀加省略号。
///
/// 必须按字符（而非字节）截断：按字节切片可能落在多字节 UTF-8 字符中间，
/// 中文路径（如「下载/钢琴音色库/xxx.sf2」）会触发 char boundary panic，
/// 在 release 构建（panic=abort）下直接闪退。
fn truncate_path(path: &str) -> String {
    if path.chars().count() > 40 {
        // nth_back(36) = 尾部第 37 个字符（nth_back(0) 是最后一个），
        // 保证截断后恰为尾部 37 个字符，且起始索引必在字符边界上。
        let start = path
            .char_indices()
            .nth_back(36)
            .map(|(i, _)| i)
            .unwrap_or(0);
        format!("…{}", &path[start..])
    } else {
        path.to_string()
    }
}

#[cfg(test)]
mod click_tests {
    use super::*;
    use egui_kittest::Harness;

    fn entry(name: &str, enabled: bool) -> SfEntry {
        SfEntry {
            path: format!("/tmp/{name}.sf2"),
            name: name.to_string(),
            enabled,
        }
    }

    fn click(h: &mut Harness<'_, Vec<SfEntry>>, pos: egui::Pos2) {
        h.input_mut().time = Some(0.0);
        h.event(egui::Event::PointerMoved(pos));
        h.step();
        h.event(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::default(),
        });
        h.step();
        h.event(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::default(),
        });
        h.step();
    }

    /// 回归：点击列表右侧的开关必须翻转 `enabled`（否则"换音色库无效"）。
    #[test]
    fn switch_click_toggles_enabled() {
        let entries = vec![entry("A", true)];
        let mut first = true;
        let mut harness = Harness::builder()
            .allow_missing_glyphs()
            .with_size(egui::vec2(300.0, 200.0))
            .build_ui_state(
                move |ui, entries: &mut Vec<SfEntry>| {
                    if first {
                        first = false;
                        ui.ctx().add_font(egui_material_icons::font_insert());
                        return;
                    }
                    sf_list(ui, entries, "test");
                },
                entries,
            );
        harness.step();
        harness.step();
        // 行高 40；开关在行右侧（宽 38，右边距 8）→ 中心约 (300-8-19, 20)。
        click(&mut harness, egui::pos2(273.0, 20.0));
        assert!(
            !harness.state()[0].enabled,
            "点击开关应把 enabled 翻成 false（实际仍为 {}）",
            harness.state()[0].enabled
        );
    }

    /// 紧凑单行：点击右侧开关同样翻转 `enabled`。
    #[test]
    fn compact_switch_click_toggles_enabled() {
        let entries = vec![entry("A", true)];
        let mut first = true;
        let mut harness = Harness::builder()
            .allow_missing_glyphs()
            .with_size(egui::vec2(300.0, 200.0))
            .build_ui_state(
                move |ui, entries: &mut Vec<SfEntry>| {
                    if first {
                        first = false;
                        ui.ctx().add_font(egui_material_icons::font_insert());
                        return;
                    }
                    sf_list_with(
                        ui,
                        entries,
                        SfListOptions {
                            salt: "test_compact",
                            style: SfListStyle::Compact,
                            own_scroll: false,
                            multi_select: false,
                        },
                    );
                },
                entries,
            );
        harness.step();
        harness.step();
        // 行高 38；开关右边距 10 → 中心约 (300-10-19, 19)。
        click(&mut harness, egui::pos2(271.0, 19.0));
        assert!(
            !harness.state()[0].enabled,
            "紧凑行点击开关应把 enabled 翻成 false（实际仍为 {}）",
            harness.state()[0].enabled
        );
    }

    /// 紧凑单行（设置页）：把第 1 行拖到末尾，列表顺序应变更。
    #[test]
    fn compact_list_drag_reorders_rows() {
        let entries = vec![entry("A", true), entry("B", true), entry("C", true)];
        let mut first = true;
        let mut harness = Harness::builder()
            .allow_missing_glyphs()
            .with_size(egui::vec2(360.0, 240.0))
            .build_ui_state(
                move |ui, entries: &mut Vec<SfEntry>| {
                    if first {
                        first = false;
                        ui.ctx().add_font(egui_material_icons::font_insert());
                        return;
                    }
                    sf_list_with(
                        ui,
                        entries,
                        SfListOptions {
                            salt: "test_compact_drag",
                            style: SfListStyle::Compact,
                            own_scroll: false,
                            multi_select: false,
                        },
                    );
                },
                entries,
            );
        harness.step();
        harness.step();

        // 行高 38：第 1 行中心 y=19，第 3 行中心 y=95；拖到第三行中线以下。
        let start = egui::pos2(120.0, 19.0);
        let target = egui::pos2(120.0, 108.0);
        harness.event(egui::Event::PointerMoved(start));
        harness.step();
        harness.event(egui::Event::PointerButton {
            pos: start,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        });
        harness.step();
        for step in 1..=8 {
            let t = step as f32 / 8.0;
            let pos = start + (target - start) * t;
            harness.event(egui::Event::PointerMoved(pos));
            harness.step();
        }
        harness.event(egui::Event::PointerButton {
            pos: target,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        harness.step();
        harness.step();

        let names: Vec<&str> = harness.state().iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["B", "C", "A"], "拖拽后应把 A 移到最后");
    }
}

#[cfg(test)]
mod tests {
    use super::truncate_path;

    /// 回归测试：中文字符路径截断必须安全（旧实现按字节切片会 panic 闪退）。
    #[test]
    fn cjk_path_truncation_is_char_boundary_safe() {
        // 44 个字符，超过截断阈值 40
        let path = "/Users/jieneng/下载/钢琴音色库合集/斯坦威大钢琴精选音源完整版.sf2";
        let t = truncate_path(path);
        assert!(t.starts_with('…'));
        assert!(t.chars().count() <= 38);
        // 截断结果必须是合法 UTF-8（字节切片落在字符中间时会 panic）
        assert!(t.is_char_boundary(0));
    }

    #[test]
    fn ascii_path_truncation() {
        let path = "/Users/jieneng/Music/Soundfonts/Starry Studio Grand v2.7~/Presets/A_Standard/Studio Grand - Standard (No Hammer).sfz";
        let t = truncate_path(path);
        assert!(t.starts_with('…'));
        assert!(t.ends_with("(No Hammer).sfz"));
    }

    #[test]
    fn short_path_kept_as_is() {
        assert_eq!(truncate_path("short.sf2"), "short.sf2");
    }
}
