//! 「添加自动化」窗口（独立 OS viewport）。
//!
//! 自动化属于**乐器设备**（XSynth 或插件），不属于音轨。窗口是**单选**选择器：
//! - 自定义 CC：数字步进器选控制器号；
//! - 自定义 RPN：数字步进器选参数号；
//! - 设备自带参数（含 Pitch Bend、XSynth 内置参数 / 插件参数），可搜索。
//!
//! 选中一项后点底部「添加」：由 App 落模型（建一条 AM lane）并关窗。
//! 窗口本身不修改模型，只返回 [`Toggle`] 动作。

use eframe::egui;
use rust_i18n::t;
use yinhe_types::AutomationTarget;

use crate::ui_kit::components;
use crate::ui_kit::controls;
use crate::ui_kit::tokens::Tokens;
use crate::ui_kit::typography::{self, TypeStyle};

/// 单选状态。
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Selection {
    #[default]
    CustomCc,
    CustomRpn,
    /// 指向 `entries` 的索引。
    Entry(usize),
}

/// 窗口里的一个可添加项（设备自带参数）。
pub(crate) struct AutomationEntry {
    pub target: AutomationTarget,
    /// 显示名（含 CC/RPN 名 / 模块）。
    pub label: String,
}

/// 窗口用途：添加 AM lane（现状）或「插入菜单」在指示线插入事件。
#[derive(Clone, Debug, Default)]
pub(crate) enum AutomationPickerMode {
    /// 添加 AM lane（点「添加」建 lane）。
    #[default]
    AddLane,
    /// 插入菜单：点「插入」在指示线插入事件（多轨批量）。
    InsertEvent { tick: u32, tracks: Vec<u16> },
}

/// 窗口状态（挂在 App 上，跨帧保留；打开时重置）。
#[derive(Default)]
pub(crate) struct AutomationPickerState {
    pub open: bool,
    /// 打开后首帧把窗口提到最前。
    pub just_opened: bool,
    /// 目标轨道（lane 建在该轨上；插入模式不使用）。
    pub track_idx: usize,
    /// 窗口用途（添加 lane / 插入事件）。
    pub(crate) mode: AutomationPickerMode,
    /// 窗口标题里的轨道名。
    title: String,
    /// 设备名（XSynth / Serum 2）。
    device_name: String,
    /// 设备自带参数条目。
    entries: Vec<AutomationEntry>,
    /// 搜索过滤后的条目索引。
    filtered: Vec<usize>,
    search: String,
    filter_dirty: bool,
    /// 当前选中项。
    selection: Selection,
    /// 自定义 CC 控制器号。
    custom_cc: i32,
    /// 自定义 RPN 参数号。
    custom_rpn: i32,
}

/// 用户动作（窗口不修改模型，交给 App 处理）。
pub(crate) enum AutomationPickerAction {
    None,
    /// 添加该目标的 AM lane。
    Toggle {
        track_idx: usize,
        target: AutomationTarget,
        add: bool,
    },
    /// 插入菜单模式：在 `tick` 处向 `tracks` 插入该 target 的事件。
    Insert {
        tick: u32,
        tracks: Vec<u16>,
        target: AutomationTarget,
    },
    Close,
}

impl AutomationPickerState {
    /// 打开窗口并填入条目（添加 AM lane 模式）。
    pub(crate) fn open(
        &mut self,
        track_idx: usize,
        title: String,
        device_name: String,
        entries: Vec<AutomationEntry>,
    ) {
        self.open_with_mode(title, device_name, entries, AutomationPickerMode::AddLane);
        self.track_idx = track_idx;
    }

    /// 打开窗口（插入菜单模式：确认后在 `tick` 处向 `tracks` 插入事件）。
    pub(crate) fn open_for_insert(
        &mut self,
        tick: u32,
        tracks: Vec<u16>,
        title: String,
        device_name: String,
        entries: Vec<AutomationEntry>,
    ) {
        self.open_with_mode(
            title,
            device_name,
            entries,
            AutomationPickerMode::InsertEvent { tick, tracks },
        );
    }

