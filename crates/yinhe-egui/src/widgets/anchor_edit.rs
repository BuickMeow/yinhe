//! 自动化锚点 DragValue 的 focus/undo 生命周期管理。
//!
//! 侧栏锚点编辑器与右键弹层共用：focus 获得时记录 lane events 与界面快照，
//! focus 丢失时比较前后差异，经 `Document` 的自动化 undo 规则写入一条历史。

use eframe::egui;

use yinhe_editor_core::document::Document;
use yinhe_editor_core::history::EditSnapshot;
use yinhe_types::{AutomationEvent, AutomationTarget, ChannelId};

/// 构造绑定到当前控件作用域的 lane undo guard。
pub(crate) fn lane_guard(
    ui: &egui::Ui,
    key: &str,
    node: Option<ChannelId>,
    track_idx: u16,
    lane_idx: usize,
    target: &AutomationTarget,
) -> LaneUndoGuard {
    LaneUndoGuard::new(ui, key, node, track_idx, lane_idx, target)
}

/// DragValue 的 lane undo guard。
///
/// - [`LaneUndoGuard::gained`] 在 `resp.gained_focus()` 时调用，记录 lane events 快照
///   + 界面状态快照（`EditSnapshot`）
/// - [`LaneUndoGuard::lost`] 在 `resp.lost_focus()` 时调用，比较 after 与 before，
///   差异时 push undo entry
#[derive(Clone)]
pub(crate) struct LaneUndoGuard {
    focus_id: egui::Id,
    before_id: egui::Id,
    snapshot_id: egui::Id,
    doc_id_id: egui::Id,
    track_idx: u16,
    lane_idx: usize,
    target: AutomationTarget,
    node: Option<ChannelId>,
}

impl LaneUndoGuard {
    fn new(
        ui: &egui::Ui,
        key: &str,
        node: Option<ChannelId>,
        track_idx: u16,
        lane_idx: usize,
        target: &AutomationTarget,
    ) -> Self {
        Self {
            focus_id: ui.scope_id().with(key).with("focus"),
            before_id: ui.scope_id().with(key).with("before"),
            snapshot_id: ui.scope_id().with(key).with("snap"),
            doc_id_id: ui.scope_id().with(key).with("doc"),
            track_idx,
            lane_idx,
            target: target.clone(),
            node,
        }
    }

    /// 在 DragValue gained_focus 时调用：记录当前 lane events 快照 + 界面状态快照。
    pub(crate) fn gained(&self, ctx: &egui::Context, doc: &Document) {
        let before = match self.node {
            Some(node) => doc.snapshot_node_lane_events(node, self.lane_idx, &self.target),
            None => doc.snapshot_lane_events(self.track_idx, self.lane_idx, &self.target),
        };
        let snapshot = doc.capture_snapshot();
        ctx.data_mut(|d| {
            d.insert_temp(self.before_id, before);
            d.insert_temp(self.snapshot_id, snapshot);
            d.insert_temp(self.doc_id_id, doc.doc_id);
            d.insert_temp(self.focus_id, true);
        });
    }

    /// 在 DragValue lost_focus 时调用：比较 after 与 before，差异时 push undo。
    pub(crate) fn lost(&self, ctx: &egui::Context, doc: &mut Document, label: &str) {
        let before = ctx.data(|d| d.get_temp::<Vec<AutomationEvent>>(self.before_id));
        let same_doc = ctx
            .data(|d| d.get_temp::<u64>(self.doc_id_id))
            .is_some_and(|doc_id| doc_id == doc.doc_id);
        if same_doc && let Some(before) = before {
            let snapshot = ctx.data(|d| d.get_temp::<EditSnapshot>(self.snapshot_id));
            if let Some(snapshot) = snapshot {
                if let Some(node) = self.node {
                    let after = doc.snapshot_node_lane_events(node, self.lane_idx, &self.target);
                    doc.push_node_automation_undo(
                        node,
                        self.lane_idx,
                        &self.target,
                        before,
                        after,
                        label,
                        snapshot,
                    );
                } else {
                    let after =
                        doc.snapshot_lane_events(self.track_idx, self.lane_idx, &self.target);
                    doc.push_automation_undo(
                        self.track_idx,
                        self.lane_idx,
                        &self.target,
                        before,
                        after,
                        label,
                        snapshot,
                    );
                }
            }
        }
        ctx.data_mut(|d| {
            d.remove::<Vec<AutomationEvent>>(self.before_id);
            d.remove::<EditSnapshot>(self.snapshot_id);
            d.remove::<u64>(self.doc_id_id);
            d.remove::<bool>(self.focus_id);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::sync::Arc;

    fn doc_with_anchor(value: f32) -> Document {
        let mut doc = Document::empty();
        let track = Arc::make_mut(&mut Arc::make_mut(&mut doc.data.model).tracks[1]);
        track.automation_lanes.push(yinhe_types::AutomationLane {
            target: AutomationTarget::CC { controller: 7 },
            track: 1,
            events: vec![AutomationEvent {
                id: 1,
                tick: 0,
                value,
                shape: yinhe_types::SegmentShape::Step,
            }],
        });
        doc
    }

    fn set_value(doc: &mut Document, value: f32) {
        let model = Arc::make_mut(&mut doc.data.model);
        let track = Arc::make_mut(&mut model.tracks[1]);
        track.automation_lanes[0].events[0].value = value;
    }

    fn guard_from_ui() -> (LaneUndoGuard, egui::Context) {
        let captured = Rc::new(RefCell::new(None::<LaneUndoGuard>));
        let slot = captured.clone();
        let mut h = egui_kittest::Harness::builder().build_ui_state(
            move |ui, _: &mut ()| {
                if slot.borrow().is_none() {
                    *slot.borrow_mut() = Some(lane_guard(
                        ui,
                        "tick",
                        None,
                        1,
                        0,
                        &AutomationTarget::CC { controller: 7 },
                    ));
                }
            },
            (),
        );
        h.run();
        let guard = captured.borrow_mut().take().expect("guard");
        (guard, h.ctx.clone())
    }

    #[test]
    fn lost_skips_undo_when_document_identity_changed() {
        let (guard, ctx) = guard_from_ui();
        let doc_a = doc_with_anchor(0.5);
        let mut doc_b = doc_with_anchor(0.25);
        guard.gained(&ctx, &doc_a);
        guard.lost(&ctx, &mut doc_b, "edit");
        assert_eq!(
            doc_b.undo_past_len(),
            0,
            "切换文档后失焦不得把旧文档快照写入新文档历史"
        );
        assert!(
            (doc_b.data.model.tracks[1].automation_lanes[0].events[0].value - 0.25).abs() < 1e-6
        );

        let mut doc_c = doc_with_anchor(0.5);
        guard.gained(&ctx, &doc_c);
        set_value(&mut doc_c, 0.75);
        guard.lost(&ctx, &mut doc_c, "edit");
        assert_eq!(doc_c.undo_past_len(), 1, "同文档编辑失焦应写入一条撤销");
        assert!(doc_c.undo());
        assert!(
            (doc_c.data.model.tracks[1].automation_lanes[0].events[0].value - 0.5).abs() < 1e-6
        );
    }
}
