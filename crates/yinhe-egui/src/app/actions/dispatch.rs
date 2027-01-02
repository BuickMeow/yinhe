//! 编辑 / 选择 / 上下文动作的统一分发。

use rust_i18n::t;

use crate::app::App;

impl App {
    /// 上下文动作（右键菜单可达，用户可自行分配快捷键）。
    ///
    /// 这些动作不在 `EditAction` 里：它们作用的对象是「当前选中的轨道 / 音频片段 /
    /// 光标位置」，而不是音符选区，硬塞进 `EditAction` 会让分发语义变糊。
    /// 键盘和右键菜单都调用这一个入口，保证两边行为一致。
    ///
    /// 返回是否真的执行了（`false` = 当前上下文不适用，例如没选中轨道）。
    pub(crate) fn handle_context_action(&mut self, action_id: &str, ctx: &egui::Context) -> bool {
        use yinhe_editor_core::shortcuts as sc;
        if !self.command_target(ctx).is_editor() {
            return false;
        }
        let Some(idx) = self.docs.workspace_mut().active_doc else {
            return false;
        };
        match action_id {
            sc::ACTION_TRACK_ADD_BELOW | sc::ACTION_TRACK_ADD_ABOVE => {
                let doc = &mut self.docs.workspace_mut().documents[idx];
                // 「下方」= 当前选中轨之后；「上方」= 之前。
                let after = doc.edit.track_selected.iter().min().copied();
                let last = doc.data.model.tracks.len().saturating_sub(1);
                let after_idx = match (action_id, after) {
                    (sc::ACTION_TRACK_ADD_ABOVE, Some(i)) => i.saturating_sub(1) as usize,
                    (_, Some(i)) => i as usize,
                    (_, None) => last,
                };
                let before = doc.capture_snapshot();
                if let Some(undo) = doc.add_track(after_idx) {
                    doc.push_undo(undo, t!("undo.add_track").as_ref(), before);
                }
                self.notify_audio_model_changed();
                true
            }
            sc::ACTION_TRACK_MOVE_UP | sc::ACTION_TRACK_MOVE_DOWN => {
                let doc = &mut self.docs.workspace_mut().documents[idx];
                let Some(&sel) = doc.edit.track_selected.iter().min() else {
                    return false;
                };
                let idx = sel as usize;
                let label = if action_id == sc::ACTION_TRACK_MOVE_UP {
                    t!("undo.move_track_up")
                } else {
                    t!("undo.move_track_down")
                };
                let target = if action_id == sc::ACTION_TRACK_MOVE_UP {
                    idx.checked_sub(1)
                } else {
                    Some(idx + 1).filter(|&n| n < doc.data.model.tracks.len())
                };
                let Some(target) = target else {
                    return false;
                };
                let before = doc.capture_snapshot();
                if let Some(undo) = doc.move_track(idx, target) {
                    doc.push_undo(undo, label.as_ref(), before);
                }
                self.notify_audio_model_changed();
                true
            }
            sc::ACTION_TRACK_GROUP => {
                let doc = &mut self.docs.workspace_mut().documents[idx];
                if doc.edit.track_selected.is_empty() {
                    return false;
                }
                let mut indices: Vec<usize> = doc
                    .edit
                    .track_selected
                    .iter()
                    .map(|&t| t as usize)
                    .collect();
                indices.sort_unstable();
                let before = doc.capture_snapshot();
                if let Some(undo) = doc.group_tracks_reordered(&indices) {
                    doc.push_undo(undo, t!("undo.group_folder").as_ref(), before);
                }
                self.notify_audio_model_changed();
                true
            }
            sc::ACTION_TRACK_DELETE => {
                let doc = &mut self.docs.workspace_mut().documents[idx];
                let Some(&sel) = doc.edit.track_selected.iter().min() else {
                    return false;
                };
                let before = doc.capture_snapshot();
                if let Some(undo) = doc.remove_track(sel as usize) {
                    doc.push_undo(undo, t!("undo.remove_track").as_ref(), before);
                }
                self.notify_audio_model_changed();
                true
            }
            sc::ACTION_TRACK_PROPERTIES => {
                let doc = &mut self.docs.workspace_mut().documents[idx];
                if doc.edit.track_selected.is_empty() {
                    return false;
                }
                self.layout.right_tab = Some(crate::panel_state::RightTab::Info);
                self.layout.info_content = Some(crate::panel_state::InfoContent::Track);
                true
            }
            sc::ACTION_ADD_AUTOMATION => {
                // 需要用户挑参数：记下请求，由主循环（有 `ui.ctx()`）打开选择器。
                let doc = &mut self.docs.workspace_mut().documents[idx];
                let Some(&sel) = doc.edit.track_selected.iter().min() else {
                    return false;
                };
                self.dialogs.pending_automation_picker = Some(sel as usize);
                true
            }
            sc::ACTION_DELETE_AUTOMATION => {
                let doc = &mut self.docs.workspace_mut().documents[idx];
                let tempo_selected = doc.edit.track_cache.conductor_idx.is_some_and(|ci| {
                    doc.edit
                        .arr_am_selected
                        .contains(&(ci, yinhe_types::AutomationTarget::Tempo))
                });
                let lanes = automation_lanes_to_delete(doc);
                if lanes.is_empty() && !tempo_selected {
                    return false;
                }
                let before = doc.capture_snapshot();
                let mut actions = Vec::new();
                if tempo_selected && let Some(undo) = doc.delete_tempo_automation() {
                    actions.push(undo);
                }
                for (track_idx, lane_idx) in lanes {
                    if let Some(undo) = doc.remove_automation_lane(track_idx, lane_idx) {
                        actions.push(undo);
                    }
                }
                if actions.is_empty() {
                    return false;
                }
                // 删除后 lane 下标整体前移，清理已失效的 AM 行选择。
                doc.edit.arr_am_selected.clear();
                let action = if actions.len() == 1 {
                    actions.remove(0)
                } else {
                    yinhe_editor_core::history::UndoAction::Composite(actions)
                };
                doc.push_undo(action, t!("undo.delete_automation_lane").as_ref(), before);
                self.notify_audio_model_changed();
                true
            }
            sc::ACTION_AUDIO_DELETE => self.delete_selected_audio_clips(),
            sc::ACTION_INSERT_MARKER => {
                self.insert_marker_at_cursor();
                true
            }
            sc::ACTION_DELETE_MARKER => {
                let doc = &mut self.docs.workspace_mut().documents[idx];
                let Some(tick) = doc.edit.cursor_tick.map(|t| t.max(0.0) as u32) else {
                    return false;
                };
                let has = doc
                    .data
                    .model
                    .conductor
                    .markers
                    .iter()
                    .any(|m| m.tick == tick);
                if !has {
                    return false;
                }
                doc.delete_marker_with_undo(tick, t!("undo.delete_marker_event").as_ref());
                true
            }
            // 其余音频片段操作（分割/复制/反向/归一化/增益）需要指针位置或片段
            // 上下文，只在右键菜单里提供；这里不猜测用户意图。
            _ => false,
        }
    }