    fn open_with_mode(
        &mut self,
        title: String,
        device_name: String,
        entries: Vec<AutomationEntry>,
        mode: AutomationPickerMode,
    ) {
        self.open = true;
        self.just_opened = true;
        self.track_idx = 0;
        self.mode = mode;
        self.title = title;
        self.device_name = device_name;
        self.entries = entries;
        self.search.clear();
        self.filter_dirty = true;
        self.selection = Selection::default();
        self.rebuild_filter();
    }

    /// 直接选中设备条目（用于 Master 只有 Tempo 的单项场景）。
    pub(crate) fn select_entry(&mut self, index: usize) {
        if index < self.entries.len() {
            self.selection = Selection::Entry(index);
        }
    }

    fn rebuild_filter(&mut self) {
        let needle = self.search.trim().to_lowercase();
        self.filtered.clear();
        if needle.is_empty() {
            self.filtered.extend(0..self.entries.len());
        } else {
            self.filtered.extend(
                self.entries
                    .iter()
                    .enumerate()
                    .filter_map(|(i, e)| e.label.to_lowercase().contains(&needle).then_some(i)),
            );
        }
        self.filter_dirty = false;
    }

    /// 当前选中项对应的目标（越界返回 None）。
    fn selected_target(&self) -> Option<AutomationTarget> {
        match self.selection {
            Selection::CustomCc => Some(AutomationTarget::CC {
                controller: self.custom_cc.clamp(0, 127) as u8,
            }),
            Selection::CustomRpn => Some(AutomationTarget::Rpn {
                parameter: self.custom_rpn.clamp(0, 127) as u16,
            }),
            Selection::Entry(i) => self.entries.get(i).map(|e| e.target.clone()),
        }
    }
}

/// 显示「添加自动化」窗口。
pub(crate) fn show_viewport(
    ctx: &egui::Context,
    state: &mut AutomationPickerState,
) -> AutomationPickerAction {
    let viewport_id = egui::ViewportId::from_hash_of("automation_picker");
    let title = match &state.mode {
        AutomationPickerMode::AddLane => t!("dialog.automation.title", ch = state.title.as_str()),
        AutomationPickerMode::InsertEvent { .. } => {
            t!("dialog.automation.insert_title", ch = state.title.as_str())
        }
    };
    let primary_label = match &state.mode {
        AutomationPickerMode::AddLane => t!("dialog.automation.add").to_string(),
        AutomationPickerMode::InsertEvent { .. } => t!("dialog.automation.insert").to_string(),
    };
    let title = title.to_string();
    let mut action = AutomationPickerAction::None;
    let mut closed = false;

    ctx.show_viewport_immediate(
        viewport_id,
        crate::chrome::dialog::centered_viewport_builder(
            ctx,
            title.as_ref(),
            [520.0, 520.0],
            false,
        ),
        |vctx, _class| {
            if vctx.input(|i| i.viewport().close_requested()) {
                closed = true;
            }
            let mut close = closed;
            let tokens = Tokens::new(vctx.ctx(), crate::theme::dark_mode());
            egui::CentralPanel::default()
                .frame(
                    egui::Frame::new()
                        .fill(tokens.palette.bg)
                        .inner_margin(egui::Margin::same(0)),
                )
                .show(vctx, |ui| {
                    let window = ui.max_rect();
                    ui.painter().rect_filled(window, 0.0, tokens.palette.bg);
                    let mut title_close = false;
                    components::dialog_titlebar(
                        ui,
                        &tokens,
                        &title,
                        "automation_picker",
                        false,
                        &mut title_close,
                    );
                    if title_close {
                        close = true;
                    }
                    if state.filter_dirty {
                        state.rebuild_filter();
                    }
                    let body = egui::Rect::from_min_max(
                        egui::pos2(
                            window.min.x + tokens.px(20.0),
                            window.min.y + tokens.px(crate::theme::TITLE_BAR_H + 14.0),
                        ),
                        egui::pos2(
                            window.max.x - tokens.px(20.0),
                            window.max.y - tokens.px(66.0),
                        ),
                    );
                    ui.scope_builder(
                        egui::UiBuilder::new()
                            .max_rect(body)
                            .layout(egui::Layout::top_down(egui::Align::Min)),
                        |ui| {
                            ui.set_width(body.width().max(1.0));
                            ui.spacing_mut().item_spacing.y = tokens.px(10.0);
                            content(ui, &tokens, state);
                        },
                    );
                    let footer = egui::Rect::from_min_max(
                        egui::pos2(window.min.x, window.max.y - tokens.px(66.0)),
                        window.max,
                    );
                    let cancel = t!("common.cancel").to_string();
                    ui.scope_builder(
                        egui::UiBuilder::new()
                            .max_rect(footer)
                            .layout(egui::Layout::top_down(egui::Align::Min)),
                        |ui| {
                            let (cancel_clicked, confirm_clicked) = components::dialog_footer(
                                ui,
                                &tokens,
                                window.width() / tokens.factor,
                                None,
                                &primary_label,
                                &cancel,
                                true,
                            );
                            if cancel_clicked {
                                close = true;
                            }
                            if confirm_clicked {
                                if let Some(target) = state.selected_target() {
                                    action = match &state.mode {
                                        AutomationPickerMode::AddLane => {
                                            AutomationPickerAction::Toggle {
                                                track_idx: state.track_idx,
                                                target,
                                                add: true,
                                            }
                                        }
                                        AutomationPickerMode::InsertEvent { tick, tracks } => {
                                            AutomationPickerAction::Insert {
                                                tick: *tick,
                                                tracks: tracks.clone(),
                                                target,
                                            }
                                        }
                                    };
                                }
                                close = true;
                            }
                        },
                    );
                });
            if close {
                vctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                closed = true;
            }
        },
    );

    if closed {
        state.open = false;
        AutomationPickerAction::Close
    } else {
        action
    }
}

