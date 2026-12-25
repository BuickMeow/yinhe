//! 复制 / 剪切 / 粘贴（含系统剪贴板与 Domino 互通）。

use crate::widgets::toast::ToastKind;
use crate::widgets::toast::model::toast_text;
use rust_i18n::t;

use crate::app::App;
use crate::dialogs::ppq_paste::PendingPpqPaste;
use yinhe_editor_core::{
    ClipboardContent, NotesClipboard, document::Document, history::UndoAction,
};

fn note_snapshot(doc: &Document) -> Option<ClipboardContent> {
    if !doc.edit.selected.has_any_object() || !doc.edit.selected_audio_clips.is_empty() {
        return None;
    }
    Some(ClipboardContent::Notes(NotesClipboard::from_snapshot(
        doc.data.model.clone(),
        doc.edit.selected.clone(),
    )))
}

/// 混合对象剪贴板不含 CC 和音频片段。即便焦点在 AR，也只删除快照收录的音符与区域。
fn cut_notes(doc: &mut Document) -> Option<(UndoAction, (ClipboardContent, usize))> {
    let snapshot = note_snapshot(doc)?;
    let action = doc.delete_selected_objects()?;
    let count = super::history::undo_action_note_count(&action)
        + super::history::undo_action_region_count(&action);
    Some((action, (snapshot, count)))
}

impl App {
    // ── Copy / Cut / Paste / Select All ──

    /// 只复制音符选区（PR 右键菜单用，不被残留音频片段选择拦下）。
    pub(crate) fn copy_selected_notes_only(&mut self) {
        let Some(idx) = self.docs.workspace_mut().active_doc else {
            return;
        };
        let doc = &self.docs.workspace_mut().documents[idx];
        if !doc.edit.selected.has_any_object() {
            return;
        }
        self.clipboard
            .publish(ClipboardContent::Notes(NotesClipboard::from_snapshot(
                doc.data.model.clone(),
                doc.edit.selected.clone(),
            )));
        self.platform
            .notifications
            .push(ToastKind::Info, toast_text!("toast.copy_done"), "");
    }

    /// 只剪切音符选区（PR 右键菜单用，不受其它视图自动化/音频选择状态改道）。
    pub(crate) fn cut_selected_notes_only(&mut self) {
        let Some(idx) = self.docs.workspace_mut().active_doc else {
            return;
        };
        let doc = &self.docs.workspace_mut().documents[idx];
        if !doc.edit.selected.has_any_object() {
            return;
        }
        let snapshot = ClipboardContent::Notes(NotesClipboard::from_snapshot(
            doc.data.model.clone(),
            doc.edit.selected.clone(),
        ));
        let deleted = self.with_undo_result(t!("undo.delete_notes").as_ref(), |doc| {
            doc.delete_selected_objects().map(|action| {
                let count = super::history::undo_action_note_count(&action)
                    + super::history::undo_action_region_count(&action);
                (action, count)
            })
        });
        if let Some(count) = deleted {
            self.clipboard.publish(snapshot);
            self.platform.notifications.push(
                ToastKind::Info,
                toast_text!("toast.cut_done", n = count),
                "",
            );
        }
    }

    /// Copy selected notes to the clipboard as an O(1) model snapshot.
    /// Empty selection leaves the clipboard untouched (成熟软件惯例：空复制不覆盖).
    pub(crate) fn copy_selection(&mut self) {
        let Some(idx) = self.docs.workspace_mut().active_doc else {
            return;
        };
        if let Some(snapshot) = note_snapshot(&self.docs.workspace_mut().documents[idx]) {
            self.clipboard.publish(snapshot);
            self.platform
                .notifications
                .push(ToastKind::Info, toast_text!("toast.copy_done"), "");
        }
    }

    pub(crate) fn cut_selection(&mut self) {
        // 没有实际删除（空框、全部被过滤等）时保留原剪贴板和粘贴位置。
        if let Some((snapshot, count)) =
            self.with_undo_result(t!("undo.delete_notes").as_ref(), cut_notes)
        {
            self.clipboard.publish(snapshot);
            self.platform.notifications.push(
                ToastKind::Info,
                toast_text!("toast.cut_done", n = count),
                "",
            );
        }
    }

    /// Paste the clipboard at cursor position, dispatching on clipboard content
    /// (notes vs automation), not on the current selection.
    pub(crate) fn paste_clipboard(&mut self) {
        self.paste_clipboard_with_mode(yinhe_editor_core::clipboard::PasteMode::AtCursor);
    }

