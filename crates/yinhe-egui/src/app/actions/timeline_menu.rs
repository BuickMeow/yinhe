//! 时间线右键菜单动作落地（AR / PR / AM 共用）。
//!
//! 菜单只产出命令；这里先复核打开菜单时绑定的文档身份与数据版本，再转成既有
//! 编辑路径。右键打开菜单时视图已把播放头同步到菜单落点；这里的临时光标仅作为
//! 其他菜单入口的落点保护，执行后恢复到原值。

use eframe::egui;
use rust_i18n::t;

use crate::app::App;
use crate::context_menu_target::{MenuDocIdentity, NoteTarget};
use crate::edit_action::EditAction;
use crate::timeline_menu::{TimelineCommand, TimelineMenuAction};
use yinhe_types::NoteSource;

impl App {
    /// 执行时间线右键菜单动作。
    pub(crate) fn apply_timeline_menu_actions(
        &mut self,
        ctx: &egui::Context,
        actions: Vec<TimelineMenuAction>,
    ) {
        for action in actions {
            if self.menu_doc_index(action.doc).is_none() {
                // 文档切换/数据版本变化后对象已失效，宁可取消也不落到新状态。
                continue;
            }
            match action.command {
                TimelineCommand::Edit { action, tick } => {
                    self.with_menu_cursor_tick(tick, |app| app.handle_edit_action(action, ctx));
                }
                TimelineCommand::Context { id, tick } => {
                    self.with_menu_cursor_tick(tick, |app| {
                        app.handle_context_action(id, ctx);
                    });
                }
                TimelineCommand::Insert { action, tick } => {
                    self.with_menu_cursor_tick(tick, |app| app.handle_insert_action(action, ctx));
                }
                TimelineCommand::Batch => {
                    self.dialogs.batch_open = true;
                    crate::dialog::raise_viewport(ctx, crate::dialogs::batch::viewport_id());
                }
                TimelineCommand::NewMidiClip { track, tick } => {
                    self.new_midi_clip_at(track, tick);
                }
                TimelineCommand::Deselect => self.cancel_selection(),
                TimelineCommand::PrEditSelection { action, tick } => {
                    self.with_menu_cursor_tick(tick, |app| {
                        app.handle_pr_selection_edit(action, ctx)
                    });
                }
                TimelineCommand::AmEditSelection { action, tick } => {
                    self.with_menu_cursor_tick(tick, |app| app.handle_am_selection_edit(action));
                }
                TimelineCommand::AmInsertPoint {
                    track,
                    target,
                    tick,
                    value,
                } => {
                    self.apply_am_insert_point(track, target, tick, value);
                }
                TimelineCommand::PrEditNote {
                    target,
                    action,
                    tick,
                } => {
                    self.with_menu_cursor_tick(tick, |app| {
                        app.apply_pr_note_action(target, action, ctx)
                    });
                }
                TimelineCommand::PrInsertNote {
                    track,
                    tick,
                    key,
                    gate,
                } => self.insert_note_at_menu_point(track, tick, key, gate),
                TimelineCommand::PrSelectKey { track, key } => {
                    if let Some(idx) = self.docs.workspace_mut().active_doc {
                        let doc = &mut self.docs.workspace_mut().documents[idx];
                        doc.select_key_range_pr(track, key, key);
                    }
                }
                TimelineCommand::PrAddAutomation { track } => {
                    if self.can_edit_midi_track(track) {
                        self.dialogs.pending_automation_picker = Some(track as usize);
                    }
                }
                TimelineCommand::SplitMidiClip {
                    track,
                    clip_id,
                    tick,
                } => {
                    let valid = self
                        .docs
                        .workspace()
                        .active_doc
                        .and_then(|idx| self.docs.workspace().documents.get(idx))
                        .is_some_and(|doc| {
                            doc.data.model.tracks.get(track as usize).is_some_and(|td| {
                                td.clips.iter().any(|clip| {
                                    clip.id == clip_id
                                        && clip.start_tick < tick
                                        && tick < clip.end_tick
                                })
                            })
                        });
                    if valid {
                        self.apply_midi_clip_change(|doc| doc.split_clip_at(track, tick));
                    }
                }
                TimelineCommand::MergeMidiClip { track, clip_id } => {
                    self.apply_midi_clip_change(|doc| doc.merge_clip_with_next(track, clip_id));
                }
                TimelineCommand::OpenClipInPr { track, clip_start } => {
                    self.open_midi_clip_in_pr(track, clip_start);
                }
                TimelineCommand::RegionSetGrid { grid } => {
                    self.set_selected_regions_grid(grid);
                }
                TimelineCommand::RegionSetVelocityPreset { preset } => {
                    self.apply_selected_regions_velocity_preset(preset);
                }
            }
        }
    }