/// 内容区：自定义 CC / 自定义 RPN 两行 + 设备参数单选列表。
fn content(ui: &mut egui::Ui, tokens: &Tokens, state: &mut AutomationPickerState) {
    let width = ui.available_width().max(1.0);
    let row_h = tokens.px(36.0);

    // 设备自带参数：标题 + 搜索（固定，不随列表滚动）。
    let (header_rect, _) =
        ui.allocate_exact_size(egui::vec2(width, tokens.px(32.0)), egui::Sense::hover());
    let search_w = tokens.px(150.0);
    let left_w = (header_rect.width() - search_w - tokens.px(10.0)).max(1.0);
    let left_rect =
        egui::Rect::from_min_size(header_rect.min, egui::vec2(left_w, header_rect.height()));
    let right_rect = egui::Rect::from_min_size(
        egui::pos2(header_rect.max.x - search_w, header_rect.min.y),
        egui::vec2(search_w, header_rect.height()),
    );
    let header_text = format!(
        "{} · {}",
        state.device_name,
        t!("dialog.automation.count", n = state.entries.len())
    );
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(left_rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
        |ui| {
            let galley = typography::layout_truncated(
                ui.painter(),
                tokens,
                TypeStyle::Caption,
                tokens.palette.text_2,
                &header_text,
                left_rect.width().max(1.0),
            );
            ui.painter().galley(
                egui::pos2(
                    left_rect.min.x,
                    left_rect.center().y - galley.size().y * 0.5,
                ),
                galley,
                tokens.palette.text_2,
            );
        },
    );
    let search_resp = ui
        .scope_builder(
            egui::UiBuilder::new()
                .max_rect(right_rect)
                .layout(egui::Layout::top_down(egui::Align::Min)),
            |ui| {
                controls::search_field(
                    ui,
                    tokens,
                    &mut state.search,
                    150.0,
                    t!("mix.search").as_ref(),
                    "auto_picker_search",
                    true,
                )
            },
        )
        .inner;
    if search_resp.changed() {
        state.filter_dirty = true;
    }

    let cc_hint = t!("hint.pr.custom_cc").to_string();
    let rpn_hint = t!("hint.pr.custom_rpn").to_string();
    let cc_label = t!("arrange.custom_cc").to_string();
    let rpn_label = t!("arrange.custom_rpn").to_string();
    components::panel_card(ui, tokens, 6.0, 6.0, |ui| {
        ui.spacing_mut().item_spacing.y = tokens.px(2.0);
        if pick_row(
            ui,
            state.selection == Selection::CustomCc,
            &cc_label,
            Some((&mut state.custom_cc, &cc_hint)),
            row_h,
            tokens.px(10.0),
            tokens.px(13.0),
        ) {
            state.selection = Selection::CustomCc;
        }
        if pick_row(
            ui,
            state.selection == Selection::CustomRpn,
            &rpn_label,
            Some((&mut state.custom_rpn, &rpn_hint)),
            row_h,
            tokens.px(10.0),
            tokens.px(13.0),
        ) {
            state.selection = Selection::CustomRpn;
        }
    });

    ui.add_space(tokens.px(2.0));
    let (kicker_rect, _) =
        ui.allocate_exact_size(egui::vec2(width, tokens.px(16.0)), egui::Sense::hover());
    let _ = typography::paint_line(
        ui.painter(),
        tokens,
        TypeStyle::SectionKicker,
        tokens.palette.text_3,
        t!("arrange.common_cc").as_ref(),
        egui::Rect::from_min_max(
            egui::pos2(kicker_rect.min.x + tokens.px(4.0), kicker_rect.min.y),
            kicker_rect.max,
        ),
        false,
    );
    ui.add_space(tokens.px(2.0));

    let list_top = ui.cursor().min.y;
    let list_h = (ui.max_rect().max.y - list_top).max(tokens.px(96.0));
    let list_rect = egui::Rect::from_min_size(
        egui::pos2(ui.cursor().min.x, list_top),
        egui::vec2(width, list_h),
    );
    ui.allocate_rect(list_rect, egui::Sense::hover());
    let inner_h = (list_h - tokens.px(12.0)).max(1.0);
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(list_rect)
            .layout(egui::Layout::top_down(egui::Align::Min)),
        |ui| {
            components::panel_card(ui, tokens, 6.0, 6.0, |ui| {
                ui.set_height(inner_h);
                ui.set_min_height(inner_h);
                egui::ScrollArea::vertical()
                    .id_salt("automation_picker_list")
                    .auto_shrink([false, false])
                    .max_height(inner_h)
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = tokens.px(2.0);
                        let mut clicked: Option<usize> = None;
                        for &pi in &state.filtered {
                            let label = state.entries[pi].label.clone();
                            if pick_row(
                                ui,
                                state.selection == Selection::Entry(pi),
                                &label,
                                None,
                                row_h,
                                tokens.px(10.0),
                                tokens.px(13.0),
                            ) {
                                clicked = Some(pi);
                            }
                        }
                        if let Some(pi) = clicked {
                            state.selection = Selection::Entry(pi);
                        }
                    });
            });
        },
    );
}

