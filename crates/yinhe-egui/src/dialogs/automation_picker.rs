//! 「添加自动化」窗口（内部模态）。
//!
//! 窗口是**单选**选择器：设备自带参数（含 Pitch Bend、插件参数）可搜索；
//! MIDI 控制参数（CC / RPN / NRPN）使用共享 [`ParamPickerState`] 输入编号、
//! Decimal / MSB:LSB、中英文名称检索并按需创建已知或未知参数。
//!
//! 选中一项后点底部「添加」或按 Enter：由 App 落模型（建一条 AM lane）并关窗。
//! 窗口本身不修改模型，只返回 [`AutomationPickerAction`]。

use eframe::egui;
use rust_i18n::t;
use yinhe_types::AutomationTarget;

use crate::ui_kit::components;
use crate::ui_kit::controls;
use crate::ui_kit::tokens::Tokens;
use crate::ui_kit::typography::{self, TypeStyle};
use crate::widgets::param_picker::{ParamPickerAction, ParamPickerConfig, ParamPickerState};

/// 单选状态。
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Selection {
    /// 共享 MIDI 参数选择器中的目标。
    #[default]
    Param,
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
pub(crate) struct AutomationPickerState {
    pub open: bool,
    /// 打开时所属窗口。
    owner: egui::ViewportId,
    /// 打开时绑定的文档身份；确认/插入时校验，目标失效自动取消。
    doc_id: u64,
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
    /// 共享 MIDI 参数选择器状态。
    param_picker: ParamPickerState,
    /// 是否允许创建 MIDI 参数（Conductor/Tempo 轨禁用）。
    midi_params_enabled: bool,
}

impl Default for AutomationPickerState {
    fn default() -> Self {
        Self {
            open: false,
            owner: egui::ViewportId::ROOT,
            doc_id: 0,
            track_idx: 0,
            mode: AutomationPickerMode::default(),
            title: String::new(),
            device_name: String::new(),
            entries: Vec::new(),
            filtered: Vec::new(),
            search: String::new(),
            filter_dirty: true,
            selection: Selection::default(),
            param_picker: ParamPickerState::default(),
            midi_params_enabled: true,
        }
    }
}

/// 用户动作（窗口不修改模型，交给 App 处理）。
pub(crate) enum AutomationPickerAction {
    None,
    /// 添加该目标的 AM lane。
    Toggle {
        doc_id: u64,
        track_idx: usize,
        target: AutomationTarget,
        add: bool,
    },
    /// 插入菜单模式：在 `tick` 处向 `tracks` 插入该 target 的事件。
    Insert {
        doc_id: u64,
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
        owner: egui::ViewportId,
        doc_id: u64,
        track_idx: usize,
        title: String,
        device_name: String,
        entries: Vec<AutomationEntry>,
    ) {
        self.open_with_mode(
            owner,
            doc_id,
            title,
            device_name,
            entries,
            AutomationPickerMode::AddLane,
        );
        self.track_idx = track_idx;
    }

    /// 打开窗口（插入菜单模式：确认后在 `tick` 处向 `tracks` 插入事件）。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn open_for_insert(
        &mut self,
        owner: egui::ViewportId,
        doc_id: u64,
        tick: u32,
        tracks: Vec<u16>,
        title: String,
        device_name: String,
        entries: Vec<AutomationEntry>,
    ) {
        self.open_with_mode(
            owner,
            doc_id,
            title,
            device_name,
            entries,
            AutomationPickerMode::InsertEvent { tick, tracks },
        );
    }

    fn open_with_mode(
        &mut self,
        owner: egui::ViewportId,
        doc_id: u64,
        title: String,
        device_name: String,
        entries: Vec<AutomationEntry>,
        mode: AutomationPickerMode,
    ) {
        self.open = true;
        self.owner = owner;
        self.doc_id = doc_id;
        self.track_idx = 0;
        self.mode = mode;
        self.title = title;
        self.device_name = device_name;
        // Conductor / Tempo 只有全局速度目标，禁用 MIDI 参数创建。
        self.midi_params_enabled =
            !(entries.len() == 1 && entries[0].target == AutomationTarget::Tempo);
        self.entries = entries;
        self.search.clear();
        self.filter_dirty = true;
        self.selection = Selection::default();
        self.param_picker = ParamPickerState::default();
        self.rebuild_filter();
    }

    /// 直接选中设备条目（用于 Master 只有 Tempo 的单项场景）。
    pub(crate) fn select_entry(&mut self, index: usize) {
        if index < self.entries.len() {
            self.selection = Selection::Entry(index);
            self.param_picker.selected = None;
        }
    }

    pub(crate) fn owner(&self) -> egui::ViewportId {
        self.owner
    }

    pub(crate) fn doc_id(&self) -> u64 {
        self.doc_id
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

    /// 当前选中项对应的目标（越界/Null/目标不明返回 None）。
    fn selected_target(&self) -> Option<AutomationTarget> {
        match self.selection {
            Selection::Param => {
                if self.midi_params_enabled {
                    self.param_picker.resolved_target()
                } else {
                    None
                }
            }
            Selection::Entry(i) => self.entries.get(i).map(|e| e.target.clone()),
        }
    }

    /// 构造确认动作；窗口本身不写模型。
    fn confirm_action(&self, target: AutomationTarget) -> AutomationPickerAction {
        match &self.mode {
            AutomationPickerMode::AddLane => AutomationPickerAction::Toggle {
                doc_id: self.doc_id,
                track_idx: self.track_idx,
                target,
                add: true,
            },
            AutomationPickerMode::InsertEvent { tick, tracks } => AutomationPickerAction::Insert {
                doc_id: self.doc_id,
                tick: *tick,
                tracks: tracks.clone(),
                target,
            },
        }
    }
}

/// 显示「添加自动化」内部模态。
pub(crate) fn show_modal(
    ctx: &egui::Context,
    state: &mut AutomationPickerState,
) -> AutomationPickerAction {
    if !state.open || state.owner != ctx.viewport_id() {
        return AutomationPickerAction::None;
    }
    let title = match &state.mode {
        AutomationPickerMode::AddLane => t!("dialog.automation.title", ch = state.title.as_str()),
        AutomationPickerMode::InsertEvent { .. } => {
            t!("dialog.automation.insert_title", ch = state.title.as_str())
        }
    }
    .to_string();
    let primary_label = match &state.mode {
        AutomationPickerMode::AddLane => t!("dialog.automation.add").to_string(),
        AutomationPickerMode::InsertEvent { .. } => t!("dialog.automation.insert").to_string(),
    };
    let cancel_label = t!("common.cancel").to_string();
    let doc_id = state.doc_id;
    let primary_enabled = state.selected_target().is_some();
    let outcome = crate::modal::show_with_footer(
        ctx,
        crate::modal::ModalOptions {
            id: egui::Id::unique("automation_picker_modal"),
            title: &title,
            width: 520.0,
            dismiss: crate::modal::ModalDismiss::CANCEL,
            alert: false,
            scope: crate::view_interaction::modal_input::ModalScope::Viewport,
            doc_id: Some(doc_id),
            draggable: true,
        },
        |ui, tokens| {
            if state.filter_dirty {
                state.rebuild_filter();
            }
            ui.spacing_mut().item_spacing.y = tokens.px(10.0);
            content(ui, tokens, state)
        },
        crate::modal::ModalFooter::cancel_primary(&cancel_label, &primary_label, primary_enabled),
    );
    let Some(outcome) = outcome else {
        return AutomationPickerAction::None;
    };
    let (picker_confirm, picker_cancel) = outcome.inner;
    if picker_cancel || outcome.dismissed || outcome.footer_clicked == Some(0) {
        crate::modal::release_current(ctx);
        state.open = false;
        return AutomationPickerAction::Close;
    }
    let confirmed = picker_confirm.or_else(|| {
        if outcome.footer_clicked == Some(1) {
            state.selected_target()
        } else {
            None
        }
    });
    if let Some(target) = confirmed {
        let action = state.confirm_action(target);
        crate::modal::release_current(ctx);
        state.open = false;
        return action;
    }
    // 主按钮被点击但没有明确可写目标：保持窗口打开，不写入任何对象。
    AutomationPickerAction::None
}

/// 内容区：共享 MIDI 参数选择器 + 设备参数单选列表。
fn content(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    state: &mut AutomationPickerState,
) -> (Option<AutomationTarget>, bool) {
    let width = ui.available_width().max(1.0);
    let row_h = tokens.px(36.0);
    let mut confirmed = None;
    let mut cancelled = false;

    // 统一的 MIDI 参数选择器（CC / RPN / NRPN）。
    let picker_action = crate::widgets::param_picker::show_param_picker(
        ui,
        tokens,
        &mut state.param_picker,
        ParamPickerConfig {
            id_salt: "dialog_param_picker",
            max_list_height: tokens.px(190.0),
            click_confirms: false,
            enabled: state.midi_params_enabled,
        },
    );
    match picker_action {
        ParamPickerAction::None => {}
        ParamPickerAction::Selected(target) => {
            state.selection = Selection::Param;
            state.param_picker.selected = Some(target);
        }
        ParamPickerAction::Confirmed(target) => {
            state.selection = Selection::Param;
            state.param_picker.selected = Some(target.clone());
            confirmed = Some(target);
        }
        ParamPickerAction::Cancelled => cancelled = true,
    }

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
                    tokens.px(150.0),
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

    let list_h = (ui.ctx().input(|i| i.content_rect().height()) * 0.30)
        .clamp(tokens.px(96.0), tokens.px(190.0));
    components::panel_card(ui, tokens, 6.0, 6.0, |ui| {
        ui.set_height(list_h);
        ui.set_min_height(list_h);
        egui::ScrollArea::vertical()
            .id_salt("automation_picker_list")
            .auto_shrink([false, false])
            .max_height(list_h)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = tokens.px(2.0);
                let mut clicked: Option<usize> = None;
                for &pi in &state.filtered {
                    let label = state.entries[pi].label.clone();
                    let selected = state.selection == Selection::Entry(pi);
                    if pick_row(
                        ui,
                        selected,
                        &label,
                        row_h,
                        tokens.px(10.0),
                        tokens.px(13.0),
                    ) {
                        clicked = Some(pi);
                    }
                }
                if let Some(pi) = clicked {
                    state.selection = Selection::Entry(pi);
                    state.param_picker.selected = None;
                }
                if state.filtered.is_empty() {
                    crate::widgets::hint::empty_hint(ui, t!("automation.param_no_match").as_ref());
                }
            });
    });

    (confirmed, cancelled)
}