    fn menu_doc_index(&self, doc: MenuDocIdentity) -> Option<usize> {
        let idx = self.docs.workspace().active_doc?;
        let current = self.docs.workspace().documents.get(idx)?;
        crate::context_menu_target::matches_active_doc(current.doc_id, current.data.revision, doc)
            .then_some(idx)
    }

    /// 临时把光标放到菜单落点执行动作，随后恢复原光标。
    fn with_menu_cursor_tick(&mut self, tick: f64, action: impl FnOnce(&mut Self)) {
        let Some(idx) = self.docs.workspace_mut().active_doc else {
            return;
        };
        let doc = &mut self.docs.workspace_mut().documents[idx];
        let doc_id = doc.doc_id;
        let previous = doc.edit.cursor_tick;
        doc.edit.cursor_tick = Some(tick.max(0.0));
        action(self);
        if let Some(idx) = self.docs.workspace_mut().active_doc {
            let doc = &mut self.docs.workspace_mut().documents[idx];
            if doc.doc_id == doc_id {
                doc.edit.cursor_tick = previous;
            }
        }
    }

    fn can_edit_midi_track(&self, track: u16) -> bool {
        let Some(idx) = self.docs.workspace().active_doc else {
            return false;
        };
        let doc = &self.docs.workspace().documents[idx];
        Some(track) != doc.edit.track_cache.conductor_idx
            && !doc
                .edit
                .track_locked
                .get(track as usize)
                .copied()
                .unwrap_or(false)
            && doc
                .data
                .model
                .tracks
                .get(track as usize)
                .is_some_and(|track| track.kind == yinhe_core::TrackKind::Midi)
    }

    fn insert_note_at_menu_point(&mut self, track: u16, tick: f64, key: u8, gate: u32) {
        if !self.can_edit_midi_track(track) {
            return;
        }
        let Some(idx) = self.docs.workspace_mut().active_doc else {
            return;
        };
        let doc = &self.docs.workspace_mut().documents[idx];
        let velocity = doc.edit.default_velocity(track);
        let start_tick = tick.max(0.0) as u32;
        let gate = gate.max(1);
        let note = yinhe_core::NoteEvent {
            id: 0,
            start_tick,
            end_tick: start_tick.saturating_add(gate),
            key,
            velocity,
        };
        self.add_note_with_undo(track, note);
    }