    /// Paste with an explicit placement mode.
    ///
    /// `AtCursor` participates in the consecutive-paste chain: pressing paste
    /// again without moving the cursor advances by the pasted content span.
    pub(crate) fn paste_clipboard_with_mode(
        &mut self,
        mode: yinhe_editor_core::clipboard::PasteMode,
    ) {
        if self.dialogs.pending_ppq_paste.is_some() {
            return;
        }
        let Some(idx) = self.docs.workspace_mut().active_doc else {
            return;
        };

        // 系统剪贴板是剪贴板内容的唯一真相：外部内容使内部剪贴板失效；
        // 其他实例的引用则从临时文件加载。已是最新内容时零开销。
        if !self.clipboard.resolve_paste() && !self.load_domino_clipboard(idx) {
            return;
        }
        let snapshot = self.clipboard.snapshot();
        if snapshot.is_empty() {
            return;
        }
        let (doc_id, revision, target_ppq, cursor) = {
            let doc = &self.docs.workspace().documents[idx];
            (
                doc.doc_id,
                doc.data.revision,
                doc.data.model.meta.ppq,
                doc.edit.cursor_tick.unwrap_or(0.0),
            )
        };
        let effective_cursor = if mode == yinhe_editor_core::clipboard::PasteMode::AtCursor {
            cursor + f64::from(self.clipboard.offset(doc_id, cursor))
        } else {
            cursor
        };
        if let Some(mismatch) = snapshot.ppq_paste_mismatch(target_ppq, mode) {
            self.dialogs.pending_ppq_paste = Some(PendingPpqPaste {
                doc_id,
                revision,
                mode,
                clipboard: snapshot,
                mismatch,
                cursor,
                effective_cursor,
            });
            return;
        }
        self.perform_paste_snapshot(idx, snapshot, mode, cursor, effective_cursor);
    }

    /// 显示跨 PPQ 粘贴确认弹窗；确认后按原 tick 执行，取消不做任何修改。
    pub(crate) fn show_pending_ppq_paste(&mut self, ctx: &eframe::egui::Context) {
        let Some(mismatch) = self
            .dialogs
            .pending_ppq_paste
            .as_ref()
            .map(|pending| pending.mismatch)
        else {
            return;
        };
        let Some(confirm) = crate::dialogs::ppq_paste::show(ctx, &mismatch) else {
            return;
        };
        let Some(pending) = self.dialogs.pending_ppq_paste.take() else {
            return;
        };
        ctx.request_repaint();
        if !confirm {
            return;
        }
        let Some(idx) = self.docs.workspace().active_doc else {
            return;
        };
        let Some(doc) = self.docs.workspace().documents.get(idx) else {
            return;
        };
        if doc.doc_id != pending.doc_id || doc.data.revision != pending.revision {
            return;
        }
        self.perform_paste_snapshot(
            idx,
            pending.clipboard,
            pending.mode,
            pending.cursor,
            pending.effective_cursor,
        );
    }

