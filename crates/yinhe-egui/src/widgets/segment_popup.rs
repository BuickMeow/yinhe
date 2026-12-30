//! 自动化线段右键形状菜单：保持 / 直线 / 曲线三入口。

use eframe::egui;
use rust_i18n::t;

use yinhe_editor_core::document::Document;
use yinhe_types::automation::AutomationEdit;
use yinhe_types::{AutomationTarget, SegmentShape};

#[derive(Clone)]
pub(crate) struct SegmentPopupRequest {
    pub doc_id: u64,
    pub pos: egui::Pos2,
    pub opened_frame: u64,
    pub track_idx: u16,
    pub lane_idx: usize,
    pub target: AutomationTarget,
    /// 线段前驱事件 tick（形状修改的目标事件）。
    pub tick: u32,
    /// 右键落点吸附后的 tick（在线上插入新点的位置）。
    pub insert_tick: u32,
}

fn request_id() -> egui::Id {
    egui::Id::unique("yinhe_segment_shape_popup")
}

pub(crate) fn request(ctx: &egui::Context, req: SegmentPopupRequest) {
    ctx.data_mut(|d| d.insert_temp(request_id(), req));
}

pub(crate) fn opened_this_frame(ctx: &egui::Context) -> bool {
    let frame = ctx.cumulative_frame_nr();
    ctx.data(|d| {
        d.get_temp::<SegmentPopupRequest>(request_id())
            .is_some_and(|r| r.opened_frame == frame)
    })
}

fn current_lane<'a>(
    doc: &'a Document,
    req: &SegmentPopupRequest,
) -> Option<&'a yinhe_types::AutomationLane> {
    if req.target == AutomationTarget::Tempo {
        return Some(&doc.data.model.conductor.tempo);
    }
    let lanes = &doc
        .data
        .model
        .tracks
        .get(req.track_idx as usize)?
        .automation_lanes;
    let idx =
        yinhe_types::AutomationLane::index_by_target(lanes, &req.target).unwrap_or(req.lane_idx);
    lanes.get(idx)
}

fn current_shape(doc: &Document, req: &SegmentPopupRequest) -> Option<SegmentShape> {
    current_lane(doc, req)?
        .events
        .iter()
        .find(|e| e.tick == req.tick)
        .map(|e| e.shape)
}

