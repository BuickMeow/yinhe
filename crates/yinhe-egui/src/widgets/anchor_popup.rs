//! 自动化锚点右键 popup：直接拖动/输入时间（tick）与值。
//!
//! AR 展开自动化子行与 PR 自动化面板（AM）共用；请求由交互层写入 egui 临时数据，
//! 在 `show_main_content` 末尾统一绘制（此处可安全拿到 `&mut Document` 并复用
//! 锚点信息面板的 undo guard）。

use eframe::egui;
use rust_i18n::t;

use yinhe_editor_core::document::Document;
use yinhe_theme::AutomationTargetLabel;
use yinhe_types::{AutomationEvent, AutomationTarget, ChannelId};

use crate::context_menu_target::active_doc_identity;
use crate::right_panel::info_panel::{LaneUndoGuard, lane_guard, move_anchor_edit};

#[derive(Clone)]
pub(crate) struct AnchorPopupRequest {
    pub doc_id: u64,
    pub track_idx: u16,
    pub lane_idx: usize,
    pub node: Option<ChannelId>,
    pub target: AutomationTarget,
    pub tick: u32,
    /// 右键落点（屏幕逻辑坐标）。
    pub pos: egui::Pos2,
    /// 请求创建帧：同一帧不因打开它的右键按下而关闭。
    pub opened_frame: u64,
}

fn request_id() -> egui::Id {
    egui::Id::unique("yinhe_anchor_edit_popup")
}

/// 交互层右键命中锚点时登记 popup。
pub(crate) fn request(ctx: &egui::Context, req: AnchorPopupRequest) {
    ctx.data_mut(|d| d.insert_temp(request_id(), req));
}

/// 本帧刚由右键锚点打开了 popup（用于让位，不弹通用时间线菜单）。
pub(crate) fn opened_this_frame(ctx: &egui::Context) -> bool {
    let frame = ctx.cumulative_frame_nr();
    ctx.data(|d| {
        d.get_temp::<AnchorPopupRequest>(request_id())
            .is_some_and(|r| r.opened_frame == frame)
    })
}

/// 构造请求（自动取当前活动文档身份与帧号）。
pub(crate) fn make_request(
    ctx: &egui::Context,
    track_idx: u16,
    lane_idx: usize,
    node: Option<ChannelId>,
    target: AutomationTarget,
    tick: u32,
    pos: egui::Pos2,
) -> AnchorPopupRequest {
    AnchorPopupRequest {
        doc_id: active_doc_identity(ctx).doc_id,
        track_idx,
        lane_idx,
        node,
        target,
        tick,
        pos,
        opened_frame: ctx.cumulative_frame_nr(),
    }
}

fn find_event<'a>(doc: &'a Document, req: &AnchorPopupRequest) -> Option<&'a AutomationEvent> {
    let events = if let Some(node) = req.node {
        doc.mixer
            .node(node)?
            .automation
            .iter()
            .find(|l| l.target == req.target)?
            .events
            .as_slice()
    } else if req.target == AutomationTarget::Tempo {
        doc.data.model.conductor.tempo.events.as_slice()
    } else {
        doc.data
            .model
            .tracks
            .get(req.track_idx as usize)?
            .automation_lanes
            .iter()
            .find(|l| l.target == req.target)?
            .events
            .as_slice()
    };
    events.iter().find(|e| e.tick == req.tick)
}