    /// 把已解析的剪贴板快照粘贴到目标文档（跨 PPQ 提示确认后也走这里）。
    fn perform_paste_snapshot(
        &mut self,
        idx: usize,
        snapshot: std::sync::Arc<ClipboardContent>,
        mode: yinhe_editor_core::clipboard::PasteMode,
        cursor: f64,
        effective_cursor: f64,
    ) {
        use yinhe_editor_core::clipboard::PasteMode;

        let doc_id = self.docs.workspace().documents[idx].doc_id;
        let chained = mode == PasteMode::AtCursor;
        let advance = match snapshot.as_ref() {
            ClipboardContent::Empty => None,
            ClipboardContent::Notes(cb) => {
                let track_selected = self.docs.workspace().documents[idx]
                    .edit
                    .track_selected
                    .clone();
                // 粘贴保留真实 MIDI 音高；若包含当前音阶模式隐藏的调外音，
                // 落点后展开高亮展示结果（不隐式改音）。
                let out_of_scale = {
                    let doc = &self.docs.workspace().documents[idx];
                    let layout = &doc.edit.pianoroll_view.layout;
                    if doc.edit.scale_view_mode == yinhe_types::ScaleViewMode::Scale
                        && layout.mode == yinhe_types::ScaleViewMode::Scale
                    {
                        let mut found = false;
                        cb.for_each_note(|_, key| {
                            if !layout.is_visible_key(u16::from(key)) {
                                found = true;
                            }
                        });
                        if !found {
                            for region in cb.regions() {
                                found = region.geometry.contours.iter().any(|c| {
                                    c.anchors.iter().any(|a| {
                                        !layout
                                            .is_visible_key(a.key.round().clamp(0.0, 255.0) as u16)
                                    })
                                });
                                if found {
                                    break;
                                }
                            }
                        }
                        found
                    } else {
                        false
                    }
                };
                let result = self.with_undo_result(t!("undo.paste").as_ref(), |doc| {
                    let (action, span) =
                        doc.paste_notes(cb, effective_cursor, &track_selected, mode)?;
                    let count = super::history::undo_action_note_count(&action)
                        + super::history::undo_action_region_count(&action);
                    Some((action, (span, count)))
                });
                match result {
                    Some((span, count)) => {
                        if out_of_scale {
                            let doc = &mut self.docs.workspace_mut().documents[idx];
                            doc.edit.scale_expand_latched = true;
                        }
                        self.platform.notifications.push(
                            ToastKind::Info,
                            toast_text!("toast.paste_done", n = count),
                            "",
                        );
                        Some(span)
                    }
                    None => None,
                }
            }
            ClipboardContent::Automation(cb) => self
                .paste_automation_clipboard(cb, mode, effective_cursor)
                .map(|span| self.automation_paste_advance(span)),
        };
        if chained && let Some(span) = advance {
            self.clipboard.advance(doc_id, cursor, span);
        }
    }

    /// 系统剪贴板里是 Domino `MidiPortalSequence` 时，解码成 yinhe 音符剪贴板。
    /// 返回 false = 没有 Domino 数据或解析失败（调用方按普通外部剪贴板处理）。
    fn load_domino_clipboard(&mut self, idx: usize) -> bool {
        let Some(raw) = self.clipboard.domino_payload() else {
            return false;
        };
        let clip = match yinhe_editor_core::domino_clipboard::decode_domino_clipboard(&raw) {
            Ok(clip) => clip,
            Err(e) => {
                tracing::debug!("Domino 剪贴板解码失败: {e}");
                self.platform
                    .notifications
                    .error(toast_text!("toast.clipboard_paste_failed"), e);
                return false;
            }
        };
        let doc = &self.docs.workspace_mut().documents[idx];
        let Some(track) = doc.edit.write_track() else {
            return false;
        };
        let ppq = doc.data.model.meta.ppq;
        let note_count: usize = clip.tracks.iter().map(Vec::len).sum();
        let track_count = doc.data.model.tracks.len();
        self.clipboard.replace(ClipboardContent::Notes(
            yinhe_editor_core::domino_clipboard::to_notes_clipboard(&clip, ppq, track, track_count),
        ));
        tracing::info!(
            "已从 Domino 剪贴板载入 {} 个音符 / {} 轨（{} PPQ → {} PPQ）",
            note_count,
            clip.tracks.len(),
            clip.ppq,
            ppq
        );
        true
    }

    /// 自动化连续粘贴的递进量：多锚点用内容跨度；单锚点跨度 0 时用量化间隔。
    fn automation_paste_advance(&self, span: u32) -> u32 {
        if span > 0 {
            return span;
        }
        let Some(idx) = self.docs.workspace().active_doc else {
            return 1;
        };
        let doc = &self.docs.workspace().documents[idx];
        let ppq = doc.data.model.meta.ppq;
        let (sig_num, sig_den) = doc.data.model.tempo_map.time_sig_default;
        doc.edit
            .quantize_pianoroll
            .resolved_with_time_sig(
                doc.edit.pianoroll_view.base.pixels_per_tick as f32,
                ppq,
                sig_num,
                sig_den,
                true,
            )
            .tick_interval(ppq)
            .max(1)
    }
}

#[cfg(test)]
mod tests {
    use super::{ClipboardContent, cut_notes};