    /// PR 选区菜单：明确按 PR 音符选区执行，不被其它视图残留选择改道。
    fn handle_pr_selection_edit(&mut self, action: EditAction, ctx: &egui::Context) {
        use EditAction as A;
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
            _ => {}
        }
    }

    /// AM 锚点选区菜单：明确把命令发给自动化锚点，不被工具切换/残留音符选区改道。
    fn handle_am_selection_edit(&mut self, action: EditAction) {
        use EditAction as A;
        match action {
            A::Cut => self.cut_automation_anchors(),
            A::Copy => self.copy_automation_anchors(),
            A::Paste => self.paste_clipboard(),
            A::PasteAtOriginal => {
                self.paste_clipboard_with_mode(yinhe_editor_core::clipboard::PasteMode::AtOriginal)
            }
            A::Delete => self.delete_automation_anchors(),
            A::Duplicate => self.duplicate_automation_anchors(),
            A::LengthDouble => self.stretch_automation_anchors(2, 1),
            A::LengthHalf => self.stretch_automation_anchors(1, 2),
            A::FlipHorizontal => self.flip_automation_anchors_horizontal(),
            _ => {}
        }
    }

    /// AM 空白右键「插入新点」：写入当前面板显示目标所属的自动化事件。
    fn apply_am_insert_point(
        &mut self,
        track: u16,
        target: yinhe_types::AutomationTarget,
        tick: u32,
        value: f32,
    ) {
        let Some(idx) = self.docs.workspace_mut().active_doc else {
            return;
        };
        let doc = &mut self.docs.workspace_mut().documents[idx];
        let before = doc.capture_snapshot();
        let shape = target.default_shape();
        let actions =
            doc.apply_automation_edits(vec![yinhe_types::automation::AutomationEdit::Add {
                track_idx: track,
                target,
                tick,
                value,
                shape,
            }]);
        if actions.is_empty() {
            return;
        }
        doc.push_automation_actions(actions, t!("undo.insert_automation_event").as_ref(), before);
        doc.edit.pianoroll_view.base.dirty = true;
        self.notify_audio_model_changed();
    }

    /// PR 单音符菜单：按 id 精确构造临时选区执行，旁观的用户选区与 undo 快照保持不变。
    fn apply_pr_note_action(
        &mut self,
        target: NoteTarget,
        action: EditAction,
        ctx: &egui::Context,
    ) {
        if target.id == 0 {
            return;
        }
        let Some(idx) = self.docs.workspace_mut().active_doc else {
            return;
        };
        {
            let doc = &self.docs.workspace_mut().documents[idx];
            if !note_target_exists(doc, &target) {
                return;
            }
        }
        let (selection, sel_rect) = note_target_selection(&target);
        let (label, doc_action): (
            String,
            fn(
                &mut yinhe_editor_core::document::Document,
            ) -> Option<yinhe_editor_core::history::UndoAction>,
        ) = match action {
            EditAction::Delete => (t!("undo.delete_notes").to_string(), |doc| {
                doc.delete_selected()
            }),
            EditAction::Duplicate => (t!("undo.duplicate_notes").to_string(), |doc| {
                doc.duplicate_selected()
            }),
            EditAction::TransposeUp => (t!("undo.transpose_up").to_string(), |doc| {
                doc.transpose_selected(12)
            }),
            EditAction::TransposeDown => (t!("undo.transpose_down").to_string(), |doc| {
                doc.transpose_selected(-12)
            }),
            EditAction::LengthDouble => (t!("undo.rescale_span").to_string(), |doc| {
                doc.scale_selected_span(2, 1)
            }),
            EditAction::LengthHalf => (t!("undo.rescale_span").to_string(), |doc| {
                doc.scale_selected_span(1, 2)
            }),
            EditAction::FlipHorizontal => (t!("undo.flip_horizontal").to_string(), |doc| {
                doc.flip_selected_notes(yinhe_editor_core::FlipAxis::Horizontal)
            }),
            EditAction::FlipVertical => (t!("undo.flip_vertical").to_string(), |doc| {
                doc.flip_selected_notes(yinhe_editor_core::FlipAxis::Vertical)
            }),
            EditAction::Humanize => {
                self.open_humanize_dialog_for_note(ctx, target);
                return;
            }
            EditAction::FillGaps => (t!("undo.fill_gaps").to_string(), |doc| {
                doc.fill_gaps_selected()
            }),
            EditAction::MergeNotes => (t!("undo.merge_notes").to_string(), |doc| {
                doc.merge_adjacent_selected()
            }),
            EditAction::GridSplit => (t!("undo.grid_split").to_string(), |doc| {
                doc.split_selection_by_grid()
            }),
            EditAction::RiffTask => {
                self.start_precision_task_with_selection(
                    ctx,
                    crate::edit_hud::PrecisionKind::Riff,
                    selection,
                    sel_rect,
                );
                return;
            }
            EditAction::WarpTask => {
                self.start_precision_task_with_selection(
                    ctx,
                    crate::edit_hud::PrecisionKind::Warp,
                    selection,
                    sel_rect,
                );
                return;
            }
            EditAction::QuantizeNotes => {
                self.start_precision_task_with_selection(
                    ctx,
                    crate::edit_hud::PrecisionKind::Quantize,
                    selection,
                    sel_rect,
                );
                return;
            }
            EditAction::SplitNotes => {
                self.start_precision_task_with_selection(
                    ctx,
                    crate::edit_hud::PrecisionKind::Split,
                    selection,
                    sel_rect,
                );
                return;
            }
            EditAction::Copy => {
                let doc = &self.docs.workspace().documents[idx];
                self.clipboard
                    .publish(yinhe_editor_core::ClipboardContent::Notes(
                        yinhe_editor_core::NotesClipboard::from_snapshot(
                            doc.data.model.clone(),
                            selection,
                        ),
                    ));
                return;
            }
            EditAction::Cut => {
                let snapshot = {
                    let doc = &self.docs.workspace().documents[idx];
                    yinhe_editor_core::ClipboardContent::Notes(
                        yinhe_editor_core::NotesClipboard::from_snapshot(
                            doc.data.model.clone(),
                            selection.clone(),
                        ),
                    )
                };
                let deleted = self
                    .with_note_target_undo(
                        t!("undo.delete_notes").as_ref(),
                        selection,
                        sel_rect,
                        |doc| doc.delete_selected().map(|action| (action, ())),
                    )
                    .is_some();
                if deleted {
                    self.clipboard.publish(snapshot);
                }
                return;
            }
            _ => return,
        };
        self.with_note_target_undo(&label, selection, sel_rect, |doc| {
            doc_action(doc).map(|action| (action, ()))
        });
    }

    fn apply_midi_clip_change(
        &mut self,
        change: impl FnOnce(
            &mut yinhe_editor_core::document::Document,
        ) -> Option<yinhe_editor_core::history::UndoAction>,
    ) {
        let Some(idx) = self.docs.workspace_mut().active_doc else {
            return;
        };
        let doc = &mut self.docs.workspace_mut().documents[idx];
        let before = doc.capture_snapshot();
        let label = t!("undo.edit_clip").to_string();
        if let Some(action) = change(doc) {
            doc.push_undo(action, &label, before);
            self.notify_audio_model_changed();
        }
    }

    fn open_midi_clip_in_pr(&mut self, track: u16, clip_start: u32) {
        let Some(idx) = self.docs.workspace_mut().active_doc else {
            return;
        };
        let doc = &mut self.docs.workspace_mut().documents[idx];
        if !doc
            .data
            .model
            .tracks
            .get(track as usize)
            .is_some_and(|t| t.kind == yinhe_core::TrackKind::Midi)
        {
            return;
        }
        doc.edit.pr_clip_mode = true;
        doc.edit.show_controller_panels = false;
        doc.edit.cursor_tick = Some(clip_start as f64);
        doc.edit.track_selected.clear();
        doc.edit.track_selected.insert(track);
        self.track_selection_anchor = Some(track);
        self.layout.show_pianoroll_in_arrange = true;
        self.layout_needs_save = true;
    }

    /// 在右键落点新建 1 小节空 MIDI Clip（与 AR 双击空白一致）。
    fn new_midi_clip_at(&mut self, track: u16, tick: f64) {
        let Some(idx) = self.docs.workspace_mut().active_doc else {
            return;
        };
        let doc = &mut self.docs.workspace_mut().documents[idx];
        if !doc
            .data
            .model
            .tracks
            .get(track as usize)
            .is_some_and(|t| t.kind == yinhe_core::TrackKind::Midi)
        {
            return;
        }
        let ppq = doc.data.model.meta.ppq;
        let (num, den) = doc
            .data
            .model
            .tempo_map
            .time_sig_at_tick(tick.max(0.0) as u32);
        let bar = yinhe_types::measure_ticks(ppq, num, den).max(1);
        let start = (tick.max(0.0) as u32 / bar) * bar;
        let before = doc.capture_snapshot();
        if let Some(action) = doc.create_empty_clip(track, start, bar) {
            doc.push_undo(action, t!("undo.move_notes").as_ref(), before);
        }
        self.notify_audio_model_changed();
    }
}