pub(crate) fn show(ctx: &egui::Context, doc: &mut Document) -> bool {
    let Some(req) = ctx.data(|d| d.get_temp::<SegmentPopupRequest>(request_id())) else {
        return false;
    };
    if req.doc_id != doc.doc_id {
        ctx.data_mut(|d| d.remove::<SegmentPopupRequest>(request_id()));
        return false;
    }
    let Some(current) = current_shape(doc, &req) else {
        ctx.data_mut(|d| d.remove::<SegmentPopupRequest>(request_id()));
        return false;
    };
    let insertion = current_lane(doc, &req).and_then(|lane| lane.line_insertion(req.insert_tick));
    let row_h = crate::widgets::control::h(ctx);
    let width = crate::scaling::scaled_font(ctx, 150.0);
    let curve_default = SegmentShape::from_css_bezier(0.42, 0.0, 0.58, 1.0);
    let options = [
        (t!("automation.step").to_string(), SegmentShape::Step),
        (
            t!("automation.linear").to_string(),
            SegmentShape::linear_curve(),
        ),
        (t!("automation.curve").to_string(), curve_default),
    ];
    let mut chosen: Option<SegmentShape> = None;
    let mut insert_clicked = false;
    let shell_close = crate::widgets::object_popup::show_shell(
        ctx,
        egui::Id::unique("yinhe_segment_shape_popup_area"),
        req.pos,
        req.opened_frame,
        width,
        |ui| {
            if insertion.is_some() {
                if ui
                    .add_sized(
                        [ui.available_width().max(1.0), row_h],
                        crate::widgets::menu::menu_item_button(
                            ui,
                            false,
                            t!("automation.insert_point").to_string(),
                        ),
                    )
                    .clicked()
                {
                    insert_clicked = true;
                }
                ui.add_space(crate::scaling::scaled_font(ui.ctx(), 4.0));
                ui.separator();
                ui.add_space(crate::scaling::scaled_font(ui.ctx(), 4.0));
            }
            ui.label(
                egui::RichText::new(t!("anchor.shape").as_ref())
                    .color(crate::theme::text_secondary()),
            );
            ui.add_space(crate::scaling::scaled_font(ui.ctx(), 4.0));
            for (label, shape) in &options {
                if ui
                    .add_sized(
                        [ui.available_width().max(1.0), row_h],
                        crate::widgets::menu::menu_item_button(
                            ui,
                            current == *shape,
                            label.as_str(),
                        ),
                    )
                    .clicked()
                {
                    chosen = Some(*shape);
                }
            }
        },
    );
    let mut changed = false;
    if insert_clicked {
        if let Some(ins) = insertion {
            let before = doc.capture_snapshot();
            let mut edits = Vec::new();
            if ins.left_shape != ins.prev_shape {
                edits.push(AutomationEdit::SetShape {
                    track_idx: req.track_idx,
                    lane_idx: req.lane_idx,
                    target: req.target.clone(),
                    tick: ins.prev_tick,
                    shape: ins.left_shape,
                });
            }
            edits.push(AutomationEdit::Add {
                track_idx: req.track_idx,
                target: req.target.clone(),
                tick: req.insert_tick,
                value: ins.value,
                shape: ins.right_shape,
            });
            let actions = doc.apply_automation_edits(edits);
            if !actions.is_empty() {
                doc.push_automation_actions(
                    actions,
                    t!("undo.insert_automation_event").as_ref(),
                    before,
                );
                doc.edit.pianoroll_view.base.dirty = true;
                changed = true;
            }
        }
        ctx.data_mut(|d| d.remove::<SegmentPopupRequest>(request_id()));
    } else if let Some(shape) = chosen {
        let before = doc.capture_snapshot();
        let actions = doc.apply_automation_edits(vec![AutomationEdit::SetShape {
            track_idx: req.track_idx,
            lane_idx: req.lane_idx,
            target: req.target.clone(),
            tick: req.tick,
            shape,
        }]);
        if !actions.is_empty() {
            doc.push_automation_actions(actions, t!("undo.edit_automation").as_ref(), before);
            doc.edit.pianoroll_view.base.dirty = true;
            changed = true;
        }
        ctx.data_mut(|d| d.remove::<SegmentPopupRequest>(request_id()));
    } else if shell_close {
        ctx.data_mut(|d| d.remove::<SegmentPopupRequest>(request_id()));
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use yinhe_types::{AutomationEvent, AutomationLane};

    fn doc_with_linear_segment() -> Document {
        let mut doc = Document::empty();
        let track = Arc::make_mut(&mut Arc::make_mut(&mut doc.data.model).tracks[1]);
        track.automation_lanes.push(AutomationLane {
            target: AutomationTarget::CC { controller: 7 },
            track: 1,
            events: vec![
                AutomationEvent {
                    id: 1,
                    tick: 0,
                    value: 0.0,
                    shape: SegmentShape::linear_curve(),
                },
                AutomationEvent {
                    id: 2,
                    tick: 240,
                    value: 1.0,
                    shape: SegmentShape::Step,
                },
            ],
        });
        doc
    }

    #[test]
    fn segment_popup_inserts_point_on_line_at_clicked_tick() {
        use egui_kittest::Harness;
        use egui_kittest::kittest::Queryable as _;
        struct St {
            doc: Document,
            changed: bool,
        }
        let doc = doc_with_linear_segment();
        let req = SegmentPopupRequest {
            doc_id: doc.doc_id,
            pos: egui::pos2(100.0, 100.0),
            opened_frame: 0,
            track_idx: 1,
            lane_idx: 0,
            target: AutomationTarget::CC { controller: 7 },
            tick: 0,
            insert_tick: 120,
        };
        let mut h = Harness::builder()
            .allow_missing_glyphs()
            .with_size(egui::vec2(480.0, 360.0))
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
        let label = t!("automation.insert_point").to_string();
        let item = h.get_by_label(label.as_str()).rect();
        crate::test_support::click_at(&mut h, item.center());
        assert!(h.state().changed, "点击插入新点应修改文档");
        let track = &h.state().doc.data.model.tracks[1];
        let lane = &track.automation_lanes[0];
        assert_eq!(lane.events.len(), 3, "应在两锚点之间新增一个事件");
        let mid = lane
            .events
            .iter()
            .find(|e| e.tick == 120)
            .expect("新事件应落在点击 tick");
        assert!(
            (mid.value - 0.5).abs() < 1e-4,
            "线上插点值应取插值: {}",
            mid.value
        );
        assert_eq!(h.state().doc.undo_past_len(), 1, "插点一次操作一条撤销");
        let other = h.state().doc.data.model.tracks[1].automation_lanes[0]
            .events
            .iter()
            .find(|e| e.tick == 240)
            .expect("旁观段终点保持不变");
        assert!((other.value - 1.0).abs() < 1e-6 && other.shape == SegmentShape::Step);
        assert!(h.state_mut().doc.undo());
        assert_eq!(
            h.state().doc.data.model.tracks[1].automation_lanes[0]
                .events
                .len(),
            2
        );
        assert!(h.state_mut().doc.redo());
        assert!(
            h.state().doc.data.model.tracks[1].automation_lanes[0]
                .events
                .iter()
                .any(|e| e.tick == 120)
        );
    }

    #[test]
    fn segment_popup_cancel_and_doc_switch_leave_history_empty() {
        use egui_kittest::Harness;
        struct St {
            doc: Document,
            changed: bool,
        }
        let doc = doc_with_linear_segment();
        let req = SegmentPopupRequest {
            doc_id: doc.doc_id,
            pos: egui::pos2(100.0, 100.0),
            opened_frame: 0,
            track_idx: 1,
            lane_idx: 0,
            target: AutomationTarget::CC { controller: 7 },
            tick: 0,
            insert_tick: 120,
        };
        let mut h = Harness::builder()
            .allow_missing_glyphs()
            .with_size(egui::vec2(480.0, 360.0))
            .build_ui_state(
                |ui, st: &mut St| {
                    st.changed |= show(ui.ctx(), &mut st.doc);
                },
                St {
                    doc,
                    changed: false,
                },
            );
        request(&h.ctx, req.clone());
        h.run();
        h.key_press(egui::Key::Escape);
        h.run();
        assert!(!h.state().changed);
        assert_eq!(h.state().doc.undo_past_len(), 0, "取消不应写历史");
        assert!(
            h.ctx
                .data(|d| d.get_temp::<SegmentPopupRequest>(request_id()))
                .is_none()
        );

        // 切文档：请求绑定旧 doc_id，新文档清理请求且不写历史。
        let mut other = Document::empty();
        request(&h.ctx, req);
        assert!(!show(&h.ctx, &mut other));
        assert_eq!(other.undo_past_len(), 0);
        assert!(
            h.ctx
                .data(|d| d.get_temp::<SegmentPopupRequest>(request_id()))
                .is_none()
        );
    }
}
