//! 编辑动作的目标解析，确保菜单、快捷键与浮动工具条使用同一优先级。

use crate::app::App;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum EditTarget {
    /// AR 主框选中音符和自动化事件，动作必须保持联合语义。
    ArSelection,
    AutomationAnchors,
    AudioClips,
    Notes,
}

impl App {
    pub(super) fn selection_edit_target(&self) -> EditTarget {
        let audio = self.workspace.active_doc.is_some_and(|idx| {
            !self.workspace.documents[idx]
                .edit
                .selected_audio_clips
                .is_empty()
        });
        resolve_edit_target(
            self.has_selected_ar_automation(),
            self.has_selected_automation_anchors(),
            audio,
        )
    }
}

fn resolve_edit_target(ar_auto: bool, anchors: bool, audio: bool) -> EditTarget {
    if ar_auto {
        EditTarget::ArSelection
    } else if anchors {
        EditTarget::AutomationAnchors
    } else if audio {
        EditTarget::AudioClips
    } else {
        EditTarget::Notes
    }
}

#[cfg(test)]
mod tests {
    use super::{EditTarget, resolve_edit_target};

    /// 优先级本身独立测试，避免目标组合变化时意外改写 AR 联合选择。
    #[test]
    fn ar_joint_selection_precedes_other_targets() {
        assert_eq!(
            resolve_edit_target(true, true, true),
            EditTarget::ArSelection
        );
    }

    #[test]
    fn automation_anchor_selection_precedes_audio_and_notes() {
        assert_eq!(
            resolve_edit_target(false, true, true),
            EditTarget::AutomationAnchors
        );
        assert_eq!(
            resolve_edit_target(false, true, false),
            EditTarget::AutomationAnchors
        );
    }

    #[test]
    fn any_audio_selection_blocks_note_fallback() {
        assert_eq!(
            resolve_edit_target(false, false, true),
            EditTarget::AudioClips
        );
        assert_eq!(resolve_edit_target(false, false, false), EditTarget::Notes);
    }
}