/// 绘制/更新锚点 popup；返回本帧是否产生了编辑。
pub(crate) fn show(ctx: &egui::Context, doc: &mut Document) -> bool {
    let Some(mut req) = ctx.data(|d| d.get_temp::<AnchorPopupRequest>(request_id())) else {
        return false;
    };
    if req.doc_id != doc.doc_id {
        ctx.data_mut(|d| d.remove::<AnchorPopupRequest>(request_id()));
        return false;
    }
    let Some(evt) = find_event(doc, &req) else {
        ctx.data_mut(|d| d.remove::<AnchorPopupRequest>(request_id()));
        return false;
    };
    let (tick, value, target) = (evt.tick, evt.value, req.target.clone());
    let max_val = crate::piano_view::automation_panel::display_max_or_bound(&target);

    let frame = ctx.cumulative_frame_nr();
    let mut changed = false;
    let mut close = false;
    let row_h = crate::widgets::control::h(ctx);
    let label_w = crate::scaling::scaled_font(ctx, 52.0);
    let field_w = crate::scaling::scaled_font(ctx, 112.0);
    let width = label_w + field_w + crate::scaling::scaled_font(ctx, 24.0);
    let mut tick_edit = tick as f64;
    let mut value_edit = target.to_display_value(value) as f64;
    let mut tick_guard: Option<LaneUndoGuard> = None;
    let mut value_guard: Option<LaneUndoGuard> = None;

    let area = egui::Area::new(egui::Id::unique("yinhe_anchor_edit_popup_area"))
        .order(egui::Order::Foreground)
        .fixed_pos(req.pos)
        .movable(false)
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                crate::widgets::popup::fit_width(ui, width);
                ui.label(
                    egui::RichText::new(target.display_name())
                        .color(crate::theme::text_secondary()),
                );
                ui.add_space(crate::scaling::scaled_font(ui.ctx(), 4.0));
                ui.horizontal(|ui| {
                    ui.add_sized(
                        [label_w, row_h],
                        egui::Label::new(t!("anchor.tick").as_ref()),
                    );
                    let guard = lane_guard(
                        ui,
                        "popup_tick",
                        req.node,
                        req.track_idx,
                        req.lane_idx,
                        &target,
                    );
                    tick_guard = Some(guard.clone());
                    let resp = ui.add(
                        crate::ui_kit::compat::decimal_drag_value(&mut tick_edit)
                            .range(0..=u32::MAX as i64)
                            .speed(1.0)
                            .width(field_w),
                    );
                    resp.widget_info(|| {
                        egui::WidgetInfo::labeled(
                            egui::Role::SpinButton,
                            resp.enabled(),
                            t!("anchor.tick").to_string(),
                        )
                    });
                    crate::widgets::hint::hover(ui.ctx(), &resp, t!("hint.anchor.tick"));
                    if resp.gained_focus() {
                        guard.gained(ui.ctx(), doc);
                    }
                    if resp.changed() {
                        let new_tick = tick_edit.max(0.0) as u32;
                        if new_tick != req.tick {
                            let old_tick = req.tick;
                            doc.apply_automation_edits(vec![move_anchor_edit(
                                req.node,
                                req.track_idx,
                                req.lane_idx,
                                &target,
                                old_tick,
                                new_tick,
                                value,
                            )]);
                            req.tick = new_tick;
                            changed = true;
                        }
                    }
                    if resp.lost_focus() {
                        guard.lost(ui.ctx(), doc, t!("undo.edit_anchor_tick").as_ref());
                    }
                });
                ui.horizontal(|ui| {
                    ui.add_sized(
                        [label_w, row_h],
                        egui::Label::new(t!("anchor.value").as_ref()),
                    );
                    let guard = lane_guard(
                        ui,
                        "popup_value",
                        req.node,
                        req.track_idx,
                        req.lane_idx,
                        &target,
                    );
                    value_guard = Some(guard.clone());
                    let resp = ui.add(
                        crate::ui_kit::compat::decimal_drag_value(&mut value_edit)
                            .range(0.0..=max_val as f64)
                            .speed(1.0)
                            .width(field_w),
                    );
                    resp.widget_info(|| {
                        egui::WidgetInfo::labeled(
                            egui::Role::SpinButton,
                            resp.enabled(),
                            t!("anchor.value").to_string(),
                        )
                    });
                    crate::widgets::hint::hover(ui.ctx(), &resp, t!("hint.anchor.value"));
                    if resp.gained_focus() {
                        guard.gained(ui.ctx(), doc);
                    }
                    if resp.changed() {
                        let new_value = target.from_display_value(value_edit as f32);
                        if new_value != value {
                            doc.apply_automation_edits(vec![move_anchor_edit(
                                req.node,
                                req.track_idx,
                                req.lane_idx,
                                &target,
                                req.tick,
                                req.tick,
                                new_value,
                            )]);
                            changed = true;
                        }
                    }
                    if resp.lost_focus() {
                        guard.lost(ui.ctx(), doc, t!("undo.edit_anchor_value").as_ref());
                    }
                });
            });
        });

    if req.opened_frame != frame {
        let esc = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        let clicked_outside = ctx.input(|i| {
            i.pointer.any_pressed()
                && i.pointer
                    .press_origin()
                    .is_some_and(|p| !area.response.rect.contains(p))
        });
        if esc || clicked_outside {
            close = true;
        }
    }
    if close {
        if let Some(guard) = tick_guard {
            guard.lost(ctx, doc, t!("undo.edit_anchor_tick").as_ref());
        }
        if let Some(guard) = value_guard {
            guard.lost(ctx, doc, t!("undo.edit_anchor_value").as_ref());
        }
        ctx.data_mut(|d| d.remove::<AnchorPopupRequest>(request_id()));
    } else {
        ctx.data_mut(|d| d.insert_temp(request_id(), req));
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn doc_with_anchor() -> Document {
        let mut doc = Document::empty();
        let track = Arc::make_mut(&mut Arc::make_mut(&mut doc.data.model).tracks[1]);
        track.automation_lanes.push(yinhe_types::AutomationLane {
            target: AutomationTarget::CC { controller: 7 },
            track: 1,
            events: vec![AutomationEvent {
                id: 1,
                tick: 100,
                value: 0.5,
                shape: yinhe_types::SegmentShape::Step,
            }],
        });
        doc
    }

    #[test]
    fn anchor_popup_shows_controls_and_esc_closes() {
        use egui_kittest::kittest::Queryable;
        struct St {
            doc: Document,
            changed: bool,
        }
        let doc = doc_with_anchor();
        let req = AnchorPopupRequest {
            doc_id: doc.doc_id,
            track_idx: 1,
            lane_idx: 0,
            node: None,
            target: AutomationTarget::CC { controller: 7 },
            tick: 100,
            pos: egui::pos2(120.0, 120.0),
            opened_frame: 0,
        };
        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_size(egui::vec2(500.0, 400.0))
            .build_ui_state(
                |ui, st: &mut St| {
                    st.changed |= show(ui.ctx(), &mut st.doc);
                },
                St {
                    doc,
                    changed: false,
                },
            );
        request(&h.ctx, req);
        h.run();
        assert!(h.query_all_by_label_contains("tick").next().is_some());
        assert!(
            h.query_all_by_label_contains(t!("anchor.value").as_ref())
                .next()
                .is_some()
        );
        assert!(!h.state().changed);
        h.event(egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        h.run();
        assert!(
            h.ctx
                .data(|d| d.get_temp::<AnchorPopupRequest>(request_id()))
                .is_none(),
            "Esc 应关闭锚点 popup"
        );
    }
}