    /// 处理编辑动作（键盘 / 自绘菜单 / 原生菜单 / 图钉与时间线菜单共用）。
    ///
    /// 先按统一命令目标判定：
    /// - 文本输入 / 快捷键录制 / 模态弹窗：命令归输入控件或弹窗内部，直接忽略；
    /// - PR：只作用于 PR 音符与 PR 选区；
    /// - AR：只作用于 AR 联合选区 / 音频片段；
    /// - AM：只作用于自动化锚点，绝不回退到音符；
    /// - `None`：除全局 undo/redo 外不执行，绝不默认落到 AR/PR。
    pub(crate) fn handle_edit_action(
        &mut self,
        action: crate::edit_action::EditAction,
        ctx: &egui::Context,
    ) {
        use crate::app::input_target::CommandTarget;
        use crate::edit_action::EditAction as A;
        let target = self.command_target(ctx);
        if target.blocks_application_commands() {
            return;
        }
        match action {
            A::Undo => {
                self.undo();
                return;
            }
            A::Redo => {
                self.redo();
                return;
            }
            A::Deselect => {
                self.cancel_selection();
                return;
            }
            // OR 始终作用于全曲，不依赖当前焦点视图或选区；菜单、原生菜单、
            // 工具栏和快捷键共用这一入口，打开分析弹窗。
            A::OverlapRemover => {
                self.open_overlap_remover_dialog(ctx);
                return;
            }
            _ => {}
        }
        match target {
            CommandTarget::Pianoroll => self.handle_pr_edit_action(action, ctx),
            CommandTarget::Arrange => self.handle_arrange_edit_action(action, ctx),
            CommandTarget::Automation => self.handle_automation_edit_action(action),
            CommandTarget::None => {}
            CommandTarget::TextInput | CommandTarget::ShortcutRecorder | CommandTarget::Modal => {}
        }
    }

