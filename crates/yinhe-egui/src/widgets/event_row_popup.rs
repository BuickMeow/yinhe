//! 事件顶栏 / Loop 行右键编辑弹层（字段编辑 + 删除/命令）。
//!
//! 与音符/选区/锚点/自动化弹层共用 `object_popup::show_shell`；
//! 事件编辑直接复用 `event_rows_edit` 的解析与落地逻辑并产生单条 undo。

use eframe::egui;
use rust_i18n::t;

use yinhe_editor_core::document::Document;
use yinhe_types::EventRowKind;

use crate::widgets::event_rows_edit::{
    EventRowEdit, EventRowValue, apply_event_row_edit, parse_event_row_value, read_event_row_value,
};

#[derive(Clone)]
pub(crate) struct EventRowPopupRequest {
    pub doc_id: u64,
    pub pos: egui::Pos2,
    pub opened_frame: u64,
    pub kind: EventRowKind,
    pub tick: u32,
    pub ticks: Vec<u32>,
    pub tick_input: String,
    pub value_input: String,
    pub loop_start_input: String,
    pub loop_end_input: String,
    pub initialized: bool,
    /// 空白位置右键插入：字段初始为默认值，提交产生 Add。
    pub is_new: bool,
    /// 新事件默认值（继承左侧生效事件；解析相对数值时作底）。
    pub base_value: Option<EventRowValue>,
}

#[derive(Default)]
pub(crate) struct EventRowPopupOutcome {
    pub audio_changed: bool,
    pub loop_changed: bool,
}

fn request_id() -> egui::Id {
    egui::Id::unique("yinhe_event_row_edit_popup")
}

pub(crate) fn request(ctx: &egui::Context, mut req: EventRowPopupRequest) {
    req.opened_frame = ctx.cumulative_frame_nr();
    ctx.data_mut(|d| d.insert_temp(request_id(), req));
}

fn field_row(ui: &mut egui::Ui, label: &str, add: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal(|ui| {
        ui.add_sized(
            [
                crate::scaling::scaled_font(ui.ctx(), 78.0),
                crate::widgets::control::h(ui.ctx()),
            ],
            egui::Label::new(label),
        );
        add(ui);
    });
}

fn parse_tick(text: &str) -> Option<u32> {
    text.trim().parse::<u32>().ok()
}

