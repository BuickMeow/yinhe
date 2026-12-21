//! 「调式」对话框（系统级窗口 / Viewport）：左列根音 × 右列音阶（各自滚动）
//! + 纵向钢琴预览。
//!
//! 与项目其它对话框一致地使用独立 OS 窗口（`show_viewport_immediate`），
//! 而非应用内模态。预览复用 `piano_view::keyboard::paint_mini`（纵向、随主题）。
//! 本模块不持有文档状态——确认后由 app 侧把选择写回 `edit`（覆盖 / 工程事件）。

use eframe::egui;
use rust_i18n::t;

use yinhe_types::{NOTE_NAMES, ScaleType};

use crate::chrome::dialog::centered_viewport_builder;
use crate::ui_kit::components;
use crate::ui_kit::tokens::Tokens;
use crate::ui_kit::typography::{self, TypeStyle};

pub const VIEWPORT_ID: &str = "scale_dialog";

/// 对话框状态（app 持有）。
pub struct ScaleDialogState {
    pub open: bool,
    /// 本帧刚打开（dispatch 用于把窗口提升到前台）。
    pub just_opened: bool,
    /// 所属窗口；插入模式只在该窗口内显示内部模态。
    owner: egui::ViewportId,
    /// 打开时绑定的文档身份。
    doc_id: u64,
    root: u8,
    scale: ScaleType,
    /// 插入菜单模式：Some(tick) = 确认后返回插入动作（不写覆盖、隐藏开关）。
    insert_tick: Option<u32>,
}

impl Default for ScaleDialogState {
    fn default() -> Self {
        Self {
            open: false,
            just_opened: false,
            owner: egui::ViewportId::ROOT,
            doc_id: 0,
            root: 0,
            scale: ScaleType::Major,
            insert_tick: None,
        }
    }
}

/// 对话框本帧的结果。
pub enum ScaleAction {
    None,
    /// 确定：选定工作调式（主音 + 音阶）。
    Confirm {
        doc_id: u64,
        root: u8,
        scale: ScaleType,
    },
    /// 插入菜单模式确认：在绑定文档的 tick 处插入调号事件。
    InsertEvent {
        doc_id: u64,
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
        owner: egui::ViewportId,
        doc_id: u64,
        current: Option<(u8, ScaleType)>,
    ) {
        self.open = true;
        self.just_opened = true;
        self.owner = owner;
        self.doc_id = doc_id;
        let (root, scale) = current.unwrap_or((0, ScaleType::Major));
        self.root = root % 12;
        self.scale = scale;
        self.insert_tick = None;
    }

    /// 插入菜单模式：确认后返回 [`ScaleAction::InsertEvent`]（不写覆盖、隐藏开关）。
    /// 使用内部模态，只允许在所属窗口渲染。
    pub fn open_for_insert(
        &mut self,
        owner: egui::ViewportId,
        doc_id: u64,
        tick: u32,
        current: Option<(u8, ScaleType)>,
    ) {
        self.open = true;
        self.just_opened = true;
        self.owner = owner;
        self.doc_id = doc_id;
        let (root, scale) = current.unwrap_or((0, ScaleType::Major));
        self.root = root % 12;
        self.scale = scale;
        self.insert_tick = Some(tick);
    }

    pub(crate) fn owner(&self) -> egui::ViewportId {
        self.owner
    }

    pub(crate) fn doc_id(&self) -> u64 {
        self.doc_id
    }

    pub(crate) fn is_insert_mode(&self) -> bool {
        self.insert_tick.is_some()
    }

    pub(crate) fn close(&mut self) {
        self.open = false;
    }

