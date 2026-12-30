//! 自动化事件编辑的共享收尾规则：lane 事件快照、delta undo 与复合 action 合并。
//!
//! 不依赖页面或控件：侧栏锚点编辑器与各弹层都通过 `Document` 上的这些方法
//! 记录编辑前/后状态，保证一次编辑只产生一条可撤销记录，且无变化不写历史。

use crate::document::Document;
use crate::history::{AutomationDelta, EditSnapshot, MixerAutomationDelta, UndoAction};
use yinhe_types::{AutomationEvent, AutomationTarget};

impl Document {
    /// 按 target 取 lane events 快照。
    ///
    /// `Tempo` 走 `conductor.tempo`，其他走 `track.automation_lanes`。
    pub fn snapshot_lane_events(
        &self,
        track_idx: u16,
        lane_idx: usize,
        target: &AutomationTarget,
    ) -> Vec<AutomationEvent> {
        if matches!(target, AutomationTarget::Tempo) {
            self.data.model.conductor.tempo.events.clone()
        } else {
            self.data
                .model
                .tracks
                .get(track_idx as usize)
                .and_then(|t| t.automation_lanes.get(lane_idx))
                .map(|l| l.events.clone())
                .unwrap_or_default()
        }
    }

    /// 按 target 取 MixerNode lane 的事件快照。
    pub fn snapshot_node_lane_events(
        &self,
        node: yinhe_types::ChannelId,
        lane_idx: usize,
        target: &AutomationTarget,
    ) -> Vec<AutomationEvent> {
        self.mixer
            .node(node)
            .and_then(|n| {
                n.automation
                    .iter()
                    .find(|l| &l.target == target)
                    .or_else(|| n.automation.get(lane_idx))
            })
            .map(|l| l.events.clone())
            .unwrap_or_default()
    }

    /// push 一个 MixerNode 自动化 delta undo entry。
    #[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
    pub fn push_node_automation_undo(
        &mut self,
        node: yinhe_types::ChannelId,
        lane_idx: usize,
        target: &AutomationTarget,
        before: Vec<AutomationEvent>,
        after: Vec<AutomationEvent>,
        label: &str,
        snapshot: EditSnapshot,
    ) {
        if before == after {
            return;
        }
        self.push_undo(
            UndoAction::MixerAutomation(MixerAutomationDelta {
                node,
                lane_idx,
                target: target.clone(),
                before,
                after,
            }),
            label,
            snapshot,
        );
    }

    /// push 一个 AutomationDelta undo entry。
    ///
    /// 比较 `before` / `after`，差异时构造 `UndoAction` push 到 `history`。
    /// `snapshot` 必须是编辑**前**捕获的界面状态快照。
    #[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
    pub fn push_automation_undo(
        &mut self,
        track_idx: u16,
        lane_idx: usize,
        target: &AutomationTarget,
        before: Vec<AutomationEvent>,
        after: Vec<AutomationEvent>,
        label: &str,
        snapshot: EditSnapshot,
    ) {
        if before == after {
            return;
        }
        self.push_undo(
            UndoAction::Automation(AutomationDelta {
                track_idx: track_idx as usize,
                lane_idx,
                target: target.clone(),
                before,
                after,
            }),
            label,
            snapshot,
        );
    }

    /// 把 `apply_automation_edits` 返回的 `UndoAction` 列表作为一个 undo entry push。
    ///
    /// 多个 action 用 `Composite` 合并，一次操作 = 一次 undo（避免逐个 undo）。
    /// 空列表不写历史；`snapshot` 必须是编辑**前**捕获的界面状态快照。
    pub fn push_automation_actions(
        &mut self,
        actions: Vec<UndoAction>,
        label: &str,
        snapshot: EditSnapshot,
    ) {
        if actions.is_empty() {
            return;
        }
        // len==1 时直接取唯一 action（不 unwrap：用 match 防御空迭代器）；否则 Composite 合并。
        let action = match actions.len() {
            1 => match actions.into_iter().next() {
                Some(a) => a,
                None => return,
            },
            _ => UndoAction::Composite(actions),
        };
        self.push_undo(action, label, snapshot);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::Document;

    fn doc_with_lane() -> Document {
        let mut doc = Document::empty();
        let track =
            std::sync::Arc::make_mut(&mut std::sync::Arc::make_mut(&mut doc.data.model).tracks[1]);
        track.automation_lanes.push(yinhe_types::AutomationLane {
            target: AutomationTarget::CC { controller: 7 },
            track: 1,
            events: vec![AutomationEvent {
                id: 1,
                tick: 0,
                value: 0.25,
                shape: yinhe_types::SegmentShape::Step,
            }],
        });
        doc
    }

    #[test]
    fn empty_actions_and_unchanged_lane_do_not_write_history() {
        let mut doc = doc_with_lane();
        let before = doc.capture_snapshot();
        doc.push_automation_actions(Vec::new(), "noop", before.clone());
        assert_eq!(doc.undo_past_len(), 0, "空 action 不应写历史");

        let snapshot = doc.snapshot_lane_events(1, 0, &AutomationTarget::CC { controller: 7 });
        doc.push_automation_undo(
            1,
            0,
            &AutomationTarget::CC { controller: 7 },
            snapshot.clone(),
            snapshot,
            "noop",
            before,
        );
        assert_eq!(doc.undo_past_len(), 0, "before==after 不应写历史");
    }

    #[test]
    fn composite_actions_commit_once_and_redo_roundtrips() {
        let mut doc = doc_with_lane();
        let target = AutomationTarget::CC { controller: 7 };
        let before = doc.capture_snapshot();
        let old = doc.snapshot_lane_events(1, 0, &target);
        let actions = doc.apply_automation_edits(vec![
            yinhe_types::AutomationEdit::Move {
                track_idx: 1,
                lane_idx: 0,
                target: target.clone(),
                old_tick: 0,
                new_tick: 10,
                new_value: 0.5,
            },
            yinhe_types::AutomationEdit::Move {
                track_idx: 1,
                lane_idx: 0,
                target: target.clone(),
                old_tick: 10,
                new_tick: 20,
                new_value: 0.75,
            },
        ]);
        doc.push_automation_actions(actions, "edit", before);
        assert_eq!(doc.undo_past_len(), 1, "多个 action 合并为一次撤销");
        assert!(
            doc.data.model.tracks[1].automation_lanes[0]
                .events
                .iter()
                .any(|e| e.tick == 20 && (e.value - 0.75).abs() < 1e-6)
        );
        assert!(doc.undo());
        assert_eq!(doc.snapshot_lane_events(1, 0, &target), old);
        assert!(doc.redo());
        assert!(
            doc.data.model.tracks[1].automation_lanes[0]
                .events
                .iter()
                .any(|e| e.tick == 20 && (e.value - 0.75).abs() < 1e-6)
        );
    }
}
