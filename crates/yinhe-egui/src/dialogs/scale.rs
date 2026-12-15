//! 「调式」对话框（系统级窗口 / Viewport）：左列根音 × 右列音阶（各自滚动）
//! + 纵向钢琴预览。
//!
//! 与项目其它对话框一致地使用独立 OS 窗口（`show_viewport_immediate`），
//! 而非应用内模态。预览复用 `piano_view::keyboard::paint_mini`（纵向、随主题）。
//! 本模块不持有文档状态——确认后由 app 侧把选择写回 `edit`（覆盖 / 工程事件）。

use eframe::egui;
use rust_i18n::t;

use yinhe_types::{NOTE_NAMES, ScaleType};

use crate::chrome::dialog::{
    centered_viewport_builder, content_with_bottom_buttons, title_bar_left,
};
use crate::chrome::dialog_buttons::{DialogButton, btn_zone_h, dialog_button_row};
use crate::widgets::{menu, rows};

pub const VIEWPORT_ID: &str = "scale_dialog";

/// 对话框状态（app 持有）。
pub struct ScaleDialogState {
    pub open: bool,
    /// 本帧刚打开（dispatch 用于把窗口提升到前台）。
    pub just_opened: bool,
    root: u8,
    scale: ScaleType,
    /// 覆盖显示（勾选 = 用当前选择覆盖工程事件）。
    override_on: bool,
    /// 使用工程事件（未覆盖时读工程调号事件）。
    use_events: bool,
    /// 插入菜单模式：Some(tick) = 确认后返回插入动作（不写覆盖、隐藏开关）。
    insert_tick: Option<u32>,
}

impl Default for ScaleDialogState {
    fn default() -> Self {
        Self {
            open: false,
            just_opened: false,
            root: 0,
            scale: ScaleType::Major,
            override_on: true,
            use_events: true,
            insert_tick: None,
        }
    }
}

/// 对话框本帧的结果。
pub enum ScaleAction {
    None,
    /// 确定：写回覆盖值 / 是否用工程事件。
    Confirm {
        r#override: Option<(u8, ScaleType)>,
        use_events: bool,
    },
    /// 插入菜单模式确认：在 tick 处插入调号事件。
    InsertEvent {
        tick: u32,
        root: u8,
        scale: ScaleType,
    },
    /// 取消 / 关窗。
    Cancel,
}

impl ScaleDialogState {
    /// 打开对话框，并以当前调式初始化选择。
    pub fn open_at(
        &mut self,
        current: Option<(u8, ScaleType)>,
        override_on: bool,
        use_events: bool,
    ) {
        self.open = true;
        self.just_opened = true;
        let (root, scale) = current.unwrap_or((0, ScaleType::Major));
        self.root = root % 12;
        self.scale = scale;
        self.override_on = override_on;
        self.use_events = use_events;
        self.insert_tick = None;
    }

    /// 插入菜单模式：确认后返回 [`ScaleAction::InsertEvent`]（不写覆盖、隐藏开关）。
    pub fn open_for_insert(&mut self, tick: u32, current: Option<(u8, ScaleType)>) {
        self.open = true;
        self.just_opened = true;
        let (root, scale) = current.unwrap_or((0, ScaleType::Major));
        self.root = root % 12;
        self.scale = scale;
        self.insert_tick = Some(tick);
    }

    pub fn show_viewport(&mut self, ctx: &egui::Context) -> ScaleAction {
        let viewport_id = egui::ViewportId::from_hash_of(VIEWPORT_ID);
        crate::chrome::dialog::raise_on_open(ctx, viewport_id);
        let title = t!("timecode.keysig_dialog_title");

        let mut clicked: Option<usize> = None; // 0=取消, 1=确定
        let mut close = false;

        ctx.show_viewport_immediate(
            viewport_id,
            // 高度按内容实际高度收口（列表 260 + 名称/开关 + 按钮区），避免底部大片留白。
            centered_viewport_builder(ctx, title.as_ref(), [620.0, 520.0], true),
            |vctx, _class| {
                if vctx.input(|i| i.viewport().close_requested()) {
                    close = true;
                }
                egui::CentralPanel::default()
                    .frame(egui::Frame {
                        fill: crate::theme::app_bg(),
                        ..Default::default()
                    })
                    .show(vctx, |ui| {
                        let mut title_close = false;
                        title_bar_left(ui, title.as_ref(), &mut title_close, true);
                        if title_close {
                            close = true;
                        }
                        crate::chrome::dialog::body_frame().show(ui, |ui| {
                            let zone = btn_zone_h(ui.ctx());
                            content_with_bottom_buttons(
                                ui,
                                zone,
                                |ui| {
                                    ui.with_layout(
                                        egui::Layout::top_down(egui::Align::Min),
                                        |ui| {
                                            self.body(ui);
                                        },
                                    );
                                },
                                |ui| {
                                    let cancel = t!("common.cancel");
                                    let ok = t!("common.ok");
                                    clicked = dialog_button_row(
                                        ui,
                                        &[
                                            DialogButton::secondary(cancel.as_ref()),
                                            DialogButton::primary(ok.as_ref()),
                                        ],
                                    );
                                },
                            );
                        });
                    });
                if close || clicked.is_some() {
                    vctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                }
            },
        );

        let mut action = ScaleAction::None;
        match clicked {
            Some(1) => {
                action = match self.insert_tick {
                    Some(tick) => ScaleAction::InsertEvent {
                        tick,
                        root: self.root,
                        scale: self.scale,
                    },
                    None => ScaleAction::Confirm {
                        r#override: self.override_on.then_some((self.root, self.scale)),
                        use_events: self.use_events,
                    },
                };
            }
            Some(0) => action = ScaleAction::Cancel,
            _ => {}
        }
        if matches!(action, ScaleAction::None) && close {
            action = ScaleAction::Cancel;
        }
        if !matches!(action, ScaleAction::None) {
            self.open = false;
        }
        action
    }

