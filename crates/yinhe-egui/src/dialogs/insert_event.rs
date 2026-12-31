//! 「插入」菜单的参数窗口：BPM / 拍号 / 音色（PC）。
//!
//! 三个窗口都是“小参数 + 取消/确定”形态，共用 [`show_param_window`] 壳
//! （内部模态，不再创建独立系统窗口）。窗口只回传动作，
//! 实际插入由 `app::insert` 落地（含 undo）。

use eframe::egui;
use rust_i18n::t;

use crate::ui_kit::components;
use crate::ui_kit::controls;
use crate::ui_kit::tokens::Tokens;
use crate::ui_kit::typography::{self, TypeStyle};

/// 上下文说明（位置/目标轨道）：Caption 级次要文字。
fn context_label(ui: &mut egui::Ui, tokens: &Tokens, text: &str) {
    let width = ui.available_width().max(1.0);
    let _ = typography::text_wrapped(
        ui,
        tokens,
        TypeStyle::Caption,
        tokens.palette.text_2,
        text,
        width,
    );
}

/// 参数窗口公共壳：返回 `Some(true)` = 确定、`Some(false)` = 取消/关窗、`None` = 无动作。
fn show_param_window(
    ctx: &egui::Context,
    id_salt: &str,
    title: &str,
    size: [f32; 2],
    doc_id: u64,
    mut content: impl FnMut(&mut egui::Ui, &Tokens),
) -> Option<bool> {
    let cancel = t!("common.cancel").to_string();
    let ok = t!("common.ok").to_string();
    let outcome = crate::modal::show_with_footer(
        ctx,
        crate::modal::ModalOptions {
            id: egui::Id::unique(id_salt),
            title,
            width: size[0],
            dismiss: crate::modal::ModalDismiss::CANCEL,
            alert: false,
            scope: crate::view_interaction::modal_input::ModalScope::Viewport,
            doc_id: Some(doc_id),
            draggable: false,
        },
        |ui, tokens| {
            ui.spacing_mut().item_spacing.y = tokens.px(8.0);
            content(ui, tokens);
        },
        crate::modal::ModalFooter::cancel_primary(&cancel, &ok, true),
    );
    let outcome = outcome?;
    let mut result = match outcome.footer_clicked {
        Some(0) => Some(false),
        Some(1) => Some(true),
        _ => None,
    };
    if result.is_none() && outcome.dismissed {
        result = Some(false);
    }
    if result.is_some() {
        crate::modal::release_current(ctx);
    }
    result
}

// ── BPM ──

/// 「插入 BPM」窗口状态。
#[derive(Default)]
pub struct InsertBpmState {
    pub open: bool,
    /// 打开时所属窗口；只有该窗口渲染它，关闭窗口时自动取消。
    owner: egui::ViewportId,
    /// 打开时绑定的文档身份；确认时必须仍为同一文档。
    doc_id: u64,
    /// 目标 tick（打开时锁定；拖动指示线不影响已开的窗口）。
    tick: u32,
    bpm: f64,
    /// 位置显示文本（小节.拍.tick）。
    position: String,
}

pub enum InsertBpmAction {
    None,
    /// 确定：在绑定文档的 `tick` 处插入 `bpm` 事件。
    Confirm {
        doc_id: u64,
        tick: u32,
        bpm: f64,
    },
    Cancel,
}

impl InsertBpmState {
    pub fn open(
        &mut self,
        owner: egui::ViewportId,
        doc_id: u64,
        tick: u32,
        current_bpm: f64,
        position: String,
    ) {
        self.open = true;
        self.owner = owner;
        self.doc_id = doc_id;
        self.tick = tick;
        self.bpm = current_bpm.clamp(0.0, 60_000_000.0);
        self.position = position;
    }

    pub(crate) fn owner(&self) -> egui::ViewportId {
        self.owner
    }

    pub(crate) fn doc_id(&self) -> u64 {
        self.doc_id
    }

    pub fn show(&mut self, ctx: &egui::Context) -> InsertBpmAction {
        if !self.open || self.owner != ctx.viewport_id() {
            return InsertBpmAction::None;
        }
        let title = t!("dialog.insert_bpm.title").to_string();
        let position = t!("dialog.insert_bpm.position", pos = &self.position).to_string();
        let mut bpm_f = self.bpm as f32;
        let result = show_param_window(
            ctx,
            "insert_bpm_dialog",
            &title,
            [360.0, 170.0],
            self.doc_id,
            |ui, tokens| {
                context_label(ui, tokens, &position);
                components::form_row(ui, tokens, t!("menu.insert.bpm").as_ref(), |ui| {
                    let w = (ui.available_width() / tokens.factor).max(1.0);
                    controls::number_field_f32(
                        ui,
                        tokens,
                        &mut bpm_f,
                        0.0..=60_000_000.0,
                        0.5,
                        1,
                        w,
                        "BPM",
                        true,
                    );
                });
            },
        );
        self.bpm = f64::from(bpm_f);
        match result {
            Some(true) => InsertBpmAction::Confirm {
                doc_id: self.doc_id,
                tick: self.tick,
                bpm: self.bpm,
            },
            Some(false) => InsertBpmAction::Cancel,
            None => InsertBpmAction::None,
        }
    }
}

