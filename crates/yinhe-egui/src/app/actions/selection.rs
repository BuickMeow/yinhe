//! 全选、仅选音符、选择筛选。

use crate::app::App;

impl App {
    /// Select all notes — PR or AR depending on the focused view.
    /// Arrange 模式下底部同时显示 PR 时，以鼠标所在视图为准。
    pub(crate) fn select_all(&mut self) {
        let Some(idx) = self.docs.workspace_mut().active_doc else {
            return;
        };
        let is_pr = self.view_focus == crate::app::ViewFocus::Pianoroll;
        if is_pr {
            self.docs.workspace_mut().documents[idx].select_all_pr();
        } else {
            // select_all_ar 内部会同步设置 doc.edit.arr_sel_rect（AR 选框）。
            self.docs.workspace_mut().documents[idx].select_all_ar();
        }
        self.docs.workspace_mut().documents[idx]
            .data
            .bump_revision();
        self.docs.workspace_mut().documents[idx]
            .edit
            .pianoroll_view
            .base
            .dirty = true;
        self.docs.workspace_mut().documents[idx]
            .edit
            .arrange_view
            .base
            .dirty = true;
    }

    /// 「仅选择音符」：清除所有自动化锚点选择（PR 面板 + AR 展开 lane），
    /// 只保留音符选框。
    pub(crate) fn select_notes_only(&mut self) {
        let Some(idx) = self.docs.workspace_mut().active_doc else {
            return;
        };
        let doc = &mut self.docs.workspace_mut().documents[idx];
        retain_notes_only(&mut doc.edit);
    }

    /// PR 全选（不依赖当前焦点视图，供 PR 右键菜单显式调用）。
    pub(crate) fn select_all_pr_notes(&mut self) {
        let Some(idx) = self.docs.workspace_mut().active_doc else {
            return;
        };
        let doc = &mut self.docs.workspace_mut().documents[idx];
        doc.select_all_pr();
        doc.data.bump_revision();
        doc.edit.pianoroll_view.base.dirty = true;
        doc.edit.arrange_view.base.dirty = true;
    }

    /// 打开选择筛选对话框（从当前选区/筛选初始化）。
    pub(crate) fn open_filter_dialog(&mut self) {
        let Some(idx) = self.docs.workspace_mut().active_doc else {
            return;
        };
        let doc = &self.docs.workspace_mut().documents[idx];
        self.dialogs
            .filter
            .open(&doc.edit.selected, &doc.data.model);
    }

    /// 应用筛选：写属性边界（选框矩形保持不动）。
    pub(crate) fn apply_filter_dialog(&mut self) {
        let Some(idx) = self.docs.workspace_mut().active_doc else {
            return;
        };
        let doc = &mut self.docs.workspace_mut().documents[idx];
        doc.edit.selected.filter = self.dialogs.filter.build_filter();
        doc.edit.pianoroll_view.base.dirty = true;
        doc.edit.arrange_view.base.dirty = true;
    }

    /// 清除筛选边界（保留选框与已收窄的空间范围）。
    pub(crate) fn clear_filter(&mut self) {
        let Some(idx) = self.docs.workspace_mut().active_doc else {
            return;
        };
        let doc = &mut self.docs.workspace_mut().documents[idx];
        doc.edit.selected.filter = Default::default();
        doc.edit.pianoroll_view.base.dirty = true;
        doc.edit.arrange_view.base.dirty = true;
    }
}

/// 主框选与面板选区独立，清除时也要覆盖 AR 全选使用的纯矩形态。
fn retain_notes_only(edit: &mut yinhe_editor_core::EditState) {
    let mut changed = false;
    for panel in edit
        .controller_panels
        .iter_mut()
        .chain(edit.arr_am_views.values_mut())
    {
        if !panel.anchor_sel_rects.is_empty() || panel.anchor_members.is_some() {
            panel.anchor_sel_rects.clear();
            panel.anchor_members = None;
            panel.materialized_anchor_rects = 0;
            panel.dirty = true;
            changed = true;
        }
    }
    if !edit.selected.is_empty() || edit.selected.has_explicit_automation_members() {
        edit.selected.clear_automation_selection();
        changed = true;
    }
    if changed {
        edit.pianoroll_view.base.dirty = true;
        edit.arrange_view.base.dirty = true;
    }
}

#[cfg(test)]
mod tests {
    use super::retain_notes_only;

    #[test]
    fn notes_only_after_ar_select_all_never_reselects_existing_cc() {
        let mut doc = yinhe_test_helpers::make_test_document();
        let track = doc.data.model.notes[60]
            .iter()
            .next()
            .expect("主旋律")
            .track;
        doc.select_all_ar();
        assert!(!doc.edit.selected.has_explicit_automation_members());
        let cc = &doc.data.model.tracks[track as usize].automation_lanes[0];
        assert!(
            doc.edit
                .selected
                .accepts_automation_event(track, &cc.target, &cc.events[0])
        );
        retain_notes_only(&mut doc.edit);
        assert!(
            !doc.edit
                .selected
                .accepts_automation_event(track, &cc.target, &cc.events[0])
        );
        assert!(!doc.edit.selected.is_empty());
    }
}