    /// PR 目标：编辑动作只作用于 PR 音符选区。
    fn handle_pr_edit_action(
        &mut self,
        action: crate::edit_action::EditAction,
        ctx: &egui::Context,
    ) {
        use crate::edit_action::EditAction as A;
        match action {
            A::Cut => self.cut_selected_notes_only(),
            A::Copy => self.copy_selected_notes_only(),
            A::Paste => self.paste_clipboard(),
            A::PasteAtOriginal => {
                self.paste_clipboard_with_mode(yinhe_editor_core::clipboard::PasteMode::AtOriginal)
            }
            A::PasteFlipped => {
                self.paste_clipboard_with_mode(yinhe_editor_core::clipboard::PasteMode::Flipped)
            }
            A::SelectAll => self.select_all_pr_notes(ctx),
            A::SelectNotesOnly => self.select_notes_only(),
            A::FilterSelection => self.open_filter_dialog(),
            A::Duplicate => self.duplicate_selected_notes(),
            A::Delete => self.delete_selected_notes(),
            A::TransposeUp => self.transpose_selected_notes(12),
            A::TransposeDown => self.transpose_selected_notes(-12),
            A::LengthDouble => self.scale_selected_length(2, 1),
            A::LengthHalf => self.scale_selected_length(1, 2),
            A::FlipHorizontal => self.flip_selected_notes(yinhe_editor_core::FlipAxis::Horizontal),
            A::FlipVertical => self.flip_selected_notes(yinhe_editor_core::FlipAxis::Vertical),
            A::Humanize => self.open_humanize_dialog(ctx),
            A::FillGaps => self.fill_gaps_selected_notes(),
            A::MergeNotes => self.merge_selected_notes(),
            A::GridSplit => self.grid_split_pr_selection(),
            A::RiffTask => {
                self.start_precision_task_from_selection(ctx, crate::edit_hud::PrecisionKind::Riff)
            }
            A::WarpTask => {
                self.start_precision_task_from_selection(ctx, crate::edit_hud::PrecisionKind::Warp)
            }
            A::QuantizeNotes => self
                .start_precision_task_from_selection(ctx, crate::edit_hud::PrecisionKind::Quantize),
            A::SplitNotes => {
                self.start_precision_task_from_selection(ctx, crate::edit_hud::PrecisionKind::Split)
            }
            A::RasterizeRegions => self.rasterize_selected_regions(),
            A::MirrorCopyHorizontal => {
                self.mirror_copy_selected_objects(yinhe_editor_core::FlipAxis::Horizontal)
            }
            A::MirrorCopyVertical => {
                self.mirror_copy_selected_objects(yinhe_editor_core::FlipAxis::Vertical)
            }
            A::Undo | A::Redo | A::Deselect | A::OverlapRemover => {}
        }
    }

