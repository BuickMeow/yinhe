//! 全选、仅选音符、选择筛选。

use crate::app::{App, AutomationFocus};
use yinhe_types::{AnchorSelRect, AutomationTarget};

impl App {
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

    /// AR 全选：当前有效范围内可编辑的音符与自动化对象。
    pub(crate) fn select_all_ar_objects(&mut self) {
        let Some(idx) = self.docs.workspace_mut().active_doc else {
            return;
        };
        let doc = &mut self.docs.workspace_mut().documents[idx];
        // select_all_ar 内部会同步设置 doc.edit.arr_sel_rect（AR 选框）。
        doc.select_all_ar();
        doc.data.bump_revision();
        doc.edit.pianoroll_view.base.dirty = true;
        doc.edit.arrange_view.base.dirty = true;
    }

    /// AM 全选：只选中当前聚焦的自动化目标（PR 面板或 AR lane）里的全部锚点。
    ///
    /// 只创建覆盖该 lane 事件 tick 范围的选框（`value_range = None` 全值域），
    /// 不逐锚点物化，也不动音符 / 其它自动化面板。
    pub(crate) fn select_all_automation_anchors(&mut self) {
        let Some(focus) = self.automation_focus.clone() else {
            return;
        };
        let Some(idx) = self.docs.workspace_mut().active_doc else {
            return;
        };
        let doc = &mut self.docs.workspace_mut().documents[idx];

        let (bounds, panel_kind) = match &focus {
            AutomationFocus::Pr { index, target } => {
                let Some(panel) = doc.edit.controller_panels.get(*index) else {
                    return;
                };
                if panel.show_velocity || panel.selected_target != *target {
                    return;
                }
                let track_idx = if *target == AutomationTarget::Tempo {
                    None
                } else {
                    doc.edit.main_track()
                };
                let bounds = lane_tick_bounds(doc, track_idx, target);
                (bounds, PanelKind::Pr(*index))
            }
            AutomationFocus::Ar { track, target } => {
                if !doc
                    .edit
                    .arr_am_views
                    .contains_key(&(*track, target.clone()))
                {
                    return;
                }
                let track_idx = if *target == AutomationTarget::Tempo {
                    None
                } else {
                    Some(*track)
                };
                let bounds = lane_tick_bounds(doc, track_idx, target);
                (
                    bounds,
                    PanelKind::Ar {
                        track: *track,
                        target: target.clone(),
                    },
                )
            }
        };
        let Some((tick_start, tick_end)) = bounds else {
            return;
        };

        // 全选只改编辑选区：不进 undo、不置脏文档。
        doc.edit.selected.clear();
        doc.edit.sel_rect.clear();
        doc.edit.arr_sel_rect.clear();
        doc.edit.chan_ar_sel.clear();
        doc.edit.selected_audio_clips.clear();
        clear_all_anchor_selections(&mut doc.edit);

        let rect = AnchorSelRect {
            tick_start,
            tick_end,
            value_range: None,
            include_tick_end: true,
        };
        let panel = match panel_kind {
            PanelKind::Pr(index) => doc.edit.controller_panels.get_mut(index),
            PanelKind::Ar { track, target } => doc.edit.arr_am_views.get_mut(&(track, target)),
        };
        let Some(panel) = panel else {
            return;
        };
        panel.anchor_sel_rects = vec![rect];
        panel.anchor_members = None;
        panel.materialized_anchor_rects = 0;
        panel.dirty = true;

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

enum PanelKind {
    Pr(usize),
    Ar {
        track: u16,
        target: AutomationTarget,
    },
}

/// 当前 target 对应 lane 的事件 tick 范围；无事件返回 `None`。
fn lane_tick_bounds(
    doc: &yinhe_editor_core::document::Document,
    track_idx: Option<u16>,
    target: &AutomationTarget,
) -> Option<(f64, f64)> {
    let events = if *target == AutomationTarget::Tempo {
        doc.data.model.conductor.tempo.events.as_slice()
    } else {
        let track = doc.data.model.tracks.get(track_idx? as usize)?;
        track
            .automation_lanes
            .iter()
            .find(|lane| lane.target == *target)?
            .events
            .as_slice()
    };
    let mut iter = events.iter().map(|event| event.tick);
    let first = iter.next()?;
    let (mut lo, mut hi) = (first, first);
    for tick in iter {
        lo = lo.min(tick);
        hi = hi.max(tick);
    }
    Some((f64::from(lo), f64::from(hi)))
}

fn clear_all_anchor_selections(edit: &mut yinhe_editor_core::EditState) {
    for panel in edit
        .controller_panels
        .iter_mut()
        .chain(edit.arr_am_views.values_mut())
    {
        if !panel.anchor_sel_rects.is_empty() || panel.anchor_members.is_some() {
            panel.clear_anchor_selection();
            panel.materialized_anchor_rects = 0;
            panel.dirty = true;
        }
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
