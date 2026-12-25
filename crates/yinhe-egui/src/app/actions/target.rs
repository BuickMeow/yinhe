//! 编辑动作的目标解析，确保菜单、快捷键与浮动工具条使用同一优先级。

use crate::app::App;
use yinhe_editor_core::EditState;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum EditTarget {
    /// AR 主框选中音符和自动化事件，动作必须保持联合语义。
    ArSelection,
    AutomationAnchors,
    AudioClips,
    Notes,
    None,
}

impl App {
    pub(super) fn selection_edit_target(&self) -> EditTarget {
        let Some(idx) = self.docs.workspace().active_doc else {
            return EditTarget::None;
        };
        let edit = &self.docs.workspace().documents[idx].edit;
        resolve_edit_target(edit, self.has_selected_automation_anchors())
    }
}

fn resolve_edit_target(edit: &EditState, automation_anchors: bool) -> EditTarget {
    let has_ar_box = !edit.arr_sel_rect.is_empty() || !edit.chan_ar_sel.is_empty();
    let has_pr_box = !edit.sel_rect.rects.is_empty();
    let has_ar_automation = edit
        .selected
        .automation_member_count()
        .is_some_and(|count| count > 0);

    let has_regions = edit.selected.has_region_members();
    // AR 自动化成员是 AR 专属状态；PR 与 AR 选框互斥。共享音符 Selection
    // 不能单独说明视图来源，空的旧 AR 框也不能压过锚点或新音频选区。
    if !has_pr_box && has_ar_automation {
        EditTarget::ArSelection
    } else if automation_anchors {
        EditTarget::AutomationAnchors
    } else if !edit.selected_audio_clips.is_empty() {
        EditTarget::AudioClips
    } else if !has_pr_box && has_ar_box && (!edit.selected.is_empty() || has_regions) {
        EditTarget::ArSelection
    } else if !edit.selected.is_empty() || has_regions {
        EditTarget::Notes
    } else {
        EditTarget::None
    }
}

#[cfg(test)]
mod tests {
    use super::{EditTarget, resolve_edit_target};
    use yinhe_editor_core::EditState;
    use yinhe_editor_core::edit_state::ChanSelRect;
    use yinhe_types::AnchorSelRect;

    fn edit_with_notes() -> EditState {
        let mut edit = EditState::default();
        edit.selected.add_rect_track(0, 480, 0, 127, 0, 0);
        edit
    }

    /// 优先级本身独立测试，避免目标组合变化时意外改写 AR 联合选择。
    #[test]
    fn ar_boxes_and_explicit_automation_members_route_jointly() {
        let mut edit = edit_with_notes();
        edit.arr_sel_rect.push((0.0, 480.0, 0, 0));
        assert_eq!(resolve_edit_target(&edit, false), EditTarget::ArSelection);

        edit.arr_sel_rect.clear();
        edit.chan_ar_sel.push(ChanSelRect {
            t_start: 0.0,
            t_end: 480.0,
            tracks: vec![0],
        });
        assert_eq!(resolve_edit_target(&edit, false), EditTarget::ArSelection);

        edit.chan_ar_sel.clear();
        edit.selected.set_automation_members([9]);
        assert_eq!(resolve_edit_target(&edit, false), EditTarget::ArSelection);
    }

    #[test]
    fn automation_anchor_selection_precedes_audio_and_notes() {
        let mut edit = edit_with_notes();
        edit.arr_sel_rect.push((0.0, 480.0, 0, 0));
        edit.selected_audio_clips.insert((0, 999));
        let panel = &mut edit.controller_panels[0];
        panel.show_velocity = false;
        panel.anchor_sel_rects.push(AnchorSelRect::default());
        assert_eq!(
            resolve_edit_target(&edit, true),
            EditTarget::AutomationAnchors
        );
    }

    #[test]
    fn stale_audio_selection_blocks_note_fallback() {
        let mut edit = edit_with_notes();
        edit.selected_audio_clips.insert((0, 999));
        assert_eq!(resolve_edit_target(&edit, false), EditTarget::AudioClips);

        // 一次点选音频可能与旧 AR 视觉框共存；音频选择必须胜出。
        edit.arr_sel_rect.push((0.0, 480.0, 0, 0));
        assert_eq!(resolve_edit_target(&edit, false), EditTarget::AudioClips);
    }

    #[test]
    fn pr_region_only_selection_routes_to_notes_target() {
        let mut edit = EditState::default();
        edit.selected.set_region_members([yinhe_types::RegionId(3)]);
        assert_eq!(resolve_edit_target(&edit, false), EditTarget::Notes);
        // AR 选框存在时仍按 AR 联合目标处理，避免把 AR 区域选择改道到 PR。
        edit.arr_sel_rect.push((0.0, 480.0, 0, 0));
        assert_eq!(resolve_edit_target(&edit, false), EditTarget::ArSelection);
    }

    #[test]
    fn pr_box_prevents_ar_fallback_and_empty_selection_is_noop() {
        let mut edit = edit_with_notes();
        edit.arr_sel_rect.push((0.0, 480.0, 0, 0));
        edit.sel_rect.rects.push((0.0, 480.0, 0, 127));
        edit.selected.set_automation_members([9]);
        assert_eq!(resolve_edit_target(&edit, false), EditTarget::Notes);

        assert_eq!(
            resolve_edit_target(&EditState::default(), false),
            EditTarget::None
        );
    }
}