/// 一行单选：单选圆点在左、名称居中偏左；整行空白区域可点选中。
fn pick_row(
    ui: &mut egui::Ui,
    selected: bool,
    label: &str,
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
        let text_x = radio_center.x + tokens.px(14.0);
        let text_max = (row_rect.max.x - pad - text_x).max(1.0);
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

    #[test]
    fn dialog_and_am_picker_resolve_same_unknown_param_and_refuse_null() {
        use yinhe_types::ParamKind;
        let mut dialog = AutomationPickerState::default();
        dialog.open(
            egui::ViewportId::ROOT,
            7,
            0,
            "T".into(),
            "Dev".into(),
            vec![],
        );
        dialog.param_picker.switch_kind(ParamKind::Rpn);
        dialog.param_picker.query = "160".into();
        let mut am_picker = crate::widgets::param_picker::ParamPickerState::default();
        am_picker.switch_kind(ParamKind::Rpn);
        am_picker.query = "160".into();
        assert_eq!(
            dialog.selected_target(),
            am_picker.resolved_target(),
            "新建弹窗与 AM 入口必须得到同一个目标"
        );
        assert_eq!(
            dialog.selected_target(),
            Some(AutomationTarget::Rpn { parameter: 160 })
        );
        match dialog.confirm_action(dialog.selected_target().unwrap()) {
            AutomationPickerAction::Toggle {
                target, add: true, ..
            } => assert_eq!(target, AutomationTarget::Rpn { parameter: 160 }),
            _ => panic!("AddLane 应产生 Toggle add=true"),
        }
        // Null 与越界不可确认写入。
        dialog.param_picker.query = "16383".into();
        assert_eq!(dialog.selected_target(), None);
        dialog.param_picker.query = "16384".into();
        assert_eq!(dialog.selected_target(), None);
        // 切换类别不带入原编号/选中项。
        dialog.param_picker.switch_kind(ParamKind::Nrpn);
        assert!(dialog.param_picker.query.is_empty());
        assert_eq!(dialog.selected_target(), None);
    }

    /// 回归：设备条目行必须等高、同距、左缘对齐。
    #[test]
    fn rows_share_pitch_and_left_edge() {
        let ctx = init_ctx();
        let row_h = crate::ui_kit::control::h(&ctx);
        let pad = crate::scaling::scaled_font(&ctx, 8.0);
        let mut tops: Vec<f32> = Vec::new();
        let mut minx: Vec<f32> = Vec::new();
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
                            let _ = pick_row(ui, i == 0, "Pitch Bend", row_h, pad, 12.0);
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
