//! 「插入」菜单的参数窗口：BPM / 拍号 / 音色（PC）。
//!
//! 三个窗口都是“小参数 + 取消/确定”形态，共用 [`show_param_window`] 壳
//! （独立 viewport；与项目其它对话框一致）。窗口只回传动作，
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
    mut content: impl FnMut(&mut egui::Ui, &Tokens),
) -> Option<bool> {
    let mut result = None;
    let mut close = false;
    let viewport_id = egui::ViewportId::from_hash_of(id_salt);
    crate::chrome::dialog::raise_on_open(ctx, viewport_id);
    ctx.show_viewport_immediate(
        viewport_id,
        crate::chrome::dialog::centered_viewport_builder(ctx, title, size, false),
        |vctx, _class| {
            if vctx.input(|i| i.viewport().close_requested()) {
                close = true;
            }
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
                    components::dialog_titlebar_left(
                        ui,
                        &tokens,
                        title,
                        id_salt,
                        false,
                        &mut title_close,
                    );
                    if title_close {
                        close = true;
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
                            ui.set_width(ui.available_width().max(1.0));
                            ui.spacing_mut().item_spacing.y = tokens.px(8.0);
                            content(ui, &tokens);
                        },
                    );
                    let footer = egui::Rect::from_min_max(
                        egui::pos2(window.min.x, window.max.y - tokens.px(66.0)),
                        window.max,
                    );
                    let cancel = t!("common.cancel").to_string();
                    let ok = t!("common.ok").to_string();
                    ui.scope_builder(
                        egui::UiBuilder::new()
                            .max_rect(footer)
                            .layout(egui::Layout::top_down(egui::Align::Min)),
                        |ui| {
                            let (cancel_clicked, ok_clicked) = components::dialog_footer(
                                ui,
                                &tokens,
                                window.width() / tokens.factor,
                                None,
                                &ok,
                                &cancel,
                                true,
                            );
                            if cancel_clicked {
                                result = Some(false);
                                close = true;
                            }
                            if ok_clicked {
                                result = Some(true);
                                close = true;
                            }
                        },
                    );
                });
            if close {
                vctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                if result.is_none() {
                    result = Some(false);
                }
            }
        },
    );
    result
}

// ── BPM ──

/// 「插入 BPM」窗口状态。
#[derive(Default)]
pub struct InsertBpmState {
    pub open: bool,
    /// 打开后首帧把窗口提到最前。
    pub just_opened: bool,
    /// 目标 tick（打开时锁定；拖动指示线不影响已开的窗口）。
    tick: u32,
    bpm: f64,
    /// 位置显示文本（小节.拍.tick）。
    position: String,
}

pub enum InsertBpmAction {
    None,
    /// 确定：在 `tick` 处插入 `bpm` 事件。
    Confirm {
        tick: u32,
        bpm: f64,
    },
    Cancel,
}

impl InsertBpmState {
    pub fn open(&mut self, tick: u32, current_bpm: f64, position: String) {
        self.open = true;
        self.just_opened = true;
        self.tick = tick;
        self.bpm = current_bpm.clamp(0.0, 60_000_000.0);
        self.position = position;
    }

    pub fn show(&mut self, ctx: &egui::Context) -> InsertBpmAction {
        if !self.open {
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
    pub just_opened: bool,
    tick: u32,
    numerator: u8,
    denominator: u8,
    position: String,
}

pub enum InsertTimeSigAction {
    None,
    /// 确定：在 `tick` 处插入拍号事件。
    Confirm {
        tick: u32,
        numerator: u8,
        denominator: u8,
    },
    Cancel,
}

/// 拍号分母可选值（2 的幂，与 SMF 表示一致）。
const DENOMINATORS: [u8; 6] = [1, 2, 4, 8, 16, 32];

impl InsertTimeSigState {
    pub fn open(&mut self, tick: u32, numerator: u8, denominator: u8, position: String) {
        self.open = true;
        self.just_opened = true;
        self.tick = tick;
        self.numerator = numerator.clamp(1, 32);
        self.denominator = denominator.max(1);
        self.position = position;
    }

    pub fn show(&mut self, ctx: &egui::Context) -> InsertTimeSigAction {
        if !self.open {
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
    pub just_opened: bool,
    tick: u32,
    program: u8,
    position: String,
    /// 目标轨道描述（“Piano 等 3 条轨道”）。
    targets: String,
    /// 目标轨道（打开时锁定；确认后按其批量插入）。
    pub(crate) tracks: Vec<u16>,
}

pub enum InsertPcAction {
    None,
    /// 确定：在 `tick` 处向打开时锁定的轨道插入 PC 事件。
    Confirm {
        tick: u32,
        program: u8,
    },
    Cancel,
}

impl InsertPcState {
    pub fn open(&mut self, tick: u32, position: String, targets: String, tracks: Vec<u16>) {
        self.open = true;
        self.just_opened = true;
        self.tick = tick;
        self.program = 0;
        self.position = position;
        self.targets = targets;
        self.tracks = tracks;
    }

    pub fn show(&mut self, ctx: &egui::Context) -> InsertPcAction {
        if !self.open {
            return InsertPcAction::None;
        }
        let title = t!("dialog.insert_pc.title").to_string();
        let position = t!("dialog.insert_pc.position", pos = &self.position).to_string();
        let mut program_i = i32::from(self.program);
        let result = show_param_window(
            ctx,
            "insert_pc_dialog",
            &title,
            [360.0, 200.0],
            |ui, tokens| {
                context_label(ui, tokens, &position);
                components::form_row(
                    ui,
                    tokens,
                    t!("event_browser.header.program").as_ref(),
                    |ui| {
                        let w = (ui.available_width() / tokens.factor).max(1.0);
                        controls::number_field(
                            ui,
                            tokens,
                            &mut program_i,
                            0..=127,
                            2,
                            w,
                            "Program",
                            true,
                        );
                    },
                );
                context_label(ui, tokens, &self.targets);
            },
        );
        self.program = program_i.clamp(0, 127) as u8;
        match result {
            Some(true) => InsertPcAction::Confirm {
                tick: self.tick,
                program: self.program,
            },
            Some(false) => InsertPcAction::Cancel,
            None => InsertPcAction::None,
        }
    }
}