pub(super) fn note_target_exists(
    doc: &yinhe_editor_core::document::Document,
    target: &NoteTarget,
) -> bool {
    if Some(target.track) == doc.edit.track_cache.conductor_idx
        || doc
            .edit
            .track_locked
            .get(target.track as usize)
            .copied()
            .unwrap_or(false)
    {
        return false;
    }
    if !doc
        .data
        .model
        .tracks
        .get(target.track as usize)
        .is_some_and(|track| track.kind == yinhe_core::TrackKind::Midi)
    {
        return false;
    }
    doc.data
        .model
        .key_notes_in_range(
            target.key,
            target.start_tick,
            target.start_tick.saturating_add(1),
        )
        .any(|note| {
            note.id == target.id
                && note.track == target.track
                && note.start_tick == target.start_tick
                && note.end_tick == target.end_tick
        })
}

/// 按音符 id 构造只包含该音符的选区（重叠同起点音符不会被一并选中）。
pub(super) fn note_target_selection(
    target: &NoteTarget,
) -> (
    yinhe_core::Selection,
    yinhe_editor_core::edit_state::SelRectState,
) {
    let end_tick = target.end_tick.max(target.start_tick.saturating_add(1));
    let mut selection = yinhe_core::Selection::default();
    selection.add_rect_track(
        target.start_tick,
        end_tick,
        target.key,
        target.key,
        target.track,
        target.track,
    );
    selection.set_members([target.id]);
    let mut sel_rect = yinhe_editor_core::edit_state::SelRectState::default();
    sel_rect.push_rect(
        (
            target.start_tick as f64,
            end_tick as f64,
            target.key,
            target.key,
        ),
        false,
    );
    (selection, sel_rect)
}

