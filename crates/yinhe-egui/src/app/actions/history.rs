//! undo / redo / 历史跳转与统一的编辑收尾。

use crate::app::App;
use crate::widgets::toast::ToastKind;
use crate::widgets::toast::model::toast_text;
use yinhe_editor_core::document::Document;
use yinhe_editor_core::history::UndoAction;

impl App {
    /// Run an edit closure, recording an undo entry from the returned action
    /// and notifying audio afterwards.
    ///
    /// The closure receives `&mut Document` and should return
    /// `Some(UndoAction)` if it actually changed anything; on `None` no
    /// undo entry is pushed and audio is not notified.
    pub(crate) fn with_undo<F>(&mut self, label: &str, f: F)
    where
        F: FnOnce(&mut Document) -> Option<yinhe_editor_core::history::UndoAction>,
    {
        self.with_undo_result(label, |doc| f(doc).map(|action| (action, ())));
    }

    /// [`with_undo`] 的扩展：闭包除 undo action 外再返回一份数据，原样转发给调用方。
    pub(crate) fn with_undo_result<T, F>(&mut self, label: &str, f: F) -> Option<T>
    where
        F: FnOnce(&mut Document) -> Option<(yinhe_editor_core::history::UndoAction, T)>,
    {
        let idx = self.docs.workspace_mut().active_doc?;
        let before = self.docs.workspace_mut().documents[idx].capture_snapshot();
        let (action, extra) = f(&mut self.docs.workspace_mut().documents[idx])?;
        let notes_only = is_notes_only_action(&action);
        let doc = &mut self.docs.workspace_mut().documents[idx];
        doc.push_undo(action, label, before);
        doc.data.bump_revision();
        doc.edit.pianoroll_view.base.dirty = true;
        doc.edit.arrange_view.base.dirty = true;
        // 按实际 undo action 判断；AR 音符操作可能把自动化 delta 合并进 Composite。
        if notes_only {
            self.notify_notes_changed();
        } else {
            self.notify_audio_model_changed();
        }
        Some(extra)
    }

    /// 临时把选区替换为精确目标后执行命令，并在落 undo 前恢复原选区。
    ///
    /// 用于「右键未选音符」目标：命令只作用目标对象，undo 快照与旁观选区
    /// 记录/恢复的是操作前用户的原始选区，不会因为内部临时替换而污染。
    pub(crate) fn with_note_target_undo<T, F>(
        &mut self,
        label: &str,
        target_selection: yinhe_core::Selection,
        target_sel_rect: yinhe_editor_core::edit_state::SelRectState,
        f: F,
    ) -> Option<T>
    where
        F: FnOnce(&mut Document) -> Option<(UndoAction, T)>,
    {
        let idx = self.docs.workspace_mut().active_doc?;
        let doc = &mut self.docs.workspace_mut().documents[idx];
        let before = doc.capture_snapshot();
        let result = doc.with_selection_override(target_selection, target_sel_rect, |doc| f(doc));
        let (action, extra) = result?;
        let notes_only = is_notes_only_action(&action);
        let doc = &mut self.docs.workspace_mut().documents[idx];
        doc.push_undo(action, label, before);
        doc.data.bump_revision();
        doc.edit.pianoroll_view.base.dirty = true;
        doc.edit.arrange_view.base.dirty = true;
        if notes_only {
            self.notify_notes_changed();
        } else {
            self.notify_audio_model_changed();
        }
        Some(extra)
    }

    /// 在活跃文档的历史栈上执行一次状态变更，并统一处理模型/混音/音频同步。
    ///
    /// undo / redo / 点击历史行跳转共用，避免三份重复的收尾逻辑漂移。
    fn apply_history_change(&mut self, change: impl FnOnce(&mut Document) -> bool) -> bool {
        let Some(idx) = self.docs.workspace_mut().active_doc else {
            return false;
        };
        // 混音台参数被替换时需整体推回引擎（其余 undo 不受影响）。
        let before_mixer = self.docs.workspace_mut().documents[idx].mixer.clone();
        let changed = {
            let doc: &mut Document = &mut self.docs.workspace_mut().documents[idx];
            change(doc)
        };
        if changed {
            let doc = &mut self.docs.workspace_mut().documents[idx];
            doc.data.bump_revision();
            doc.edit.pianoroll_view.base.dirty = true;
            self.notify_audio_model_changed();
            // M/S undo/redo 只改了 track_overrides，不会触发音符重载；
            // 这里统一重发 skip mask，保证静音/独奏立即回到音频引擎。
            let skip = self.docs.workspace_mut().documents[idx].compute_skip_mask();
            if let Some(audio) = &self.audio.state.handle {
                audio.handle.set_skip_tracks(skip);
            }
            if self.docs.workspace_mut().documents[idx].mixer != before_mixer {
                self.push_mixer_state_to_engine(idx);
            }
        }
        changed
    }