    /// 插入调号参数：内部模态（复用调式列表与预览主体）。
    pub(crate) fn show_insert_modal(&mut self, ctx: &egui::Context) -> ScaleAction {
        let Some(tick) = self.insert_tick else {
            return ScaleAction::None;
        };
        if !self.open || self.owner != ctx.viewport_id() {
            return ScaleAction::None;
        }
        let title = t!("timecode.keysig_dialog_title").to_string();
        let ok_label = t!("common.ok").to_string();
        let cancel_label = t!("common.cancel").to_string();
        let doc_id = self.doc_id;
        let mut action = ScaleAction::None;
        let outcome = crate::chrome::modal::show(
            ctx,
            crate::chrome::modal::ModalOptions {
                id: egui::Id::unique("insert_keysig_modal"),
                title: &title,
                width: 620.0,
                dismiss: crate::chrome::modal::ModalDismiss::CANCEL,
                alert: false,
                scope: crate::chrome::modal::ModalScope::Viewport,
                doc_id: Some(doc_id),
            },
            |ui, tokens| {
                let content = ui.available_rect_before_wrap();
                let body_h = tokens.px(16.0 + 4.0 + 12.0 * 26.0 + 6.0 + 12.0 + 18.0);
                let _ = ui.allocate_exact_size(
                    egui::vec2(content.width().max(1.0), body_h),
                    egui::Sense::hover(),
                );
                // `body` 以完整窗口坐标排版（自带 TITLE_BAR_H 与左右 20px 边距），
                // 这里平移出等价坐标，使内容落在模态内容区内。
                let window = egui::Rect::from_min_max(
                    egui::pos2(
                        content.min.x - tokens.px(20.0),
                        content.min.y - tokens.px(crate::theme::TITLE_BAR_H + 14.0),
                    ),
                    egui::pos2(
                        content.max.x + tokens.px(20.0),
                        content.min.y - tokens.px(crate::theme::TITLE_BAR_H + 14.0)
                            + body_h
                            + tokens.px(crate::theme::TITLE_BAR_H + 14.0),
                    ),
                );
                self.body(ui, tokens, window);
                let (cancel_clicked, ok_clicked) = crate::chrome::modal::footer_buttons(
                    ui,
                    tokens,
                    &ok_label,
                    &cancel_label,
                    true,
                );
                if cancel_clicked {
                    action = ScaleAction::Cancel;
                } else if ok_clicked {
                    action = ScaleAction::InsertEvent {
                        doc_id,
                        tick,
                        root: self.root,
                        scale: self.scale,
                    };
                }
            },
        );
        if let Some(outcome) = outcome {
            if outcome.dismissed && matches!(action, ScaleAction::None) {
                action = ScaleAction::Cancel;
            }
        } else {
            return ScaleAction::None;
        }
        if !matches!(action, ScaleAction::None) {
            crate::chrome::modal::release_current(ctx);
            self.open = false;
        }
        action
    }