// ── 拍号 ──

/// 「插入拍号」窗口状态。
#[derive(Default)]
pub struct InsertTimeSigState {
    pub open: bool,
    owner: egui::ViewportId,
    doc_id: u64,
    tick: u32,
    numerator: u8,
    denominator: u8,
    position: String,
}

pub enum InsertTimeSigAction {
    None,
    /// 确定：在绑定文档的 `tick` 处插入拍号事件。
    Confirm {
        doc_id: u64,
        tick: u32,
        numerator: u8,
        denominator: u8,
    },
    Cancel,
}

/// 拍号分母可选值（2 的幂，与 SMF 表示一致）。
const DENOMINATORS: [u8; 6] = [1, 2, 4, 8, 16, 32];

impl InsertTimeSigState {
    pub fn open(
        &mut self,
        owner: egui::ViewportId,
        doc_id: u64,
        tick: u32,
        numerator: u8,
        denominator: u8,
        position: String,
    ) {
        self.open = true;
        self.owner = owner;
        self.doc_id = doc_id;
        self.tick = tick;
        self.numerator = numerator.clamp(1, 32);
        self.denominator = denominator.max(1);
        self.position = position;
    }

    pub(crate) fn owner(&self) -> egui::ViewportId {
        self.owner
    }

    pub(crate) fn doc_id(&self) -> u64 {
        self.doc_id
    }

    pub fn show(&mut self, ctx: &egui::Context) -> InsertTimeSigAction {
        if !self.open || self.owner != ctx.viewport_id() {
            return InsertTimeSigAction::None;
        }
        let title = t!("dialog.insert_timesig.title").to_string();
        let position = t!("dialog.insert_timesig.position", pos = &self.position).to_string();
        let mut numerator = i32::from(self.numerator);
        let mut denominator = self.denominator;
        let result = show_param_window(
            ctx,
            "insert_timesig_dialog",
            &title,
            [360.0, 180.0],
            self.doc_id,
            |ui, tokens| {
                context_label(ui, tokens, &position);
                ui.add_space(tokens.px(4.0));
                let labels = ["1", "2", "4", "8", "16", "32"];
                let mut denom_idx = DENOMINATORS
                    .iter()
                    .position(|&d| d == denominator)
                    .unwrap_or(1);
                let avail = ui.available_width();
                let row_h = tokens.px(32.0);
                ui.allocate_ui_with_layout(
                    egui::vec2(avail, row_h),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        let field_w = 86.0;
                        let gap = 10.0;
                        let pair_w = tokens.px(field_w * 2.0 + 18.0 + gap * 2.0);
                        ui.spacing_mut().item_spacing.x = tokens.px(gap);
                        ui.add_space((avail - pair_w).max(0.0) * 0.5);
                        controls::number_field(
                            ui,
                            tokens,
                            &mut numerator,
                            1..=32,
                            1,
                            field_w,
                            t!("quantize.numerator").as_ref(),
                            true,
                        );
                        let _ = typography::text_colored(
                            ui,
                            tokens,
                            TypeStyle::H1,
                            tokens.palette.text_2,
                            "/",
                        );
                        let changed = controls::combo_box(
                            ui,
                            tokens,
                            &mut denom_idx,
                            &labels,
                            field_w,
                            "insert_timesig_den",
                            true,
                        );
                        if changed {
                            denominator = DENOMINATORS[denom_idx.min(DENOMINATORS.len() - 1)];
                        }
                    },
                );
            },
        );
        self.numerator = numerator.clamp(1, 32) as u8;
        self.denominator = denominator;
        match result {
            Some(true) => InsertTimeSigAction::Confirm {
                doc_id: self.doc_id,
                tick: self.tick,
                numerator: self.numerator,
                denominator: self.denominator,
            },
            Some(false) => InsertTimeSigAction::Cancel,
            None => InsertTimeSigAction::None,
        }
    }
}

// ── 音色（PC）──

/// 「插入音色（PC）」窗口状态。
#[derive(Default)]
pub struct InsertPcState {
    pub open: bool,
    owner: egui::ViewportId,
    doc_id: u64,
    tick: u32,
    selection: crate::widgets::pc_selector::PcSelection,
    catalog_channel: u8,
    position: String,
    /// 目标轨道描述（“Piano 等 3 条轨道”）。
    targets: String,
    /// 目标轨道（打开时锁定；确认后按其批量插入）。
    pub(crate) tracks: Vec<u16>,
}

pub enum InsertPcAction {
    None,
    /// 确定：在绑定文档的 `tick` 处向打开时锁定的轨道插入 PC 事件。
    Confirm {
        doc_id: u64,
        event: yinhe_types::PcEvent,
    },
    Cancel,
}