pub(crate) fn show(ctx: &egui::Context, doc: &mut Document) -> EventRowPopupOutcome {
    let mut outcome = EventRowPopupOutcome::default();
    let Some(mut req) = ctx.data(|d| d.get_temp::<EventRowPopupRequest>(request_id())) else {
        return outcome;
    };
    if req.doc_id != doc.doc_id {
        ctx.data_mut(|d| d.remove::<EventRowPopupRequest>(request_id()));
        return outcome;
    }

    let is_event = req.kind != EventRowKind::Loop;
    if is_event {
        let value = if req.is_new {
            req.base_value.clone()
        } else {
            read_event_row_value(doc, req.kind, req.tick)
        };
        let Some(value) = value else {
            ctx.data_mut(|d| d.remove::<EventRowPopupRequest>(request_id()));
            return outcome;
        };
        if !req.initialized {
            req.tick_input = req.tick.to_string();
            req.value_input = value.edit_text();
            req.initialized = true;
        }
    } else if !req.initialized {
        let (start, end) = doc.edit.playback.loop_range();
        req.loop_start_input = start.to_string();
        req.loop_end_input = end.to_string();
        req.initialized = true;
    }

    let label_w = crate::scaling::scaled_font(ctx, 78.0);
    let field_w = crate::scaling::scaled_font(ctx, 112.0);
    let width = label_w + field_w + crate::scaling::scaled_font(ctx, 48.0);
    let mut delete = false;
    let mut committed_event = false;
    let mut committed_new = false;
    let mut committed_loop = false;
    let close = crate::widgets::object_popup::show_shell(
        ctx,
        egui::Id::unique("yinhe_event_row_edit_popup_area"),
        req.pos,
        req.opened_frame,
        width,
        |ui| {
            if is_event {
                ui.label(
                    egui::RichText::new(req.kind.label()).color(crate::theme::text_secondary()),
                );
                ui.add_space(crate::scaling::scaled_font(ui.ctx(), 4.0));
                let mut submits = [false, false];
                field_row(ui, t!("event_browser.header.tick").as_ref(), |ui| {
                    let resp = ui.add(
                        egui::TextEdit::singleline(&mut req.tick_input).desired_width(field_w),
                    );
                    submits[0] = resp.lost_focus()
                        || (resp.has_focus() && ui.input(|inp| inp.key_pressed(egui::Key::Enter)));
                });
                field_row(ui, t!("event_browser.header.value").as_ref(), |ui| {
                    let resp = ui.add(
                        egui::TextEdit::singleline(&mut req.value_input).desired_width(field_w),
                    );
                    submits[1] = resp.lost_focus()
                        || (resp.has_focus() && ui.input(|inp| inp.key_pressed(egui::Key::Enter)));
                });
                ui.separator();
                let mut button_submit = false;
                let button_label = if req.is_new {
                    t!("common.add").to_string()
                } else {
                    t!("menu.delete").to_string()
                };
                if ui
                    .add_sized(
                        [
                            ui.available_width().max(1.0),
                            crate::widgets::control::h(ui.ctx()),
                        ],
                        crate::widgets::menu::menu_item_button(ui, false, button_label),
                    )
                    .clicked()
                {
                    if req.is_new {
                        button_submit = true;
                    } else {
                        delete = true;
                    }
                }
                if submits[0] || submits[1] || button_submit {
                    let current = if req.is_new {
                        req.base_value.clone()
                    } else {
                        read_event_row_value(doc, req.kind, req.tick)
                    };
                    let Some(current) = current else {
                        ui.close();
                        return;
                    };
                    let Some(new_tick) = parse_tick(&req.tick_input) else {
                        req.tick_input = req.tick.to_string();
                        return;
                    };
                    let Some(value) = parse_event_row_value(req.kind, &req.value_input, &current)
                    else {
                        req.value_input = current.edit_text();
                        return;
                    };
                    let edit = if req.is_new {
                        committed_new = true;
                        EventRowEdit::Add {
                            kind: req.kind,
                            tick: new_tick,
                            value,
                        }
                    } else {
                        EventRowEdit::Set {
                            kind: req.kind,
                            tick: req.tick,
                            new_tick,
                            value,
                        }
                    };
                    if apply_event_row_edit(doc, edit) {
                        if req.is_new {
                            outcome.audio_changed = true;
                            ui.close();
                        } else {
                            req.tick = new_tick;
                            req.ticks = vec![new_tick];
                            req.tick_input = new_tick.to_string();
                            req.value_input = read_event_row_value(doc, req.kind, new_tick)
                                .map(|v| v.edit_text())
                                .unwrap_or_default();
                            committed_event = true;
                            outcome.audio_changed = true;
                        }
                    } else {
                        committed_new = false;
                    }
                }
            } else {
                ui.label(
                    egui::RichText::new(t!("menu.loop").as_ref())
                        .color(crate::theme::text_secondary()),
                );
                ui.add_space(crate::scaling::scaled_font(ui.ctx(), 4.0));
                let mut submits = [false, false];
                field_row(ui, t!("event_browser.header.tick").as_ref(), |ui| {
                    let resp = ui.add(
                        egui::TextEdit::singleline(&mut req.loop_start_input)
                            .desired_width(field_w),
                    );
                    submits[0] = resp.lost_focus()
                        || (resp.has_focus() && ui.input(|inp| inp.key_pressed(egui::Key::Enter)));
                });
                field_row(ui, t!("event_browser.header.end_tick").as_ref(), |ui| {
                    let resp = ui.add(
                        egui::TextEdit::singleline(&mut req.loop_end_input).desired_width(field_w),
                    );
                    submits[1] = resp.lost_focus()
                        || (resp.has_focus() && ui.input(|inp| inp.key_pressed(egui::Key::Enter)));
                });
                if submits[0] || submits[1] {
                    let (cur_s, cur_e) = doc.edit.playback.loop_range();
                    let start = parse_tick(&req.loop_start_input).unwrap_or(cur_s);
                    let end = parse_tick(&req.loop_end_input).unwrap_or(cur_e);
                    if end > start && doc.edit.playback.set_loop_range(start, end) {
                        let _ = doc.edit.playback.set_loop_enabled(true);
                        doc.edit.event_rows_ar.sync_loop(true);
                        doc.edit.event_rows_pr.sync_loop(true);
                        committed_loop = true;
                        outcome.loop_changed = true;
                    }
                    let (now_s, now_e) = doc.edit.playback.loop_range();
                    req.loop_start_input = now_s.to_string();
                    req.loop_end_input = now_e.to_string();
                }
            }
        },
    );

    if committed_new {
        ctx.data_mut(|d| d.remove::<EventRowPopupRequest>(request_id()));
        return outcome;
    }
    if delete {
        let ticks = if req.ticks.contains(&req.tick) {
            req.ticks.clone()
        } else {
            vec![req.tick]
        };
        if apply_event_row_edit(
            doc,
            EventRowEdit::Delete {
                kind: req.kind,
                ticks,
            },
        ) {
            outcome.audio_changed = true;
        }
        ctx.data_mut(|d| d.remove::<EventRowPopupRequest>(request_id()));
        return outcome;
    }
    if close {
        ctx.data_mut(|d| d.remove::<EventRowPopupRequest>(request_id()));
        return outcome;
    }
    if committed_event || committed_loop {
        // 保持弹层开启便于继续编辑；刷新文档 revision 由读取时重新校验。
    }
    let _ = (committed_event, committed_loop);
    ctx.data_mut(|d| d.insert_temp(request_id(), req));
    outcome
}
