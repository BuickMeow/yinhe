//! 「插入」菜单的参数窗口：BPM / 拍号 / 音色（PC）。
//!
//! 三个窗口都是“小参数 + 取消/确定”形态，共用 [`show_param_window`] 壳
//! （独立 viewport；与项目其它对话框一致）。窗口只回传动作，
//! 实际插入由 `app::insert` 落地（含 undo）。

use eframe::egui;
use rust_i18n::t;

use crate::chrome::dialog::{
    centered_viewport_builder, content_with_bottom_buttons, title_bar_left,
};
use crate::chrome::dialog_buttons::{DialogButton, btn_zone_h, dialog_button_row};

/// 上下文说明（位置/目标轨道）：普通正文 13 号主色。
fn context_label(ui: &mut egui::Ui, text: &str) {
    ui.label(
        egui::RichText::new(text)
            .size(crate::scaling::scaled_font(
                ui.ctx(),
                crate::theme::BODY_FONT,
            ))
            .color(crate::theme::text_secondary()),
    );
}

/// 参数窗口公共壳：返回 `Some(true)` = 确定、`Some(false)` = 取消/关窗、`None` = 无动作。
fn show_param_window(
    ctx: &egui::Context,
    viewport_id: &str,
    title: &str,
    size: [f32; 2],
    mut content: impl FnMut(&mut egui::Ui),
) -> Option<bool> {
    let mut result = None;
    let mut close = false;
    let viewport_id = egui::ViewportId::from_hash_of(viewport_id);
    crate::chrome::dialog::raise_on_open(ctx, viewport_id);
    ctx.show_viewport_immediate(
        viewport_id,
        centered_viewport_builder(ctx, title, size, false),
        |vctx, _class| {
            if vctx.input(|i| i.viewport().close_requested()) {
                close = true;
            }
            let mut title_close = false;
            egui::CentralPanel::default()
                .frame(egui::Frame {
                    fill: crate::theme::app_bg(),
                    ..Default::default()
                })
                .show(vctx, |ui| {
                    title_bar_left(ui, title, &mut title_close, false);
                    crate::chrome::dialog::body_frame().show(ui, |ui| {
                        let zone = btn_zone_h(ui.ctx());
                        let mut clicked: Option<usize> = None;
                        content_with_bottom_buttons(
                            ui,
                            zone,
                            |ui| content(ui),
                            |ui| {
                                let cancel = t!("common.cancel");
                                let ok = t!("common.ok");
                                clicked = dialog_button_row(
                                    ui,
                                    &[
                                        DialogButton::ghost(cancel.as_ref()),
                                        DialogButton::primary(ok.as_ref()),
                                    ],
                                );
                            },
                        );
                        if clicked == Some(1) {
                            result = Some(true);
                            close = true;
                        } else if clicked == Some(0) {
                            close = true;
                        }
                    });
                    if title_close {
                        close = true;
                    }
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
        let title = t!("dialog.insert_bpm.title");
        let position = t!("dialog.insert_bpm.position", pos = &self.position);
        let mut bpm = self.bpm;
        let result = show_param_window(
            ctx,
            "insert_bpm_dialog",
            title.as_ref(),
            crate::chrome::dialog::content_size(ctx, 340., &[position.as_ref()], 1),
            |ui| {
                ui.add_space(crate::theme::GAP_SM);
                context_label(ui, position.as_ref());
                ui.add_space(crate::theme::GAP);
                crate::widgets::rows::form_row(ui, t!("menu.insert.bpm").as_ref(), |ui| {
                    let w = ui.available_width();
                    ui.add(
                        crate::widgets::numeric_input::decimal_drag_value(&mut bpm)
                            .range(0.0..=60_000_000.0)
                            .speed(0.5)
                            .suffix(" BPM")
                            .width(w),
                    );
                });
            },
        );
        self.bpm = bpm;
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
        let title = t!("dialog.insert_timesig.title");
        let position = t!("dialog.insert_timesig.position", pos = &self.position);
        let mut numerator = self.numerator;
        let mut denominator = self.denominator;
        let result = show_param_window(
            ctx,
            "insert_timesig_dialog",
            title.as_ref(),
            crate::chrome::dialog::content_size(ctx, 340., &[position.as_ref()], 1),
            |ui| {
                ui.add_space(crate::theme::GAP_SM);
                context_label(ui, position.as_ref());
                ui.add_space(crate::theme::GAP);
                let ctx = ui.ctx().clone();
                let h = crate::widgets::control::h(&ctx);
                let field_w = crate::scaling::scaled_font(&ctx, 86.0);
                let slash_w = crate::scaling::scaled_font(&ctx, 18.0);
                let gap = crate::scaling::scaled_font(&ctx, 10.0);
                let avail = ui.available_width();
                let pair_w = field_w * 2.0 + slash_w + gap * 2.0;
                ui.add_space(4.0);
                ui.allocate_ui_with_layout(
                    egui::vec2(avail, h),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.spacing_mut().item_spacing.x = gap;
                        ui.add_space((avail - pair_w).max(0.0) * 0.5);
                        ui.name_inputs(t!("quantize.numerator").as_ref(), |ui| {
                            ui.add(
                                crate::widgets::numeric_input::decimal_drag_value(&mut numerator)
                                    .range(1u8..=32)
                                    .speed(1.0)
                                    .width(field_w),
                            );
                        });
                        ui.label(
                            egui::RichText::new("/")
                                .size(crate::scaling::scaled_font(
                                    &ctx,
                                    crate::theme::SUB_TITLE_FONT + 1.0,
                                ))
                                .color(crate::theme::text_secondary()),
                        );
                        ui.name_inputs(t!("quantize.denominator").as_ref(), |ui| {
                            crate::widgets::combo::combo_box(
                                ui,
                                "insert_timesig_den",
                                denominator.to_string(),
                                field_w,
                                |ui| {
                                    for d in DENOMINATORS {
                                        if crate::widgets::combo::combo_item(
                                            ui,
                                            denominator == d,
                                            d.to_string(),
                                        )
                                        .clicked()
                                        {
                                            denominator = d;
                                        }
                                    }
                                },
                            );
                        });
                    },
                );
            },
        );
        self.numerator = numerator;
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
        let title = t!("dialog.insert_pc.title");
        let position = t!("dialog.insert_pc.position", pos = &self.position);
        let mut program = self.program;
        let result = show_param_window(
            ctx,
            "insert_pc_dialog",
            title.as_ref(),
            crate::chrome::dialog::content_size(ctx, 340., &[position.as_ref(), &self.targets], 1),
            |ui| {
                ui.add_space(crate::theme::GAP_SM);
                context_label(ui, position.as_ref());
                ui.add_space(crate::theme::GAP);
                crate::widgets::rows::form_row(
                    ui,
                    t!("event_browser.header.program").as_ref(),
                    |ui| {
                        let w = ui.available_width();
                        ui.add(
                            crate::widgets::numeric_input::decimal_drag_value(&mut program)
                                .range(0..=127)
                                .speed(2.0)
                                .width(w),
                        );
                    },
                );
                ui.add_space(crate::theme::GAP_SM);
                context_label(ui, &self.targets);
            },
        );
        self.program = program;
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