    /// AR 目标：保持 AR 主框选对音符 / 自动化事件 / 音频片段的联合语义。
    fn handle_arrange_edit_action(
        &mut self,
        action: crate::edit_action::EditAction,
        ctx: &egui::Context,
    ) {
        use crate::edit_action::EditAction as A;
        use crate::widgets::selection_actions::SelectionAction as S;
        match action {
            A::Cut => self.cut_selection(),
            A::Copy => self.copy_selection(),
            A::Paste => self.paste_clipboard(),
            A::PasteAtOriginal => {
                self.paste_clipboard_with_mode(yinhe_editor_core::clipboard::PasteMode::AtOriginal)
            }
            A::PasteFlipped => {
                self.paste_clipboard_with_mode(yinhe_editor_core::clipboard::PasteMode::Flipped)
            }
            A::SelectAll => self.select_all_ar_objects(),
            A::SelectNotesOnly => self.select_notes_only(),
            A::FilterSelection => self.open_filter_dialog(),
            A::Duplicate => self.handle_selection_action(S::Duplicate, ctx),
            A::Delete => self.handle_selection_action(S::Delete, ctx),
            A::TransposeUp => self.handle_selection_action(S::TransposeUp, ctx),
            A::TransposeDown => self.handle_selection_action(S::TransposeDown, ctx),
            A::LengthDouble => self.handle_selection_action(S::LengthDouble, ctx),
            A::LengthHalf => self.handle_selection_action(S::LengthHalf, ctx),
            A::FlipHorizontal => self.handle_selection_action(S::FlipHorizontal, ctx),
            A::FlipVertical => self.handle_selection_action(S::FlipVertical, ctx),
            A::Humanize => self.handle_selection_action(S::Humanize, ctx),
            A::FillGaps => self.handle_selection_action(S::FillGaps, ctx),
            A::MergeNotes => self.handle_selection_action(S::MergeNotes, ctx),
            A::GridSplit => self.handle_selection_action(S::GridConfirm, ctx),
            A::RiffTask | A::WarpTask | A::QuantizeNotes | A::SplitNotes => {}
            A::RasterizeRegions => self.rasterize_selected_regions(),
            A::MirrorCopyHorizontal => {
                self.mirror_copy_selected_objects(yinhe_editor_core::FlipAxis::Horizontal)
            }
            A::MirrorCopyVertical => {
                self.mirror_copy_selected_objects(yinhe_editor_core::FlipAxis::Vertical)
            }
            A::Undo | A::Redo | A::Deselect | A::OverlapRemover => {}
        }
    }

    /// AM 目标：只操作自动化锚点，不支持的动作保持 no-op，绝不回退到音符。
    fn handle_automation_edit_action(&mut self, action: crate::edit_action::EditAction) {
        use crate::edit_action::EditAction as A;
        match action {
            A::Cut => self.cut_automation_anchors(),
            A::Copy => self.copy_automation_anchors(),
            A::Paste => self.paste_clipboard(),
            A::PasteAtOriginal => {
                self.paste_clipboard_with_mode(yinhe_editor_core::clipboard::PasteMode::AtOriginal)
            }
            A::PasteFlipped => {
                self.paste_clipboard_with_mode(yinhe_editor_core::clipboard::PasteMode::Flipped)
            }
            A::SelectAll => self.select_all_automation_anchors(),
            A::SelectNotesOnly => self.select_notes_only(),
            A::FilterSelection => self.open_filter_dialog(),
            A::Delete => self.delete_automation_anchors(),
            A::Duplicate => self.duplicate_automation_anchors(),
            A::LengthDouble => self.stretch_automation_anchors(2, 1),
            A::LengthHalf => self.stretch_automation_anchors(1, 2),
            A::FlipHorizontal => self.flip_automation_anchors_horizontal(),
            A::Undo | A::Redo | A::Deselect => {}
            // 音符专用动作在 AM 目标下不得作用到其它对象。
            A::TransposeUp
            | A::TransposeDown
            | A::FlipVertical
            | A::Humanize
            | A::FillGaps
            | A::MergeNotes
            | A::GridSplit
            | A::RiffTask
            | A::WarpTask
            | A::QuantizeNotes
            | A::SplitNotes
            | A::RasterizeRegions
            | A::MirrorCopyHorizontal
            | A::MirrorCopyVertical
            | A::OverlapRemover => {}
        }
    }