    /// Restore the previous state on the active document's history stack.
    pub(crate) fn undo(&mut self) {
        // 未闭合区域草稿使用局部历史：不触碰工程历史，也不丢失当前图形。
        if let Some(idx) = self.docs.workspace().active_doc
            && self.docs.workspace().documents[idx]
                .edit
                .region_draft
                .is_some()
        {
            let changed = self.docs.workspace_mut().documents[idx].undo_region_draft();
            if changed {
                let doc = &mut self.docs.workspace_mut().documents[idx];
                doc.edit.pianoroll_view.base.dirty = true;
            }
            return;
        }
        let label = self
            .docs
            .workspace()
            .active_doc
            .and_then(|idx| self.docs.workspace().documents.get(idx))
            .and_then(|doc| doc.undo_labels().last().map(|s| (*s).to_owned()));
        if self.apply_history_change(|doc| doc.undo())
            && let Some(action) = label
        {
            self.platform.notifications.push(
                ToastKind::Info,
                toast_text!("toast.undo_done", action = action),
                "",
            );
        }
    }

    /// Re-apply the most recently undone state on the active document.
    pub(crate) fn redo(&mut self) {
        if let Some(idx) = self.docs.workspace().active_doc
            && self.docs.workspace().documents[idx]
                .edit
                .region_draft
                .is_some()
        {
            let changed = self.docs.workspace_mut().documents[idx].redo_region_draft();
            if changed {
                let doc = &mut self.docs.workspace_mut().documents[idx];
                doc.edit.pianoroll_view.base.dirty = true;
            }
            return;
        }
        let label = self
            .docs
            .workspace()
            .active_doc
            .and_then(|idx| self.docs.workspace().documents.get(idx))
            .and_then(|doc| doc.redo_labels().last().map(|s| (*s).to_owned()));
        if self.apply_history_change(|doc| doc.redo())
            && let Some(action) = label
        {
            self.platform.notifications.push(
                ToastKind::Info,
                toast_text!("toast.redo_done", action = action),
                "",
            );
        }
    }

    /// 点击历史行：跳到指定撤销栈长度，future 保留（新编辑才会覆盖）。
    pub(crate) fn jump_history_to(&mut self, target_past_len: usize) {
        self.apply_history_change(|doc| doc.jump_history_to(target_past_len));
    }
}

/// 从 undo action 中提取受影响的音符数量（O(action 规模)，不扫描工程）。
pub(crate) fn undo_action_note_count(action: &UndoAction) -> usize {
    match action {
        UndoAction::Notes(delta) => delta.before.len().max(delta.after.len()),
        UndoAction::Composite(actions) => actions.iter().map(undo_action_note_count).sum(),
        _ => 0,
    }
}

/// 撤销动作里的 MIRINAE 区域对象数量（用于对象删除/粘贴提示）。
pub(crate) fn undo_action_region_count(action: &UndoAction) -> usize {
    match action {
        UndoAction::Regions(delta) => delta.before.len().max(delta.after.len()),
        UndoAction::Composite(actions) => actions.iter().map(undo_action_region_count).sum(),
        _ => 0,
    }
}

/// 仅当 action 树中的每个叶子都只改音符时，才可跳过 automation 重建和 chase。
fn is_notes_only_action(action: &UndoAction) -> bool {
    match action {
        UndoAction::Notes(_)
        | UndoAction::MoveNotes { .. }
        | UndoAction::ArrangeMoveNotes { .. }
        | UndoAction::ResizeNotes { .. }
        | UndoAction::FlipNotes { .. } => true,
        UndoAction::Composite(actions) => {
            !actions.is_empty() && actions.iter().all(is_notes_only_action)
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::is_notes_only_action;
    use yinhe_editor_core::history::{AutomationDelta, UndoAction};

    #[test]
    fn notes_only_sync_accepts_note_actions_and_note_composites() {
        assert!(is_notes_only_action(&UndoAction::Composite(vec![
            UndoAction::MoveNotes {
                selection: Default::default(),
                delta_ticks: 1,
                delta_keys: 0,
            },
            UndoAction::Composite(vec![UndoAction::ResizeNotes {
                selection: Default::default(),
                side: yinhe_editor_core::ResizeSide::Right,
                delta_ticks: 1,
            }]),
        ])));
    }

    #[test]
    fn notes_only_sync_rejects_automation_and_mixed_composites() {
        let automation = UndoAction::Automation(AutomationDelta {
            track_idx: 0,
            lane_idx: 0,
            target: yinhe_types::AutomationTarget::Tempo,
            before: Vec::new(),
            after: Vec::new(),
        });
        assert!(!is_notes_only_action(&automation));
        assert!(!is_notes_only_action(&UndoAction::Composite(vec![
            UndoAction::Notes(yinhe_editor_core::history::NoteDelta {
                before: Vec::new(),
                after: Vec::new(),
            }),
            automation,
        ])));
        assert!(!is_notes_only_action(&UndoAction::Composite(Vec::new())));
    }

    #[test]
    fn arrange_delete_with_cc_uses_full_sync_classification() {
        let mut doc = yinhe_test_helpers::make_test_document();
        let track_idx = doc.data.model.notes[60]
            .iter()
            .next()
            .expect("测试文档应有音符")
            .track;
        doc.edit
            .selected
            .add_rect_track(0, 480, 60, 60, track_idx, track_idx);

        let action = doc
            .delete_selected_with_automation()
            .expect("选区内音符和 CC 应生成 action");
        let UndoAction::Composite(actions) = &action else {
            panic!("音符与 CC 应合并为复合 action");
        };
        assert!(actions.iter().any(|action| matches!(
            action,
            UndoAction::Automation(_) | UndoAction::AutomationLane { .. }
        )));
        assert!(!is_notes_only_action(&action));
    }
}