/// 一行单选：单选圆点在左、名称居中偏左；可选步进器在右。
/// 整行空白区域可点选中，步进器保留自身交互。
fn pick_row(
    ui: &mut egui::Ui,
    selected: bool,
    label: &str,
    stepper: Option<(&mut i32, &str)>,
    row_h: f32,
    pad: f32,
    _label_size: f32,
) -> bool {
    let tokens = Tokens::active(ui.ctx());
    let width = ui.available_width().max(1.0);
    let (row_rect, mut row_resp) =
        ui.allocate_exact_size(egui::vec2(width, row_h), egui::Sense::click());
    row_resp = row_resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    row_resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::RadioButton, true, selected, label.to_owned())
    });
    let radius = tokens.px(8.0);
    if ui.is_rect_visible(row_rect) {
        if selected {
            ui.painter()
                .rect_filled(row_rect, radius, tokens.palette.accent_soft);
        } else if row_resp.hovered() {
            ui.painter()
                .rect_filled(row_rect, radius, tokens.palette.surface_hover);
        }
        let radio_center = egui::pos2(row_rect.min.x + pad + tokens.px(7.0), row_rect.center().y);
        ui.painter().circle_stroke(
            radio_center,
            tokens.px(7.0),
            egui::Stroke::new(
                tokens.px(1.5),
                if selected {
                    tokens.palette.accent
                } else {
                    tokens.palette.border_strong
                },
            ),
        );
        if selected {
            ui.painter()
                .circle_filled(radio_center, tokens.px(3.5), tokens.palette.accent);
        }
        let stepper_w = if stepper.is_some() {
            tokens.px(96.0) + tokens.px(8.0)
        } else {
            0.0
        };
        let text_x = radio_center.x + tokens.px(14.0);
        let text_max = (row_rect.max.x - pad - stepper_w - text_x).max(1.0);
        let galley = typography::layout_truncated(
            ui.painter(),
            &tokens,
            TypeStyle::Body,
            tokens.palette.text,
            label,
            text_max,
        );
        ui.painter().galley(
            egui::pos2(text_x, row_rect.center().y - galley.size().y * 0.5),
            galley,
            tokens.palette.text,
        );
    }
    if let Some((value, hint)) = stepper {
        let stepper_rect = egui::Rect::from_min_size(
            egui::pos2(
                row_rect.max.x - pad - tokens.px(96.0),
                row_rect.center().y - tokens.px(16.0),
            ),
            egui::vec2(tokens.px(96.0), tokens.px(32.0)),
        );
        let mut child_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(stepper_rect)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        let sr =
            controls::number_field(&mut child_ui, &tokens, value, 0..=127, 1, 96.0, label, true);
        let _ = sr.on_hover_text(hint);
    }
    row_resp.clicked()
}