    /// 处理选择动作（transport bar 选择按钮 / PR 浮动工具条共用）。
    ///
    /// 有自动化锚点选中时，删除/重复/变速/水平翻转作用于锚点（与编辑菜单一致）；
    /// 移调/垂直翻转保持音符专用。
    pub(crate) fn handle_selection_action(
        &mut self,
        action: crate::widgets::selection_actions::SelectionAction,
        ctx: &egui::Context,
    ) {
        use super::target::EditTarget as T;
        use crate::widgets::selection_actions::SelectionAction as A;
        let target = self.selection_edit_target();
        match action {
            A::Delete => match target {
                T::ArSelection => self.delete_ar_selection(),
                T::AutomationAnchors => self.delete_automation_anchors(),
                T::AudioClips => {
                    self.delete_selected_audio_clips();
                }
                T::Notes => self.delete_selected_notes(),
                T::None => {}
            },
            A::Duplicate => match target {
                T::ArSelection => self.duplicate_ar_selection(),
                T::AutomationAnchors => self.duplicate_automation_anchors(),
                T::AudioClips => {}
                T::Notes => self.duplicate_selected_notes(),
                T::None => {}
            },
            A::LengthDouble => match target {
                T::ArSelection => self.stretch_ar_selection(2, 1),
                T::AutomationAnchors => self.stretch_automation_anchors(2, 1),
                T::AudioClips => {}
                T::Notes => self.scale_selected_length(2, 1),
                T::None => {}
            },
            A::LengthHalf => match target {
                T::ArSelection => self.stretch_ar_selection(1, 2),
                T::AutomationAnchors => self.stretch_automation_anchors(1, 2),
                T::AudioClips => {}
                T::Notes => self.scale_selected_length(1, 2),
                T::None => {}
            },
            A::FlipHorizontal => match target {
                T::ArSelection => self.flip_ar_selection_horizontal(),
                T::AutomationAnchors => self.flip_automation_anchors_horizontal(),
                T::AudioClips => {}
                T::Notes => self.flip_selected_notes(yinhe_editor_core::FlipAxis::Horizontal),
                T::None => {}
            },
            A::TransposeUp => self.transpose_selected_notes(12),
            A::TransposeDown => self.transpose_selected_notes(-12),
            A::FlipVertical => self.flip_selected_notes(yinhe_editor_core::FlipAxis::Vertical),
            A::Humanize => self.open_humanize_dialog(ctx),
            A::FillGaps => self.fill_gaps_selected_notes(),
            A::MergeNotes => self.merge_selected_notes(),
            A::GridConfirm => self.grid_split_selection(),
            A::ScissorsConfirm => self.scissors_confirm(),
        }
    }

    /// 在光标 tick 处插入一个标签（MIDI marker），默认名 = `小节.拍.tick`。
    pub(crate) fn insert_marker_at_cursor(&mut self) {
        let Some(idx) = self.docs.workspace_mut().active_doc else {
            return;
        };
        let doc = &mut self.docs.workspace_mut().documents[idx];
        let tick = doc.edit.cursor_tick.unwrap_or(0.0).max(0.0) as u32;
        let text = {
            let model = &doc.data.model;
            let tpb = model.meta.ppq;
            let (def_num, def_den) = model.tempo_map.time_sig_default;
            let sig = model.tempo_map.time_sig_events.as_slice();
            yinhe_types::time_format::format_tick_bar_beat_with_time_sig(
                tick as f64,
                tpb,
                sig,
                def_num,
                def_den,
            )
        };
        doc.insert_marker_with_undo(tick, text, "undo.insert_marker_event");
    }