impl InsertPcState {
    #[allow(clippy::too_many_arguments)]
    pub fn open(
        &mut self,
        owner: egui::ViewportId,
        doc_id: u64,
        tick: u32,
        position: String,
        targets: String,
        tracks: Vec<u16>,
        catalog_channel: u8,
    ) {
        self.open = true;
        self.owner = owner;
        self.doc_id = doc_id;
        self.tick = tick;
        self.selection = crate::widgets::pc_selector::PcSelection {
            bank_msb: None,
            bank_lsb: None,
            program: 0,
            is_drum: false,
        };
        self.catalog_channel = catalog_channel;
        self.position = position;
        self.targets = targets;
        self.tracks = tracks;
    }

    pub(crate) fn owner(&self) -> egui::ViewportId {
        self.owner
    }

    pub(crate) fn doc_id(&self) -> u64 {
        self.doc_id
    }

    pub fn show(&mut self, ctx: &egui::Context) -> InsertPcAction {
        if !self.open || self.owner != ctx.viewport_id() {
            return InsertPcAction::None;
        }
        let title = t!("dialog.insert_pc.title").to_string();
        let position = t!("dialog.insert_pc.position", pos = &self.position).to_string();
        let catalog = crate::soundfont_presets::catalog_for_channel(ctx, self.catalog_channel);
        let selection = &mut self.selection;
        let result = show_param_window(
            ctx,
            "insert_pc_dialog",
            &title,
            [420.0, 200.0],
            self.doc_id,
            |ui, tokens| {
                context_label(ui, tokens, &position);
                components::form_row(ui, tokens, t!("pc.preset_label").as_ref(), |ui| {
                    let _ = crate::widgets::pc_selector::show_pc_selector(
                        ui,
                        tokens,
                        selection,
                        &catalog,
                        "insert_pc_selector",
                        true,
                        true,
                    );
                });
                context_label(ui, tokens, &self.targets);
            },
        );
        match result {
            Some(true) => InsertPcAction::Confirm {
                doc_id: self.doc_id,
                event: self.selection.to_event(self.tick),
            },
            Some(false) => InsertPcAction::Cancel,
            None => InsertPcAction::None,
        }
    }
}

// ── 编辑已有时间线 PC（事件浏览器双击入口，复用共享 Yinhe PC 选择器）──

/// 「编辑音色（PC）」窗口状态（显式身份：track + tick + occurrence）。
#[derive(Default)]
pub struct EditPcState {
    pub open: bool,
    owner: egui::ViewportId,
    doc_id: u64,
    track: u16,
    old_tick: u32,
    occurrence: u16,
    selection: crate::widgets::pc_selector::PcSelection,
    catalog_channel: u8,
    position: String,
}

pub enum EditPcAction {
    None,
    Confirm {
        doc_id: u64,
        track: u16,
        old_tick: u32,
        occurrence: u16,
        event: yinhe_types::PcEvent,
    },
    Cancel,
}

impl EditPcState {
    #[allow(clippy::too_many_arguments)]
    pub fn open(
        &mut self,
        owner: egui::ViewportId,
        doc_id: u64,
        track: u16,
        old_tick: u32,
        occurrence: u16,
        event: &yinhe_types::PcEvent,
        catalog_channel: u8,
        position: String,
    ) {
        self.open = true;
        self.owner = owner;
        self.doc_id = doc_id;
        self.track = track;
        self.old_tick = old_tick;
        self.occurrence = occurrence;
        self.selection = crate::widgets::pc_selector::PcSelection::from_event(event);
        self.catalog_channel = catalog_channel;
        self.position = position;
    }

    pub(crate) fn owner(&self) -> egui::ViewportId {
        self.owner
    }

    pub(crate) fn doc_id(&self) -> u64 {
        self.doc_id
    }

    pub fn show(&mut self, ctx: &egui::Context) -> EditPcAction {
        if !self.open || self.owner != ctx.viewport_id() {
            return EditPcAction::None;
        }
        let title = t!("dialog.edit_pc.title").to_string();
        let position = t!("dialog.insert_pc.position", pos = &self.position).to_string();
        let catalog = crate::soundfont_presets::catalog_for_channel(ctx, self.catalog_channel);
        let selection = &mut self.selection;
        let result = show_param_window(
            ctx,
            "edit_pc_dialog",
            &title,
            [420.0, 200.0],
            self.doc_id,
            |ui, tokens| {
                context_label(ui, tokens, &position);
                components::form_row(ui, tokens, t!("pc.preset_label").as_ref(), |ui| {
                    let _ = crate::widgets::pc_selector::show_pc_selector(
                        ui,
                        tokens,
                        selection,
                        &catalog,
                        "edit_pc_selector",
                        true,
                        true,
                    );
                });
            },
        );
        match result {
            Some(true) => EditPcAction::Confirm {
                doc_id: self.doc_id,
                track: self.track,
                old_tick: self.old_tick,
                occurrence: self.occurrence,
                event: self.selection.to_event(self.old_tick),
            },
            Some(false) => EditPcAction::Cancel,
            None => EditPcAction::None,
        }
    }
}