#[cfg(test)]
mod tests {
    use super::*;
    use yinhe_types::NoteSource;

    fn notes_at(
        doc: &yinhe_editor_core::document::Document,
        key: u8,
        start: u32,
    ) -> Vec<yinhe_types::Note> {
        doc.data
            .model
            .key_notes_in_range(key, start, start.saturating_add(1))
            .filter(|n| n.start_tick == start)
            .copied()
            .collect()
    }

    #[test]
    fn note_target_delete_only_removes_matching_duplicate() {
        let mut doc = yinhe_test_helpers::make_test_document();
        doc.edit.allow_overlapping_notes = true;
        let track = doc.edit.write_track().expect("测试文档应有可写音轨");
        let note = yinhe_core::NoteEvent {
            id: 0,
            start_tick: 100,
            end_tick: 200,
            key: 72,
            velocity: 100,
        };
        // 同轨同起点同音高两个重叠音符（不同 id）
        assert!(doc.add_note(track, note).is_some());
        assert!(doc.add_note(track, note).is_some());
        let dup = notes_at(&doc, 72, 100);
        assert_eq!(dup.len(), 2, "应存在两条重叠音符");
        let target = NoteTarget::new(&dup[0], 72);
        assert_ne!(target.id, 0);
        assert!(note_target_exists(&doc, &target));

        // 用户原本的另一处选区必须保持不变
        doc.edit
            .selected
            .add_rect_track(0, 480, 60, 60, track, track);
        let before_rects = doc.edit.selected.rects.clone();

        let (selection, sel_rect) = note_target_selection(&target);
        assert!(selection.has_explicit_members());
        assert_eq!(selection.explicit_member_count(), Some(1));
        let action = doc.with_selection_override(selection, sel_rect, |doc| doc.delete_selected());
        assert!(action.is_some(), "删除命中音符应产生 undo action");

        let remaining = notes_at(&doc, 72, 100);
        assert_eq!(remaining.len(), 1, "只应删掉命中 id 的那一条");
        assert_eq!(remaining[0].id, dup[1].id);
        assert_eq!(
            doc.edit.selected.rects, before_rects,
            "临时选区执行后应恢复用户原选区"
        );
        assert!(!note_target_exists(&doc, &target), "已删除的目标 id 应失效");
    }

    #[test]
    fn note_target_transpose_touches_only_target_note() {
        let mut doc = yinhe_test_helpers::make_test_document();
        doc.edit.allow_overlapping_notes = true;
        let track = doc.edit.write_track().expect("测试文档应有可写音轨");
        let note = yinhe_core::NoteEvent {
            id: 0,
            start_tick: 100,
            end_tick: 200,
            key: 72,
            velocity: 100,
        };
        assert!(doc.add_note(track, note).is_some());
        assert!(doc.add_note(track, note).is_some());
        let dup = notes_at(&doc, 72, 100);
        let target = NoteTarget::new(&dup[0], 72);
        let (selection, sel_rect) = note_target_selection(&target);
        let action =
            doc.with_selection_override(selection, sel_rect, |doc| doc.transpose_selected(12));
        assert!(action.is_some());
        assert!(notes_at(&doc, 72, 100).iter().any(|n| n.id == dup[1].id));
        assert!(
            notes_at(&doc, 84, 100).iter().any(|n| n.id == dup[0].id),
            "目标音符应被移到高八度且保留原 id"
        );
    }

    #[test]
    fn doc_identity_rejects_switching_document_or_stale_revision() {
        use crate::context_menu_target::matches_active_doc;
        let opened = MenuDocIdentity {
            doc_id: 3,
            revision: 10,
        };
        assert!(matches_active_doc(3, 10, opened));
        assert!(!matches_active_doc(4, 10, opened), "切换文档必须失效");
        assert!(!matches_active_doc(3, 11, opened), "数据版本变化必须失效");
    }
}