    #[test]
    fn cut_notes_from_ar_preserves_cc_and_snapshot_through_history() {
        let mut doc = yinhe_test_helpers::make_test_document();
        let track = doc.data.model.notes[60]
            .iter()
            .next()
            .expect("主旋律")
            .track;
        doc.edit
            .selected
            .add_rect_track(0, 480, 0, yinhe_types::MAX_KEY, track, track);
        let before = doc.capture_snapshot();
        let cc = doc.data.model.tracks[track as usize].automation_lanes[0]
            .events
            .clone();
        let (action, (ClipboardContent::Notes(snapshot), count)) =
            cut_notes(&mut doc).expect("剪切")
        else {
            panic!("应复制音符");
        };
        let notes = snapshot.collect();
        assert_eq!(count, 1);
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].0.start_tick, 0);
        assert_eq!(doc.data.model.notes[60].len(), 1);
        assert_eq!(
            doc.data.model.tracks[track as usize].automation_lanes[0].events,
            cc
        );
        doc.push_undo(action, "剪切", before);
        assert!(doc.undo());
        assert_eq!(doc.data.model.notes[60].len(), 2);
        assert!(doc.redo());
        assert_eq!(doc.data.model.notes[60].len(), 1);
        let copied = snapshot.collect();
        assert_eq!(copied.len(), 1);
        assert_eq!(copied[0].0.id, notes[0].0.id);
        assert_eq!(copied[0].1, 60);
        assert_eq!(
            doc.data.model.tracks[track as usize].automation_lanes[0].events,
            cc
        );
    }

    #[test]
    fn note_snapshot_records_source_ppq() {
        let mut doc = yinhe_test_helpers::make_test_document();
        std::sync::Arc::make_mut(&mut doc.data.model).meta.ppq = 960;
        let track = doc.data.model.notes[60]
            .iter()
            .next()
            .expect("主旋律")
            .track;
        doc.edit
            .selected
            .add_rect_track(0, 480, 0, yinhe_types::MAX_KEY, track, track);
        let ClipboardContent::Notes(cb) = super::note_snapshot(&doc).expect("应复制音符")
        else {
            panic!("应复制音符");
        };
        assert_eq!(cb.source_ppq, Some(960));
    }

    #[test]
    fn cut_notes_rejects_audio_selection_and_empty_hits() {
        let mut doc = yinhe_test_helpers::make_test_document();
        let track = doc.data.model.notes[60]
            .iter()
            .next()
            .expect("主旋律")
            .track;
        doc.edit
            .selected
            .add_rect_track(0, 480, 60, 60, track, track);
        doc.edit.selected_audio_clips.insert((0, 999));
        assert!(cut_notes(&mut doc).is_none());
        doc.edit.selected_audio_clips.clear();
        doc.edit.selected.filter.velocity = Some((1, 2));
        assert!(cut_notes(&mut doc).is_none());
        assert_eq!(doc.data.model.notes[60].len(), 2);
        assert!(!doc.edit.selected.is_empty());
    }

    #[test]
    fn region_only_copy_and_cut_preserve_region_snapshot_and_undo() {
        use yinhe_types::{Region, RegionId};
        let mut doc = yinhe_test_helpers::make_test_document();
        let track = doc
            .data
            .model
            .tracks
            .iter()
            .position(|t| t.kind == yinhe_core::TrackKind::Midi)
            .expect("应有 MIDI 轨") as u16;
        let (rid, action) = doc
            .create_region(
                track,
                Region::swept_line((0.0, 60.0), (100.0, 60.0), 60.0),
                Vec::new(),
                99,
            )
            .expect("创建区域");
        let before = doc.capture_snapshot();
        doc.push_undo(action, "create", before);
        let before = doc.capture_snapshot();
        doc.edit.selected.clear();
        doc.edit.selected.set_region_members([rid]);
        let clipboard = super::note_snapshot(&doc).expect("仅区域也应可复制");
        let ClipboardContent::Notes(cb) = &clipboard else {
            panic!("应为对象剪贴板");
        };
        assert_eq!(cb.regions().len(), 1);
        assert_eq!(cb.regions()[0].id, RegionId(1));
        assert!(!cb.is_empty());
        let (deleted, (cut_snapshot, count)) = cut_notes(&mut doc).expect("仅区域也应按对象剪切");
        assert_eq!(count, 1);
        assert!(doc.region(rid).is_none());
        let ClipboardContent::Notes(cb) = &cut_snapshot else {
            panic!("应为对象剪贴板");
        };
        assert_eq!(cb.regions().len(), 1);
        doc.push_undo(deleted, "cut", before);
        assert!(doc.undo());
        let restored = doc.region(rid).expect("撤销应恢复原 RegionId");
        assert_eq!(restored.velocity, 99);
    }
}