    pub fn show_viewport(&mut self, ctx: &egui::Context) -> ScaleAction {
        let viewport_id = egui::ViewportId::from_hash_of(VIEWPORT_ID);
        crate::chrome::dialog::raise_on_open(ctx, viewport_id);
        let title = t!("timecode.keysig_dialog_title");

        let mut clicked: Option<usize> = None; // 0=取消, 1=确定
        let mut close = false;

        ctx.show_viewport_immediate(
            viewport_id,
            centered_viewport_builder(ctx, title.as_ref(), [620.0, 520.0], true),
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
                        components::dialog_titlebar(
                            ui,
                            &tokens,
                            title.as_ref(),
                            "scale",
                            true,
                            &mut title_close,
                        );
                        if title_close {
                            close = true;
                        }
                        self.body(ui, &tokens, window);
                        let footer = egui::Rect::from_min_max(
                            egui::pos2(window.min.x, window.max.y - tokens.px(66.0)),
                            window.max,
                        );
                        let ok = t!("common.ok").to_string();
                        let cancel = t!("common.cancel").to_string();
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
                                    clicked = Some(0);
                                }
                                if ok_clicked {
                                    clicked = Some(1);
                                }
                            },
                        );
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
                        doc_id: self.doc_id,
                        tick,
                        root: self.root,
                        scale: self.scale,
                    },
                    None => ScaleAction::Confirm {
                        doc_id: self.doc_id,
                        root: self.root,
                        scale: self.scale,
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

    /// 对话框主体：根音/音阶列表卡片 + 迷你钢琴预览卡片 + 名称 + 开关。
    fn body(&mut self, ui: &mut egui::Ui, tokens: &Tokens, window: egui::Rect) {
        let left = window.min.x + tokens.px(20.0);
        let top = window.min.y + tokens.px(crate::theme::TITLE_BAR_H + 14.0);
        let heading_h = tokens.px(16.0);
        let heading_gap = tokens.px(4.0);
        let row_h = 26.0;
        let card_h = tokens.px(12.0 * row_h + 6.0);
        let card_y = top + heading_h + heading_gap;
        let gap_x = tokens.px(12.0);
        let root_w = tokens.px(76.0);
        let scale_w = tokens.px(172.0);
        let preview_x = left + root_w + gap_x + scale_w + gap_x;
        let preview_w = (window.max.x - tokens.px(20.0) - preview_x).max(1.0);

        let root_rect =
            egui::Rect::from_min_size(egui::pos2(left, top), egui::vec2(root_w, heading_h));
        let scale_rect = egui::Rect::from_min_size(
            egui::pos2(left + root_w + gap_x, top),
            egui::vec2(scale_w, heading_h),
        );
        draw_heading(ui, tokens, root_rect, t!("timecode.root").as_ref());
        draw_heading(ui, tokens, scale_rect, t!("timecode.scale").as_ref());

        let root_card =
            egui::Rect::from_min_size(egui::pos2(left, card_y), egui::vec2(root_w, card_h));
        let scale_card = egui::Rect::from_min_size(
            egui::pos2(left + root_w + gap_x, card_y),
            egui::vec2(scale_w, card_h),
        );
        let preview_card =
            egui::Rect::from_min_size(egui::pos2(preview_x, card_y), egui::vec2(preview_w, card_h));

        let mut chosen_root = None;
        card_at(ui, tokens, root_card, 3.0, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("scale_root_list")
                .max_height(card_h - tokens.px(6.0))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for root in 0..12u8 {
                        let name = NOTE_NAMES[(root % 12) as usize];
                        if components::list_row_sized(
                            ui,
                            tokens,
                            name,
                            "",
                            root == self.root,
                            true,
                            row_h,
                        )
                        .clicked()
                        {
                            chosen_root = Some(root);
                        }
                    }
                });
        });
        if let Some(root) = chosen_root {
            self.root = root;
        }

        let mut chosen_scale = None;
        card_at(ui, tokens, scale_card, 3.0, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("scale_name_list")
                .max_height(card_h - tokens.px(6.0))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for &scale_type in ScaleType::ALL {
                        if components::list_row_sized(
                            ui,
                            tokens,
                            scale_type.english_name(),
                            "",
                            scale_type == self.scale,
                            true,
                            row_h,
                        )
                        .clicked()
                        {
                            chosen_scale = Some(scale_type);
                        }
                    }
                });
        });
        if let Some(scale) = chosen_scale {
            self.scale = scale;
        }

        card_at(ui, tokens, preview_card, 4.0, |ui| {
            let (rect, _) = ui.allocate_exact_size(
                egui::vec2(ui.available_width(), card_h - tokens.px(8.0)),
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

        let caption_y = card_y + card_h + tokens.px(12.0);
        let caption = format!(
            "{}: {} {}",
            t!("timecode.keysig_name"),
            NOTE_NAMES[(self.root % 12) as usize],
            self.scale.english_name()
        );
        let caption_rect = egui::Rect::from_min_size(
            egui::pos2(left + tokens.px(4.0), caption_y),
            egui::vec2(
                (window.max.x - tokens.px(20.0) - left).max(1.0),
                tokens.px(18.0),
            ),
        );
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(caption_rect)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
            |ui| {
                let _ = typography::text_colored(
                    ui,
                    tokens,
                    TypeStyle::Caption,
                    tokens.palette.text_2,
                    &caption,
                );
            },
        );
    }
}

