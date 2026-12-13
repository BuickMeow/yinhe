//! 复制 / 剪切 / 粘贴（含系统剪贴板与 Domino 互通）。

use rust_i18n::t;

use crate::app::{App, PasteChain};
use yinhe_editor_core::{
    ClipboardContent, NotesClipboard, document::Document, history::UndoAction,
};

fn note_snapshot(doc: &Document) -> Option<ClipboardContent> {
    if doc.edit.selected.is_empty() || !doc.edit.selected_audio_clips.is_empty() {
        return None;
    }
    Some(ClipboardContent::Notes(NotesClipboard::from_snapshot(
        doc.data.model.clone(),
        doc.edit.selected.clone(),
    )))
}

/// 音符剪贴板不含 CC 和音频片段。即便焦点在 AR，也只删除快照收录的音符。
fn cut_notes(doc: &mut Document) -> Option<(UndoAction, ClipboardContent)> {
    let snapshot = note_snapshot(doc)?;
    let action = doc.delete_selected()?;
    Some((action, snapshot))
}

impl App {
    // ── Copy / Cut / Paste / Select All ──

    /// Copy selected notes to the clipboard as an O(1) model snapshot.
    /// Empty selection leaves the clipboard untouched (成熟软件惯例：空复制不覆盖).
    pub(crate) fn copy_selection(&mut self) {
        let Some(idx) = self.workspace.active_doc else {
            return;
        };
        if let Some(snapshot) = note_snapshot(&self.workspace.documents[idx]) {
            self.publish_notes(snapshot);
        }
    }

    pub(crate) fn cut_selection(&mut self) {
        // 没有实际删除（空框、全部被过滤等）时保留原剪贴板和粘贴位置。
        if let Some(snapshot) = self.with_undo_result(t!("undo.delete_notes").as_ref(), cut_notes) {
            self.publish_notes(snapshot);
        }
    }

    fn publish_notes(&mut self, snapshot: ClipboardContent) {
        self.clipboard = snapshot;
        self.paste_chain = None;
        self.export_clipboard_to_system();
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
        use yinhe_editor_core::clipboard::PasteMode;

        let Some(idx) = self.workspace.active_doc else {
            return;
        };

        // 系统剪贴板是剪贴板内容的唯一真相：外部内容使内部剪贴板失效；
        // 其他实例的引用则从临时文件加载。已是最新内容时零开销。
        if !self.clipboard_sync.resolve_paste(&mut self.clipboard)
            && !self.load_domino_clipboard(idx)
        {
            return;
        }

        let clipboard = self.clipboard.clone();
        let chained = mode == PasteMode::AtCursor;
        let cursor_tick = self.workspace.documents[idx]
            .edit
            .cursor_tick
            .unwrap_or(0.0);

        match clipboard {
            yinhe_editor_core::ClipboardContent::Empty => {}
            yinhe_editor_core::ClipboardContent::Notes(cb) => {
                let chain_offset = if chained {
                    self.paste_chain_offset(cursor_tick)
                } else {
                    0
                };
                let effective_cursor = cursor_tick + chain_offset as f64;
                let track_selected = self.workspace.documents[idx].edit.track_selected.clone();
                let span = self.with_undo_result(t!("undo.paste").as_ref(), |doc| {
                    doc.paste_notes(&cb, effective_cursor, &track_selected, mode)
                });
                if let Some(span) = span
                    && chained
                {
                    self.advance_paste_chain(cursor_tick, span.max(1));
                }
            }
            yinhe_editor_core::ClipboardContent::Automation(cb) => {
                let span = self.paste_automation_clipboard(&cb, mode);
                if let Some(span) = span
                    && chained
                {
                    let advance = self.automation_paste_advance(span);
                    self.advance_paste_chain(cursor_tick, advance);
                }
            }
        }
    }

    /// 系统剪贴板里是 Domino `MidiPortalSequence` 时，解码成 yinhe 音符剪贴板。
    /// 返回 false = 没有 Domino 数据或解析失败（调用方按普通外部剪贴板处理）。
    fn load_domino_clipboard(&mut self, idx: usize) -> bool {
        let Some(raw) = self.clipboard_sync.domino_payload() else {
            return false;
        };
        let clip = match yinhe_editor_core::domino_clipboard::decode_domino_clipboard(&raw) {
            Ok(clip) => clip,
            Err(e) => {
                tracing::debug!("Domino 剪贴板解码失败: {e}");
                self.notifications
                    .error(t!("toast.clipboard_paste_failed"), e);
                return false;
            }
        };
        let doc = &self.workspace.documents[idx];
        let Some(track) = doc.edit.write_track() else {
            return false;
        };
        let ppq = doc.data.model.meta.ppq;
        let note_count: usize = clip.tracks.iter().map(Vec::len).sum();
        let track_count = doc.data.model.tracks.len();
        self.clipboard = yinhe_editor_core::ClipboardContent::Notes(
            yinhe_editor_core::domino_clipboard::to_notes_clipboard(&clip, ppq, track, track_count),
        );
        // Domino 数据是相对复制起点的 tick；粘贴时按 yinhe 惯例对齐到光标；
        // 不要接上一次连续粘贴链的偏移，否则第二次粘贴会莫名向后跳。
        self.paste_chain = None;
        tracing::info!(
            "已从 Domino 剪贴板载入 {} 个音符 / {} 轨（{} PPQ → {} PPQ）",
            note_count,
            clip.tracks.len(),
            clip.ppq,
            ppq
        );
        true
    }

    /// 连续粘贴链的当前偏移（光标未动时非零）。
    fn paste_chain_offset(&self, cursor_tick: f64) -> u32 {
        match self.paste_chain {
            Some(chain) if chain.cursor_tick == cursor_tick => chain.offset,
            _ => 0,
        }
    }

    /// 记录本次粘贴的内容跨度，下一次同光标粘贴将自动递增。
    fn advance_paste_chain(&mut self, cursor_tick: f64, advance: u32) {
        let advance = advance.max(1);
        match &mut self.paste_chain {
            Some(chain) if chain.cursor_tick == cursor_tick => {
                chain.offset = chain.offset.saturating_add(advance);
            }
            _ => {
                self.paste_chain = Some(PasteChain {
                    cursor_tick,
                    offset: advance,
                });
            }
        }
    }

    /// 自动化连续粘贴的递进量：多锚点用内容跨度；单锚点跨度 0 时用量化间隔。
    fn automation_paste_advance(&self, span: u32) -> u32 {
        if span > 0 {
            return span;
        }
        let Some(idx) = self.workspace.active_doc else {
            return 1;
        };
        let doc = &self.workspace.documents[idx];
        let ppq = doc.data.model.meta.ppq;
        let (sig_num, sig_den) = doc.data.model.tempo_map.time_sig_default;
        doc.edit
            .quantize_pianoroll
            .resolved_with_time_sig(
                doc.edit.pianoroll_view.base.pixels_per_tick,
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
        let (action, ClipboardContent::Notes(snapshot)) = cut_notes(&mut doc).expect("剪切")
        else {
            panic!("应复制音符");
        };
        let notes = snapshot.collect();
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
}