    /// 对话框主体：两列滚动 + 迷你钢琴卷帘预览 + 名称 + 开关。
    fn body(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = crate::theme::GAP_SM;

        // 固定行高列表统一走 `widgets::scroll::rows_scroll`：视口高度对齐到
        // 「行高 + 行距」的整数倍，非整数倍时底边不会露半截行。
        let row_h = crate::widgets::control::h(&ctx);
        let step = row_h + ui.spacing().item_spacing.y;
        let max_rows = (crate::scaling::scaled_font(&ctx, 260.0) / step)
            .floor()
            .max(1.0) as usize;
        let list_h = max_rows as f32 * step;

        let columns_h =
            ui.text_style_height(&egui::TextStyle::Body) + ui.spacing().item_spacing.y + list_h;
        ui.allocate_ui_with_layout(
            egui::vec2(ui.available_width(), columns_h),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                crate::widgets::grid::three_columns(
                    ui,
                    crate::scaling::scaled_font(&ctx, 12.0),
                    crate::scaling::scaled_font(&ctx, 80.0),
                    crate::scaling::scaled_font(&ctx, 170.0),
                    |cells| {
                        // 左列：根音
                        cells.cell(|ui| {
                            ui.label(
                                egui::RichText::new(t!("timecode.root").as_ref())
                                    .size(crate::scaling::scaled_font(
                                        &ctx,
                                        crate::theme::BODY_FONT,
                                    ))
                                    .color(crate::theme::text_label()),
                            );
                            crate::widgets::scroll::rows_scroll(
                                ui,
                                "scale_root_list",
                                row_h,
                                Some(max_rows),
                                |ui| {
                                    for root in 0..12u8 {
                                        let selected = root == self.root;
                                        if ui
                                            .add(menu::menu_item_button(
                                                ui,
                                                selected,
                                                NOTE_NAMES[(root % 12) as usize],
                                            ))
                                            .clicked()
                                        {
                                            self.root = root;
                                        }
                                    }
                                },
                            );
                        });

                        // 中列：音阶名
                        cells.cell(|ui| {
                            ui.label(
                                egui::RichText::new(t!("timecode.scale").as_ref())
                                    .size(crate::scaling::scaled_font(
                                        &ctx,
                                        crate::theme::BODY_FONT,
                                    ))
                                    .color(crate::theme::text_label()),
                            );
                            crate::widgets::scroll::rows_scroll(
                                ui,
                                "scale_name_list",
                                row_h,
                                Some(max_rows),
                                |ui| {
                                    for &scale in ScaleType::ALL {
                                        let selected = scale == self.scale;
                                        if ui
                                            .add(menu::menu_item_button(
                                                ui,
                                                selected,
                                                scale.english_name(),
                                            ))
                                            .clicked()
                                        {
                                            self.scale = scale;
                                        }
                                    }
                                },
                            );
                        });

                        // 右列：迷你钢琴卷帘（键盘 + 调内音音符条），随主题配色。
                        cells.cell(|ui| {
                            // 空出与左侧「根音/音阶」标题等高的位置，使预览与列表顶边对齐。
                            ui.add_space(
                                ui.text_style_height(&egui::TextStyle::Body)
                                    + ui.spacing().item_spacing.y,
                            );
                            let (rect, _) = ui.allocate_exact_size(
                                egui::vec2(crate::scaling::scaled_font(&ctx, 170.0), list_h),
                                egui::Sense::hover(),
                            );
                            crate::piano_view::keyboard::paint_mini(
                                ui.painter(),
                                rect,
                                48, // C3
                                72, // C5
                                self.scale.pitch_classes(self.root),
                            );
                        });
                    },
                );
            },
        );

        ui.add_space(crate::scaling::scaled_font(&ctx, 8.0));
        rows::value_row(
            ui,
            t!("timecode.keysig_name").as_ref(),
            format!(
                "{} {}",
                NOTE_NAMES[(self.root % 12) as usize],
                self.scale.english_name()
            ),
        );
        // 插入模式只选调式，不涉及「覆盖显示 / 使用工程事件」。
        if self.insert_tick.is_none() {
            ui.add_space(crate::scaling::scaled_font(&ctx, crate::theme::GAP_SM));
            crate::widgets::checkbox::checkbox(ui, &mut self.override_on, t!("timecode.override"));
            crate::widgets::checkbox::checkbox(ui, &mut self.use_events, t!("timecode.use_events"));
        }
    }
}