#[cfg(test)]
mod geom_tests {
    use super::*;

    fn init_ctx() -> egui::Context {
        let ctx = egui::Context::default();
        ctx.add_font(egui_material_icons::font_insert());
        for _ in 0..2 {
            let out = ctx.run_ui(egui::RawInput::default(), |_| {});
            out.drop_without_applying_deltas();
        }
        ctx
    }

    /// 回归：带步进器的行与普通行必须等高、同距、左缘对齐（曾因用
    /// `scope_builder` 放步进器导致父游标回退，行距变成 27/33 不一致）。
    #[test]
    fn rows_share_pitch_and_left_edge() {
        let ctx = init_ctx();
        let row_h = crate::widgets::control::h(&ctx);
        let pad = crate::scaling::scaled_font(&ctx, 8.0);
        let mut tops: Vec<f32> = Vec::new();
        let mut minx: Vec<f32> = Vec::new();
        let mut v = 0i32;
        let mut item_spacing_y = 0.0f32;
        let out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(500.0, 600.0),
                )),
                ..Default::default()
            },
            |ui| {
                item_spacing_y = ui.spacing().item_spacing.y;
                egui::ScrollArea::vertical()
                    .id_salt("t")
                    .auto_shrink([false, false])
                    .show_rows(ui, row_h, 6, |ui, range| {
                        for i in range {
                            let cursor = ui.cursor();
                            tops.push(cursor.min.y);
                            minx.push(cursor.min.x);
                            let stepper = if i < 2 { Some((&mut v, "hint")) } else { None };
                            let _ = pick_row(ui, i == 0, "Pitch Bend", stepper, row_h, pad, 12.0);
                        }
                    });
            },
        );
        out.drop_without_applying_deltas();

        let pitches: Vec<f32> = tops.windows(2).map(|w| w[1] - w[0]).collect();
        let expected = row_h + item_spacing_y;
        assert!(
            pitches.iter().all(|p| (p - expected).abs() < 0.5),
            "行距不一致（期望 {expected}）: {pitches:?}"
        );
        assert!(
            minx.iter().all(|x| (x - minx[0]).abs() < 0.5),
            "各行左缘不齐: {minx:?}"
        );
    }
}