    /// 视图菜单「自动化面板」开关：设置当前文档的面板显示状态；
    /// 开启且无面板时补一个默认面板（与工具栏底部按钮的显隐逻辑一致）。
    /// 纵向瀑布流不提供 AM 视图，忽略请求。
    pub(crate) fn set_automation_panels(&mut self, show: bool) {
        let Some(idx) = self.docs.workspace_mut().active_doc else {
            return;
        };
        let doc = &mut self.docs.workspace_mut().documents[idx];
        if doc.edit.pianoroll_view.is_vertical() {
            return;
        }
        doc.edit.show_controller_panels = show;
        if show && doc.edit.controller_panels.is_empty() {
            doc.edit
                .controller_panels
                .push(yinhe_types::AutomationPanelView::default());
        }
    }

    /// 钢琴卷帘方向落地（PR 工具栏 / 视图菜单共用）：只切换当前文档视口。
    /// 新文档始终以横向为默认，不再跨会话沿用上次方向。
    pub(crate) fn set_pr_orientation(&mut self, orientation: yinhe_types::Orientation) {
        if let Some(doc) = self.docs.workspace_mut().active_doc_mut() {
            doc.edit.pianoroll_view.set_orientation(orientation);
        }
    }

    /// 切换 PR 键数（88/128/256）。
    pub(crate) fn set_pr_key_count(&mut self, count: u16) {
        if let Some(doc) = self.docs.workspace_mut().active_doc_mut() {
            doc.edit.pianoroll_view.set_key_count(count);
        }
    }
}

/// 解析「删除自动化」的快捷路径目标：
/// 优先使用轨道面板选中的 AM lane（与右键菜单同一目标），
/// 没有选中 lane 时才回退到选中轨的最后一条 lane。
/// 返回 `(轨道下标, lane 下标)`，按 lane 下标降序排列以便逐条删除不串位。
fn automation_lanes_to_delete(doc: &yinhe_editor_core::document::Document) -> Vec<(usize, usize)> {
    let mut lanes: Vec<(usize, usize)> = doc
        .edit
        .arr_am_selected
        .iter()
        .filter_map(|(track, target)| {
            let track_idx = *track as usize;
            let lane_idx = doc
                .data
                .model
                .tracks
                .get(track_idx)?
                .automation_lanes
                .iter()
                .position(|lane| &lane.target == target)?;
            Some((track_idx, lane_idx))
        })
        .collect();
    if lanes.is_empty()
        && let Some(&track) = doc.edit.track_selected.iter().min()
    {
        let track_idx = track as usize;
        if let Some(lane_idx) = doc
            .data
            .model
            .tracks
            .get(track_idx)
            .and_then(|t| t.automation_lanes.len().checked_sub(1))
        {
            lanes.push((track_idx, lane_idx));
        }
    }
    lanes.sort_unstable_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
    lanes.dedup();
    lanes
}

#[cfg(test)]
mod tests {
    use super::automation_lanes_to_delete;

    #[test]
    fn delete_automation_shortcut_uses_selected_lane_then_falls_back() {
        let mut doc = yinhe_test_helpers::make_test_document();
        let (track_idx, lane_idx, lane_target) = doc
            .data
            .model
            .tracks
            .iter()
            .enumerate()
            .find_map(|(i, track)| {
                track
                    .automation_lanes
                    .first()
                    .map(|lane| (i, 0, lane.target.clone()))
            })
            .expect("测试文档应含自动化 lane");
        let fallback_track = (0..doc.data.model.tracks.len())
            .find(|&i| i != track_idx && !doc.data.model.tracks[i].automation_lanes.is_empty())
            .unwrap_or(track_idx);
        doc.edit
            .arr_am_selected
            .insert((track_idx as u16, lane_target));
        doc.edit.track_selected.insert(fallback_track as u16);
        assert_eq!(
            automation_lanes_to_delete(&doc),
            vec![(track_idx, lane_idx)],
            "选中 AM lane 时应删除该 lane，而不是选中轨的最后一条 lane"
        );

        doc.edit.arr_am_selected.clear();
        let expected_lane = doc.data.model.tracks[fallback_track].automation_lanes.len() - 1;
        assert_eq!(
            automation_lanes_to_delete(&doc),
            vec![(fallback_track, expected_lane)],
            "没有选中 lane 时回退到选中轨最后一条 lane"
        );
    }
}