fn draw_heading(ui: &mut egui::Ui, tokens: &Tokens, rect: egui::Rect, text: &str) {
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
        |ui| {
            if !text.is_empty() {
                let _ = typography::text_colored(
                    ui,
                    tokens,
                    TypeStyle::Micro,
                    tokens.palette.text_3,
                    text,
                );
            }
        },
    );
}

fn card_at<R>(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    rect: egui::Rect,
    padding: f32,
    add: impl FnOnce(&mut egui::Ui) -> R,
) {
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::top_down(egui::Align::Min)),
        |ui| {
            let _ = components::card(ui, tokens, tokens.palette.surface, 12.0, padding, add);
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::kittest::Queryable as _;

    #[test]
    fn scale_body_updates_selection_and_options() {
        let mut harness = egui_kittest::Harness::builder()
            .with_context_setup(|ctx| {
                crate::fonts::install(ctx, crate::fonts::WEIGHT_MEDIUM, "zh-CN");
            })
            .with_size(egui::vec2(620.0, 520.0))
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, state: &mut ScaleDialogState| {
                    let tokens = Tokens::new(ui.ctx(), true);
                    let window = ui.max_rect();
                    ui.painter().rect_filled(window, 0.0, tokens.palette.bg);
                    state.body(ui, &tokens, window);
                },
                ScaleDialogState::default(),
            );
        harness.step();
        harness.get_by_label("D").click();
        harness.step();
        assert_eq!(harness.state().root, 2);
        harness.get_by_label("Minor").click();
        harness.step();
        assert_eq!(harness.state().scale, ScaleType::NaturalMinor);
    }
    struct InsertModalHarness {
        state: ScaleDialogState,
        result: Option<(u64, u32)>,
        cancelled: bool,
    }

    fn insert_harness() -> egui_kittest::Harness<'static, InsertModalHarness> {
        let mut state = ScaleDialogState::default();
        state.open_for_insert(egui::ViewportId::ROOT, 55, 320, Some((2, ScaleType::Major)));
        let mut h = egui_kittest::Harness::builder()
            .with_context_setup(|ctx| {
                crate::fonts::install(ctx, crate::fonts::WEIGHT_MEDIUM, "zh-CN");
            })
            .with_size(egui::vec2(800.0, 600.0))
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut InsertModalHarness| {
                    if !st.state.open {
                        return;
                    }
                    match st.state.show_insert_modal(ui.ctx()) {
                        ScaleAction::InsertEvent { doc_id, tick, .. } => {
                            st.result = Some((doc_id, tick));
                        }
                        ScaleAction::Cancel => st.cancelled = true,
                        _ => {}
                    }
                },
                InsertModalHarness {
                    state,
                    result: None,
                    cancelled: false,
                },
            );
        h.step();
        h.step();
        h
    }

    #[test]
    fn insert_keysig_modal_cancel_does_not_emit_event() {
        let mut h = insert_harness();
        let cancel = t!("common.cancel").to_string();
        let rect = h.get_by_label(cancel.as_str()).rect().center();
        crate::test_support::click_at(&mut h, rect);
        h.step();
        h.step();
        assert!(h.state().cancelled);
        assert!(h.state().result.is_none());
        assert!(!h.state().state.open);
    }

    #[test]
    fn insert_keysig_modal_confirm_binds_document_and_tick() {
        let mut h = insert_harness();
        let ok = t!("common.ok").to_string();
        let rect = h.get_by_label(ok.as_str()).rect().center();
        crate::test_support::click_at(&mut h, rect);
        h.step();
        h.step();
        assert_eq!(h.state().result, Some((55, 320)));
        assert!(!h.state().state.open);
    }
}
